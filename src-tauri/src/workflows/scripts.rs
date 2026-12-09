//! Custom Scripts workflow services: discovery, default seeding, confirmation & editor-guard
//! enforcement, Exclusive Mutation Lane execution, live redacted Operation Drawer streaming,
//! early + in-flight cancellation, and safe scripts-folder reveal (`docs/SPECIFICATION.md` §2.3).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{
    AppError, ErrorCategory, LockingAppType, LockingProcessInfo, RecoveryAction, TechnicalDetails,
};
use crate::git::TargetPlatform;
use crate::project::{BackgroundOperation, MutationContentionPolicy, MutationOperation};
use crate::scripts::{
    ensure_script_within_owned_roots, link_cancellation_tokens, seed_default_scripts,
    try_discover_scripts_for_context, ScriptDescriptor, ScriptOutputCallback, ScriptOutputLine,
    ScriptOutputStream, ScriptRunRequest, ScriptRunner, ScriptScope, GLOBAL_SCRIPTS_SUBDIR,
};
use crate::tx::journal::utc_rfc3339_now;
use crate::workflows::commit_revert::{
    reveal_local_change_in_explorer, RevealInExplorerRequest, WorkflowContext,
};
use crate::workflows::dashboard::{
    strip_windows_extended_prefix, OperationCancelGuard, OperationCancelRegistry,
    OperationProgressEvent, OperationProgressSink, OperationStatus,
};

static NEXT_SCRIPT_OP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Response returned by [`list_custom_scripts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CustomScriptsResponse {
    pub project_id: String,
    pub adapter_id: String,
    pub platform: String,
    pub global_scripts_dir: String,
    pub project_scripts_dir: String,
    pub scripts: Vec<ScriptDescriptor>,
}

/// Request payload for [`run_custom_script`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunCustomScriptRequest {
    pub project_id: String,
    pub script_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// Must be `true` when the script's current manifest/sidecar metadata specifies `confirm: true`.
    #[serde(default)]
    pub confirmed: bool,
    /// SHA-256 [`ScriptDescriptor::fingerprint`] displayed in the confirmation dialog; must match
    /// the current on-disk script and metadata whenever `confirm: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_fingerprint: Option<String>,
}

/// Completed execution summary returned by [`run_custom_script`].
///
/// Live stdout/stderr lines are streamed redacted through [`OperationProgressEvent`]; raw output
/// buffers are intentionally omitted here so credentials cannot leak over IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunCustomScriptResult {
    pub project_id: String,
    pub script_id: String,
    pub script_name: String,
    pub operation_id: String,
    pub run_id: String,
    pub exit_code: i32,
    pub succeeded: bool,
    pub duration_ms: u64,
}

/// Seeds default global scripts (non-destructively) and discovers all manifest-filtered global and
/// project scripts compatible with the project's `adapter_id` and the current host OS.
///
/// Surfaces a structured [`AppError`] if any `scripts.json` manifest or `<script>.json` sidecar
/// exists but cannot be read or parsed, or if a scripts root is a symlink/junction escaping its
/// owning directory.
pub fn list_custom_scripts(
    ctx: &WorkflowContext,
    app_dir: &Path,
) -> Result<CustomScriptsResponse, AppError> {
    seed_default_scripts(app_dir)?;

    let scripts = try_discover_scripts_for_context(Some(app_dir), &ctx.project)?;
    let global_scripts_dir =
        strip_windows_extended_prefix(&app_dir.join(GLOBAL_SCRIPTS_SUBDIR).to_string_lossy());
    let project_scripts_dir = strip_windows_extended_prefix(
        &ctx.project
            .project_path
            .join(".gitquay")
            .join("scripts")
            .to_string_lossy(),
    );

    Ok(CustomScriptsResponse {
        project_id: ctx.project.project_id.clone(),
        adapter_id: ctx.project.adapter_id.clone(),
        platform: TargetPlatform::current().as_str().to_string(),
        global_scripts_dir,
        project_scripts_dir,
        scripts,
    })
}

fn script_startup_cancelled_error(script_name: &str, script_path: Option<&str>) -> AppError {
    let mut tech = TechnicalDetails::new();
    if let Some(p) = script_path {
        tech = tech.with_file_path(p);
    }
    AppError::new(
        ErrorCategory::Cancelled,
        "scripts.cancelled",
        "Custom Script Stopped",
        format!("Custom script '{script_name}' was stopped by the user."),
        tech,
        Vec::new(),
        true,
    )
}

/// Validates `request.script_id`, enforces `confirm`, canonical root containment, and
/// `requiresEditorClosed` (via [`crate::adapter::EngineAdapter::is_editor_running`]) atomically
/// inside the project's Exclusive Mutation Lane (`MutationOperation::Script`), registers early
/// cancellation before acquiring the lane, and streams live redacted stdout/stderr into
/// `OperationDrawer` via [`OperationProgressEvent`].
pub async fn run_custom_script(
    ctx: &WorkflowContext,
    app_dir: &Path,
    request: &RunCustomScriptRequest,
    progress_sink: Option<OperationProgressSink>,
    operation_registry: Option<Arc<OperationCancelRegistry>>,
) -> Result<RunCustomScriptResult, AppError> {
    let script_id = request.script_id.trim();
    if script_id.is_empty() {
        return Err(AppError::invalid_input(
            "scripts.run.validate",
            "Script ID must not be empty.",
        ));
    }

    let operation_id = request
        .operation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let seq = NEXT_SCRIPT_OP_SEQ.fetch_add(1, Ordering::Relaxed);
            format!("script-{}-{seq}", ctx.project.project_id)
        });

    let project_id = ctx.project.project_id.clone();

    // Register cancellation token FIRST (before acquiring the Exclusive Mutation Lane or reading
    // disk metadata) and publish cancellable=true strictly after registration succeeds.
    let cancel_guard: Option<OperationCancelGuard> = operation_registry
        .as_ref()
        .map(|reg| reg.register(operation_id.clone()));
    let caller_cancel = cancel_guard.as_ref().map(OperationCancelGuard::token);

    let resolved_title: Arc<Mutex<String>> = Arc::new(Mutex::new(script_id.to_string()));
    let emit_sink = progress_sink.clone();
    let emit_op_id = operation_id.clone();
    let emit_proj_id = project_id.clone();
    let emit_title_state = Arc::clone(&resolved_title);
    let emit_shared = Arc::new(
        move |stage: &str,
              phase: Option<&str>,
              phase_key: Option<&str>,
              percent: Option<u8>,
              message: Option<String>,
              log_line: Option<String>,
              cancellable: bool,
              status: OperationStatus| {
            if let Some(ref s) = emit_sink {
                let title = emit_title_state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                s(OperationProgressEvent {
                    operation_id: emit_op_id.clone(),
                    project_id: Some(emit_proj_id.clone()),
                    title,
                    title_key: None,
                    stage: stage.to_string(),
                    phase: phase.map(ToOwned::to_owned),
                    phase_key: phase_key.map(ToOwned::to_owned),
                    percent,
                    message,
                    message_key: None,
                    message_params: BTreeMap::new(),
                    log_line,
                    cancellable,
                    status,
                    timestamp: utc_rfc3339_now(),
                }
                .sanitize());
            }
        },
    );

    emit_shared(
        "scripts.prepare",
        Some("Preparing"),
        Some("phase.preparing"),
        None,
        Some("Validating custom script...".to_string()),
        None,
        true,
        OperationStatus::Running,
    );

    if caller_cancel
        .as_ref()
        .is_some_and(crate::git::CancellationToken::is_cancelled)
    {
        let err = script_startup_cancelled_error(script_id, None);
        drop(cancel_guard);
        emit_shared(
            &err.stage,
            Some("Cancelled"),
            Some("phase.cancelled"),
            None,
            Some(err.message.clone()),
            Some(format!("[{}] {}", err.stage, err.message)),
            false,
            OperationStatus::Cancelled,
        );
        return Err(err);
    }

    let app_dir_owned = app_dir.to_path_buf();
    let script_id_owned = script_id.to_string();
    let confirmed = request.confirmed;
    let confirmed_fingerprint = request
        .confirmed_fingerprint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let args = request.args.clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();
    let git_exe = ctx.handle.git_runner().executable().to_path_buf();
    let shutdown_token = ctx.handle.core().shutdown_token();

    let inner_emit = Arc::clone(&emit_shared);
    let inner_title = Arc::clone(&resolved_title);
    let inner_op_id = operation_id.clone();
    let inner_proj_id = project_id.clone();

    // Perform discovery, metadata/confirmation checks, containment verification, editor guard,
    // and script execution ALL under the same Exclusive Mutation Lane reservation so concurrent
    // branch switches or pulls cannot mutate the script or its sidecar between validation and spawn.
    let outcome: Result<RunCustomScriptResult, AppError> = ctx
        .handle
        .run_mutation(
            MutationOperation::Script,
            MutationContentionPolicy::Reject,
            move || async move {
                let (linked_token, _forwarder) =
                    link_cancellation_tokens(caller_cancel, shutdown_token);

                if linked_token.is_cancelled() {
                    return Err(script_startup_cancelled_error(&script_id_owned, None));
                }

                seed_default_scripts(&app_dir_owned)?;
                let discovered =
                    try_discover_scripts_for_context(Some(&app_dir_owned), &project_ctx)?;
                let script = discovered
                    .into_iter()
                    .find(|s| s.id == script_id_owned)
                    .ok_or_else(|| {
                        AppError::invalid_input(
                            "scripts.run.not_found",
                            format!(
                                "Custom script '{script_id_owned}' was not found or is not permitted for this project and platform."
                            ),
                        )
                    })?;

                *inner_title.lock().unwrap_or_else(|p| p.into_inner()) = script.name.clone();

                if script.confirm {
                    let fingerprint_matches = confirmed_fingerprint
                        .as_deref()
                        .is_some_and(|fp| !script.fingerprint.is_empty() && fp == script.fingerprint);
                    if !confirmed || !fingerprint_matches {
                        let message = if confirmed && !fingerprint_matches {
                            format!(
                                "Custom script '{}' or its safeguards changed since it was loaded. Review the updated details and confirm again.",
                                script.name
                            )
                        } else {
                            format!(
                                "Custom script '{}' requires explicit confirmation before execution.",
                                script.name
                            )
                        };
                        return Err(AppError::new(
                            ErrorCategory::InvalidInput,
                            "scripts.confirm_required",
                            "Confirmation Required",
                            message,
                            TechnicalDetails::new().with_file_path(&script.path),
                            Vec::new(),
                            true,
                        ));
                    }
                }

                // Validate both the scripts root against its owning directory and the script path
                // against the root with zero symlinks/junctions anywhere along the chain.
                const GLOBAL_SUB: &[&str] = &[GLOBAL_SCRIPTS_SUBDIR];
                const PROJECT_SUB: &[&str] = &[".gitquay", "scripts"];
                let allowed_owned_roots: Vec<(PathBuf, &[&str])> = match script.scope {
                    ScriptScope::Global => vec![(app_dir_owned.clone(), GLOBAL_SUB)],
                    ScriptScope::Project => {
                        if script.id.starts_with("repo:") {
                            vec![(project_ctx.repo_path.clone(), PROJECT_SUB)]
                        } else {
                            vec![(project_ctx.project_path.clone(), PROJECT_SUB)]
                        }
                    }
                };
                let _ = ensure_script_within_owned_roots(
                    Path::new(&script.path),
                    &allowed_owned_roots,
                )?;

                if linked_token.is_cancelled() {
                    return Err(script_startup_cancelled_error(
                        &script.name,
                        Some(&script.path),
                    ));
                }

                // Enforce `requiresEditorClosed` via EngineAdapter::is_editor_running before spawning.
                if script.requires_editor_closed {
                    if let Some(running) = adapter.is_editor_running(&project_ctx).await? {
                        return Err(AppError::new(
                            ErrorCategory::EditorRunning,
                            "scripts.editor_guard",
                            "Close Editor Before Running Script",
                            format!(
                                "{} (PID {}) is currently running for this project. Close it before running '{}'.",
                                running.name, running.pid, script.name
                            ),
                            TechnicalDetails::new()
                                .with_file_path(&script.path)
                                .with_locking_processes(vec![LockingProcessInfo {
                                    pid: running.pid,
                                    name: running.name.clone(),
                                    app_type: LockingAppType::MainWindow,
                                    service_short_name: None,
                                }]),
                            vec![
                                RecoveryAction::FocusEditor {
                                    pid: Some(running.pid),
                                    process_name: running.name,
                                },
                                RecoveryAction::Retry,
                            ],
                            true,
                        ));
                    }
                }

                if linked_token.is_cancelled() {
                    return Err(script_startup_cancelled_error(
                        &script.name,
                        Some(&script.path),
                    ));
                }

                let script_rel = script.relative_path.clone();
                inner_emit(
                    "scripts.run",
                    Some("Running"),
                    Some("phase.running"),
                    None,
                    Some(format!("Running '{}'...", script.name)),
                    Some(format!("$ {script_rel}")),
                    true,
                    OperationStatus::Running,
                );

                let stream_emit = Arc::clone(&inner_emit);
                let on_output: ScriptOutputCallback = Arc::new(move |line: ScriptOutputLine| {
                    let formatted = match line.stream {
                        ScriptOutputStream::Stdout => line.line,
                        ScriptOutputStream::Stderr => format!("[stderr] {}", line.line),
                    };
                    stream_emit(
                        "scripts.run",
                        Some("Running"),
                        Some("phase.running"),
                        None,
                        None,
                        Some(formatted),
                        true,
                        OperationStatus::Running,
                    );
                });

                let script_req = ScriptRunRequest::new(script.clone())
                    .with_args(args)
                    .with_cancel_token(linked_token)
                    .with_on_output(on_output);

                let run_result = ScriptRunner::new()
                    .run(adapter.as_ref(), &project_ctx, Some(&git_exe), script_req)
                    .await?;

                if let Some(err) = run_result.to_error(&script) {
                    return Err(err);
                }

                inner_emit(
                    "scripts.done",
                    Some("Completed"),
                    Some("phase.completed"),
                    Some(100),
                    Some(format!(
                        "'{}' completed in {} ms.",
                        script.name, run_result.duration_ms
                    )),
                    Some(format!(
                        "Script '{}' exited with code {} ({} ms).",
                        script.name, run_result.exit_code, run_result.duration_ms
                    )),
                    false,
                    OperationStatus::Completed,
                );

                Ok(RunCustomScriptResult {
                    project_id: inner_proj_id,
                    script_id: script.id,
                    script_name: script.name,
                    operation_id: inner_op_id,
                    run_id: run_result.run_id,
                    exit_code: run_result.exit_code,
                    succeeded: run_result.succeeded,
                    duration_ms: run_result.duration_ms,
                })
            },
        )
        .await;

    drop(cancel_guard);

    if let Err(ref err) = outcome {
        let cancelled = err.category == ErrorCategory::Cancelled;
        emit_shared(
            &err.stage,
            Some(if cancelled { "Cancelled" } else { "Failed" }),
            Some(if cancelled {
                "phase.cancelled"
            } else {
                "phase.failed"
            }),
            None,
            Some(err.message.clone()),
            Some(format!("[{}] {}", err.stage, err.message)),
            false,
            if cancelled {
                OperationStatus::Cancelled
            } else {
                OperationStatus::Failed
            },
        );
    }

    outcome
}

/// Reveals a repository-relative path OR one of the exact allowlisted scripts folders
/// (`<AppDir>/scripts` or `<ProjectDir>/.gitquay/scripts`) in the native OS file manager.
///
/// Arbitrary absolute paths outside the repository remain strictly rejected by
/// [`reveal_local_change_in_explorer`].
pub async fn reveal_in_explorer_with_scripts_support(
    ctx: &WorkflowContext,
    app_dir: &Path,
    request: &RevealInExplorerRequest,
) -> Result<(), AppError> {
    let requested_norm = normalize_comparable_dir_path(&request.path);
    let global_scripts_dir = app_dir.join(GLOBAL_SCRIPTS_SUBDIR);
    let global_norm = normalize_comparable_dir_path(&global_scripts_dir.to_string_lossy());

    if !requested_norm.is_empty() && paths_match_platform(&requested_norm, &global_norm) {
        let _ = seed_default_scripts(app_dir);
        let shell_launcher = Arc::clone(&ctx.shell_launcher);
        let dir = global_scripts_dir;
        return ctx
            .handle
            .run_background(BackgroundOperation::Status, move |_cancel| async move {
                let _ = fs::create_dir_all(&dir);
                shell_launcher.open_folder(&dir)
            })
            .await;
    }

    let project_scripts_dir = ctx.project.project_path.join(".gitquay").join("scripts");
    let project_scripts_norm =
        normalize_comparable_dir_path(&project_scripts_dir.to_string_lossy());
    if !requested_norm.is_empty() && paths_match_platform(&requested_norm, &project_scripts_norm) {
        let repo_path = ctx.handle.repo_path().to_path_buf();
        let project_path = ctx.project.project_path.clone();
        let shell_launcher = Arc::clone(&ctx.shell_launcher);
        return ctx
            .handle
            .run_background(BackgroundOperation::Status, move |_cancel| async move {
                let target = if project_scripts_dir.is_dir()
                    || (fs::create_dir_all(&project_scripts_dir).is_ok()
                        && project_scripts_dir.is_dir())
                {
                    project_scripts_dir
                } else if project_path.is_dir() {
                    project_path
                } else {
                    repo_path
                };
                shell_launcher.open_folder(&target)
            })
            .await;
    }

    reveal_local_change_in_explorer(ctx, request).await
}

fn normalize_comparable_dir_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = PathBuf::from(trimmed);
    let resolved = fs::canonicalize(&path).unwrap_or(path);
    strip_windows_extended_prefix(&resolved.to_string_lossy())
}

fn paths_match_platform(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}
