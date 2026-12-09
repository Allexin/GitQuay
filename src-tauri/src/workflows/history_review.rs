//! Commit History (`--first-parent`), Code Review (branch + contiguous commit range),
//! and Safe Reset to Commit (`git reset --mixed`) workflows
//! (`docs/SPECIFICATION.md` §§2.1, 3.2, 5, 6, 7).
//!
//! Hard architectural invariants enforced throughout:
//! - NEVER invokes `git stash`.
//! - NEVER mutates global `~/.gitconfig`.
//! - Runs history/review queries and diff launches on the Background Read-Only Lane
//!   (`BackgroundOperation::Log` / `BackgroundOperation::DiffPreview`).
//! - Runs `git reset --mixed` on the Exclusive Mutation Lane (`MutationOperation::Reset`)
//!   with explicit confirmation, editor-running guard, and pre-flight lock/transaction checks.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::adapter::unreal::is_unreal_binary_asset;
use crate::adapter::{DiffMergeTool, DiffMergeToolKind};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::{
    parse_diff_name_status_z, parse_log_commits, CommitInfo, DiffStatus, LOG_COMMIT_FORMAT,
};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::project::{BackgroundOperation, MutationContentionPolicy, MutationOperation};
use crate::ue_plugin::DiffAssetsParams;
use crate::workflows::branches::{
    materialize_rev_blob, resolve_branch_or_revision_oid, resolve_branch_selection,
    resolve_commit_oid, validate_ref_argument,
};
use crate::workflows::commit_revert::{
    build_external_diff_invocation, categorize_change_path, derive_ue_package_path,
    detect_binary_diff_patch, ensure_no_blocking_git_state, is_git_lfs_pointer,
    prune_stale_diff_temps, truncate_utf8_bytes, validate_repo_relative_path, write_diff_temp_file,
    ChangeCategory, LaunchDiffMethod, LaunchFileDiffResult, WorkflowContext, MAX_INLINE_DIFF_BYTES,
};

/// Default page size for `--first-parent` commit history queries.
pub const DEFAULT_HISTORY_LIMIT: u32 = 50;

/// Maximum page size allowed for a single commit history request.
pub const MAX_HISTORY_LIMIT: u32 = 500;

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Request payload for paginated `--first-parent` commit history ([`list_commit_history`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitHistoryRequest {
    pub project_id: String,
    /// Optional branch or revision to walk (defaults to `HEAD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Maximum commits to return (defaults to 50, capped at 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Number of `--first-parent` commits to skip for pagination (defaults to 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<u32>,
}

/// Paginated `--first-parent` commit history response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitHistoryResponse {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_oid: Option<String>,
    pub commits: Vec<CommitInfo>,
    pub skip: u32,
    pub limit: u32,
    pub has_more: bool,
}

/// Single changed file entry reported for a commit or Code Review range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDiffFileItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: DiffStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
    pub category: ChangeCategory,
    pub is_binary_asset: bool,
}

/// Request payload for inspecting a single commit's metadata and changed files ([`get_commit_details`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitDetailsRequest {
    pub project_id: String,
    pub commit: String,
}

/// Detailed commit metadata, parent hashes, and changed files list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitDetailsResponse {
    pub project_id: String,
    pub commit: CommitInfo,
    pub parents: Vec<String>,
    pub is_root_commit: bool,
    pub is_merge_commit: bool,
    /// First parent commit OID used as diff baseline, or `None` for a root commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_oid: Option<String>,
    pub files: Vec<HistoryDiffFileItem>,
    pub total_count: u32,
}

/// Request payload for computing an aggregated Code Review diff across a contiguous
/// `--first-parent` commit range (inclusive of both `oldest_commit` and `newest_commit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeReviewRangeRequest {
    pub project_id: String,
    /// Optional branch context to validate the selected commit range against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Earliest commit included in the review (inclusive).
    pub oldest_commit: String,
    /// Latest commit included in the review (inclusive; may equal `oldest_commit`).
    pub newest_commit: String,
}

/// Aggregated Code Review response listing the commits in range and combined changed files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeReviewDiffResponse {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub oldest_commit: String,
    pub newest_commit: String,
    /// Baseline OID (`oldest_commit^1`), or `None` when `oldest_commit` is a root commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_oid: Option<String>,
    pub commits: Vec<CommitInfo>,
    pub files: Vec<HistoryDiffFileItem>,
    pub total_count: u32,
}

/// Request payload for retrieving an inline text/code diff preview for one file in a Code Review range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeReviewFileDiffRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub oldest_commit: String,
    pub newest_commit: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Inline text/code diff preview for one file across a Code Review commit range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeReviewFileDiffResponse {
    pub project_id: String,
    pub oldest_commit: String,
    pub newest_commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_oid: Option<String>,
    pub path: String,
    pub patch: String,
    pub is_binary: bool,
    pub truncated: bool,
    pub diff_tool: DiffMergeTool,
}

/// Request payload for launching an external or engine-native diff tool for one file in a Code Review range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchCodeReviewFileDiffRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub oldest_commit: String,
    pub newest_commit: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Request payload for Safe Reset to Commit (`git reset --mixed <commit>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResetToCommitRequest {
    pub project_id: String,
    pub target_commit: String,
    /// Explicit confirmation guard — MUST be `true` or the operation is refused.
    pub confirmed: bool,
    /// Allows explicitly overriding the `EngineAdapter::is_editor_running` guard when `true`.
    #[serde(default)]
    pub allow_while_editor_running: bool,
    /// Optional checked-out branch name guard verified under the Exclusive Mutation Lane lock
    /// so a concurrent checkout can never cause a confirmed reset to move a different branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_branch: Option<String>,
    /// Optional `HEAD` commit OID guard verified under the Exclusive Mutation Lane lock so a
    /// stale history view can never reset after `HEAD` has already moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_head: Option<String>,
}

/// Outcome returned by [`reset_to_commit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResetToCommitResult {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub previous_head: String,
    pub new_head: String,
    pub short_hash: String,
    /// Always `"mixed"` — GitQuay's Safe Reset preserves working-tree files.
    pub mode: String,
}

// ---------------------------------------------------------------------------
// 1. Commit History (`--first-parent`, paginated) & Single-Commit Details
// ---------------------------------------------------------------------------

/// Lists paginated `--first-parent` commit history for `HEAD` or an explicit branch/revision
/// on the project's Background Read-Only Lane (`BackgroundOperation::Log`).
pub async fn list_commit_history(
    ctx: &WorkflowContext,
    request: &CommitHistoryRequest,
) -> Result<CommitHistoryResponse, AppError> {
    let limit = match request.limit {
        Some(0) => {
            return Err(AppError::invalid_input(
                "history.log.validate",
                "Commit history limit must be at least 1.",
            ));
        }
        Some(val) => val.min(MAX_HISTORY_LIMIT),
        None => DEFAULT_HISTORY_LIMIT,
    };
    let skip = request.skip.unwrap_or(0);

    let requested_branch = request
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref br) = requested_branch {
        validate_ref_argument(br, "history.log.validate")?;
    }

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Log, move |cancel| async move {
            let (branch_label, resolved_oid) = if let Some(ref br) = requested_branch {
                let oid = resolve_branch_or_revision_oid(
                    &git,
                    &repo_path,
                    br,
                    "history.log.resolve",
                    Some(cancel.clone()),
                )
                .await?;
                (Some(br.clone()), oid)
            } else {
                let status = git.status(&repo_path, Some(cancel.clone())).await?;
                if status.branch.initial {
                    return Ok(CommitHistoryResponse {
                        project_id,
                        branch: status.branch.head,
                        resolved_oid: None,
                        commits: Vec::new(),
                        skip,
                        limit,
                        has_more: false,
                    });
                }
                let oid = match status.branch.oid {
                    Some(oid) => oid,
                    None => {
                        resolve_commit_oid(
                            &git,
                            &repo_path,
                            "HEAD",
                            "history.log.resolve",
                            Some(cancel.clone()),
                        )
                        .await?
                    }
                };
                (status.branch.head, oid)
            };

            let fetch_count = limit.saturating_add(1);
            let output = git
                .run(
                    GitCommand::new("log")
                        .cwd(&repo_path)
                        .args([
                            "--first-parent",
                            "--skip",
                            &skip.to_string(),
                            "-n",
                            &fetch_count.to_string(),
                            &format!("--format={LOG_COMMIT_FORMAT}"),
                            &resolved_oid,
                        ])
                        .stage("history.log")
                        .cancel_token(cancel),
                )
                .await?;

            let mut commits = parse_log_commits(&output.stdout)?;
            let has_more = commits.len() > limit as usize;
            if has_more {
                commits.truncate(limit as usize);
            }

            Ok(CommitHistoryResponse {
                project_id,
                branch: branch_label,
                resolved_oid: Some(resolved_oid),
                commits,
                skip,
                limit,
                has_more,
            })
        })
        .await
}

/// Fetches full commit metadata, parent OIDs, and changed files list for a single commit
/// on the Background Read-Only Lane (`BackgroundOperation::Log`).
pub async fn get_commit_details(
    ctx: &WorkflowContext,
    request: &CommitDetailsRequest,
) -> Result<CommitDetailsResponse, AppError> {
    let raw_commit = request.commit.trim().to_string();
    validate_ref_argument(&raw_commit, "history.commit.validate")?;

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Log, move |cancel| async move {
            let oid = resolve_commit_oid(
                &git,
                &repo_path,
                &raw_commit,
                "history.commit.resolve",
                Some(cancel.clone()),
            )
            .await?;

            let commit =
                load_single_commit_info(&git, &repo_path, &oid, Some(cancel.clone())).await?;
            let parents_info =
                load_commit_parents_info(&git, &repo_path, &oid, Some(cancel.clone())).await?;
            if let Some(ref missing_parent) = parents_info.missing_first_parent {
                return Err(shallow_boundary_error(
                    "history.commit.shallow_boundary",
                    &oid,
                    missing_parent,
                ));
            }

            let base_oid = parents_info.local_parents.first().cloned();
            let is_root_commit = parents_info.raw_parents.is_empty();
            let is_merge_commit = parents_info.raw_parents.len() > 1;
            let parents = parents_info.raw_parents;

            let left_tree = match base_oid {
                Some(ref parent) => parent.clone(),
                None => empty_tree_oid(&git, &repo_path, Some(cancel.clone())).await?,
            };

            let files = compute_diff_file_items(
                &git,
                &repo_path,
                &left_tree,
                &oid,
                "history.commit.files",
                Some(cancel),
            )
            .await?;
            let total_count = u32::try_from(files.len()).unwrap_or(u32::MAX);

            Ok(CommitDetailsResponse {
                project_id,
                commit,
                parents,
                is_root_commit,
                is_merge_commit,
                base_oid,
                files,
                total_count,
            })
        })
        .await
}

// ---------------------------------------------------------------------------
// 2. Code Review (Branch + Contiguous Commit Range Aggregated Diff & Launches)
// ---------------------------------------------------------------------------

struct ResolvedReviewRange {
    branch: Option<String>,
    oldest_oid: String,
    newest_oid: String,
    base_oid: Option<String>,
    commits: Vec<CommitInfo>,
}

/// Computes the aggregated changed files list across a single commit or contiguous
/// `--first-parent` commit range on the Background Read-Only Lane (`BackgroundOperation::DiffPreview`).
pub async fn get_code_review_diff(
    ctx: &WorkflowContext,
    request: &CodeReviewRangeRequest,
) -> Result<CodeReviewDiffResponse, AppError> {
    let branch_opt = normalize_optional_ref(request.branch.as_deref(), "review.range.branch")?;
    let oldest = request.oldest_commit.trim().to_string();
    let newest = request.newest_commit.trim().to_string();
    validate_ref_argument(&oldest, "review.range.oldest")?;
    validate_ref_argument(&newest, "review.range.newest")?;

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let range = resolve_contiguous_review_range(
                &git,
                &repo_path,
                branch_opt.as_deref(),
                &oldest,
                &newest,
                Some(cancel.clone()),
            )
            .await?;

            let left_tree = match range.base_oid {
                Some(ref base) => base.clone(),
                None => empty_tree_oid(&git, &repo_path, Some(cancel.clone())).await?,
            };

            let files = compute_diff_file_items(
                &git,
                &repo_path,
                &left_tree,
                &range.newest_oid,
                "review.range.files",
                Some(cancel),
            )
            .await?;
            let total_count = u32::try_from(files.len()).unwrap_or(u32::MAX);

            Ok(CodeReviewDiffResponse {
                project_id,
                branch: range.branch,
                oldest_commit: range.oldest_oid,
                newest_commit: range.newest_oid,
                base_oid: range.base_oid,
                commits: range.commits,
                files,
                total_count,
            })
        })
        .await
}

/// Retrieves an inline unified text/code diff preview for a single file across a Code Review
/// commit range, along with adapter-resolved external/engine diff tool metadata.
pub async fn get_code_review_file_diff(
    ctx: &WorkflowContext,
    request: &CodeReviewFileDiffRequest,
) -> Result<CodeReviewFileDiffResponse, AppError> {
    let branch_opt = normalize_optional_ref(request.branch.as_deref(), "review.file.branch")?;
    let oldest = request.oldest_commit.trim().to_string();
    let newest = request.newest_commit.trim().to_string();
    validate_ref_argument(&oldest, "review.file.oldest")?;
    validate_ref_argument(&newest, "review.file.newest")?;

    let norm_path = validate_repo_relative_path(&request.path, "review.file.path")?;
    let norm_old_path = match request.old_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(validate_repo_relative_path(raw, "review.file.old_path")?)
        }
        _ => None,
    };

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let range = resolve_contiguous_review_range(
                &git,
                &repo_path,
                branch_opt.as_deref(),
                &oldest,
                &newest,
                Some(cancel.clone()),
            )
            .await?;

            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));
            if diff_tool.kind == DiffMergeToolKind::UnrealAsset {
                return Ok(CodeReviewFileDiffResponse {
                    project_id,
                    oldest_commit: range.oldest_oid,
                    newest_commit: range.newest_oid,
                    base_oid: range.base_oid,
                    path: norm_path,
                    patch: String::new(),
                    is_binary: true,
                    truncated: false,
                    diff_tool,
                });
            }

            let left_tree = match range.base_oid {
                Some(ref base) => base.clone(),
                None => empty_tree_oid(&git, &repo_path, Some(cancel.clone())).await?,
            };

            let mut cmd = GitCommand::new("diff")
                .cwd(&repo_path)
                .literal_pathspecs()
                .args([
                    "--no-ext-diff",
                    "--no-textconv",
                    "-U3",
                    &left_tree,
                    &range.newest_oid,
                    "--",
                    &norm_path,
                ])
                .stage("review.file.diff")
                .cancel_token(cancel);
            if let Some(ref orig) = norm_old_path {
                cmd = cmd.arg(orig);
            }

            let output = git.run(cmd).await?;
            let raw_patch = output.stdout_str();
            let is_binary = detect_binary_diff_patch(&raw_patch);
            let (patch, truncated) = if is_binary {
                (String::new(), false)
            } else {
                truncate_utf8_bytes(&raw_patch, MAX_INLINE_DIFF_BYTES)
            };

            Ok(CodeReviewFileDiffResponse {
                project_id,
                oldest_commit: range.oldest_oid,
                newest_commit: range.newest_oid,
                base_oid: range.base_oid,
                path: norm_path,
                patch,
                is_binary,
                truncated,
                diff_tool,
            })
        })
        .await
}

/// Launches an external text diff tool or engine-native asset diff (live `GitQuayEditorPlugin`
/// or headless `gitquay merge-proxy --mode diff`) for one file across a Code Review commit range.
pub async fn launch_code_review_file_diff(
    ctx: &WorkflowContext,
    request: &LaunchCodeReviewFileDiffRequest,
) -> Result<LaunchFileDiffResult, AppError> {
    let branch_opt =
        normalize_optional_ref(request.branch.as_deref(), "review.diff.launch.branch")?;
    let oldest = request.oldest_commit.trim().to_string();
    let newest = request.newest_commit.trim().to_string();
    validate_ref_argument(&oldest, "review.diff.launch.oldest")?;
    validate_ref_argument(&newest, "review.diff.launch.newest")?;

    let norm_path = validate_repo_relative_path(&request.path, "review.diff.launch.path")?;
    let left_lookup_path = match request.old_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            validate_repo_relative_path(raw, "review.diff.launch.old_path")?
        }
        _ => norm_path.clone(),
    };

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
            let range = resolve_contiguous_review_range(
                &git,
                &repo_path,
                branch_opt.as_deref(),
                &oldest,
                &newest,
                Some(cancel.clone()),
            )
            .await?;

            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));

            let left_bytes = match range.base_oid {
                Some(ref base) => {
                    materialize_rev_blob(
                        &git,
                        &repo_path,
                        base,
                        &left_lookup_path,
                        Some(cancel.clone()),
                    )
                    .await?
                }
                None => None,
            };
            let right_bytes = materialize_rev_blob(
                &git,
                &repo_path,
                &range.newest_oid,
                &norm_path,
                Some(cancel),
            )
            .await?;

            if left_bytes.is_none() && right_bytes.is_none() {
                return Err(AppError::invalid_input(
                    "review.diff.launch.missing",
                    format!(
                        "File '{norm_path}' does not exist in the selected Code Review range."
                    ),
                ));
            }

            prune_stale_diff_temps(&git_dir);

            let old_label = range
                .base_oid
                .as_deref()
                .map(|s| s.chars().take(12).collect::<String>())
                .unwrap_or_else(|| "EMPTY".to_string());
            let new_label: String = range.newest_oid.chars().take(12).collect();

            match diff_tool.kind {
                DiffMergeToolKind::UnrealAsset => {
                    let Some(old_bytes) = left_bytes else {
                        return Err(AppError::invalid_input(
                            "review.diff.launch.unreal_no_base",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because it did not exist before commit '{}'.",
                                range.oldest_oid
                            ),
                        ));
                    };
                    let Some(new_bytes) = right_bytes else {
                        return Err(AppError::invalid_input(
                            "review.diff.launch.unreal_no_target",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because it was deleted by commit '{}'.",
                                range.newest_oid
                            ),
                        ));
                    };
                    if is_git_lfs_pointer(&old_bytes) || is_git_lfs_pointer(&new_bytes) {
                        return Err(AppError::new(
                            ErrorCategory::Platform,
                            "review.diff.launch.lfs_unavailable",
                            "Git LFS Asset Content Unavailable",
                            format!(
                                "One or both revisions of '{norm_path}' are unsmudged Git LFS pointers. Ensure Git LFS objects are downloaded before diffing."
                            ),
                            TechnicalDetails::new().with_file_path(&norm_path),
                            vec![
                                RecoveryAction::Retry,
                                RecoveryAction::OpenSettings {
                                    section: Some("git".to_string()),
                                },
                            ],
                            true,
                        ));
                    }

                    let old_file =
                        write_diff_temp_file(&git_dir, &norm_path, "REVIEW_BASE", &old_bytes)?;
                    let new_file =
                        write_diff_temp_file(&git_dir, &norm_path, "REVIEW_HEAD", &new_bytes)?;

                    if let Some(unreal) = adapter_registry.unreal_adapter() {
                        if unreal.plugin_connection_status(&project_ctx).connected {
                            let params = DiffAssetsParams {
                                old_file_path: old_file.display().to_string(),
                                new_file_path: new_file.display().to_string(),
                                package_path: derive_ue_package_path(&norm_path),
                                old_revision: Some(old_label),
                                new_revision: Some(new_label),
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
                                    "review.diff.launch.unreal_plugin",
                                    res.error.unwrap_or_else(|| {
                                        format!(
                                            "Connected Unreal Editor declined to open Code Review diff for '{norm_path}'."
                                        )
                                    }),
                                ));
                            }
                        }
                    }

                    let editor_exe = diff_tool.editor_exe.as_deref().ok_or_else(|| {
                        AppError::new(
                            ErrorCategory::Platform,
                            "review.diff.launch.unreal_engine",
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
                            "review.diff.launch.unreal_uproject",
                            "No .uproject file was resolved for this Unreal project.",
                        )
                    })?;

                    let proxy_exe = match merge_proxy_override {
                        Some(p) => p,
                        None => std::env::current_exe().map_err(|err| {
                            AppError::platform(
                                "review.diff.launch.merge_proxy",
                                format!(
                                    "Failed to locate GitQuay executable for merge-proxy: {err}"
                                ),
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
                        new_file.as_os_str().to_os_string(),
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
                            "review.diff.launch.no_tool",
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
                        "REVIEW_BASE",
                        left_bytes.as_deref().unwrap_or(&[]),
                    )?;
                    let new_file = write_diff_temp_file(
                        &git_dir,
                        &norm_path,
                        "REVIEW_HEAD",
                        right_bytes.as_deref().unwrap_or(&[]),
                    )?;

                    let (program, args) = build_external_diff_invocation(
                        diff_cmd,
                        &old_file,
                        &new_file,
                        "review.diff.launch.external",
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

// ---------------------------------------------------------------------------
// 3. Safe Reset to Commit (`git reset --mixed <commit>`)
// ---------------------------------------------------------------------------

/// Safely resets the current branch HEAD and staging index to `request.target_commit` via
/// `git reset --mixed <commit>`, keeping all working-tree files untouched.
///
/// Runs on the Exclusive Mutation Lane (`MutationOperation::Reset`) with:
/// 1. Explicit confirmation guard (`request.confirmed == true`).
/// 2. `EngineAdapter::is_editor_running` guard (unless `request.allow_while_editor_running`).
/// 3. Pre-flight `.git/index.lock`, active GitQuay transaction, and external Git state checks.
pub async fn reset_to_commit(
    ctx: &WorkflowContext,
    request: &ResetToCommitRequest,
) -> Result<ResetToCommitResult, AppError> {
    if !request.confirmed {
        return Err(AppError::invalid_input(
            "history.reset.confirmation_required",
            "Resetting to a commit moves HEAD and resets staged changes; explicit confirmation is required.",
        ));
    }

    let raw_target = request.target_commit.trim().to_string();
    validate_ref_argument(&raw_target, "history.reset.validate")?;

    let expected_branch = request
        .expected_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("refs/heads/").unwrap_or(s).to_string());
    let expected_head = match request.expected_head.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            validate_ref_argument(raw, "history.reset.validate")?;
            Some(raw.to_string())
        }
        None => None,
    };

    let allow_while_editor_running = request.allow_while_editor_running;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::Reset,
            MutationContentionPolicy::Reject,
            || async move {
                // Guard 1: EngineAdapter editor-running check (unless explicitly overridden).
                if !allow_while_editor_running {
                    if let Some(editor) = adapter.is_editor_running(&project_ctx).await? {
                        return Err(AppError::editor_running(
                            "history.reset.editor_guard",
                            editor.name,
                            Some(editor.pid),
                        ));
                    }
                }

                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                // Guard 2: Refuse if index.lock, active GitQuay transaction, or external Git op exists.
                ensure_no_blocking_git_state(
                    git_dir,
                    "history.reset.preflight",
                    "resetting to a commit",
                )
                .await?;

                let status = git.status(repo_path, None).await?;
                if status.branch.initial {
                    return Err(AppError::invalid_input(
                        "history.reset.unborn_head",
                        "Cannot reset a repository that has no commits yet.",
                    ));
                }

                let previous_head = resolve_commit_oid(
                    git,
                    repo_path,
                    "HEAD",
                    "history.reset.head",
                    None,
                )
                .await?;

                // Guard 3: Verify expected branch & HEAD OID under the Exclusive Mutation Lane lock
                // so a checkout or commit after confirmation can never reset the wrong branch/HEAD.
                if let Some(ref exp_branch) = expected_branch {
                    if status.branch.head.as_deref() != Some(exp_branch.as_str()) {
                        let actual_label = status
                            .branch
                            .head
                            .as_deref()
                            .unwrap_or("(detached HEAD)");
                        return Err(AppError::invalid_input(
                            "history.reset.branch_changed",
                            format!(
                                "Checked-out branch changed from '{exp_branch}' to '{actual_label}' before reset could run. Refresh history and confirm again."
                            ),
                        ));
                    }
                }
                if let Some(ref exp_head) = expected_head {
                    let expected_head_oid = resolve_commit_oid(
                        git,
                        repo_path,
                        exp_head,
                        "history.reset.expected_head",
                        None,
                    )
                    .await?;
                    if !previous_head.eq_ignore_ascii_case(&expected_head_oid) {
                        return Err(AppError::invalid_input(
                            "history.reset.head_changed",
                            format!(
                                "Current HEAD changed from '{}' to '{}' before reset could run. Refresh history and confirm again.",
                                &expected_head_oid[..expected_head_oid.len().min(7)],
                                &previous_head[..previous_head.len().min(7)],
                            ),
                        ));
                    }
                }

                let target_oid = resolve_commit_oid(
                    git,
                    repo_path,
                    &raw_target,
                    "history.reset.target",
                    None,
                )
                .await?;

                // Safe mixed reset: moves HEAD & resets index, NEVER discards working-tree files
                // and NEVER invokes `git stash`.
                git.run(
                    GitCommand::new("reset")
                        .cwd(repo_path)
                        .args(["--mixed", &target_oid])
                        .stage("history.reset.execute"),
                )
                .await?;

                let short_hash = git
                    .run(
                        GitCommand::new("rev-parse")
                            .cwd(repo_path)
                            .args(["--short", "HEAD"])
                            .stage("history.reset.rev_parse"),
                    )
                    .await?
                    .stdout_str()
                    .trim()
                    .to_string();

                Ok(ResetToCommitResult {
                    project_id,
                    branch: status.branch.head,
                    previous_head,
                    new_head: target_oid,
                    short_hash,
                    mode: "mixed".to_string(),
                })
            },
        )
        .await
}

// ---------------------------------------------------------------------------
// Internal Git plumbing helpers
// ---------------------------------------------------------------------------

fn normalize_optional_ref(raw: Option<&str>, stage: &str) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    validate_ref_argument(trimmed, stage)?;
    Ok(Some(trimmed.to_string()))
}

async fn load_single_commit_info(
    git: &GitRunner,
    repo_path: &Path,
    oid: &str,
    cancel: Option<CancellationToken>,
) -> Result<CommitInfo, AppError> {
    let output = git
        .run(
            GitCommand::new("log")
                .cwd(repo_path)
                .args(["-n", "1", &format!("--format={LOG_COMMIT_FORMAT}"), oid])
                .stage("history.commit.info")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let mut parsed = parse_log_commits(&output.stdout)?;
    parsed.pop().ok_or_else(|| {
        AppError::invalid_input(
            "history.commit.info",
            format!("Commit '{oid}' could not be read from repository history."),
        )
    })
}

struct CommitParentsInfo {
    /// Parents visible in the local repository object graph (`rev-list --parents`).
    local_parents: Vec<String>,
    /// True parents recorded in the raw commit object (`cat-file -p`), ignoring shallow grafts.
    raw_parents: Vec<String>,
    /// Populated when the commit has a first parent in its raw commit object that is absent
    /// locally due to a shallow clone boundary.
    missing_first_parent: Option<String>,
}

async fn load_commit_parents_info(
    git: &GitRunner,
    repo_path: &Path,
    oid: &str,
    cancel: Option<CancellationToken>,
) -> Result<CommitParentsInfo, AppError> {
    let rev_list_out = git
        .run(
            GitCommand::new("rev-list")
                .cwd(repo_path)
                .args(["--parents", "-n", "1", oid])
                .stage("history.commit.parents")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;
    let local_parents: Vec<String> = rev_list_out
        .stdout_str()
        .split_whitespace()
        .skip(1)
        .map(ToOwned::to_owned)
        .collect();

    let raw_obj = git
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["-p", oid])
                .stage("history.commit.raw_parents")
                .maybe_cancel_token(cancel),
        )
        .await?;
    let mut raw_parents = Vec::new();
    for line in raw_obj.stdout_str().lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            break;
        }
        if let Some(parent_oid) = trimmed.strip_prefix("parent ") {
            let p = parent_oid.trim();
            if !p.is_empty() {
                raw_parents.push(p.to_string());
            }
        }
    }

    let missing_first_parent = match raw_parents.first() {
        Some(raw_first) if local_parents.first() != Some(raw_first) => Some(raw_first.clone()),
        _ => None,
    };

    Ok(CommitParentsInfo {
        local_parents,
        raw_parents,
        missing_first_parent,
    })
}

fn shallow_boundary_error(stage: &str, commit_oid: &str, missing_parent_oid: &str) -> AppError {
    let short_commit: String = commit_oid.chars().take(12).collect();
    let short_parent: String = missing_parent_oid.chars().take(12).collect();
    AppError::new(
        ErrorCategory::InvalidInput,
        stage,
        "Commit Baseline Unavailable (Shallow Clone)",
        format!(
            "Commit '{short_commit}' is at a shallow clone boundary and its parent commit '{short_parent}' is not present locally. Fetch deeper history (unshallow the repository) to inspect its diff."
        ),
        TechnicalDetails::default(),
        vec![RecoveryAction::Retry],
        true,
    )
}

/// Computes the repository's canonical empty tree OID (works for both SHA-1 and SHA-256 repos).
async fn empty_tree_oid(
    git: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let output = git
        .run(
            GitCommand::new("hash-object")
                .cwd(repo_path)
                .args(["-t", "tree", "--stdin"])
                .stdin_bytes(Vec::new())
                .stage("history.empty_tree")
                .maybe_cancel_token(cancel),
        )
        .await?;
    let oid = output.stdout_str().trim().to_string();
    if oid.is_empty() {
        return Err(AppError::internal(
            "history.empty_tree",
            "Git returned an empty tree hash.",
        ));
    }
    Ok(oid)
}

async fn compute_diff_file_items(
    git: &GitRunner,
    repo_path: &Path,
    left_oid: &str,
    right_oid: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<HistoryDiffFileItem>, AppError> {
    let output = git
        .run(
            GitCommand::new("diff")
                .cwd(repo_path)
                .args(["--name-status", "-z", "-M", left_oid, right_oid])
                .stage(stage)
                .maybe_cancel_token(cancel),
        )
        .await?;

    let entries = parse_diff_name_status_z(&output.stdout)?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            let is_binary_asset = is_unreal_binary_asset(Path::new(&entry.path));
            let category = categorize_change_path(&entry.path, false);
            HistoryDiffFileItem {
                path: entry.path,
                old_path: entry.old_path,
                status: entry.status,
                score: entry.score,
                category,
                is_binary_asset,
            }
        })
        .collect())
}

async fn is_ancestor(
    git: &GitRunner,
    repo_path: &Path,
    ancestor: &str,
    descendant: &str,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    match git
        .run(
            GitCommand::new("merge-base")
                .cwd(repo_path)
                .args(["--is-ancestor", ancestor, descendant])
                .stage("review.range.ancestry")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(_) => Ok(true),
        Err(err) if err.technical.exit_code == Some(1) => Ok(false),
        Err(err) => Err(err),
    }
}

async fn verify_on_first_parent_chain(
    git: &GitRunner,
    repo_path: &Path,
    candidate_oid: &str,
    tip_oid: &str,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    if candidate_oid == tip_oid {
        return Ok(true);
    }
    if !is_ancestor(git, repo_path, candidate_oid, tip_oid, cancel.clone()).await? {
        return Ok(false);
    }

    let candidate_parents =
        load_commit_parents_info(git, repo_path, candidate_oid, cancel.clone()).await?;
    let range_arg = match candidate_parents.local_parents.first() {
        Some(first_parent) => format!("{first_parent}..{tip_oid}"),
        None => tip_oid.to_string(),
    };

    let output = git
        .run(
            GitCommand::new("rev-list")
                .cwd(repo_path)
                .args(["--first-parent", &range_arg])
                .stage("review.range.first_parent")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let last = output
        .stdout_str()
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(ToOwned::to_owned);

    Ok(last.as_deref() == Some(candidate_oid))
}

async fn resolve_contiguous_review_range(
    git: &GitRunner,
    repo_path: &Path,
    branch: Option<&str>,
    oldest_commit: &str,
    newest_commit: &str,
    cancel: Option<CancellationToken>,
) -> Result<ResolvedReviewRange, AppError> {
    let resolved_branch = if let Some(br) = branch {
        let (_, branch_oid) = resolve_branch_selection(
            git,
            repo_path,
            br,
            "review.range.branch",
            cancel.clone(),
        )
        .await?;
        Some((br.to_string(), branch_oid))
    } else {
        None
    };

    let oldest_oid = resolve_commit_oid(
        git,
        repo_path,
        oldest_commit,
        "review.range.oldest",
        cancel.clone(),
    )
    .await?;
    let newest_oid = resolve_commit_oid(
        git,
        repo_path,
        newest_commit,
        "review.range.newest",
        cancel.clone(),
    )
    .await?;

    if let Some((ref branch_name, ref branch_oid)) = resolved_branch {
        if !verify_on_first_parent_chain(git, repo_path, &newest_oid, branch_oid, cancel.clone())
            .await?
        {
            return Err(AppError::invalid_input(
                "review.range.not_on_branch",
                format!(
                    "Commit '{}' is not on the --first-parent history of branch '{branch_name}'.",
                    newest_commit
                ),
            ));
        }
    }

    let oldest_parents =
        load_commit_parents_info(git, repo_path, &oldest_oid, cancel.clone()).await?;
    if let Some(ref missing_parent) = oldest_parents.missing_first_parent {
        return Err(shallow_boundary_error(
            "review.range.shallow_boundary",
            &oldest_oid,
            missing_parent,
        ));
    }
    let base_oid = oldest_parents.local_parents.first().cloned();

    let commits = if oldest_oid == newest_oid {
        vec![load_single_commit_info(git, repo_path, &newest_oid, cancel).await?]
    } else {
        if !is_ancestor(git, repo_path, &oldest_oid, &newest_oid, cancel.clone()).await? {
            return Err(AppError::invalid_input(
                "review.range.invalid_order",
                format!(
                    "Commit '{oldest_commit}' is not an ancestor of '{newest_commit}'. Select a contiguous range ordered from oldest to newest."
                ),
            ));
        }

        let range_arg = match base_oid {
            Some(ref base) => format!("{base}..{newest_oid}"),
            None => newest_oid.clone(),
        };

        let output = git
            .run(
                GitCommand::new("log")
                    .cwd(repo_path)
                    .args([
                        "--first-parent",
                        &format!("--format={LOG_COMMIT_FORMAT}"),
                        &range_arg,
                    ])
                    .stage("review.range.commits")
                    .maybe_cancel_token(cancel),
            )
            .await?;

        let commits = parse_log_commits(&output.stdout)?;
        let contiguous = commits.first().map(|c| c.hash.as_str()) == Some(newest_oid.as_str())
            && commits.last().map(|c| c.hash.as_str()) == Some(oldest_oid.as_str());
        if !contiguous {
            return Err(AppError::invalid_input(
                "review.range.non_contiguous",
                format!(
                    "Commits '{oldest_commit}'..'{newest_commit}' do not form a contiguous --first-parent commit range."
                ),
            ));
        }
        commits
    };

    Ok(ResolvedReviewRange {
        branch: resolved_branch.map(|(name, _)| name),
        oldest_oid,
        newest_oid,
        base_oid,
        commits,
    })
}
