//! High-level Task Tracker workflow services bridging repository config, OS Keyring secrets,
//! per-repository proxy settings, trust binding, QuickJS provider host, and Project Actor lanes.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::config::{load_repo_config, load_repo_state, save_repo_state, ConfigPaths};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::platform::keyring::{
    OsKeyringStore, SecretManager, SecretStore, DEFAULT_KEYRING_SERVICE,
};
use crate::project::BackgroundOperation;
use crate::tracker::host::{ProviderExecutionContext, QuickJsTrackerHost};
use crate::tracker::http::TrackerProxySettings;
use crate::tracker::loader::{resolve_provider_script, ResolvedProviderScript};
use crate::tracker::trust::{
    collect_allowed_origins, compute_trust_fingerprint, has_saved_tracker_secrets,
    invalidate_stale_trust_if_unchanged, origin_required_error, verify_expected_fingerprint,
    verify_trust,
};
use crate::tracker::types::{
    AddTaskCommentRequest, AddTaskCommentResult, ApproveTaskTrackerTrustRequest,
    FetchTasksResponse, GetTaskActionsRequest, GetTaskBranchNameRequest, GetTaskDetailsRequest,
    GetTaskTransitionsRequest, GetTaskUrlRequest, GetTrackerCommitPrefixRequest,
    RunTaskActionRequest, RunTaskActionResult, TaskActionsResponse, TaskBranchNameSuggestion,
    TaskDetailsResponse, TaskItem, TaskTrackerCapabilities, TaskTransitionsResponse,
    TaskUrlResponse, TrackerCommitPrefixResponse, TransitionTaskRequest, TransitionTaskResult,
};
use crate::workflows::commit_revert::{
    derive_commit_prefix, derive_task_key_from_branch, WorkflowContext,
};
use crate::workflows::task_tracker_settings::{
    get_task_tracker_settings_with_app_dir, TaskTrackerSettingsResponse,
};

struct PreparedTrackerRuntime {
    script: ResolvedProviderScript,
    exec_ctx: ProviderExecutionContext,
}

async fn resolve_repo_user_email(
    git: &GitRunner,
    repo_path: &Path,
    cancel: CancellationToken,
) -> String {
    let cmd = GitCommand::new("config")
        .cwd(repo_path)
        .args(["--get", "user.email"])
        .stage("tracker.git_user_email")
        .cancel_token(cancel);
    match git.run(cmd).await {
        Ok(out) => out.stdout_str().trim().to_string(),
        Err(_) => String::new(),
    }
}

/// Finds a cached [`TaskItem`] matching `branch_name` or `explicit_task_key`.
pub fn find_matched_task_for_branch(
    tasks: &[TaskItem],
    branch_name: &str,
    explicit_task_key: Option<&str>,
) -> Option<TaskItem> {
    if tasks.is_empty() {
        return None;
    }
    let explicit_lower = explicit_task_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let branch_trimmed = branch_name.trim();
    let branch_lower = branch_trimmed.to_ascii_lowercase();
    let derived_key_lower = (!branch_trimmed.is_empty())
        .then(|| derive_task_key_from_branch(branch_trimmed))
        .flatten()
        .map(|k| k.to_ascii_lowercase());

    if let Some(ref key_lower) = explicit_lower {
        if let Some(found) = tasks
            .iter()
            .find(|t| t.key.trim().to_ascii_lowercase() == *key_lower)
        {
            return Some(found.clone());
        }
    }

    if !branch_lower.is_empty() {
        if let Some(found) = tasks.iter().find(|t| {
            t.branch_hint
                .as_deref()
                .map(|h| h.trim().to_ascii_lowercase() == branch_lower)
                .unwrap_or(false)
        }) {
            return Some(found.clone());
        }
    }

    if let Some(ref derived) = derived_key_lower {
        if let Some(found) = tasks
            .iter()
            .find(|t| t.key.trim().to_ascii_lowercase() == *derived)
        {
            return Some(found.clone());
        }
    }

    None
}

/// Loads repo config, per-repo state, trust approval, OS Keyring secrets, proxy credentials, and
/// provider script.
///
/// Returns `Ok(None)` when the repository does not configure a `taskTracker.type`.
async fn prepare_tracker_runtime(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: &dyn SecretStore,
    cancel: CancellationToken,
) -> Result<Option<PreparedTrackerRuntime>, AppError> {
    if cancel.is_cancelled() {
        return Err(AppError::new(
            ErrorCategory::Cancelled,
            "tracker.cancelled",
            "Task Tracker Operation Cancelled",
            "The task tracker operation was cancelled.",
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        ));
    }

    let project_id = ctx.handle.project_id().to_string();
    let repo_root = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();

    let loaded_config = load_repo_config(&repo_root, &git_dir)?;
    let Some(tracker_cfg) = loaded_config.config.task_tracker else {
        return Ok(None);
    };
    let Some(raw_provider_type) = tracker_cfg
        .provider_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let resolved_script =
        resolve_provider_script(raw_provider_type, &repo_root, config_paths.app_dir())?;
    let state = load_repo_state(&git_dir)?;

    // Snapshot all tracker secrets and the proxy password from OS Keyring ONCE before verifying
    // trust. Both `verify_trust` and `ProviderExecutionContext` use this exact immutable snapshot
    // so a concurrent Settings save can never inject a newly saved credential into an invocation
    // that passed verification without credentials.
    let mut secret_keys: HashSet<String> = HashSet::new();
    let mut secret_values: BTreeMap<String, String> = BTreeMap::new();
    let mut known_secrets: Vec<String> = Vec::new();
    for decl in &tracker_cfg.user_settings {
        let key = decl.key.trim();
        if key.is_empty() || !decl.secret {
            continue;
        }
        if !secret_keys.insert(key.to_string()) {
            continue;
        }
        let account = SecretManager::<OsKeyringStore>::tracker_secret_account(&project_id, key);
        if let Some(secret_val) = secret_store.get_secret(DEFAULT_KEYRING_SERVICE, &account)? {
            if !secret_val.is_empty() {
                known_secrets.push(secret_val.clone());
                secret_values.insert(key.to_string(), secret_val);
            }
        }
    }

    let proxy_password = if state.task_tracker_proxy.is_some() {
        let proxy_account = SecretManager::<OsKeyringStore>::proxy_password_account(&project_id);
        let password = secret_store.get_secret(DEFAULT_KEYRING_SERVICE, &proxy_account)?;
        if let Some(ref pw) = password {
            if !pw.is_empty() {
                known_secrets.push(pw.clone());
            }
        }
        password
    } else {
        None
    };

    let has_secrets = !secret_values.is_empty()
        || proxy_password
            .as_deref()
            .map(|pw| !pw.is_empty())
            .unwrap_or(false);

    // Read-only trust verification against the exact credential snapshot above; if an existing
    // approval is stale, clear it via a serialized, conditional read-modify-write under
    // `repo_state_lock` so concurrent Settings saves or favorite updates are never overwritten.
    let verified_trust = match verify_trust(&resolved_script, &tracker_cfg, &state, has_secrets) {
        Ok(verified) => verified,
        Err(mut failure) => {
            if let Some(ref stale) = failure.stale_approval {
                if let Err(inv_err) = invalidate_stale_trust_if_unchanged(&ctx.handle, stale).await
                {
                    let note = format!(
                        "Failed to persist stale trust invalidation: {}",
                        inv_err.message
                    );
                    failure.error.technical.stderr_tail = Some(match failure
                        .error
                        .technical
                        .stderr_tail
                        .take()
                    {
                        Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
                        _ => note,
                    });
                }
            }
            return Err(failure.error);
        }
    };

    let mut user_settings: BTreeMap<String, Value> = BTreeMap::new();
    for decl in &tracker_cfg.user_settings {
        let key = decl.key.trim();
        if key.is_empty() {
            continue;
        }
        if decl.secret {
            if let Some(secret_val) = secret_values.get(key) {
                user_settings.insert(key.to_string(), Value::String(secret_val.clone()));
            }
        } else if let Some(val) = state
            .task_tracker_settings
            .get(key)
            .cloned()
            .or_else(|| decl.default_value.clone())
        {
            user_settings.insert(key.to_string(), Value::String(val));
        }
    }

    // Include any additional non-secret keys stored in state.json (never overriding secret keys).
    for (k, v) in &state.task_tracker_settings {
        if !secret_keys.contains(k) && !user_settings.contains_key(k) {
            user_settings.insert(k.clone(), Value::String(v.clone()));
        }
    }

    let proxy = state.task_tracker_proxy.map(|proxy_cfg| TrackerProxySettings {
        url: proxy_cfg.url,
        username: proxy_cfg.username,
        password: proxy_password,
    });

    let user_email =
        resolve_repo_user_email(ctx.handle.git_runner(), &repo_root, cancel.clone()).await;

    let mut exec_ctx = ProviderExecutionContext::new(
        project_id,
        ctx.project.project_name.clone(),
        repo_root.display().to_string(),
        resolved_script.provider_type.clone(),
    );
    exec_ctx.config = tracker_cfg.config;
    exec_ctx.user_settings = user_settings;
    exec_ctx.user_email = user_email;
    exec_ctx.proxy = proxy;
    exec_ctx.known_secrets = known_secrets;
    exec_ctx.allowed_origins = verified_trust.allowed_origins;
    exec_ctx.cancel = cancel;

    Ok(Some(PreparedTrackerRuntime {
        script: resolved_script,
        exec_ctx,
    }))
}

fn require_configured_tracker(
    prepared: Option<PreparedTrackerRuntime>,
    stage: &str,
) -> Result<PreparedTrackerRuntime, AppError> {
    prepared.ok_or_else(|| {
        AppError::new(
            ErrorCategory::InvalidInput,
            stage,
            "Task Tracker Not Configured",
            "No task tracker provider is configured in this repository's gitquay.json (or dgs.json).",
            TechnicalDetails::default(),
            vec![RecoveryAction::OpenSettings {
                section: Some("task-tracker".to_string()),
            }],
            true,
        )
    })
}

/// Explicitly approves the repository's user-reviewed task tracker provider script (source +
/// SHA-256) and configured destination origin(s), persisting the approval in `.git/gitquay/state.json`.
///
/// Rejects stale approvals if the script or configured destination origins changed on disk since
/// Settings loaded.
pub async fn approve_task_tracker_trust(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &ApproveTaskTrackerTrustRequest,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let repo_root = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let app_dir = config_paths.app_dir().to_path_buf();
    let expected = request.expected.clone();
    let secrets_for_lock = Arc::clone(&secret_store);

    ctx.handle
        .with_repo_state_lock(move || async move {
            let loaded_config = load_repo_config(&repo_root, &git_dir)?;
            let Some(ref tracker_cfg) = loaded_config.config.task_tracker else {
                return Err(AppError::invalid_input(
                    "tracker.trust.approve",
                    "No task tracker provider is configured in this repository.",
                ));
            };
            let Some(raw_type) = tracker_cfg
                .provider_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(AppError::invalid_input(
                    "tracker.trust.approve",
                    "Task tracker provider type is not configured in this repository.",
                ));
            };

            let resolved = resolve_provider_script(raw_type, &repo_root, &app_dir)?;
            let fingerprint = compute_trust_fingerprint(&resolved, tracker_cfg);
            verify_expected_fingerprint(&fingerprint, &expected)?;

            let mut state = load_repo_state(&git_dir)?;
            let has_secrets = has_saved_tracker_secrets(
                &project_id,
                tracker_cfg,
                &state,
                secrets_for_lock.as_ref(),
            )?;
            if has_secrets && collect_allowed_origins(&fingerprint).is_empty() {
                return Err(origin_required_error(&fingerprint.provider_type));
            }

            state.task_tracker_trust = Some(fingerprint);
            save_repo_state(&git_dir, &state)?;
            Ok(())
        })
        .await?;

    get_task_tracker_settings_with_app_dir(ctx, secret_store, Some(config_paths.app_dir())).await
}

/// Fetches assigned tasks and detected capabilities from the active repository's task tracker.
///
/// Returns `configured: false` with an empty task list when the repository has no tracker config.
pub async fn fetch_tracker_tasks(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
) -> Result<FetchTasksResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            let Some(prepared) =
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?
            else {
                return Ok(FetchTasksResponse {
                    project_id,
                    configured: false,
                    provider_type: None,
                    script_source: None,
                    capabilities: TaskTrackerCapabilities::default(),
                    tasks: Vec::new(),
                });
            };

            let (capabilities, tasks) =
                QuickJsTrackerHost::fetch_tasks(&prepared.script.script, &prepared.exec_ctx).await?;

            Ok(FetchTasksResponse {
                project_id,
                configured: true,
                provider_type: Some(prepared.script.provider_type),
                script_source: Some(prepared.script.source),
                capabilities,
                tasks,
            })
        })
        .await
}

/// Resolves the external tracker URL for a Git branch via `getTaskUrlForBranch(branchName, ctx)`.
pub async fn get_tracker_task_url(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTaskUrlRequest,
) -> Result<TaskUrlResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let branch_name = request.branch_name.trim().to_string();
    if branch_name.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.task_url.validate",
            "Branch name must not be empty.",
        ));
    }

    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            let Some(prepared) =
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?
            else {
                return Ok(TaskUrlResponse {
                    project_id,
                    branch_name,
                    url: None,
                });
            };

            let url = QuickJsTrackerHost::get_task_url_for_branch(
                &prepared.script.script,
                &prepared.exec_ctx,
                &branch_name,
            )
            .await?;

            Ok(TaskUrlResponse {
                project_id,
                branch_name,
                url,
            })
        })
        .await
}

/// Loads full task card details via optional `getTaskDetails(key, ctx)`.
pub async fn get_tracker_task_details(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTaskDetailsRequest,
) -> Result<TaskDetailsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let task_key = request.task_key.trim().to_string();
    if task_key.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.task_details.validate",
            "Task key must not be empty.",
        ));
    }

    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            let prepared = require_configured_tracker(
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?,
                "tracker.task_details.unconfigured",
            )?;
            let details = QuickJsTrackerHost::get_task_details(
                &prepared.script.script,
                &prepared.exec_ctx,
                &task_key,
            )
            .await?;
            Ok(TaskDetailsResponse {
                project_id,
                details,
            })
        })
        .await
}

/// Loads available workflow transitions and screen field descriptors via `getTransitions(key, ctx)`.
pub async fn get_tracker_transitions(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTaskTransitionsRequest,
) -> Result<TaskTransitionsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let task_key = request.task_key.trim().to_string();
    if task_key.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.transitions.validate",
            "Task key must not be empty.",
        ));
    }

    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            let prepared = require_configured_tracker(
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?,
                "tracker.transitions.unconfigured",
            )?;
            let transitions = QuickJsTrackerHost::get_transitions(
                &prepared.script.script,
                &prepared.exec_ctx,
                &task_key,
            )
            .await?;
            Ok(TaskTransitionsResponse {
                project_id,
                task_key,
                transitions,
            })
        })
        .await
}

/// Executes a workflow status transition via `transitionTask(key, transitionId, fields?, ctx)`.
///
/// Runs outside the project's cancellable Git background lane so starting a local Git mutation
/// never cancels an in-flight remote tracker write or tricks the UI into submitting a duplicate.
pub async fn transition_tracker_task(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &TransitionTaskRequest,
) -> Result<TransitionTaskResult, AppError> {
    let task_key = request.task_key.trim().to_string();
    let transition_id = request.transition_id.trim().to_string();
    if task_key.is_empty() || transition_id.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.transition.validate",
            "Task key and transition ID must not be empty.",
        ));
    }
    ensure_project_open_for_tracker_write(ctx, "tracker.transition.closed")?;

    let prepared = require_configured_tracker(
        prepare_tracker_runtime(
            ctx,
            config_paths,
            secret_store.as_ref(),
            CancellationToken::new(),
        )
        .await?,
        "tracker.transition.unconfigured",
    )?;
    QuickJsTrackerHost::transition_task(
        &prepared.script.script,
        &prepared.exec_ctx,
        &task_key,
        &transition_id,
        &request.fields,
    )
    .await
}

/// Posts a comment to a task via `addComment(key, text, ctx)`.
///
/// Runs outside the project's cancellable Git background lane so starting a local Git mutation
/// never interrupts a comment that the remote tracker has already applied.
pub async fn add_tracker_comment(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &AddTaskCommentRequest,
) -> Result<AddTaskCommentResult, AppError> {
    let task_key = request.task_key.trim().to_string();
    let text = request.text.trim().to_string();
    if task_key.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.comment.validate",
            "Task key must not be empty.",
        ));
    }
    if text.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.comment.validate",
            "Comment text must not be empty.",
        ));
    }
    ensure_project_open_for_tracker_write(ctx, "tracker.comment.closed")?;

    let prepared = require_configured_tracker(
        prepare_tracker_runtime(
            ctx,
            config_paths,
            secret_store.as_ref(),
            CancellationToken::new(),
        )
        .await?,
        "tracker.comment.unconfigured",
    )?;
    QuickJsTrackerHost::add_comment(
        &prepared.script.script,
        &prepared.exec_ctx,
        &task_key,
        &text,
    )
    .await
}

fn ensure_project_open_for_tracker_write(
    ctx: &WorkflowContext,
    stage: &str,
) -> Result<(), AppError> {
    if ctx.handle.core().shutdown_token().is_cancelled() {
        return Err(AppError::new(
            ErrorCategory::Cancelled,
            stage,
            "Project Closed",
            format!(
                "Cannot execute task tracker write because project '{}' is closing.",
                ctx.handle.project_id()
            ),
            TechnicalDetails::default(),
            Vec::new(),
            false,
        ));
    }
    Ok(())
}

/// Suggests a branch name for a task via `getBranchNameForTask(task, ctx)` (falling back to `task.branch_hint`).
pub async fn get_tracker_branch_name(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTaskBranchNameRequest,
) -> Result<TaskBranchNameSuggestion, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let task = request.task.clone();
    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            if let Some(prepared) =
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?
            {
                if let Some(suggested) = QuickJsTrackerHost::get_branch_name_for_task(
                    &prepared.script.script,
                    &prepared.exec_ctx,
                    &task,
                )
                .await?
                {
                    return Ok(TaskBranchNameSuggestion {
                        project_id,
                        task_key: task.key,
                        branch_name: Some(suggested),
                        from_provider: true,
                    });
                }
            }

            Ok(TaskBranchNameSuggestion {
                project_id,
                task_key: task.key,
                branch_name: task.branch_hint,
                from_provider: false,
            })
        })
        .await
}

/// Suggests a commit message prefix via `getCommitPrefix(branchName, task, ctx)` (falling back to
/// GitQuay's built-in branch-key derivation).
pub async fn get_tracker_commit_prefix(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTrackerCommitPrefixRequest,
) -> Result<TrackerCommitPrefixResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let branch_name = request.branch_name.trim().to_string();
    let task = request.task.clone();
    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            if let Some(prepared) =
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?
            {
                if let Some(prefix) = QuickJsTrackerHost::get_commit_prefix(
                    &prepared.script.script,
                    &prepared.exec_ctx,
                    &branch_name,
                    task.as_ref(),
                )
                .await?
                {
                    return Ok(TrackerCommitPrefixResponse {
                        project_id,
                        branch_name,
                        prefix: Some(prefix),
                        from_provider: true,
                    });
                }
            }

            let fallback = derive_commit_prefix(
                Some(&branch_name),
                task.as_ref().map(|t| t.key.as_str()),
            );
            Ok(TrackerCommitPrefixResponse {
                project_id,
                branch_name,
                prefix: fallback,
                from_provider: false,
            })
        })
        .await
}

/// Best-effort helper to resolve a provider commit prefix without ever failing the caller.
///
/// Passes the full `matched_task` when available (so providers using task metadata like `taskType`
/// or `priority` receive full context on both preview and commit paths), falling back to a minimal
/// key-only task only if `matched_task` is absent and `task_key` is explicitly supplied.
pub async fn try_provider_commit_prefix(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: &dyn SecretStore,
    branch_name: &str,
    task_key: Option<&str>,
    matched_task: Option<&TaskItem>,
) -> Option<String> {
    let mut prepared =
        prepare_tracker_runtime(ctx, config_paths, secret_store, CancellationToken::new())
            .await
            .ok()??;
    prepared.exec_ctx.script_timeout = Duration::from_secs(5);
    let owned_fallback = if matched_task.is_none() {
        task_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|k| TaskItem {
                key: k.to_string(),
                title: None,
                task_type: None,
                branch_hint: None,
                status_label: String::new(),
                status_category: crate::tracker::types::TaskStatusCategory::Custom,
                priority: None,
                url: None,
            })
    } else {
        None
    };
    let effective_task = matched_task.or(owned_fallback.as_ref());
    QuickJsTrackerHost::get_commit_prefix(
        &prepared.script.script,
        &prepared.exec_ctx,
        branch_name,
        effective_task,
    )
    .await
    .ok()
    .flatten()
}

/// Lists custom provider actions for a task via `getActions(task, ctx)`.
pub async fn get_tracker_actions(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &GetTaskActionsRequest,
) -> Result<TaskActionsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let task = request.task.clone();
    let ctx_clone = ctx.clone();
    let paths_clone = config_paths.clone();

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |cancel| async move {
            let Some(prepared) =
                prepare_tracker_runtime(&ctx_clone, &paths_clone, secret_store.as_ref(), cancel)
                    .await?
            else {
                return Ok(TaskActionsResponse {
                    project_id,
                    task_key: task.key,
                    actions: Vec::new(),
                });
            };
            let actions = QuickJsTrackerHost::get_actions(
                &prepared.script.script,
                &prepared.exec_ctx,
                &task,
            )
            .await?;
            Ok(TaskActionsResponse {
                project_id,
                task_key: task.key,
                actions,
            })
        })
        .await
}

/// Runs a custom provider action via `runAction(actionId, task, ctx)`.
///
/// Runs outside the project's cancellable Git background lane so starting a local Git mutation
/// never interrupts a side-effecting tracker action or causes duplicate re-execution.
pub async fn run_tracker_action(
    ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secret_store: Arc<dyn SecretStore>,
    request: &RunTaskActionRequest,
) -> Result<RunTaskActionResult, AppError> {
    let action_id = request.action_id.trim().to_string();
    if action_id.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.action.validate",
            "Action ID must not be empty.",
        ));
    }
    ensure_project_open_for_tracker_write(ctx, "tracker.action.closed")?;

    let prepared = require_configured_tracker(
        prepare_tracker_runtime(
            ctx,
            config_paths,
            secret_store.as_ref(),
            CancellationToken::new(),
        )
        .await?,
        "tracker.action.unconfigured",
    )?;
    QuickJsTrackerHost::run_action(
        &prepared.script.script,
        &prepared.exec_ctx,
        &action_id,
        &request.task,
    )
    .await
}
