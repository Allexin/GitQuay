//! Branch Management & Integrate workflows (`docs/SPECIFICATION.md` §§2.1, 3.2, 4, 5, 6).
//!
//! Hard architectural invariants enforced throughout:
//! - NEVER invokes `git stash`. Switch Branch and Integrate Branch into Current run on the
//!   Zero-Stash Transaction Engine (`crate::tx`).
//! - NEVER mutates global `~/.gitconfig`.
//! - Uses Git plumbing (`git for-each-ref`, `git diff --name-status -z`, `git push --porcelain`,
//!   `git check-ref-format`, `git cat-file --filters`).
//! - Enforces per-project dual-lane isolation: Background Read-Only Lane for branch tree,
//!   naming preview, pre-flight, and branch diffs; Exclusive Mutation Lane for create, delete,
//!   switch, and integrate operations.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::adapter::unreal::is_unreal_binary_asset;
use crate::adapter::{
    AdapterAfterUpdateHook, AdapterEditorGuard, DiffMergeTool, DiffMergeToolKind, EditorProcess,
};
use crate::config::{
    load_repo_config, load_repo_state, save_repo_state, BranchNamingConfig, RepoConfigSource,
};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::parse_push_porcelain;
use crate::git::{
    AheadBehind, CancellationToken, DiffStatus, GitCommand, GitRef, GitRunner, PushFlag,
    PushResult, RefKind, StatusKind,
};
use crate::project::{
    validate_remote_name, BackgroundOperation, MutationContentionPolicy, MutationOperation,
};
use crate::tx::journal::read_journal;
use crate::tx::preflight::{
    check_index_lock, detect_external_git_state, EditorGuard, PreflightOptions,
};
use crate::tx::snapshot::{detect_colliding_untracked_and_ignored, read_status_with_ignored};
use crate::tx::{
    execute_transaction, execute_transaction_with_tracking, finalize_transaction,
    FinalizedTransaction, SnapshotRequest, TransactionOperation, TransactionState,
    TransactionStepResult,
};
use crate::ue_plugin::DiffAssetsParams;
use crate::workflows::branch_naming::{
    evaluate_branch_name, is_branch_naming_configured, list_available_templates,
    sanitize_ref_token, validate_git_branch_name, BranchNamingInput, BranchNamingTemplateEntry,
};
use crate::workflows::commit_revert::{
    build_external_diff_invocation, categorize_change_path, derive_task_key_from_branch,
    derive_ue_package_path, detect_binary_diff_patch, ensure_no_blocking_git_state,
    git_config_get_optional, is_git_lfs_pointer, prune_stale_diff_temps, resolve_default_remote,
    truncate_utf8_bytes, validate_repo_relative_path, write_diff_temp_file, ChangeCategory,
    LaunchDiffMethod, LaunchFileDiffResult, WorkflowContext, MAX_INLINE_DIFF_BYTES,
};

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Loaded `branchNaming` rules and resolved defaults for the Create Branch dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchNamingRulesResponse {
    pub project_id: String,
    pub is_configured: bool,
    pub config_source: RepoConfigSource,
    pub rules: BranchNamingConfig,
    /// Effective default handle for `{user}` (settings override -> git `user.name` -> OS user).
    pub resolved_user_handle: String,
    pub available_templates: Vec<BranchNamingTemplateEntry>,
}

/// Request payload for live Create Branch preview & validation ([`preview_branch_name`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PreviewBranchNameRequest {
    pub project_id: String,
    /// Optional explicit free-text branch name. When set and non-empty, bypasses template
    /// rendering and validates directly against Git ref rules + optional `validationRegex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_branch_name: Option<String>,
    /// Explicit template key from `branchNaming.templates`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_key: Option<String>,
    /// Tracker task type (e.g. `"Bug"`, `"Story"`, `"feature"`) for template auto-selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional explicit `{user}` override for previewing; defaults to resolved handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Optional `YYYYMMDD` override for `{date}`; defaults to current UTC date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

/// Live preview & validation outcome returned by [`preview_branch_name`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchNamePreview {
    pub project_id: String,
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_template_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_template: Option<String>,
    pub used_free_text: bool,
    pub is_configured: bool,
    pub strict: bool,
    pub is_valid_git_ref: bool,
    pub matches_regex: bool,
    pub blocked_by_strict_rule: bool,
    pub can_create: bool,
    pub missing_placeholders: Vec<String>,
    pub unknown_placeholders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_hint: Option<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Classification of a branch entry in [`BranchTreeResponse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BranchKind {
    Local,
    Remote,
}

/// Single branch item in the categorized Branch Tree (`Favorites`, `Local`, `Remotes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchItem {
    /// Display & short ref name (e.g. `"main"`, `"feature/PROJ-42"`, `"origin/main"`).
    pub name: String,
    /// Full Git ref name (e.g. `"refs/heads/main"`, `"refs/remotes/origin/main"`).
    pub refname: String,
    /// Commit OID currently pointed to by this branch.
    pub oid: String,
    pub kind: BranchKind,
    /// Remote name (e.g. `"origin"`) for `BranchKind::Remote` entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    /// Branch name stripped of remote prefix (e.g. `"main"` for `"origin/main"`).
    pub branch_name: String,
    /// Upstream tracking ref for local branches (e.g. `"origin/main"`), if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub is_current: bool,
    pub is_favorite: bool,
    /// Optional tracker task key derived from `branch_name` (e.g. `"PROJ-42"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
}

/// Categorized branch tree (`Favorites`, `Local`, `Remotes`) returned by [`list_branch_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchTreeResponse {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    pub favorites: Vec<BranchItem>,
    pub local: Vec<BranchItem>,
    pub remotes: Vec<BranchItem>,
    /// Raw favorite branch names persisted in `.git/gitquay/state.json`.
    pub favorite_names: Vec<String>,
}

/// Request payload for pinning/unpinning a favorite branch in `.git/gitquay/state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToggleFavoriteBranchRequest {
    pub project_id: String,
    pub branch_name: String,
    /// Explicit target state (`Some(true)` pin, `Some(false)` unpin, `None` toggle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
}

/// Outcome returned by [`toggle_favorite_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToggleFavoriteBranchResult {
    pub project_id: String,
    pub branch_name: String,
    pub is_favorite: bool,
    pub favorite_branches: Vec<String>,
}

/// Request payload for [`create_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreateBranchRequest {
    pub project_id: String,
    /// Optional literal branch name. When `None`, rendered via `branchNaming` rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Optional start-point ref or commit OID (defaults to `HEAD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_point: Option<String>,
    /// Switch to the newly created branch immediately (defaults to `true`).
    #[serde(default = "default_true")]
    pub checkout: bool,
    /// Push the newly created branch to remote and set upstream (defaults to `false`).
    #[serde(default)]
    pub push: bool,
    /// Optional target remote when `push == true` (defaults to `"origin"` / sole remote).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Allows overriding `EngineAdapter::is_editor_running` when checking out a different commit.
    #[serde(default)]
    pub allow_while_editor_running: bool,
}

/// Outcome returned by [`create_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreateBranchResult {
    pub project_id: String,
    pub branch_name: String,
    pub oid: String,
    pub checked_out: bool,
    pub pushed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_result: Option<PushResult>,
    /// Soft-mode naming warnings (when `branchNaming.strict == false` and regex did not match).
    pub warnings: Vec<String>,
}

/// Request payload for [`delete_local_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeleteLocalBranchRequest {
    pub project_id: String,
    pub branch_name: String,
    /// `false` = safe delete (`git branch -d`); `true` = force delete (`git branch -D`).
    #[serde(default)]
    pub force: bool,
}

/// Outcome returned by [`delete_local_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeleteLocalBranchResult {
    pub project_id: String,
    pub branch_name: String,
    pub deleted_oid: String,
    pub forced: bool,
}

/// Request payload for non-mutating Switch Branch pre-flight inspection ([`preflight_switch_branch`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SwitchBranchPreflightRequest {
    pub project_id: String,
    pub target_branch: String,
}

/// Pre-flight analysis for Switch Branch (editor guard, lock/tx state, potential conflicts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SwitchBranchPreflightResult {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    pub target_branch: String,
    pub resolved_local_branch: String,
    pub will_create_tracking_branch: bool,
    pub target_commit: String,
    pub already_on_target: bool,
    pub has_local_changes: bool,
    /// Tracked modified/staged files that also differ between `HEAD` and `target_commit`.
    pub potentially_conflicting_paths: Vec<String>,
    /// Untracked files colliding with incoming files between `HEAD` and `target_commit`.
    pub colliding_untracked_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_running: Option<EditorProcess>,
    pub blocking_issues: Vec<AppError>,
    pub can_switch: bool,
}

/// Request payload for transactional Zero-Stash Switch Branch ([`switch_branch`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SwitchBranchRequest {
    pub project_id: String,
    pub target_branch: String,
    /// When `true` (default), automatically finalizes the transaction if it reaches
    /// `READY_TO_REVIEW` with zero conflicts. Conflicts always pause for user resolution/rollback.
    #[serde(default = "default_true")]
    pub auto_finalize: bool,
    /// Allows overriding `EngineAdapter::is_editor_running` when explicitly requested.
    #[serde(default)]
    pub allow_while_editor_running: bool,
}

/// Outcome returned by [`switch_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SwitchBranchResult {
    pub project_id: String,
    pub target_branch: String,
    pub resolved_branch: String,
    pub created_tracking_branch: bool,
    pub finalized: bool,
    pub step: TransactionStepResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_result: Option<FinalizedTransaction>,
}

/// Request payload for comparing two branches via `git diff --name-status -z` ([`diff_with_branch`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchDiffRequest {
    pub project_id: String,
    /// Target branch or ref to compare against `base_branch` (or `HEAD`).
    pub target_branch: String,
    /// Optional base branch/ref (defaults to `"HEAD"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// When `true`, compares from `merge-base(base, target)` to `target` (three-dot diff);
    /// when `false` (default), compares `base` directly to `target`.
    #[serde(default)]
    pub three_dot: bool,
}

/// Single changed file entry returned by [`diff_with_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchDiffFileItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: DiffStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
    pub category: ChangeCategory,
    pub is_binary_asset: bool,
}

/// Aggregated diff summary between two branches returned by [`diff_with_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchDiffResponse {
    pub project_id: String,
    pub base_ref: String,
    pub base_oid: String,
    pub target_ref: String,
    pub target_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_base_oid: Option<String>,
    pub three_dot: bool,
    pub ahead_behind: AheadBehind,
    pub files: Vec<BranchDiffFileItem>,
    pub total_count: u32,
}

/// Request payload for retrieving an inline text diff for one file between two branches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchFileDiffRequest {
    pub project_id: String,
    pub target_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub three_dot: bool,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Inline unified text diff preview for a single file between two branches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchFileDiffResponse {
    pub project_id: String,
    pub base_ref: String,
    pub target_ref: String,
    pub path: String,
    pub patch: String,
    pub is_binary: bool,
    pub truncated: bool,
    pub diff_tool: DiffMergeTool,
}

/// Request payload for launching an external or engine-native diff between two branches for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchBranchFileDiffRequest {
    pub project_id: String,
    pub target_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub three_dot: bool,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Warning emitted when a file modified in the branch being integrated has an older commit
/// timestamp than the current branch's latest commit touching that same file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OlderFileWarning {
    pub path: String,
    pub is_binary_asset: bool,
    pub current_commit: String,
    /// ISO 8601 committer timestamp of the latest commit touching `path` on the current branch.
    pub current_committed_at: String,
    pub source_commit: String,
    /// ISO 8601 committer timestamp of the latest commit touching `path` on the incoming branch.
    pub source_committed_at: String,
    /// Positive number of seconds by which the incoming file revision is older than current.
    pub age_delta_secs: u64,
}

/// Request payload for non-mutating Integrate pre-flight inspection ([`preflight_integrate_branch`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegratePreflightRequest {
    pub project_id: String,
    pub source_branch: String,
    #[serde(default = "default_true")]
    pub check_older_files: bool,
}

/// Pre-flight analysis for *Integrate Branch into Current* (older-file warnings, blocking guards).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegratePreflightResult {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    pub source_branch: String,
    pub source_commit: String,
    pub already_merged: bool,
    pub ahead_behind: AheadBehind,
    pub has_local_changes: bool,
    pub older_file_warnings: Vec<OlderFileWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_running: Option<EditorProcess>,
    pub blocking_issues: Vec<AppError>,
    pub can_integrate: bool,
}

/// Request payload for *Integrate Branch into Current* via the Zero-Stash Transaction Engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegrateBranchIntoCurrentRequest {
    pub project_id: String,
    pub source_branch: String,
    /// When `true` (default), detects files whose incoming revision is older than current HEAD.
    #[serde(default = "default_true")]
    pub check_older_files: bool,
    /// When `false` (default), pauses in `READY_TO_REVIEW` so the user can inspect changes and
    /// older-file warnings before clicking **Apply** or **Cancel & Rollback**.
    #[serde(default)]
    pub auto_finalize: bool,
    #[serde(default)]
    pub allow_while_editor_running: bool,
}

/// Outcome returned by [`integrate_branch_into_current`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegrateBranchIntoCurrentResult {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    pub source_branch: String,
    pub source_commit: String,
    pub older_file_warnings: Vec<OlderFileWarning>,
    pub finalized: bool,
    pub step: TransactionStepResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_result: Option<FinalizedTransaction>,
}

/// Request payload for *Integrate Current into Branch* (push current branch to target remote branch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegrateCurrentIntoBranchRequest {
    pub project_id: String,
    /// Target remote branch (e.g. `"main"`, `"develop"`, `"origin/main"`, or `"refs/remotes/origin/main"`).
    pub target_branch: String,
    /// Optional remote name override (defaults to remote prefix in `target_branch` or `"origin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Explicit confirmation guard — MUST be `true` or the push is refused.
    pub confirmed: bool,
}

/// Outcome returned by [`integrate_current_into_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntegrateCurrentIntoBranchResult {
    pub project_id: String,
    pub source_branch: String,
    pub remote: String,
    pub target_branch: String,
    pub up_to_date: bool,
    pub push_result: PushResult,
}

// ---------------------------------------------------------------------------
// 1. Branch Naming Rules & Live Preview (Background Read-Only Lane)
// ---------------------------------------------------------------------------

/// Loads the repository's `branchNaming` rules (`gitquay.json` with `dgs.json` and cached fallback)
/// and resolves the effective `{user}` handle for the Create Branch dialog.
pub async fn get_branch_naming_rules(
    ctx: &WorkflowContext,
) -> Result<BranchNamingRulesResponse, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    ctx.handle
        .run_background(BackgroundOperation::Status, move |_cancel| async move {
            let loaded = load_repo_config(&repo_path, &git_dir)?;
            let preferences = load_repo_state(&git_dir)?.preferences;
            let rules_opt = loaded.config.branch_naming.as_ref();
            let is_configured = is_branch_naming_configured(rules_opt);
            let available_templates = list_available_templates(rules_opt);
            let resolved_user_handle = resolve_user_handle(
                &git,
                &repo_path,
                None,
                preferences.branch_user_handle.as_deref(),
            )
            .await;

            Ok(BranchNamingRulesResponse {
                project_id,
                is_configured,
                config_source: loaded.source,
                rules: loaded.config.branch_naming.unwrap_or_default(),
                resolved_user_handle,
                available_templates,
            })
        })
        .await
}

/// Renders and validates a candidate branch name against the repository's `branchNaming` rules
/// and Git ref format constraints without mutating the repository.
pub async fn preview_branch_name(
    ctx: &WorkflowContext,
    request: &PreviewBranchNameRequest,
) -> Result<BranchNamePreview, AppError> {
    let req = request.clone();
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    ctx.handle
        .run_background(BackgroundOperation::Status, move |_cancel| async move {
            let loaded = load_repo_config(&repo_path, &git_dir)?;
            let preferences = load_repo_state(&git_dir)?.preferences;
            let resolved_user = resolve_user_handle(
                &git,
                &repo_path,
                req.user.as_deref(),
                preferences.branch_user_handle.as_deref(),
            )
            .await;

            let input = BranchNamingInput {
                custom_branch_name: req.custom_branch_name,
                template_key: req.template_key,
                task_type: req.task_type,
                task_key: req.task_key,
                name: req.name,
                user: (!resolved_user.is_empty()).then_some(resolved_user),
                date: req.date,
            };

            let eval = evaluate_branch_name(loaded.config.branch_naming.as_ref(), &input);
            Ok(BranchNamePreview {
                project_id,
                candidate: eval.candidate,
                selected_template_key: eval.selected_template_key,
                selected_template: eval.selected_template,
                used_free_text: eval.used_free_text,
                is_configured: eval.is_configured,
                strict: eval.strict,
                is_valid_git_ref: eval.is_valid_git_ref,
                matches_regex: eval.matches_regex,
                blocked_by_strict_rule: eval.blocked_by_strict_rule,
                can_create: eval.can_create,
                missing_placeholders: eval.missing_placeholders,
                unknown_placeholders: eval.unknown_placeholders,
                validation_hint: eval.validation_hint,
                errors: eval.errors,
                warnings: eval.warnings,
            })
        })
        .await
}

async fn resolve_user_handle(
    git: &GitRunner,
    repo_path: &Path,
    explicit_user: Option<&str>,
    settings_override: Option<&str>,
) -> String {
    if let Some(u) = explicit_user
        .map(sanitize_ref_token)
        .filter(|s| !s.is_empty())
    {
        return u;
    }
    if let Some(u) = settings_override
        .map(sanitize_ref_token)
        .filter(|s| !s.is_empty())
    {
        return u;
    }
    if let Ok(Some(git_name)) = git_config_get_optional(git, repo_path, "user.name").await {
        let sanitized = sanitize_ref_token(&git_name);
        if !sanitized.is_empty() {
            return sanitized;
        }
    }
    if let Ok(Some(git_email)) = git_config_get_optional(git, repo_path, "user.email").await {
        let local_part = git_email
            .split('@')
            .next()
            .map(sanitize_ref_token)
            .unwrap_or_default();
        if !local_part.is_empty() {
            return local_part;
        }
    }
    for var in ["USERNAME", "USER"] {
        if let Ok(val) = std::env::var(var) {
            let sanitized = sanitize_ref_token(&val);
            if !sanitized.is_empty() {
                return sanitized;
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// 2. Branch Tree Listing & Favorites (Background Read-Only Lane + State Lock)
// ---------------------------------------------------------------------------

/// Lists all branches using `git for-each-ref`, categorized into `Favorites` (persisted in
/// `.git/gitquay/state.json`), `Local`, and `Remotes`.
pub async fn list_branch_tree(ctx: &WorkflowContext) -> Result<BranchTreeResponse, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            // Read HEAD cheaply via `git symbolic-ref` + `git rev-parse` without scanning the
            // working tree or ignored directories.
            let current_branch =
                resolve_head_branch_optional(&git, &repo_path, Some(cancel.clone())).await?;
            let head_oid =
                resolve_ref_optional(&git, &repo_path, "HEAD", Some(cancel.clone())).await?;
            let detached = current_branch.is_none() && head_oid.is_some();

            let refs = git
                .for_each_ref(&repo_path, &["refs/heads", "refs/remotes"], Some(cancel.clone()))
                .await?;
            let configured_remotes = list_configured_remotes(&git, &repo_path, Some(cancel)).await?;
            let state = load_repo_state(&git_dir)?;

            let raw_favorite_names: Vec<String> = state
                .favorite_branches
                .iter()
                .map(|raw| raw.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let mut local = Vec::new();
            let mut remotes = Vec::new();
            let mut by_refname: HashMap<String, BranchItem> = HashMap::new();

            for git_ref in refs {
                // Skip symbolic remote HEAD pointers such as `refs/remotes/origin/HEAD`.
                if git_ref.kind == RefKind::RemoteBranch && git_ref.refname.ends_with("/HEAD") {
                    continue;
                }

                let item = build_branch_item(&git_ref, &configured_remotes);
                let Some(item) = item else {
                    continue;
                };

                by_refname.insert(item.refname.clone(), item.clone());
                match item.kind {
                    BranchKind::Local => local.push(item),
                    BranchKind::Remote => remotes.push(item),
                }
            }

            // Resolve favorite entries against exact full ref identities (`refs/heads/...` /
            // `refs/remotes/...`) while preserving lookup for legacy short-name entries.
            let existing_refs: HashSet<String> = by_refname.keys().cloned().collect();
            let mut favorite_refnames: Vec<String> = Vec::new();
            let mut favorite_ref_set: HashSet<String> = HashSet::new();
            for entry in &raw_favorite_names {
                let resolved_ref = resolve_stored_favorite_ref(entry, &existing_refs);
                if let Some(refname) = resolved_ref {
                    if favorite_ref_set.insert(refname.clone()) {
                        favorite_refnames.push(refname);
                    }
                }
            }

            for item in &mut local {
                item.is_favorite = favorite_ref_set.contains(&item.refname);
            }
            for item in &mut remotes {
                item.is_favorite = favorite_ref_set.contains(&item.refname);
            }
            for item in by_refname.values_mut() {
                item.is_favorite = favorite_ref_set.contains(&item.refname);
            }

            local.sort_by(|a, b| a.name.cmp(&b.name));
            remotes.sort_by(|a, b| a.name.cmp(&b.name));

            let mut favorites = Vec::with_capacity(favorite_refnames.len());
            for refname in &favorite_refnames {
                if let Some(item) = by_refname.get(refname) {
                    favorites.push(item.clone());
                }
            }

            Ok(BranchTreeResponse {
                project_id,
                current_branch,
                detached,
                head_oid,
                favorites,
                local,
                remotes,
                favorite_names: raw_favorite_names,
            })
        })
        .await
}

/// Pins, unpins, or toggles a branch in `.git/gitquay/state.json`'s `favoriteBranches` list
/// using canonical full Git ref identities (`refs/heads/...` or `refs/remotes/...`), executing
/// on the Exclusive Mutation Lane so state writes never race with concurrent branch mutations.
pub async fn toggle_favorite_branch(
    ctx: &WorkflowContext,
    request: &ToggleFavoriteBranchRequest,
) -> Result<ToggleFavoriteBranchResult, AppError> {
    let raw_input = validate_favorite_branch_input(&request.branch_name)?;
    let target_state = request.favorite;
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::UpdateFavorites,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir().to_path_buf();
                let git = ctx.handle.git_runner();

                let configured_remotes = list_configured_remotes(git, repo_path, None).await?;
                let all_refs = git
                    .for_each_ref(repo_path, &["refs/heads", "refs/remotes"], None)
                    .await?;
                let existing_refs: HashSet<String> = all_refs
                    .into_iter()
                    .filter(|r| !(r.kind == RefKind::RemoteBranch && r.refname.ends_with("/HEAD")))
                    .map(|r| r.refname)
                    .collect();

                let target_ref = resolve_favorite_target_ref(
                    &raw_input,
                    target_state,
                    &configured_remotes,
                    &existing_refs,
                    &git_dir,
                )?;

                ctx.handle
                    .with_repo_state_lock(|| async move {
                        let mut state = load_repo_state(&git_dir)?;
                        let mut entries: Vec<String> =
                            Vec::with_capacity(state.favorite_branches.len());
                        let mut seen = HashSet::new();
                        for existing in &state.favorite_branches {
                            let trimmed = existing.trim().to_string();
                            if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
                                entries.push(trimmed);
                            }
                        }

                        // Apply the exact same legacy-resolution rule used by `list_branch_tree`
                        // and `delete_local_branch`: an entry matches `target_ref` when it equals
                        // `target_ref` OR resolves to `target_ref` under `existing_refs`.
                        let matches_entry = |entry: &str| -> bool {
                            entry == target_ref
                                || resolve_stored_favorite_ref(entry, &existing_refs).as_deref()
                                    == Some(target_ref.as_str())
                        };

                        let currently_favorite = entries.iter().any(|e| matches_entry(e));
                        let next_favorite = target_state.unwrap_or(!currently_favorite);

                        if next_favorite {
                            if !currently_favorite {
                                entries.push(target_ref.clone());
                            } else {
                                // Upgrade any matching legacy short-name entry in place to its full ref.
                                let mut upgraded = false;
                                let mut deduped = Vec::with_capacity(entries.len());
                                for entry in entries {
                                    if matches_entry(&entry) {
                                        if !upgraded {
                                            deduped.push(target_ref.clone());
                                            upgraded = true;
                                        }
                                    } else {
                                        deduped.push(entry);
                                    }
                                }
                                entries = deduped;
                            }
                        } else if currently_favorite {
                            entries.retain(|e| !matches_entry(e));
                        }

                        state.favorite_branches = entries.clone();
                        save_repo_state(&git_dir, &state)?;

                        Ok(ToggleFavoriteBranchResult {
                            project_id,
                            branch_name: target_ref,
                            is_favorite: next_favorite,
                            favorite_branches: entries,
                        })
                    })
                    .await
            },
        )
        .await
}

fn build_branch_item(
    git_ref: &GitRef,
    configured_remotes: &[String],
) -> Option<BranchItem> {
    match git_ref.kind {
        RefKind::LocalBranch => {
            let name = git_ref
                .refname
                .strip_prefix("refs/heads/")
                .unwrap_or(&git_ref.short_name)
                .to_string();
            let task_key = derive_task_key_from_branch(&name);
            Some(BranchItem {
                branch_name: name.clone(),
                name,
                refname: git_ref.refname.clone(),
                oid: git_ref.oid.clone(),
                kind: BranchKind::Local,
                remote_name: None,
                upstream: git_ref.upstream.clone(),
                is_current: git_ref.is_head,
                is_favorite: false,
                task_key,
            })
        }
        RefKind::RemoteBranch => {
            let stripped = git_ref
                .refname
                .strip_prefix("refs/remotes/")
                .unwrap_or(&git_ref.short_name);
            let (remote_name, branch_name) =
                split_remote_and_branch(stripped, configured_remotes)?;
            let name = stripped.to_string();
            let task_key = derive_task_key_from_branch(&branch_name);
            Some(BranchItem {
                name,
                refname: git_ref.refname.clone(),
                oid: git_ref.oid.clone(),
                kind: BranchKind::Remote,
                remote_name: Some(remote_name),
                branch_name,
                upstream: None,
                is_current: false,
                is_favorite: false,
                task_key,
            })
        }
        RefKind::Other => None,
    }
}

fn resolve_stored_favorite_ref(
    stored: &str,
    existing_refs: &HashSet<String>,
) -> Option<String> {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("refs/heads/") || trimmed.starts_with("refs/remotes/") {
        return existing_refs.contains(trimmed).then(|| trimmed.to_string());
    }
    // Preserve backwards compatibility for legacy short-name entries stored in state.json:
    // local branch takes precedence over remote branch of the same short name.
    let local_ref = format!("refs/heads/{trimmed}");
    if existing_refs.contains(&local_ref) {
        return Some(local_ref);
    }
    let remote_ref = format!("refs/remotes/{trimmed}");
    if existing_refs.contains(&remote_ref) {
        return Some(remote_ref);
    }
    None
}

fn resolve_favorite_target_ref(
    raw_input: &str,
    target_state: Option<bool>,
    configured_remotes: &[String],
    existing_refs: &HashSet<String>,
    git_dir: &Path,
) -> Result<String, AppError> {
    if raw_input.starts_with("refs/heads/") || raw_input.starts_with("refs/remotes/") {
        return Ok(raw_input.to_string());
    }

    let local_ref = format!("refs/heads/{raw_input}");
    let remote_ref = format!("refs/remotes/{raw_input}");
    let local_exists = existing_refs.contains(&local_ref);
    let remote_exists = existing_refs.contains(&remote_ref);

    match (local_exists, remote_exists) {
        (true, false) => Ok(local_ref),
        (false, true) => Ok(remote_ref),
        (true, true) => {
            if target_state == Some(false) {
                if let Ok(state) = load_repo_state(git_dir) {
                    if state
                        .favorite_branches
                        .iter()
                        .any(|b| b.trim() == raw_input)
                    {
                        return Ok(raw_input.to_string());
                    }
                }
            }
            Err(AppError::invalid_input(
                "branch.favorite.ambiguous",
                format!(
                    "Branch name '{raw_input}' matches both local '{local_ref}' and remote '{remote_ref}'. Specify the full ref name."
                ),
            ))
        }
        (false, false) => {
            // Preserve removal of stale/unmatched entries, or infer ref namespace cleanly.
            if let Ok(state) = load_repo_state(git_dir) {
                if state
                    .favorite_branches
                    .iter()
                    .any(|b| b.trim() == raw_input)
                {
                    return Ok(raw_input.to_string());
                }
                if state
                    .favorite_branches
                    .iter()
                    .any(|b| b.trim() == remote_ref)
                {
                    return Ok(remote_ref);
                }
                if state
                    .favorite_branches
                    .iter()
                    .any(|b| b.trim() == local_ref)
                {
                    return Ok(local_ref);
                }
            }
            if configured_remotes
                .iter()
                .any(|r| raw_input.starts_with(&format!("{r}/")))
            {
                Ok(remote_ref)
            } else {
                Ok(local_ref)
            }
        }
    }
}

fn validate_favorite_branch_input(raw: &str) -> Result<String, AppError> {
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err(AppError::invalid_input(
            "branch.favorite.validate",
            "Branch name must not contain NUL bytes or newline characters.",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "branch.favorite.validate",
            "Branch name must not be empty.",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(AppError::invalid_input(
            "branch.favorite.validate",
            format!("Branch name '{trimmed}' must not start with '-'."),
        ));
    }
    Ok(trimmed.to_string())
}

async fn list_configured_remotes(
    git: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let output = git
        .run(
            GitCommand::new("remote")
                .cwd(repo_path)
                .stage("branch.remotes")
                .maybe_cancel_token(cancel),
        )
        .await?;
    let mut remotes: Vec<String> = output
        .stdout_str()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    // Sort longest-first so nested remote names (e.g. `team/origin`) match before `team`.
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    Ok(remotes)
}

fn split_remote_and_branch(
    remote_short_ref: &str,
    configured_remotes: &[String],
) -> Option<(String, String)> {
    for remote in configured_remotes {
        if let Some(rest) = remote_short_ref.strip_prefix(remote) {
            if let Some(branch) = rest.strip_prefix('/') {
                if !branch.is_empty() {
                    return Some((remote.clone(), branch.to_string()));
                }
            }
        }
    }
    let (remote, branch) = remote_short_ref.split_once('/')?;
    if remote.is_empty() || branch.is_empty() {
        return None;
    }
    Some((remote.to_string(), branch.to_string()))
}

// ---------------------------------------------------------------------------
// 3. Create & Push Branch (Exclusive Mutation Lane)
// ---------------------------------------------------------------------------

/// Creates a local branch (validating against `branchNaming` rules and `git check-ref-format`),
/// optionally checks it out, and optionally pushes it to remote with `--set-upstream`.
pub async fn create_branch(
    ctx: &WorkflowContext,
    request: &CreateBranchRequest,
) -> Result<CreateBranchResult, AppError> {
    let req = request.clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    ctx.handle
        .run_mutation(
            MutationOperation::CreateBranch,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                ensure_no_blocking_git_state(git_dir, "branch.create.preflight", "creating a branch")
                    .await?;

                let loaded_cfg = load_repo_config(repo_path, git_dir)?;
                let preferences = load_repo_state(git_dir)?.preferences;
                let resolved_user = resolve_user_handle(
                    git,
                    repo_path,
                    req.user.as_deref(),
                    preferences.branch_user_handle.as_deref(),
                )
                .await;

                let eval = evaluate_branch_name(
                    loaded_cfg.config.branch_naming.as_ref(),
                    &BranchNamingInput {
                        custom_branch_name: req.branch_name.clone(),
                        template_key: req.template_key.clone(),
                        task_type: req.task_type.clone(),
                        task_key: req.task_key.clone(),
                        name: req.name.clone(),
                        user: (!resolved_user.is_empty()).then_some(resolved_user),
                        date: None,
                    },
                );

                if eval.blocked_by_strict_rule {
                    let msg = eval
                        .errors
                        .first()
                        .cloned()
                        .unwrap_or_else(|| {
                            format!(
                                "Branch name '{}' violates repository strict branchNaming rules.",
                                eval.candidate
                            )
                        });
                    return Err(AppError::invalid_input("branch.naming.strict_violation", msg));
                }

                if !eval.can_create {
                    let msg = if eval.errors.is_empty() {
                        format!("Invalid branch name '{}'.", eval.candidate)
                    } else {
                        eval.errors.join(" ")
                    };
                    return Err(AppError::invalid_input("branch.create.validate", msg));
                }

                let branch_name = eval.candidate;
                let warnings = eval.warnings;

                // Defense-in-depth Git ref-format check.
                verify_git_branch_format(git, repo_path, &branch_name, "branch.create.ref_format")
                    .await?;

                // Reject if local branch already exists.
                let full_ref = format!("refs/heads/{branch_name}");
                if resolve_ref_optional(git, repo_path, &full_ref, None)
                    .await?
                    .is_some()
                {
                    return Err(AppError::invalid_input(
                        "branch.create.exists",
                        format!("Local branch '{branch_name}' already exists."),
                    ));
                }

                // Resolve start point (defaults to HEAD) and current HEAD OID.
                let head_oid = resolve_commit_oid(git, repo_path, "HEAD", "branch.create.head", None)
                    .await
                    .map_err(|_| {
                        AppError::invalid_input(
                            "branch.create.unborn_head",
                            "Cannot create a branch in a repository with no commits yet.",
                        )
                    })?;

                let start_oid = match req
                    .start_point
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(sp) => {
                        validate_ref_argument(sp, "branch.create.start_point")?;
                        resolve_branch_or_revision_oid(
                            git,
                            repo_path,
                            sp,
                            "branch.create.start_point",
                            None,
                        )
                        .await?
                    }
                    None => head_oid.clone(),
                };

                // If checking out a different commit than HEAD, enforce editor guard.
                if req.checkout && start_oid != head_oid && !req.allow_while_editor_running {
                    if let Some(editor) = adapter.is_editor_running(&project_ctx).await? {
                        return Err(AppError::editor_running(
                            "branch.create.editor_guard",
                            editor.name,
                            Some(editor.pid),
                        ));
                    }
                }

                // Validate push target remote against configured `git remote` aliases BEFORE
                // creating the local branch so unknown remotes, URLs, or local paths fail cleanly
                // without leaving a stray local branch behind.
                let push_remote = if req.push {
                    let remote = resolve_and_verify_configured_remote(
                        git,
                        repo_path,
                        req.remote.as_deref(),
                        "branch.create.remote",
                    )
                    .await?;
                    Some(remote)
                } else {
                    None
                };

                // Create the branch (`--no-track` avoids accidentally tracking `origin/main` when
                // branching from a remote tracking ref; `--no-overwrite-ignore` guarantees ignored
                // local files are never silently clobbered on checkout).
                if req.checkout {
                    git.run(
                        GitCommand::new("switch")
                            .cwd(repo_path)
                            .args([
                                "--no-overwrite-ignore",
                                "--no-track",
                                "-c",
                                &branch_name,
                                &start_oid,
                            ])
                            .stage("branch.create.switch"),
                    )
                    .await?;
                } else {
                    git.run(
                        GitCommand::new("branch")
                            .cwd(repo_path)
                            .args(["--no-track", "--", &branch_name, &start_oid])
                            .stage("branch.create.branch"),
                    )
                    .await?;
                }

                let mut pushed = false;
                let mut upstream = None;
                let mut push_result = None;

                if let Some(ref remote) = push_remote {
                    let refspec = format!("refs/heads/{branch_name}:refs/heads/{branch_name}");
                    let ssh_public_url = loaded_cfg.config.ssh_public_url.clone();
                    let output = git
                        .run(
                            GitCommand::new("push")
                                .cwd(repo_path)
                                .config("push.followTags", "false")
                                .args([
                                    "--porcelain",
                                    "--progress",
                                    "--no-follow-tags",
                                    "--set-upstream",
                                    remote,
                                    &refspec,
                                ])
                                .stage("branch.create.push")
                                .ssh_public_url(ssh_public_url),
                        )
                        .await
                        .map_err(|mut err| {
                            if err.category == ErrorCategory::GitPushRejected {
                                return AppError::new(
                                    ErrorCategory::GitPushRejected,
                                    "branch.create.push",
                                    "Branch Push Rejected by Remote",
                                    format!(
                                        "Local branch '{branch_name}' was created, but pushing it to '{remote}' was rejected because the remote branch already exists with different commits."
                                    ),
                                    *err.technical,
                                    vec![RecoveryAction::UpdateFromServer],
                                    true,
                                );
                            }
                            if !err.message.contains("was created locally") {
                                err.message.push_str(&format!(
                                    " Local branch '{branch_name}' was created locally."
                                ));
                            }
                            err
                        })?;

                    let parsed = parse_push_porcelain(&output.stdout_str())?;
                    if parsed.has_non_fast_forward_rejection() {
                        let technical = TechnicalDetails::new()
                            .with_exit_code(output.exit_code)
                            .with_stdout(output.stdout_str())
                            .with_stderr(&output.error_stderr)
                            .with_file_path(repo_path.display().to_string());
                        return Err(AppError::new(
                            ErrorCategory::GitPushRejected,
                            "branch.create.push",
                            "Branch Push Rejected by Remote",
                            format!(
                                "Local branch '{branch_name}' was created, but pushing it to '{remote}' was rejected (non-fast-forward)."
                            ),
                            technical,
                            vec![RecoveryAction::UpdateFromServer],
                            true,
                        ));
                    }
                    if parsed.has_rejected() {
                        let technical = TechnicalDetails::new()
                            .with_exit_code(output.exit_code)
                            .with_stdout(output.stdout_str())
                            .with_stderr(&output.error_stderr)
                            .with_file_path(repo_path.display().to_string());
                        return Err(AppError::new(
                            ErrorCategory::GitCommandFailed,
                            "branch.create.push",
                            "Branch Push Rejected",
                            format!(
                                "Local branch '{branch_name}' was created, but remote '{remote}' rejected the push."
                            ),
                            technical,
                            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                            true,
                        ));
                    }

                    pushed = true;
                    upstream = Some(format!("{remote}/{branch_name}"));
                    push_result = Some(parsed);
                }

                Ok(CreateBranchResult {
                    project_id: ctx.handle.project_id().to_string(),
                    branch_name,
                    oid: start_oid,
                    checked_out: req.checkout,
                    pushed,
                    remote: push_remote,
                    upstream,
                    push_result,
                    warnings,
                })
            },
        )
        .await
}

// ---------------------------------------------------------------------------
// 4. Delete Local Branch (Exclusive Mutation Lane)
// ---------------------------------------------------------------------------

/// Deletes a local branch (`-d` safe or `-D` force), strictly guarding against deleting the
/// currently checked-out branch and returning structured [`AppError`] diagnostics on unmerged refs.
pub async fn delete_local_branch(
    ctx: &WorkflowContext,
    request: &DeleteLocalBranchRequest,
) -> Result<DeleteLocalBranchResult, AppError> {
    let raw_name = request.branch_name.trim().to_string();
    if raw_name.starts_with("refs/remotes/") {
        return Err(AppError::invalid_input(
            "branch.delete.remote_not_allowed",
            format!("'{raw_name}' is a remote tracking ref. Only local branches can be deleted here."),
        ));
    }
    let branch_name = raw_name
        .strip_prefix("refs/heads/")
        .unwrap_or(&raw_name)
        .to_string();
    validate_git_branch_name(&branch_name)
        .map_err(|msg| AppError::invalid_input("branch.delete.validate", msg))?;

    let force = request.force;

    ctx.handle
        .run_mutation(
            MutationOperation::DeleteBranch,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                ensure_no_blocking_git_state(git_dir, "branch.delete.preflight", "deleting a branch")
                    .await?;

                let status = git.status(repo_path, None).await?;
                if !status.branch.detached && status.branch.head.as_deref() == Some(&branch_name) {
                    return Err(AppError::invalid_input(
                        "branch.delete.current_branch",
                        format!(
                            "Cannot delete the currently checked-out branch '{branch_name}'. Switch to another branch first."
                        ),
                    ));
                }

                let full_ref = format!("refs/heads/{branch_name}");
                let Some(deleted_oid) =
                    resolve_ref_optional(git, repo_path, &full_ref, None).await?
                else {
                    return Err(AppError::invalid_input(
                        "branch.delete.not_found",
                        format!("Local branch '{branch_name}' does not exist."),
                    ));
                };

                let flag = if force { "-D" } else { "-d" };
                git.run(
                    GitCommand::new("branch")
                        .cwd(repo_path)
                        .args([flag, "--", &branch_name])
                        .stage("branch.delete"),
                )
                .await
                .map_err(|err| {
                    let stderr_lower = err
                        .technical
                        .stderr_tail
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !force && stderr_lower.contains("not fully merged") {
                        return AppError::new(
                            ErrorCategory::InvalidInput,
                            "branch.delete.unmerged",
                            "Branch Has Unmerged Commits",
                            format!(
                                "Local branch '{branch_name}' contains commits that are not fully merged. Merge it first or delete with force enabled."
                            ),
                            *err.technical,
                            Vec::new(),
                            true,
                        );
                    }
                    err
                })?;

                // Best-effort cleanup of stale favorite entries that resolved to the deleted
                // local branch (matching `list_branch_tree`'s exact resolution rule: removes both
                // `refs/heads/<name>` AND any legacy short-name `<name>` that previously resolved
                // to `refs/heads/<name>`, while never touching explicit `refs/remotes/<name>`).
                let git_dir_owned = git_dir.to_path_buf();
                let deleted_local_ref = format!("refs/heads/{branch_name}");
                let mut pre_delete_refs = HashSet::new();
                pre_delete_refs.insert(deleted_local_ref.clone());
                let _ = ctx
                    .handle
                    .with_repo_state_lock(|| async move {
                        if let Ok(mut state) = load_repo_state(&git_dir_owned) {
                            let before = state.favorite_branches.len();
                            state.favorite_branches.retain(|b| {
                                let trimmed = b.trim();
                                trimmed != deleted_local_ref
                                    && resolve_stored_favorite_ref(trimmed, &pre_delete_refs)
                                        .as_deref()
                                        != Some(deleted_local_ref.as_str())
                            });
                            if state.favorite_branches.len() != before {
                                let _ = save_repo_state(&git_dir_owned, &state);
                            }
                        }
                        Ok(())
                    })
                    .await;

                Ok(DeleteLocalBranchResult {
                    project_id: ctx.handle.project_id().to_string(),
                    branch_name,
                    deleted_oid,
                    forced: force,
                })
            },
        )
        .await
}

// ---------------------------------------------------------------------------
// 5. Switch Branch: Pre-flight & Zero-Stash Transaction Engine
// ---------------------------------------------------------------------------

struct ResolvedSwitchTarget {
    resolved_local_branch: String,
    target_ref: String,
    target_commit: String,
    create_tracking_from_remote: Option<String>,
}

/// Inspects pre-flight preconditions and potential local-change conflicts before switching branches,
/// without mutating the repository (Background Read-Only Lane).
pub async fn preflight_switch_branch(
    ctx: &WorkflowContext,
    request: &SwitchBranchPreflightRequest,
) -> Result<SwitchBranchPreflightResult, AppError> {
    let target_branch = request.target_branch.trim().to_string();
    validate_ref_argument(&target_branch, "branch.switch.preflight.validate")?;

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            // Use the transaction engine's `--ignored=matching` status query (with
            // `GIT_OPTIONAL_LOCKS=0`) so pre-flight detects colliding ignored files &
            // ignored directories identically to `tx::snapshot`.
            let status =
                read_status_with_ignored(&git, &repo_path, None, Some(cancel.clone())).await?;
            let resolved = resolve_switch_target(
                &git,
                &repo_path,
                &target_branch,
                "branch.switch.preflight",
                Some(cancel.clone()),
            )
            .await?;

            let already_on_target = !status.branch.detached
                && status.branch.head.as_deref() == Some(resolved.resolved_local_branch.as_str())
                && resolved.create_tracking_from_remote.is_none();

            let (blocking_issues, editor_running) =
                collect_preflight_blocking_issues(&adapter, &project_ctx, &git_dir).await?;

            let head_oid = status.branch.oid.as_deref();
            let (has_local_changes, potentially_conflicting_paths, colliding_untracked_paths) =
                if let Some(head) = head_oid {
                    analyze_switch_local_conflicts(
                        &git,
                        &repo_path,
                        &status,
                        head,
                        &resolved.target_commit,
                        Some(cancel),
                    )
                    .await?
                } else {
                    (!status.entries.is_empty(), Vec::new(), Vec::new())
                };

            let can_switch = blocking_issues.is_empty() && !already_on_target;

            Ok(SwitchBranchPreflightResult {
                project_id,
                current_branch: status.branch.head,
                target_branch,
                resolved_local_branch: resolved.resolved_local_branch,
                will_create_tracking_branch: resolved.create_tracking_from_remote.is_some(),
                target_commit: resolved.target_commit,
                already_on_target,
                has_local_changes,
                potentially_conflicting_paths,
                colliding_untracked_paths,
                editor_running,
                blocking_issues,
                can_switch,
            })
        })
        .await
}

/// Switches to `request.target_branch` (local or remote tracking branch) using the
/// **Zero-Stash Transaction Engine** (`TransactionOperation::SwitchBranch`) on the
/// Exclusive Mutation Lane — NEVER using `git stash`.
pub async fn switch_branch(
    ctx: &WorkflowContext,
    request: &SwitchBranchRequest,
) -> Result<SwitchBranchResult, AppError> {
    let target_branch = request.target_branch.trim().to_string();
    validate_ref_argument(&target_branch, "branch.switch.validate")?;

    let auto_finalize = request.auto_finalize;
    let allow_while_editor_running = request.allow_while_editor_running;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_mutation(
            MutationOperation::SwitchBranch,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();

                let status = git.status(repo_path, None).await?;
                let resolved = resolve_switch_target(
                    git,
                    repo_path,
                    &target_branch,
                    "branch.switch",
                    None,
                )
                .await?;

                if !status.branch.detached
                    && status.branch.head.as_deref() == Some(resolved.resolved_local_branch.as_str())
                    && resolved.create_tracking_from_remote.is_none()
                {
                    return Err(AppError::invalid_input(
                        "branch.switch.already_current",
                        format!(
                            "Already on branch '{}'.",
                            resolved.resolved_local_branch
                        ),
                    ));
                }

                let editor_guard = (!allow_while_editor_running)
                    .then(|| AdapterEditorGuard::new(Arc::clone(&adapter), project_ctx.clone()));

                let created_tracking_branch = resolved.create_tracking_from_remote.is_some();
                let snapshot_req = SnapshotRequest {
                    operation: TransactionOperation::SwitchBranch,
                    target_ref: resolved.target_ref.clone(),
                    target_commit: resolved.target_commit.clone(),
                };
                let preflight_opts = PreflightOptions {
                    editor_guard: editor_guard.as_ref().map(|g| g as &dyn EditorGuard),
                    cancel: None,
                };

                // When targeting a remote-only branch, pass `create_tracking_from_remote` into
                // the transaction engine so creating the local branch + upstream config happens
                // atomically inside the transaction and is removed on cancel or crash recovery.
                let step = execute_transaction_with_tracking(
                    git,
                    repo_path,
                    &snapshot_req,
                    resolved.create_tracking_from_remote.as_deref(),
                    preflight_opts,
                )
                .await?;

                let (finalized, finalized_result) = if auto_finalize
                    && step.journal.state == TransactionState::ReadyToReview
                    && step.conflicts.is_empty()
                {
                    let hook = AdapterAfterUpdateHook::new(Arc::clone(&adapter), project_ctx.clone());
                    let fin = finalize_transaction(
                        git,
                        repo_path,
                        &step.journal.id,
                        Some(&hook),
                        None,
                    )
                    .await?;
                    (true, Some(fin))
                } else {
                    (false, None)
                };

                Ok(SwitchBranchResult {
                    project_id: ctx.handle.project_id().to_string(),
                    target_branch,
                    resolved_branch: resolved.resolved_local_branch,
                    created_tracking_branch,
                    finalized,
                    step,
                    finalized_result,
                })
            },
        )
        .await
}

async fn resolve_switch_target(
    git: &GitRunner,
    repo_path: &Path,
    raw_target: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<ResolvedSwitchTarget, AppError> {
    // 1. Explicit `refs/heads/<name>`
    if let Some(local_name) = raw_target.strip_prefix("refs/heads/") {
        validate_git_branch_name(local_name)
            .map_err(|msg| AppError::invalid_input(stage, msg))?;
        let full_ref = format!("refs/heads/{local_name}");
        let oid = resolve_ref_optional(git, repo_path, &full_ref, cancel)
            .await?
            .ok_or_else(|| {
                AppError::invalid_input(
                    format!("{stage}.not_found"),
                    format!("Local branch '{local_name}' does not exist."),
                )
            })?;
        return Ok(ResolvedSwitchTarget {
            resolved_local_branch: local_name.to_string(),
            target_ref: full_ref,
            target_commit: oid,
            create_tracking_from_remote: None,
        });
    }

    // 2. Direct local branch `<name>`
    if !raw_target.starts_with("refs/remotes/") {
        let local_ref = format!("refs/heads/{raw_target}");
        if let Some(oid) = resolve_ref_optional(git, repo_path, &local_ref, cancel.clone()).await? {
            return Ok(ResolvedSwitchTarget {
                resolved_local_branch: raw_target.to_string(),
                target_ref: local_ref,
                target_commit: oid,
                create_tracking_from_remote: None,
            });
        }
    }

    // 3. Remote tracking branch (`refs/remotes/<remote>/<branch>` or `<remote>/<branch>`)
    let remote_full_ref = if raw_target.starts_with("refs/remotes/") {
        raw_target.to_string()
    } else {
        format!("refs/remotes/{raw_target}")
    };

    if let Some(remote_oid) =
        resolve_ref_optional(git, repo_path, &remote_full_ref, cancel.clone()).await?
    {
        let stripped = remote_full_ref
            .strip_prefix("refs/remotes/")
            .unwrap_or(raw_target);
        let configured_remotes = list_configured_remotes(git, repo_path, cancel.clone()).await?;
        let (_remote_name, local_branch_name) =
            split_remote_and_branch(stripped, &configured_remotes).ok_or_else(|| {
                AppError::invalid_input(
                    format!("{stage}.invalid_remote_ref"),
                    format!("Could not determine local branch name for remote ref '{raw_target}'."),
                )
            })?;

        validate_git_branch_name(&local_branch_name)
            .map_err(|msg| AppError::invalid_input(stage, msg))?;

        let local_ref = format!("refs/heads/{local_branch_name}");
        if let Some(existing_local_oid) =
            resolve_ref_optional(git, repo_path, &local_ref, cancel).await?
        {
            if existing_local_oid == remote_oid {
                return Ok(ResolvedSwitchTarget {
                    resolved_local_branch: local_branch_name,
                    target_ref: local_ref,
                    target_commit: existing_local_oid,
                    create_tracking_from_remote: None,
                });
            }
            return Err(AppError::invalid_input(
                format!("{stage}.local_exists_diverged"),
                format!(
                    "Local branch '{local_branch_name}' already exists at a different commit than '{raw_target}'. Switch to '{local_branch_name}' directly and update it from server instead."
                ),
            ));
        }

        return Ok(ResolvedSwitchTarget {
            resolved_local_branch: local_branch_name,
            target_ref: local_ref,
            target_commit: remote_oid,
            create_tracking_from_remote: Some(remote_full_ref),
        });
    }

    Err(AppError::invalid_input(
        format!("{stage}.not_found"),
        format!("Branch '{raw_target}' was not found among local or remote branches."),
    ))
}

async fn analyze_switch_local_conflicts(
    git: &GitRunner,
    repo_path: &Path,
    status: &crate::git::GitStatus,
    head_oid: &str,
    target_commit: &str,
    cancel: Option<CancellationToken>,
) -> Result<(bool, Vec<String>, Vec<String>), AppError> {
    let mut dirty_tracked = HashSet::new();
    let mut has_tracked_dirty = false;

    for entry in &status.entries {
        match entry.kind {
            StatusKind::Ordinary | StatusKind::RenamedOrCopied | StatusKind::Unmerged => {
                has_tracked_dirty = true;
                dirty_tracked.insert(entry.path.clone());
                if let Some(ref orig) = entry.orig_path {
                    dirty_tracked.insert(orig.clone());
                }
            }
            StatusKind::Untracked | StatusKind::Ignored => {}
        }
    }

    let incoming_diff = git
        .diff_name_status(repo_path, head_oid, target_commit, cancel.clone())
        .await?;

    // Reuse the Zero-Stash Transaction Engine's exact untracked + ignored collision detector
    // (including ignored directories and HEAD-tracked paths).
    let colliding_untracked = detect_colliding_untracked_and_ignored(
        git,
        repo_path,
        status,
        head_oid,
        &incoming_diff,
        None,
        cancel,
    )
    .await?;

    let mut potentially_conflicting = Vec::new();
    let mut seen = HashSet::new();
    for entry in &incoming_diff {
        if dirty_tracked.contains(&entry.path) && seen.insert(entry.path.clone()) {
            potentially_conflicting.push(entry.path.clone());
        }
        if let Some(ref old) = entry.old_path {
            if dirty_tracked.contains(old) && seen.insert(old.clone()) {
                potentially_conflicting.push(old.clone());
            }
        }
    }
    potentially_conflicting.sort();

    let has_local_changes = has_tracked_dirty || !colliding_untracked.is_empty();
    Ok((has_local_changes, potentially_conflicting, colliding_untracked))
}

// ---------------------------------------------------------------------------
// 6. Diff with Branch (Background Read-Only Lane)
// ---------------------------------------------------------------------------

/// Computes the file-level diff between `base_branch` (default `HEAD`) and `target_branch`
/// using `git diff --name-status -z`, along with ahead/behind counts.
pub async fn diff_with_branch(
    ctx: &WorkflowContext,
    request: &BranchDiffRequest,
) -> Result<BranchDiffResponse, AppError> {
    let target_ref = request.target_branch.trim().to_string();
    validate_ref_argument(&target_ref, "branch.diff.target")?;

    let base_ref = request
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();
    validate_ref_argument(&base_ref, "branch.diff.base")?;

    let three_dot = request.three_dot;
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let base_oid = resolve_branch_or_revision_oid(
                &git,
                &repo_path,
                &base_ref,
                "branch.diff.base",
                Some(cancel.clone()),
            )
            .await?;
            let (_, target_oid) = resolve_branch_selection(
                &git,
                &repo_path,
                &target_ref,
                "branch.diff.target",
                Some(cancel.clone()),
            )
            .await?;

            let merge_base_oid =
                resolve_merge_base(&git, &repo_path, &base_oid, &target_oid, Some(cancel.clone()))
                    .await?;

            let left_oid = if three_dot {
                merge_base_oid.as_deref().ok_or_else(|| {
                    AppError::invalid_input(
                        "branch.diff.no_merge_base",
                        format!(
                            "Branches '{base_ref}' and '{target_ref}' do not share a common ancestor for three-dot diff."
                        ),
                    )
                })?
            } else {
                base_oid.as_str()
            };

            let ahead_behind = git
                .ahead_behind(&repo_path, &base_oid, &target_oid, Some(cancel.clone()))
                .await?;
            let diff_entries = git
                .diff_name_status(&repo_path, left_oid, &target_oid, Some(cancel))
                .await?;

            let files: Vec<BranchDiffFileItem> = diff_entries
                .into_iter()
                .map(|entry| {
                    let category = categorize_change_path(&entry.path, false);
                    let is_binary_asset = is_unreal_binary_asset(Path::new(&entry.path));
                    BranchDiffFileItem {
                        path: entry.path,
                        old_path: entry.old_path,
                        status: entry.status,
                        score: entry.score,
                        category,
                        is_binary_asset,
                    }
                })
                .collect();

            let total_count = u32::try_from(files.len()).unwrap_or(u32::MAX);

            Ok(BranchDiffResponse {
                project_id,
                base_ref,
                base_oid,
                target_ref,
                target_oid,
                merge_base_oid,
                three_dot,
                ahead_behind,
                files,
                total_count,
            })
        })
        .await
}

/// Retrieves an inline unified text diff preview for a single file between `base_branch`
/// (default `HEAD`) and `target_branch`, along with adapter-resolved [`DiffMergeTool`] metadata.
pub async fn get_branch_file_diff(
    ctx: &WorkflowContext,
    request: &BranchFileDiffRequest,
) -> Result<BranchFileDiffResponse, AppError> {
    let target_ref = request.target_branch.trim().to_string();
    validate_ref_argument(&target_ref, "branch.diff.file.target")?;

    let base_ref = request
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();
    validate_ref_argument(&base_ref, "branch.diff.file.base")?;

    let norm_path = validate_repo_relative_path(&request.path, "branch.diff.file.path")?;
    let norm_old_path = match request.old_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(validate_repo_relative_path(raw, "branch.diff.file.old_path")?)
        }
        _ => None,
    };

    let three_dot = request.three_dot;
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));

            let base_oid = resolve_branch_or_revision_oid(
                &git,
                &repo_path,
                &base_ref,
                "branch.diff.file.base",
                Some(cancel.clone()),
            )
            .await?;
            let (_, target_oid) = resolve_branch_selection(
                &git,
                &repo_path,
                &target_ref,
                "branch.diff.file.target",
                Some(cancel.clone()),
            )
            .await?;

            let left_oid = if three_dot {
                resolve_merge_base(&git, &repo_path, &base_oid, &target_oid, Some(cancel.clone()))
                    .await?
                    .ok_or_else(|| {
                        AppError::invalid_input(
                            "branch.diff.no_merge_base",
                            format!(
                                "Branches '{base_ref}' and '{target_ref}' do not share a common ancestor for three-dot diff."
                            ),
                        )
                    })?
            } else {
                base_oid
            };

            if diff_tool.kind == DiffMergeToolKind::UnrealAsset {
                return Ok(BranchFileDiffResponse {
                    project_id,
                    base_ref,
                    target_ref,
                    path: norm_path,
                    patch: String::new(),
                    is_binary: true,
                    truncated: false,
                    diff_tool,
                });
            }

            let mut cmd = GitCommand::new("diff")
                .cwd(&repo_path)
                .literal_pathspecs()
                .args(["--no-ext-diff", "--no-textconv", "-U3", &left_oid, &target_oid, "--", &norm_path])
                .stage("branch.diff.file")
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

            Ok(BranchFileDiffResponse {
                project_id,
                base_ref,
                target_ref,
                path: norm_path,
                patch,
                is_binary,
                truncated,
                diff_tool,
            })
        })
        .await
}

/// Launches an external or engine-native diff tool comparing a single file across two branches.
pub async fn launch_branch_file_diff(
    ctx: &WorkflowContext,
    request: &LaunchBranchFileDiffRequest,
) -> Result<LaunchFileDiffResult, AppError> {
    let target_ref = request.target_branch.trim().to_string();
    validate_ref_argument(&target_ref, "branch.diff.launch.target")?;

    let base_ref = request
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();
    validate_ref_argument(&base_ref, "branch.diff.launch.base")?;

    let norm_path = validate_repo_relative_path(&request.path, "branch.diff.launch.path")?;
    let left_lookup_path = match request.old_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            validate_repo_relative_path(raw, "branch.diff.launch.old_path")?
        }
        _ => norm_path.clone(),
    };

    let three_dot = request.three_dot;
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
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));

            let base_oid = resolve_branch_or_revision_oid(
                &git,
                &repo_path,
                &base_ref,
                "branch.diff.launch.base",
                Some(cancel.clone()),
            )
            .await?;
            let (_, target_oid) = resolve_branch_selection(
                &git,
                &repo_path,
                &target_ref,
                "branch.diff.launch.target",
                Some(cancel.clone()),
            )
            .await?;

            let left_oid = if three_dot {
                resolve_merge_base(&git, &repo_path, &base_oid, &target_oid, Some(cancel.clone()))
                    .await?
                    .ok_or_else(|| {
                        AppError::invalid_input(
                            "branch.diff.no_merge_base",
                            format!(
                                "Branches '{base_ref}' and '{target_ref}' do not share a common ancestor for three-dot diff."
                            ),
                        )
                    })?
            } else {
                base_oid
            };

            let left_bytes = materialize_rev_blob(
                &git,
                &repo_path,
                &left_oid,
                &left_lookup_path,
                Some(cancel.clone()),
            )
            .await?;
            let right_bytes =
                materialize_rev_blob(&git, &repo_path, &target_oid, &norm_path, Some(cancel))
                    .await?;

            if left_bytes.is_none() && right_bytes.is_none() {
                return Err(AppError::invalid_input(
                    "branch.diff.launch.missing",
                    format!(
                        "File '{norm_path}' does not exist in either '{base_ref}' or '{target_ref}'."
                    ),
                ));
            }

            prune_stale_diff_temps(&git_dir);

            match diff_tool.kind {
                DiffMergeToolKind::UnrealAsset => {
                    let Some(old_bytes) = left_bytes else {
                        return Err(AppError::invalid_input(
                            "branch.diff.launch.unreal_no_base",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because it does not exist in '{base_ref}'."
                            ),
                        ));
                    };
                    let Some(new_bytes) = right_bytes else {
                        return Err(AppError::invalid_input(
                            "branch.diff.launch.unreal_no_target",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because it does not exist in '{target_ref}'."
                            ),
                        ));
                    };
                    if is_git_lfs_pointer(&old_bytes) || is_git_lfs_pointer(&new_bytes) {
                        return Err(AppError::new(
                            ErrorCategory::Platform,
                            "branch.diff.launch.lfs_unavailable",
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

                    let old_file = write_diff_temp_file(&git_dir, &norm_path, "BASE", &old_bytes)?;
                    let new_file =
                        write_diff_temp_file(&git_dir, &norm_path, "TARGET", &new_bytes)?;

                    if let Some(unreal) = adapter_registry.unreal_adapter() {
                        if unreal.plugin_connection_status(&project_ctx).connected {
                            let params = DiffAssetsParams {
                                old_file_path: old_file.display().to_string(),
                                new_file_path: new_file.display().to_string(),
                                package_path: derive_ue_package_path(&norm_path),
                                old_revision: Some(base_ref.clone()),
                                new_revision: Some(target_ref.clone()),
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
                                    "branch.diff.launch.unreal_plugin",
                                    res.error.unwrap_or_else(|| {
                                        format!(
                                            "Connected Unreal Editor declined to open branch diff for '{norm_path}'."
                                        )
                                    }),
                                ));
                            }
                        }
                    }

                    let editor_exe = diff_tool.editor_exe.as_deref().ok_or_else(|| {
                        AppError::new(
                            ErrorCategory::Platform,
                            "branch.diff.launch.unreal_engine",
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
                            "branch.diff.launch.unreal_uproject",
                            "No .uproject file was resolved for this Unreal project.",
                        )
                    })?;

                    let proxy_exe = match merge_proxy_override {
                        Some(p) => p,
                        None => std::env::current_exe().map_err(|err| {
                            AppError::platform(
                                "branch.diff.launch.merge_proxy",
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
                        new_file.as_os_str().to_os_string(),
                    ];
                    let env = adapter.script_env(&project_ctx);
                    let pid =
                        shell_launcher.launch_detached(&proxy_exe, &args, Some(&repo_path), &env)?;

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
                            "branch.diff.launch.no_tool",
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
                        "BASE",
                        left_bytes.as_deref().unwrap_or(&[]),
                    )?;
                    let new_file = write_diff_temp_file(
                        &git_dir,
                        &norm_path,
                        "TARGET",
                        right_bytes.as_deref().unwrap_or(&[]),
                    )?;

                    let (program, args) = build_external_diff_invocation(
                        diff_cmd,
                        &old_file,
                        &new_file,
                        "branch.diff.launch.external",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RevFilterAttribute {
    /// `<rev>` explicitly sets `filter=lfs` for this path.
    Lfs,
    /// `<rev>` explicitly has no filter (`unspecified` or `unset`).
    None,
    /// `<rev>` uses a non-LFS custom filter.
    Other,
    /// Could not resolve per-revision attributes (e.g., Git < 2.40 without `check-attr --source`).
    Unknown,
}

async fn check_rev_filter_attribute(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    norm_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<RevFilterAttribute, AppError> {
    let source_arg = format!("--source={rev}");
    match git
        .run(
            GitCommand::new("check-attr")
                .cwd(repo_path)
                .literal_pathspecs()
                .args([&source_arg, "-z", "filter", "--", norm_path])
                .stage("branch.diff.check_attr")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            // `check-attr -z` outputs `<path>\0<attr>\0<value>\0`.
            let tokens: Vec<&[u8]> = out.stdout.split(|&b| b == 0).collect();
            if tokens.len() >= 3 {
                let value = String::from_utf8_lossy(tokens[2]);
                if value.eq_ignore_ascii_case("lfs") {
                    return Ok(RevFilterAttribute::Lfs);
                }
                if value.eq_ignore_ascii_case("unspecified") || value.eq_ignore_ascii_case("unset")
                {
                    return Ok(RevFilterAttribute::None);
                }
                return Ok(RevFilterAttribute::Other);
            }
            Ok(RevFilterAttribute::Unknown)
        }
        Err(err) if err.category == ErrorCategory::Cancelled => Err(err),
        Err(_) => Ok(RevFilterAttribute::Unknown),
    }
}

async fn smudge_lfs_pointer_bytes(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    norm_path: &str,
    pointer_bytes: Vec<u8>,
    cancel: Option<CancellationToken>,
) -> Result<Vec<u8>, AppError> {
    let output = git
        .run(
            GitCommand::new("lfs")
                .cwd(repo_path)
                .args(["smudge", norm_path])
                .stdin_bytes(pointer_bytes)
                .stage("branch.diff.lfs_smudge")
                .maybe_cancel_token(cancel),
        )
        .await
        .map_err(|err| {
            if err.category == ErrorCategory::Cancelled {
                return err;
            }
            AppError::new(
                ErrorCategory::Platform,
                "branch.diff.lfs_smudge",
                "Git LFS Asset Content Unavailable",
                format!(
                    "Could not smudge Git LFS object for '{norm_path}' at revision '{rev}'. Ensure Git LFS is installed and the LFS object is available locally."
                ),
                (*err.technical).with_file_path(norm_path),
                vec![
                    RecoveryAction::Retry,
                    RecoveryAction::OpenSettings {
                        section: Some("git".to_string()),
                    },
                    RecoveryAction::CopyDiagnosticBundle,
                ],
                true,
            )
        })?;
    Ok(output.stdout)
}

pub(crate) async fn materialize_rev_blob(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    norm_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<Vec<u8>>, AppError> {
    let spec = format!("{rev}:{norm_path}");
    match git
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["-e", &spec])
                .stage("branch.diff.check_blob")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
    {
        Ok(_) => {}
        Err(err) if err.category == ErrorCategory::GitCommandFailed => return Ok(None),
        Err(err) => return Err(err),
    }

    // Resolve `.gitattributes` against the reviewed revision `<rev>` rather than the currently
    // checked-out working tree:
    // - When `<rev>` marks `norm_path` with `filter=lfs`, read the raw blob and explicitly smudge
    //   Git LFS pointers via `git lfs smudge` so cross-branch LFS review succeeds even when the
    //   checked-out branch has no LFS attributes.
    // - For non-LFS paths (`RevFilterAttribute::None`) or non-pointer blobs, ALWAYS run
    //   `git cat-file --filters` (with `GIT_ATTR_SOURCE=<rev>` and per-invocation LFS smudge
    //   bypass) so Git checkout conversions (`working-tree-encoding`, `eol`, `ident`) are preserved!
    let attr = check_rev_filter_attribute(git, repo_path, rev, norm_path, cancel.clone()).await?;
    if attr == RevFilterAttribute::Lfs {
        let raw = git
            .run(
                GitCommand::new("cat-file")
                    .cwd(repo_path)
                    .args(["blob", &spec])
                    .stage("branch.diff.read_blob")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?
            .stdout;
        if is_git_lfs_pointer(&raw) {
            let smudged =
                smudge_lfs_pointer_bytes(git, repo_path, rev, norm_path, raw, cancel).await?;
            return Ok(Some(smudged));
        }
    }

    let mut filter_cmd = GitCommand::new("cat-file")
        .cwd(repo_path)
        .env("GIT_ATTR_SOURCE", rev)
        .args(["--filters", &spec])
        .stage("branch.diff.materialize_blob")
        .maybe_cancel_token(cancel.clone());

    if attr == RevFilterAttribute::None {
        // Disable ONLY the LFS smudge filter on non-LFS revisions so working-tree LFS attributes
        // (on older Git without `GIT_ATTR_SOURCE`) cannot interfere, while preserving every other
        // checkout conversion (`working-tree-encoding`, `eol`, `ident`).
        filter_cmd = filter_cmd
            .config("filter.lfs.smudge", "cat")
            .config("filter.lfs.process", "");
    }

    let output = git.run(filter_cmd).await.map_err(|err| {
        if err.category == ErrorCategory::Cancelled {
            return err;
        }
        AppError::new(
            err.category,
            "branch.diff.materialize_blob",
            "Failed to Materialize File Revision",
            format!(
                "Could not materialize revision '{rev}' of '{norm_path}' through Git filters."
            ),
            (*err.technical).with_file_path(norm_path),
            vec![
                RecoveryAction::Retry,
                RecoveryAction::OpenSettings {
                    section: Some("git".to_string()),
                },
                RecoveryAction::CopyDiagnosticBundle,
            ],
            true,
        )
    })?;

    if attr == RevFilterAttribute::Unknown && is_git_lfs_pointer(&output.stdout) {
        let smudged =
            smudge_lfs_pointer_bytes(git, repo_path, rev, norm_path, output.stdout, cancel).await?;
        return Ok(Some(smudged));
    }

    Ok(Some(output.stdout))
}

// ---------------------------------------------------------------------------
// 7. Integrate: Branch into Current (Zero-Stash TX) & Current into Branch (Push)
// ---------------------------------------------------------------------------

/// Runs non-mutating pre-flight analysis for *Integrate Branch into Current*, including
/// optional "older file" warning detection (Background Read-Only Lane).
pub async fn preflight_integrate_branch(
    ctx: &WorkflowContext,
    request: &IntegratePreflightRequest,
) -> Result<IntegratePreflightResult, AppError> {
    let source_branch = request.source_branch.trim().to_string();
    validate_ref_argument(&source_branch, "branch.integrate.preflight.validate")?;

    let check_older_files = request.check_older_files;
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            // Use the transaction engine's `--ignored=matching` status query (with
            // `GIT_OPTIONAL_LOCKS=0`) so pre-flight detects colliding ignored files &
            // ignored directories identically to `tx::snapshot`.
            let status =
                read_status_with_ignored(&git, &repo_path, None, Some(cancel.clone())).await?;
            let head_oid = status.branch.oid.clone().ok_or_else(|| {
                AppError::invalid_input(
                    "branch.integrate.unborn_head",
                    "Cannot integrate into a branch that has no commits yet.",
                )
            })?;

            let (resolved_source_ref, source_commit) = resolve_branch_selection(
                &git,
                &repo_path,
                &source_branch,
                "branch.integrate.preflight.source",
                Some(cancel.clone()),
            )
            .await?;

            let (mut blocking_issues, editor_running) =
                collect_preflight_blocking_issues(&adapter, &project_ctx, &git_dir).await?;

            if is_same_branch(status.branch.head.as_deref(), &resolved_source_ref) {
                blocking_issues.push(AppError::invalid_input(
                    "branch.integrate.same_branch",
                    format!("Cannot integrate branch '{source_branch}' into itself."),
                ));
            }

            let ahead_behind = git
                .ahead_behind(&repo_path, &head_oid, &source_commit, Some(cancel.clone()))
                .await?;
            let already_merged = ahead_behind.behind == 0;

            let older_file_warnings = if check_older_files && !already_merged {
                detect_older_file_warnings(
                    &git,
                    &repo_path,
                    &head_oid,
                    &source_commit,
                    Some(cancel),
                )
                .await?
            } else {
                Vec::new()
            };

            let has_local_changes = status
                .entries
                .iter()
                .any(|e| e.kind != StatusKind::Ignored);
            let can_integrate = blocking_issues.is_empty() && !already_merged;

            Ok(IntegratePreflightResult {
                project_id,
                current_branch: status.branch.head,
                source_branch,
                source_commit,
                already_merged,
                ahead_behind,
                has_local_changes,
                older_file_warnings,
                editor_running,
                blocking_issues,
                can_integrate,
            })
        })
        .await
}

/// Integrates `request.source_branch` into the currently checked-out branch using the
/// **Zero-Stash Transaction Engine** (`TransactionOperation::Integrate`), optionally detecting
/// "older file" warnings where the incoming branch modified a file earlier than `HEAD`.
pub async fn integrate_branch_into_current(
    ctx: &WorkflowContext,
    request: &IntegrateBranchIntoCurrentRequest,
) -> Result<IntegrateBranchIntoCurrentResult, AppError> {
    let source_branch = request.source_branch.trim().to_string();
    validate_ref_argument(&source_branch, "branch.integrate.validate")?;

    let check_older_files = request.check_older_files;
    let auto_finalize = request.auto_finalize;
    let allow_while_editor_running = request.allow_while_editor_running;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_mutation(
            MutationOperation::Integrate,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();

                let status = git.status(repo_path, None).await?;
                let head_oid = status.branch.oid.clone().ok_or_else(|| {
                    AppError::invalid_input(
                        "branch.integrate.unborn_head",
                        "Cannot integrate into a branch that has no commits yet.",
                    )
                })?;

                let (resolved_source_ref, source_commit) = resolve_branch_selection(
                    git,
                    repo_path,
                    &source_branch,
                    "branch.integrate.source",
                    None,
                )
                .await?;

                if is_same_branch(status.branch.head.as_deref(), &resolved_source_ref) {
                    return Err(AppError::invalid_input(
                        "branch.integrate.same_branch",
                        format!("Cannot integrate branch '{source_branch}' into itself."),
                    ));
                }

                let older_file_warnings = if check_older_files {
                    detect_older_file_warnings(git, repo_path, &head_oid, &source_commit, None)
                        .await?
                } else {
                    Vec::new()
                };

                let snapshot_req = SnapshotRequest {
                    operation: TransactionOperation::Integrate,
                    target_ref: resolved_source_ref,
                    target_commit: source_commit.clone(),
                };
                let editor_guard = (!allow_while_editor_running)
                    .then(|| AdapterEditorGuard::new(Arc::clone(&adapter), project_ctx.clone()));
                let preflight_opts = PreflightOptions {
                    editor_guard: editor_guard.as_ref().map(|g| g as &dyn EditorGuard),
                    cancel: None,
                };

                let step = execute_transaction(git, repo_path, &snapshot_req, preflight_opts).await?;

                let (finalized, finalized_result) = if auto_finalize
                    && step.journal.state == TransactionState::ReadyToReview
                    && step.conflicts.is_empty()
                {
                    let hook = AdapterAfterUpdateHook::new(Arc::clone(&adapter), project_ctx.clone());
                    let fin = finalize_transaction(
                        git,
                        repo_path,
                        &step.journal.id,
                        Some(&hook),
                        None,
                    )
                    .await?;
                    (true, Some(fin))
                } else {
                    (false, None)
                };

                Ok(IntegrateBranchIntoCurrentResult {
                    project_id: ctx.handle.project_id().to_string(),
                    current_branch: status.branch.head,
                    source_branch,
                    source_commit,
                    older_file_warnings,
                    finalized,
                    step,
                    finalized_result,
                })
            },
        )
        .await
}

/// Pushes the currently checked-out branch into a target remote branch (*Integrate Current into
/// Branch*), guarded by `request.confirmed == true`, never using `--force`, never altering the
/// current branch's upstream tracking ref, and surfacing explicit `GIT_PUSH_REJECTED` errors on
/// non-fast-forward rejection.
pub async fn integrate_current_into_branch(
    ctx: &WorkflowContext,
    request: &IntegrateCurrentIntoBranchRequest,
) -> Result<IntegrateCurrentIntoBranchResult, AppError> {
    if !request.confirmed {
        return Err(AppError::invalid_input(
            "branch.integrate_push.confirmation_required",
            "Integrating the current branch into a remote branch updates the remote target and requires explicit confirmation.",
        ));
    }

    let raw_target = request.target_branch.trim().to_string();
    validate_ref_argument(&raw_target, "branch.integrate_push.validate")?;
    let explicit_remote = request
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    ctx.handle
        .run_mutation(
            MutationOperation::Integrate,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                ensure_no_blocking_git_state(
                    git_dir,
                    "branch.integrate_push.preflight",
                    "integrating into a remote branch",
                )
                .await?;

                let status = git.status(repo_path, None).await?;
                if status.branch.detached || status.branch.head.is_none() {
                    return Err(AppError::invalid_input(
                        "branch.integrate_push.detached_head",
                        "Cannot integrate while HEAD is detached. Switch to a local branch first.",
                    ));
                }
                if status.branch.initial {
                    return Err(AppError::invalid_input(
                        "branch.integrate_push.unborn_branch",
                        "Cannot integrate a branch that has no commits yet.",
                    ));
                }

                let source_branch = status
                    .branch
                    .head
                    .expect("checked head is_some above");

                let configured_remotes = list_configured_remotes(git, repo_path, None).await?;
                let (remote, target_branch) = resolve_integrate_push_target(
                    git,
                    repo_path,
                    &raw_target,
                    explicit_remote.as_deref(),
                    &configured_remotes,
                )
                .await?;

                validate_git_branch_name(&target_branch)
                    .map_err(|msg| AppError::invalid_input("branch.integrate_push.validate", msg))?;
                verify_git_branch_format(
                    git,
                    repo_path,
                    &target_branch,
                    "branch.integrate_push.ref_format",
                )
                .await?;

                let refspec = format!("refs/heads/{source_branch}:refs/heads/{target_branch}");
                let ssh_public_url = load_repo_config(repo_path, git_dir)
                    .ok()
                    .and_then(|loaded| loaded.config.ssh_public_url);

                let output = git
                    .run(
                        GitCommand::new("push")
                            .cwd(repo_path)
                            .config("push.followTags", "false")
                            .args([
                                "--porcelain",
                                "--progress",
                                "--no-follow-tags",
                                &remote,
                                &refspec,
                            ])
                            .stage("branch.integrate_push")
                            .ssh_public_url(ssh_public_url),
                    )
                    .await
                    .map_err(|err| {
                        if err.category == ErrorCategory::GitPushRejected {
                            return AppError::new(
                                ErrorCategory::GitPushRejected,
                                "branch.integrate_push",
                                "Integrate Push Rejected (Non-Fast-Forward)",
                                format!(
                                    "Could not push '{source_branch}' into '{remote}/{target_branch}' because the target branch has newer commits. Integrate '{remote}/{target_branch}' into '{source_branch}' first, then retry."
                                ),
                                *err.technical,
                                vec![RecoveryAction::UpdateFromServer],
                                true,
                            );
                        }
                        err
                    })?;

                let push_result = parse_push_porcelain(&output.stdout_str())?;
                if push_result.has_non_fast_forward_rejection() {
                    let technical = TechnicalDetails::new()
                        .with_exit_code(output.exit_code)
                        .with_stdout(output.stdout_str())
                        .with_stderr(&output.error_stderr)
                        .with_file_path(repo_path.display().to_string());
                    return Err(AppError::new(
                        ErrorCategory::GitPushRejected,
                        "branch.integrate_push",
                        "Integrate Push Rejected (Non-Fast-Forward)",
                        format!(
                            "Could not push '{source_branch}' into '{remote}/{target_branch}' because the target branch has newer commits. Integrate '{remote}/{target_branch}' into '{source_branch}' first, then retry."
                        ),
                        technical,
                        vec![RecoveryAction::UpdateFromServer],
                        true,
                    ));
                }

                if push_result.has_rejected() {
                    let technical = TechnicalDetails::new()
                        .with_exit_code(output.exit_code)
                        .with_stdout(output.stdout_str())
                        .with_stderr(&output.error_stderr)
                        .with_file_path(repo_path.display().to_string());
                    return Err(AppError::new(
                        ErrorCategory::GitCommandFailed,
                        "branch.integrate_push",
                        "Integrate Push Rejected",
                        format!(
                            "Remote '{remote}' rejected pushing '{source_branch}' into '{target_branch}'."
                        ),
                        technical,
                        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                        true,
                    ));
                }

                let up_to_date = !push_result.updates.is_empty()
                    && push_result
                        .updates
                        .iter()
                        .all(|u| u.flag == PushFlag::UpToDate);

                Ok(IntegrateCurrentIntoBranchResult {
                    project_id: ctx.handle.project_id().to_string(),
                    source_branch,
                    remote,
                    target_branch,
                    up_to_date,
                    push_result,
                })
            },
        )
        .await
}

async fn resolve_integrate_push_target(
    git: &GitRunner,
    repo_path: &Path,
    raw_target: &str,
    explicit_remote: Option<&str>,
    configured_remotes: &[String],
) -> Result<(String, String), AppError> {
    if let Some(rest) = raw_target.strip_prefix("refs/remotes/") {
        let (inferred_remote, branch) = split_remote_and_branch(rest, configured_remotes)
            .ok_or_else(|| {
                AppError::invalid_input(
                    "branch.integrate_push.target",
                    format!("Invalid remote target ref '{raw_target}'."),
                )
            })?;
        let remote = match explicit_remote {
            Some(r) => {
                verify_configured_remote(r, configured_remotes, "branch.integrate_push.remote")?
            }
            None => verify_configured_remote(
                &inferred_remote,
                configured_remotes,
                "branch.integrate_push.remote",
            )?,
        };
        return Ok((remote, branch));
    }

    if let Some(rest) = raw_target.strip_prefix("refs/heads/") {
        let remote = match explicit_remote {
            Some(r) => {
                verify_configured_remote(r, configured_remotes, "branch.integrate_push.remote")?
            }
            None => resolve_default_remote(git, repo_path).await?,
        };
        return Ok((remote, rest.to_string()));
    }

    if let Some(r) = explicit_remote {
        let remote =
            verify_configured_remote(r, configured_remotes, "branch.integrate_push.remote")?;
        // Strip matching `<remote>/` prefix if caller passed both `remote: "origin"` and
        // `target_branch: "origin/main"`.
        let branch = raw_target
            .strip_prefix(&format!("{remote}/"))
            .unwrap_or(raw_target)
            .to_string();
        return Ok((remote, branch));
    }

    // Infer remote prefix if `raw_target` starts with `<configured_remote>/`.
    for remote in configured_remotes {
        if let Some(rest) = raw_target.strip_prefix(&format!("{remote}/")) {
            if !rest.is_empty() {
                return Ok((remote.clone(), rest.to_string()));
            }
        }
    }

    let remote = resolve_default_remote(git, repo_path).await?;
    Ok((remote, raw_target.to_string()))
}

fn verify_configured_remote(
    remote: &str,
    configured_remotes: &[String],
    stage: &str,
) -> Result<String, AppError> {
    let trimmed = remote.trim();
    validate_remote_name(trimmed, stage)?;
    if !configured_remotes.iter().any(|known| known == trimmed) {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Remote '{trimmed}' is not a configured Git remote for this repository."
            ),
        ));
    }
    Ok(trimmed.to_string())
}

async fn resolve_and_verify_configured_remote(
    git: &GitRunner,
    repo_path: &Path,
    explicit_remote: Option<&str>,
    stage: &str,
) -> Result<String, AppError> {
    let configured_remotes = list_configured_remotes(git, repo_path, None).await?;
    match explicit_remote.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => verify_configured_remote(r, &configured_remotes, stage),
        None => resolve_default_remote(git, repo_path).await,
    }
}

/// Detects files changed on both `head_oid` and `source_commit` since their `merge-base` where
/// `source_commit`'s latest commit touching the file is strictly older than `head_oid`'s latest
/// commit touching that same file.
pub async fn detect_older_file_warnings(
    git: &GitRunner,
    repo_path: &Path,
    head_oid: &str,
    source_commit: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<OlderFileWarning>, AppError> {
    let Some(merge_base) =
        resolve_merge_base(git, repo_path, head_oid, source_commit, cancel.clone()).await?
    else {
        return Ok(Vec::new());
    };

    if merge_base == source_commit || merge_base == head_oid {
        return Ok(Vec::new());
    }

    let incoming_diff = git
        .diff_name_status(repo_path, &merge_base, source_commit, cancel.clone())
        .await?;
    if incoming_diff.is_empty() {
        return Ok(Vec::new());
    }

    let current_diff = git
        .diff_name_status(repo_path, &merge_base, head_oid, cancel.clone())
        .await?;
    if current_diff.is_empty() {
        return Ok(Vec::new());
    }

    let mut current_paths: HashSet<String> = HashSet::new();
    for entry in &current_diff {
        current_paths.insert(entry.path.clone());
        if let Some(ref old) = entry.old_path {
            current_paths.insert(old.clone());
        }
    }

    let mut overlapping: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for entry in &incoming_diff {
        if current_paths.contains(&entry.path) && seen.insert(entry.path.clone()) {
            overlapping.push(entry.path.clone());
        }
        if let Some(ref old) = entry.old_path {
            if current_paths.contains(old) && seen.insert(old.clone()) {
                overlapping.push(old.clone());
            }
        }
    }
    overlapping.sort();

    let mut warnings = Vec::new();
    for path in overlapping {
        let Some((cur_hash, cur_ts, cur_iso)) =
            latest_commit_touching_path(git, repo_path, head_oid, &path, cancel.clone()).await?
        else {
            continue;
        };
        let Some((src_hash, src_ts, src_iso)) =
            latest_commit_touching_path(git, repo_path, source_commit, &path, cancel.clone())
                .await?
        else {
            continue;
        };

        if src_ts < cur_ts {
            let age_delta_secs = u64::try_from(cur_ts.saturating_sub(src_ts)).unwrap_or(0);
            warnings.push(OlderFileWarning {
                is_binary_asset: is_unreal_binary_asset(Path::new(&path)),
                path,
                current_commit: cur_hash,
                current_committed_at: cur_iso,
                source_commit: src_hash,
                source_committed_at: src_iso,
                age_delta_secs,
            });
        }
    }

    Ok(warnings)
}

async fn latest_commit_touching_path(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    path: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<(String, i64, String)>, AppError> {
    let output = git
        .run(
            GitCommand::new("log")
                .cwd(repo_path)
                .literal_pathspecs()
                .args(["-n", "1", "--format=%H%x00%ct%x00%cI", rev, "--", path])
                .stage("branch.integrate.file_timestamp")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let raw = output.stdout_str();
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Ok(None);
    }

    let parts: Vec<&str> = trimmed.split('\0').collect();
    if parts.len() != 3 {
        return Ok(None);
    }
    let Ok(ts) = parts[1].parse::<i64>() else {
        return Ok(None);
    };
    Ok(Some((parts[0].to_string(), ts, parts[2].to_string())))
}

// ---------------------------------------------------------------------------
// Shared internal Git & pre-flight helpers
// ---------------------------------------------------------------------------

async fn collect_preflight_blocking_issues(
    adapter: &Arc<dyn crate::adapter::EngineAdapter>,
    project_ctx: &crate::adapter::ProjectContext,
    git_dir: &Path,
) -> Result<(Vec<AppError>, Option<EditorProcess>), AppError> {
    let mut issues = Vec::new();

    let editor_running = adapter.is_editor_running(project_ctx).await?;
    if let Some(ref editor) = editor_running {
        issues.push(AppError::editor_running(
            "tx.preflight.editor",
            editor.name.clone(),
            Some(editor.pid),
        ));
    }

    if let Err(lock_err) = check_index_lock(git_dir).await {
        issues.push(lock_err);
    }

    if let Some(existing) = read_journal(git_dir)? {
        issues.push(AppError::transaction_failed(
            "tx.preflight.active_transaction",
            format!(
                "An unfinished GitQuay transaction ('{}', state {:?}) is already active in this repository. Recover or roll it back before continuing.",
                existing.id, existing.state
            ),
            TechnicalDetails::default(),
        ));
    }

    if let Some(ext) = detect_external_git_state(git_dir)? {
        issues.push(AppError::new(
            ErrorCategory::TransactionFailed,
            "tx.preflight.external_state",
            "External Git Operation In Progress",
            format!(
                "An external Git {} is already in progress ({}). Finish or abort it before continuing.",
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    Ok((issues, editor_running))
}

pub(crate) fn validate_ref_argument(raw: &str, stage: &str) -> Result<(), AppError> {
    if raw.is_empty() {
        return Err(AppError::invalid_input(stage, "Branch or ref name must not be empty."));
    }
    if raw.starts_with('-') {
        return Err(AppError::invalid_input(
            stage,
            format!("Branch or ref name '{raw}' must not start with '-'."),
        ));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(AppError::invalid_input(
            stage,
            format!("Branch or ref name '{raw}' must not contain whitespace or control characters."),
        ));
    }
    Ok(())
}

async fn verify_git_branch_format(
    git: &GitRunner,
    repo_path: &Path,
    branch_name: &str,
    stage: &str,
) -> Result<(), AppError> {
    git.run(
        GitCommand::new("check-ref-format")
            .cwd(repo_path)
            .args(["--branch", branch_name])
            .stage(stage),
    )
    .await
    .map_err(|err| {
        AppError::invalid_input(
            stage,
            format!("'{branch_name}' is not a valid Git branch name."),
        )
        .with_technical(*err.technical)
    })?;
    Ok(())
}

pub(crate) async fn resolve_head_branch_optional(
    git: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match git
        .run(
            GitCommand::new("symbolic-ref")
                .cwd(repo_path)
                .args(["--quiet", "HEAD"])
                .stage("branch.head_ref")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let raw = out.stdout_str();
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                let short = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
                Ok((!short.is_empty()).then(|| short.to_string()))
            }
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) async fn resolve_ref_optional(
    git: &GitRunner,
    repo_path: &Path,
    refname: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "--quiet", refname])
                .stage("branch.resolve_ref")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let oid = out.stdout_str().trim().to_string();
            Ok((!oid.is_empty()).then_some(oid))
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) async fn resolve_commit_oid(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let spec = format!("{rev}^{{commit}}");
    let output = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", &spec])
                .stage(stage)
                .maybe_cancel_token(cancel),
        )
        .await
        .map_err(|err| {
            if err.category == ErrorCategory::Cancelled {
                return err;
            }
            AppError::invalid_input(
                stage,
                format!("Branch or revision '{rev}' could not be resolved to a commit."),
            )
            .with_technical(*err.technical)
        })?;
    Ok(output.stdout_str().trim().to_string())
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
                .stage("branch.merge_base")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let oid = out.stdout_str().trim().to_string();
            Ok((!oid.is_empty()).then_some(oid))
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Resolves a branch selection exclusively within branch namespaces (`refs/heads/...` or
/// `refs/remotes/...`) so a same-named Git tag (`refs/tags/<name>`) can never shadow a branch.
pub(crate) async fn resolve_branch_selection(
    git: &GitRunner,
    repo_path: &Path,
    raw_branch: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<(String, String), AppError> {
    if raw_branch.starts_with("refs/heads/") || raw_branch.starts_with("refs/remotes/") {
        let oid = resolve_commit_oid(git, repo_path, raw_branch, stage, cancel).await?;
        return Ok((raw_branch.to_string(), oid));
    }

    let local_ref = format!("refs/heads/{raw_branch}");
    if let Some(oid) =
        resolve_ref_commit_optional(git, repo_path, &local_ref, cancel.clone()).await?
    {
        return Ok((local_ref, oid));
    }

    let remote_ref = format!("refs/remotes/{raw_branch}");
    if let Some(oid) = resolve_ref_commit_optional(git, repo_path, &remote_ref, cancel).await? {
        return Ok((remote_ref, oid));
    }

    Err(AppError::invalid_input(
        stage,
        format!("Branch '{raw_branch}' was not found among local or remote branches."),
    ))
}

/// Resolves a branch name or general commit revision (such as `HEAD` or a commit SHA),
/// always preferring exact branch refs (`refs/heads/...` then `refs/remotes/...`) over
/// same-named tags.
pub(crate) async fn resolve_branch_or_revision_oid(
    git: &GitRunner,
    repo_path: &Path,
    raw_rev: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    if raw_rev == "HEAD" {
        return resolve_commit_oid(git, repo_path, "HEAD", stage, cancel).await;
    }
    if raw_rev.starts_with("refs/heads/") || raw_rev.starts_with("refs/remotes/") {
        return resolve_commit_oid(git, repo_path, raw_rev, stage, cancel).await;
    }

    let local_ref = format!("refs/heads/{raw_rev}");
    if let Some(oid) =
        resolve_ref_commit_optional(git, repo_path, &local_ref, cancel.clone()).await?
    {
        return Ok(oid);
    }

    let remote_ref = format!("refs/remotes/{raw_rev}");
    if let Some(oid) =
        resolve_ref_commit_optional(git, repo_path, &remote_ref, cancel.clone()).await?
    {
        return Ok(oid);
    }

    resolve_commit_oid(git, repo_path, raw_rev, stage, cancel).await
}

async fn resolve_ref_commit_optional(
    git: &GitRunner,
    repo_path: &Path,
    full_ref: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    let spec = format!("{full_ref}^{{commit}}");
    match git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "--quiet", &spec])
                .stage("branch.resolve_ref")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let oid = out.stdout_str().trim().to_string();
            Ok((!oid.is_empty()).then_some(oid))
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

fn is_same_branch(current_branch: Option<&str>, resolved_branch_ref: &str) -> bool {
    let Some(cur) = current_branch else {
        return false;
    };
    resolved_branch_ref == format!("refs/heads/{cur}")
}
