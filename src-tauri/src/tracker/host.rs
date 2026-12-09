//! Embedded QuickJS Task Tracker Host (`docs/SPECIFICATION.md` §2.4).
//!
//! Executes external provider scripts (`v2` capability-driven contract and `v1` `ScriptHelper`
//! compatibility shim) inside a sandboxed QuickJS runtime with memory/stack/time limits,
//! Rust `reqwest` HTTP/HTTPS/SOCKS5 proxy bridge, and strict secret redaction.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use rquickjs::{CatchResultExt, CaughtError, Context, Function, Runtime};
use serde_json::{json, Value};

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::CancellationToken;
use crate::tracker::http::{
    execute_http_request, redact_with_known_secrets, sanitize_tracker_error, TrackerHttpRequest,
    TrackerProxySettings,
};
use crate::tracker::types::{
    AddTaskCommentResult, RunTaskActionResult, TaskActionDescriptor, TaskChecklistItem,
    TaskCommentItem, TaskDetails, TaskItem, TaskLinkItem, TaskStatusCategory,
    TaskTrackerCapabilities, TaskTrackerContractVersion, TaskTransition,
    TransitionFieldDescriptor, TransitionFieldOption, TransitionFieldType, TransitionFieldValue,
    TransitionTaskResult,
};

/// Default overall execution deadline for a single QuickJS provider invocation.
pub const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);
/// QuickJS memory limit (64 MiB).
const QUICKJS_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
/// QuickJS stack size limit (1 MiB).
const QUICKJS_MAX_STACK_BYTES: usize = 1024 * 1024;
/// Maximum diagnostic console lines retained per execution.
const MAX_CONSOLE_LOGS: usize = 100;

/// Full host context injected into QuickJS provider executions.
#[derive(Debug, Clone)]
pub struct ProviderExecutionContext {
    pub project_id: String,
    pub project_name: String,
    pub repo_path: String,
    pub provider_type: String,
    pub config: BTreeMap<String, Value>,
    pub user_settings: BTreeMap<String, Value>,
    pub user_email: String,
    pub proxy: Option<TrackerProxySettings>,
    /// Exact secret strings loaded from OS Keyring so they can always be scrubbed from errors/logs.
    pub known_secrets: Vec<String>,
    /// Approved outbound HTTP origins enforced when trust/credentials restrict outbound hosts.
    /// `Some(vec![])` blocks all outbound HTTP requests; `None` is unrestricted (tests/unprivileged).
    pub allowed_origins: Option<Vec<String>>,
    /// Cooperative cancellation token (e.g. cancelled immediately when a Git mutation starts).
    pub cancel: CancellationToken,
    pub script_timeout: Duration,
}

impl ProviderExecutionContext {
    pub fn new(
        project_id: impl Into<String>,
        project_name: impl Into<String>,
        repo_path: impl Into<String>,
        provider_type: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            project_name: project_name.into(),
            repo_path: repo_path.into(),
            provider_type: provider_type.into(),
            config: BTreeMap::new(),
            user_settings: BTreeMap::new(),
            user_email: String::new(),
            proxy: None,
            known_secrets: Vec::new(),
            allowed_origins: None,
            cancel: CancellationToken::new(),
            script_timeout: DEFAULT_SCRIPT_TIMEOUT,
        }
    }
}

/// Embedded QuickJS host executing `v2` and `v1` external task tracker provider scripts.
#[derive(Debug, Default, Clone, Copy)]
pub struct QuickJsTrackerHost;

impl QuickJsTrackerHost {
    /// Inspects the capabilities exposed by `script` without performing network calls.
    pub async fn inspect_capabilities(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
    ) -> Result<TaskTrackerCapabilities, AppError> {
        let raw = run_operation(script, exec_ctx, "inspectCapabilities", Value::Null).await?;
        parse_capabilities(&raw)
    }

    /// Executes `fetchTasks(ctx)` (or the `v1` `RequestData` / `ResponseReceived` shim) and
    /// returns both the detected capabilities and normalized task items.
    pub async fn fetch_tasks(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
    ) -> Result<(TaskTrackerCapabilities, Vec<TaskItem>), AppError> {
        let raw = run_operation(script, exec_ctx, "fetchTasks", Value::Null).await?;
        let caps = parse_capabilities(raw.get("capabilities").unwrap_or(&Value::Null))?;
        let tasks = parse_task_items(raw.get("tasks").unwrap_or(&Value::Null))?;
        Ok((caps, tasks))
    }

    /// Executes `getTaskUrlForBranch(branchName, ctx)` (or `v1` fallback).
    pub async fn get_task_url_for_branch(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        branch_name: &str,
    ) -> Result<Option<String>, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "getTaskUrlForBranch",
            json!({ "branchName": branch_name }),
        )
        .await?;
        Ok(raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned))
    }

    /// Executes optional `getTaskDetails(key, ctx)`.
    pub async fn get_task_details(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task_key: &str,
    ) -> Result<TaskDetails, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "getTaskDetails",
            json!({ "key": task_key }),
        )
        .await?;
        parse_task_details(&raw, task_key)
    }

    /// Executes optional `getTransitions(key, ctx)` returning transition descriptors and field schemas.
    pub async fn get_transitions(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task_key: &str,
    ) -> Result<Vec<TaskTransition>, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "getTransitions",
            json!({ "key": task_key }),
        )
        .await?;
        parse_transitions(&raw)
    }

    /// Executes optional `transitionTask(key, transitionId, fields?, ctx)`.
    pub async fn transition_task(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task_key: &str,
        transition_id: &str,
        fields: &BTreeMap<String, TransitionFieldValue>,
    ) -> Result<TransitionTaskResult, AppError> {
        let mut js_fields = serde_json::Map::new();
        for (k, v) in fields {
            let json_val = match v {
                TransitionFieldValue::Text(s) => Value::String(s.clone()),
                TransitionFieldValue::Number(n) => serde_json::Number::from_f64(*n)
                    .map(Value::Number)
                    .ok_or_else(|| {
                        AppError::invalid_input(
                            "tracker.transition.field_number",
                            format!("Transition field '{k}' must be a finite number."),
                        )
                    })?,
                TransitionFieldValue::Boolean(b) => Value::Bool(*b),
                TransitionFieldValue::StringList(list) => {
                    Value::Array(list.iter().cloned().map(Value::String).collect())
                }
            };
            js_fields.insert(k.clone(), json_val);
        }

        let raw = run_operation(
            script,
            exec_ctx,
            "transitionTask",
            json!({
                "key": task_key,
                "transitionId": transition_id,
                "fields": Value::Object(js_fields),
            }),
        )
        .await?;
        let mut parsed = parse_transition_result(&raw, task_key, transition_id)?;
        sanitize_transition_result(&mut parsed, &exec_ctx.known_secrets);
        Ok(parsed)
    }

    /// Executes optional `addComment(key, text, ctx)`.
    pub async fn add_comment(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task_key: &str,
        text: &str,
    ) -> Result<AddTaskCommentResult, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "addComment",
            json!({
                "key": task_key,
                "text": text,
            }),
        )
        .await?;
        let mut parsed = parse_add_comment_result(&raw, task_key)?;
        if let Some(msg) = parsed.message.as_deref() {
            parsed.message = Some(redact_with_known_secrets(msg, &exec_ctx.known_secrets));
        }
        Ok(parsed)
    }

    /// Executes optional `getBranchNameForTask(task, ctx)`.
    pub async fn get_branch_name_for_task(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task: &TaskItem,
    ) -> Result<Option<String>, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "getBranchNameForTask",
            json!({ "task": task }),
        )
        .await?;
        Ok(raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned))
    }

    /// Executes optional `getCommitPrefix(branchName, task, ctx)`.
    pub async fn get_commit_prefix(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        branch_name: &str,
        task: Option<&TaskItem>,
    ) -> Result<Option<String>, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "getCommitPrefix",
            json!({
                "branchName": branch_name,
                "task": task,
            }),
        )
        .await?;
        Ok(raw
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned))
    }

    /// Executes optional `getActions(task, ctx)`.
    pub async fn get_actions(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        task: &TaskItem,
    ) -> Result<Vec<TaskActionDescriptor>, AppError> {
        let raw = run_operation(script, exec_ctx, "getActions", json!({ "task": task })).await?;
        parse_action_descriptors(&raw)
    }

    /// Executes optional `runAction(actionId, task, ctx)`.
    pub async fn run_action(
        script: &str,
        exec_ctx: &ProviderExecutionContext,
        action_id: &str,
        task: &TaskItem,
    ) -> Result<RunTaskActionResult, AppError> {
        let raw = run_operation(
            script,
            exec_ctx,
            "runAction",
            json!({
                "actionId": action_id,
                "task": task,
            }),
        )
        .await?;
        let mut parsed = parse_run_action_result(&raw, action_id, &task.key)?;
        if let Some(msg) = parsed.message.as_deref() {
            parsed.message = Some(redact_with_known_secrets(msg, &exec_ctx.known_secrets));
        }
        if let Some(url) = parsed.open_url.as_deref() {
            parsed.open_url = Some(redact_with_known_secrets(url, &exec_ctx.known_secrets));
        }
        Ok(parsed)
    }
}

/// Executes `op_name` against `script` inside a dedicated blocking QuickJS thread while routing
/// `ctx.http.request(...)` calls onto the Tokio runtime via `tokio::runtime::Handle`.
async fn run_operation(
    script: &str,
    exec_ctx: &ProviderExecutionContext,
    op_name: &str,
    args: Value,
) -> Result<Value, AppError> {
    let tokio_handle = tokio::runtime::Handle::current();
    let script_owned = script.to_string();
    let ctx_owned = exec_ctx.clone();
    let op_owned = op_name.to_string();
    let args_json = serde_json::to_string(&args).map_err(|err| {
        AppError::internal(
            "tracker.js.serialize_args",
            format!("Failed to serialize tracker arguments: {err}"),
        )
    })?;

    tokio::task::spawn_blocking(move || {
        run_operation_sync(tokio_handle, &script_owned, &ctx_owned, &op_owned, &args_json)
    })
    .await
    .map_err(|err| {
        AppError::internal(
            "tracker.js.join",
            format!("Task tracker QuickJS worker thread failed: {err}"),
        )
    })?
}

fn run_operation_sync(
    tokio_handle: tokio::runtime::Handle,
    script: &str,
    exec_ctx: &ProviderExecutionContext,
    op_name: &str,
    args_json: &str,
) -> Result<Value, AppError> {
    if exec_ctx.cancel.is_cancelled() {
        return Err(make_js_cancelled_error(&format!("tracker.js.{op_name}.cancelled")));
    }

    let deadline = Instant::now() + exec_ctx.script_timeout;
    let known_secrets = Arc::new(exec_ctx.known_secrets.clone());
    let allowed_origins = Arc::new(exec_ctx.allowed_origins.clone());
    let cancel_token = exec_ctx.cancel.clone();
    let console_logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let rt = Runtime::new().map_err(|err| {
        AppError::internal(
            "tracker.js.runtime",
            format!("Failed to create QuickJS runtime: {err}"),
        )
    })?;
    rt.set_memory_limit(QUICKJS_MEMORY_LIMIT_BYTES);
    rt.set_max_stack_size(QUICKJS_MAX_STACK_BYTES);
    let cancel_for_interrupt = cancel_token.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        cancel_for_interrupt.is_cancelled() || Instant::now() >= deadline
    })));

    let js_ctx = Context::full(&rt).map_err(|err| {
        AppError::internal(
            "tracker.js.context",
            format!("Failed to create QuickJS context: {err}"),
        )
    })?;

    let host_init_json = serde_json::to_string(&json!({
        "config": exec_ctx.config,
        "userSettings": exec_ctx.user_settings,
        "userEmail": exec_ctx.user_email,
        "project": {
            "id": exec_ctx.project_id,
            "name": exec_ctx.project_name,
            "repoPath": exec_ctx.repo_path,
        },
        "providerType": exec_ctx.provider_type,
    }))
    .map_err(|err| {
        AppError::internal(
            "tracker.js.init_payload",
            format!("Failed to serialize tracker host context: {err}"),
        )
    })?;

    // Execute provider inside QuickJS context, drain any async Promise jobs, and read JSON outcome.
    let outcome_json: Option<String> = js_ctx.with(|js| {
        let globals = js.globals();

        // Native HTTP bridge (propagates cancellation, remaining script deadline, and origin allowlist)
        let proxy_clone = exec_ctx.proxy.clone();
        let secrets_for_http = Arc::clone(&known_secrets);
        let origins_for_http = Arc::clone(&allowed_origins);
        let cancel_for_http = cancel_token.clone();
        let handle_for_http = tokio_handle.clone();
        let http_fn = Function::new(js.clone(), move |req_json: String| -> String {
            if cancel_for_http.is_cancelled() {
                let app_err = make_js_cancelled_error("tracker.http.cancelled");
                return serde_json::to_string(&json!({ "ok": false, "error": app_err }))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let app_err = AppError::new(
                    ErrorCategory::Network,
                    "tracker.http.timeout",
                    "Task Tracker Script Timed Out",
                    "The task tracker provider script exceeded its execution deadline before completing HTTP requests.",
                    TechnicalDetails::default(),
                    vec![RecoveryAction::Retry],
                    true,
                );
                return serde_json::to_string(&json!({ "ok": false, "error": app_err }))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
            }

            let parsed_req: TrackerHttpRequest = match serde_json::from_str(&req_json) {
                Ok(r) => r,
                Err(err) => {
                    let app_err = sanitize_tracker_error(
                        AppError::invalid_input(
                            "tracker.http.request_args",
                            format!("Invalid ctx.http.request options: {err}"),
                        ),
                        &secrets_for_http,
                    );
                    return serde_json::to_string(&json!({ "ok": false, "error": app_err }))
                        .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
                }
            };

            let enforced_origins = origins_for_http.as_deref();
            let res = handle_for_http.block_on(execute_http_request(
                &parsed_req,
                proxy_clone.as_ref(),
                &secrets_for_http,
                &cancel_for_http,
                Some(remaining),
                enforced_origins,
            ));

            match res {
                Ok(resp) => serde_json::to_string(&json!({ "ok": true, "response": resp }))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
                Err(app_err) => serde_json::to_string(&json!({ "ok": false, "error": app_err }))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
            }
        })
        .map_err(|err| map_rquickjs_error("tracker.js.bind_http", err, &known_secrets))?;

        globals
            .set("__gitquay_http_request", http_fn)
            .map_err(|err| map_rquickjs_error("tracker.js.bind_http", err, &known_secrets))?;

        // Base64 helpers (`btoa` / `atob`)
        let btoa_fn = Function::new(js.clone(), |input: String| -> String {
            BASE64_STANDARD.encode(input.as_bytes())
        })
        .map_err(|err| map_rquickjs_error("tracker.js.bind_btoa", err, &known_secrets))?;
        globals
            .set("btoa", btoa_fn)
            .map_err(|err| map_rquickjs_error("tracker.js.bind_btoa", err, &known_secrets))?;

        let atob_fn = Function::new(js.clone(), |input: String| -> String {
            BASE64_STANDARD
                .decode(input.trim())
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_default()
        })
        .map_err(|err| map_rquickjs_error("tracker.js.bind_atob", err, &known_secrets))?;
        globals
            .set("atob", atob_fn)
            .map_err(|err| map_rquickjs_error("tracker.js.bind_atob", err, &known_secrets))?;

        // Console capture (secret-redacted)
        let logs_ref = Arc::clone(&console_logs);
        let secrets_for_log = Arc::clone(&known_secrets);
        let log_fn = Function::new(js.clone(), move |level: String, msg: String| {
            if let Ok(mut guard) = logs_ref.lock() {
                if guard.len() < MAX_CONSOLE_LOGS {
                    let clean = redact_with_known_secrets(&msg, &secrets_for_log);
                    guard.push(format!("[{level}] {clean}"));
                }
            }
        })
        .map_err(|err| map_rquickjs_error("tracker.js.bind_log", err, &known_secrets))?;
        globals
            .set("__gitquay_log", log_fn)
            .map_err(|err| map_rquickjs_error("tracker.js.bind_log", err, &known_secrets))?;

        globals
            .set("__gitquay_init_json", host_init_json.as_str())
            .map_err(|err| map_rquickjs_error("tracker.js.init", err, &known_secrets))?;

        // Install JS harness (ctx, module/exports, ScriptHelper v1 shim, dispatcher)
        js.eval::<(), _>(JS_HOST_HARNESS)
            .catch(&js)
            .map_err(|err| {
                map_caught_error(
                    "tracker.js.harness",
                    err,
                    &known_secrets,
                    &cancel_token,
                    deadline,
                )
            })?;

        // Evaluate the external provider script
        js.eval::<(), _>(script)
            .catch(&js)
            .map_err(|err| {
                map_caught_error(
                    &format!("tracker.js.eval.{}", exec_ctx.provider_type),
                    err,
                    &known_secrets,
                    &cancel_token,
                    deadline,
                )
            })?;

        // Invoke requested operation
        let invoke_fn: Function = globals
            .get("__gitquay_invoke")
            .catch(&js)
            .map_err(|err| {
                map_caught_error(
                    "tracker.js.invoke",
                    err,
                    &known_secrets,
                    &cancel_token,
                    deadline,
                )
            })?;
        invoke_fn
            .call::<_, ()>((op_name, args_json))
            .catch(&js)
            .map_err(|err| {
                map_caught_error(
                    &format!("tracker.js.{op_name}"),
                    err,
                    &known_secrets,
                    &cancel_token,
                    deadline,
                )
            })?;

        // Drain QuickJS microtask / Promise job queue until all async provider functions settle.
        if let Err(job_err) = js.drain_jobs() {
            if cancel_token.is_cancelled() {
                return Err(make_js_cancelled_error(&format!(
                    "tracker.js.{op_name}.cancelled"
                )));
            }
            if Instant::now() >= deadline {
                return Err(AppError::new(
                    ErrorCategory::Network,
                    format!("tracker.js.{op_name}.timeout"),
                    "Task Tracker Script Timed Out",
                    format!(
                        "Task tracker provider '{}' exceeded the {}s execution timeout.",
                        exec_ctx.provider_type,
                        exec_ctx.script_timeout.as_secs()
                    ),
                    TechnicalDetails::default(),
                    vec![RecoveryAction::Retry],
                    true,
                ));
            }
            let msg = match job_err.into_value(&js) {
                Ok(exc_val) => exc_val
                    .as_exception()
                    .and_then(|e| e.message())
                    .unwrap_or_else(|| format!("{exc_val:?}")),
                Err(e) => format!("{e}"),
            };
            return Err(sanitize_tracker_error(
                AppError::new(
                    ErrorCategory::Internal,
                    format!("tracker.js.{op_name}.job"),
                    "Task Tracker Script Error",
                    format!(
                        "Provider '{}' failed while resolving async job: {msg}",
                        exec_ctx.provider_type
                    ),
                    TechnicalDetails::default(),
                    vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                    true,
                ),
                &known_secrets,
            ));
        }

        // Read settled JSON outcome from QuickJS global state.
        globals
            .get::<_, Option<String>>("__gitquay_outcome")
            .catch(&js)
            .map_err(|err| {
                map_caught_error(
                    &format!("tracker.js.{op_name}.outcome"),
                    err,
                    &known_secrets,
                    &cancel_token,
                    deadline,
                )
            })
    })?;

    let raw_outcome = outcome_json.ok_or_else(|| {
        AppError::new(
            ErrorCategory::Internal,
            format!("tracker.js.{op_name}.unsettled"),
            "Task Tracker Provider Did Not Finish",
            format!(
                "Provider '{}' returned a Promise that never settled during '{op_name}'.",
                exec_ctx.provider_type
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        )
    })?;

    let parsed: Value = serde_json::from_str(&raw_outcome).map_err(|err| {
        sanitize_tracker_error(
            AppError::internal(
                format!("tracker.js.{op_name}.parse_outcome"),
                format!("Failed to decode provider result JSON: {err}"),
            ),
            &known_secrets,
        )
    })?;

    if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(parsed.get("value").cloned().unwrap_or(Value::Null));
    }

    // If the failure originated from Rust's HTTP bridge, preserve its exact structured AppError.
    if let Some(app_err_val) = parsed.get("appError") {
        if let Ok(app_err) = serde_json::from_value::<AppError>(app_err_val.clone()) {
            return Err(sanitize_tracker_error(app_err, &known_secrets));
        }
    }

    let err_msg = parsed
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Unknown task tracker provider error");
    let err_stack = parsed.get("stack").and_then(Value::as_str);
    let unsupported = parsed
        .get("unsupported")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let category = if unsupported {
        ErrorCategory::InvalidInput
    } else {
        ErrorCategory::Network
    };
    let title = if unsupported {
        "Task Tracker Capability Not Supported"
    } else {
        "Task Tracker Provider Error"
    };

    let mut tech = TechnicalDetails::default();
    if let Some(stack) = err_stack {
        tech = tech.with_stderr(stack);
    } else if let Ok(guard) = console_logs.lock() {
        if !guard.is_empty() {
            tech = tech.with_stdout(guard.join("\n"));
        }
    }

    Err(sanitize_tracker_error(
        AppError::new(
            category,
            format!("tracker.js.{op_name}"),
            title,
            err_msg,
            tech,
            vec![
                RecoveryAction::Retry,
                RecoveryAction::OpenSettings {
                    section: Some("task-tracker".to_string()),
                },
            ],
            true,
        ),
        &known_secrets,
    ))
}

fn make_js_cancelled_error(stage: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        stage,
        "Task Tracker Operation Cancelled",
        "The task tracker operation was cancelled.",
        TechnicalDetails::default(),
        vec![RecoveryAction::Retry],
        true,
    )
}

fn sanitize_transition_result(result: &mut TransitionTaskResult, known_secrets: &[String]) {
    if let Some(msg) = result.message.as_deref() {
        result.message = Some(redact_with_known_secrets(msg, known_secrets));
    }
    if let Some(url) = result.task_url.as_deref() {
        result.task_url = Some(redact_with_known_secrets(url, known_secrets));
    }
    if let Some(label) = result.new_status_label.as_deref() {
        result.new_status_label = Some(redact_with_known_secrets(label, known_secrets));
    }
    for val in result.field_errors.values_mut() {
        *val = redact_with_known_secrets(val, known_secrets);
    }
}

fn map_rquickjs_error(stage: &str, err: rquickjs::Error, known_secrets: &[String]) -> AppError {
    sanitize_tracker_error(
        AppError::internal(stage, format!("QuickJS host error: {err}")),
        known_secrets,
    )
}

fn map_caught_error(
    stage: &str,
    err: CaughtError<'_>,
    known_secrets: &[String],
    cancel: &CancellationToken,
    deadline: Instant,
) -> AppError {
    if cancel.is_cancelled() {
        return make_js_cancelled_error(&format!("{stage}.cancelled"));
    }
    if Instant::now() >= deadline {
        return AppError::new(
            ErrorCategory::Network,
            format!("{stage}.timeout"),
            "Task Tracker Script Timed Out",
            "The task tracker provider script exceeded its execution time limit and was interrupted.",
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        );
    }

    let (message, stack) = match err {
        CaughtError::Exception(exc) => {
            let msg = exc
                .message()
                .unwrap_or_else(|| format!("{exc:?}"));
            let st = exc.stack();
            (msg, st)
        }
        CaughtError::Value(val) => (format!("JavaScript error value: {val:?}"), None),
        CaughtError::Error(inner) => (format!("QuickJS error: {inner}"), None),
    };

    let mut tech = TechnicalDetails::default();
    if let Some(st) = stack {
        tech = tech.with_stderr(st);
    }

    sanitize_tracker_error(
        AppError::new(
            ErrorCategory::InvalidInput,
            stage,
            "Task Tracker Script Execution Failed",
            message,
            tech,
            vec![
                RecoveryAction::Retry,
                RecoveryAction::OpenSettings {
                    section: Some("task-tracker".to_string()),
                },
            ],
            true,
        ),
        known_secrets,
    )
}

// ---------------------------------------------------------------------------
// JSON-to-Rust Contract Parsers (tolerant normalization for external scripts)
// ---------------------------------------------------------------------------

fn parse_capabilities(val: &Value) -> Result<TaskTrackerCapabilities, AppError> {
    let contract_version = match val.get("contractVersion").and_then(Value::as_str) {
        Some("V1_SHIM") | Some("v1") => TaskTrackerContractVersion::V1Shim,
        _ => TaskTrackerContractVersion::V2,
    };
    let flag = |key: &str| val.get(key).and_then(Value::as_bool).unwrap_or(false);
    Ok(TaskTrackerCapabilities {
        contract_version,
        fetch_tasks: flag("fetchTasks"),
        get_task_url_for_branch: flag("getTaskUrlForBranch"),
        get_task_details: flag("getTaskDetails"),
        get_transitions: flag("getTransitions"),
        transition_task: flag("transitionTask"),
        add_comment: flag("addComment"),
        get_branch_name_for_task: flag("getBranchNameForTask"),
        get_commit_prefix: flag("getCommitPrefix"),
        get_actions: flag("getActions"),
        run_action: flag("runAction"),
    })
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(|v| match v {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn parse_task_items(val: &Value) -> Result<Vec<TaskItem>, AppError> {
    let Some(arr) = val.as_array() else {
        if val.is_null() {
            return Ok(Vec::new());
        }
        return Err(AppError::invalid_input(
            "tracker.contract.fetch_tasks",
            "Provider fetchTasks(ctx) must return an array of task objects.",
        ));
    };

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(key) = non_empty_str(
            obj.get("key")
                .or_else(|| obj.get("Key"))
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("Id")),
        ) else {
            continue;
        };
        let title = non_empty_str(
            obj.get("title")
                .or_else(|| obj.get("Title"))
                .or_else(|| obj.get("summary"))
                .or_else(|| obj.get("Summary")),
        );
        let task_type = non_empty_str(
            obj.get("taskType")
                .or_else(|| obj.get("TaskType"))
                .or_else(|| obj.get("type"))
                .or_else(|| obj.get("Type")),
        );
        let branch_hint = non_empty_str(
            obj.get("branchHint")
                .or_else(|| obj.get("BranchHint"))
                .or_else(|| obj.get("branch"))
                .or_else(|| obj.get("Branch")),
        );
        let status_label = non_empty_str(
            obj.get("statusLabel")
                .or_else(|| obj.get("StatusLabel"))
                .or_else(|| obj.get("status"))
                .or_else(|| obj.get("Status")),
        )
        .unwrap_or_else(|| "Unknown".to_string());
        let raw_cat = non_empty_str(
            obj.get("statusCategory").or_else(|| obj.get("StatusCategory")),
        );
        let status_category =
            TaskStatusCategory::from_raw_or_label(raw_cat.as_deref(), &status_label);
        let priority = non_empty_str(obj.get("priority").or_else(|| obj.get("Priority")));
        let url = non_empty_str(
            obj.get("url")
                .or_else(|| obj.get("Url"))
                .or_else(|| obj.get("URL")),
        );

        out.push(TaskItem {
            key,
            title,
            task_type,
            branch_hint,
            status_label,
            status_category,
            priority,
            url,
        });
    }

    Ok(out)
}

fn parse_task_details(val: &Value, fallback_key: &str) -> Result<TaskDetails, AppError> {
    let Some(obj) = val.as_object() else {
        return Err(AppError::invalid_input(
            "tracker.contract.get_task_details",
            "Provider getTaskDetails(key, ctx) must return an object.",
        ));
    };

    let key = non_empty_str(obj.get("key")).unwrap_or_else(|| fallback_key.to_string());
    let status_label = non_empty_str(obj.get("statusLabel").or_else(|| obj.get("status")));
    let raw_cat = non_empty_str(obj.get("statusCategory"));
    let status_category = TaskStatusCategory::from_raw_or_label(
        raw_cat.as_deref(),
        status_label.as_deref().unwrap_or(""),
    );

    let labels = obj
        .get("labels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| non_empty_str(Some(v)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let checklist = obj
        .get("checklist")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let e = entry.as_object()?;
                    let label = non_empty_str(e.get("label").or_else(|| e.get("title")))?;
                    let completed = e
                        .get("completed")
                        .or_else(|| e.get("done"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some(TaskChecklistItem { label, completed })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let links = obj
        .get("links")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let e = entry.as_object()?;
                    let url = non_empty_str(e.get("url"))?;
                    let label = non_empty_str(e.get("label").or_else(|| e.get("title")))
                        .unwrap_or_else(|| url.clone());
                    let kind = non_empty_str(e.get("kind").or_else(|| e.get("type")));
                    Some(TaskLinkItem { label, url, kind })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let comments = obj
        .get("comments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let e = entry.as_object()?;
                    let body = non_empty_str(e.get("body").or_else(|| e.get("text")))?;
                    Some(TaskCommentItem {
                        id: non_empty_str(e.get("id")),
                        author: non_empty_str(e.get("author")),
                        body,
                        created_at: non_empty_str(
                            e.get("createdAt").or_else(|| e.get("created")),
                        ),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(TaskDetails {
        key,
        title: non_empty_str(obj.get("title").or_else(|| obj.get("summary"))),
        description: obj
            .get("description")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty()),
        status_label,
        status_category,
        task_type: non_empty_str(obj.get("taskType").or_else(|| obj.get("type"))),
        assignee: non_empty_str(obj.get("assignee")),
        reporter: non_empty_str(obj.get("reporter")),
        priority: non_empty_str(obj.get("priority")),
        url: non_empty_str(obj.get("url")),
        labels,
        checklist,
        links,
        comments,
    })
}

fn parse_transitions(val: &Value) -> Result<Vec<TaskTransition>, AppError> {
    let Some(arr) = val.as_array() else {
        if val.is_null() {
            return Ok(Vec::new());
        }
        return Err(AppError::invalid_input(
            "tracker.contract.get_transitions",
            "Provider getTransitions(key, ctx) must return an array of transitions.",
        ));
    };

    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = non_empty_str(obj.get("id")) else {
            continue;
        };
        let name = non_empty_str(obj.get("name").or_else(|| obj.get("label")))
            .unwrap_or_else(|| id.clone());
        let target_status = non_empty_str(obj.get("targetStatus").or_else(|| obj.get("to")));
        let raw_cat = non_empty_str(obj.get("targetCategory"));
        let target_category = TaskStatusCategory::from_raw_or_label(
            raw_cat.as_deref(),
            target_status.as_deref().unwrap_or(&name),
        );

        let fields = obj
            .get("fields")
            .and_then(Value::as_array)
            .map(|field_arr| {
                field_arr
                    .iter()
                    .filter_map(parse_transition_field)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        out.push(TaskTransition {
            id,
            name,
            target_status,
            target_category,
            fields,
        });
    }

    Ok(out)
}

fn parse_transition_field(val: &Value) -> Option<TransitionFieldDescriptor> {
    let obj = val.as_object()?;
    let id = non_empty_str(obj.get("id").or_else(|| obj.get("key")))?;
    let label = non_empty_str(obj.get("label").or_else(|| obj.get("name")))
        .unwrap_or_else(|| id.clone());
    let field_type = TransitionFieldType::from_raw(
        obj.get("type")
            .or_else(|| obj.get("fieldType"))
            .and_then(Value::as_str),
    );
    let required = obj
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let options = obj
        .get("options")
        .and_then(Value::as_array)
        .map(|opts| {
            opts.iter()
                .filter_map(|o| match o {
                    Value::String(s) => {
                        let t = s.trim();
                        (!t.is_empty()).then(|| TransitionFieldOption {
                            value: t.to_string(),
                            label: t.to_string(),
                        })
                    }
                    Value::Object(m) => {
                        let value = non_empty_str(
                            m.get("value")
                                .or_else(|| m.get("id"))
                                .or_else(|| m.get("name")),
                        )?;
                        let label = non_empty_str(
                            m.get("label")
                                .or_else(|| m.get("name"))
                                .or_else(|| m.get("value")),
                        )
                        .unwrap_or_else(|| value.clone());
                        Some(TransitionFieldOption { value, label })
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let default_value = non_empty_str(obj.get("defaultValue"));

    Some(TransitionFieldDescriptor {
        id,
        label,
        field_type,
        required,
        options,
        default_value,
    })
}

fn parse_transition_result(
    val: &Value,
    task_key: &str,
    transition_id: &str,
) -> Result<TransitionTaskResult, AppError> {
    if val.is_null() {
        return Ok(TransitionTaskResult {
            task_key: task_key.to_string(),
            transition_id: transition_id.to_string(),
            success: true,
            new_status_label: None,
            new_status_category: None,
            message: None,
            field_errors: BTreeMap::new(),
            task_url: None,
        });
    }
    if let Some(ok) = val.as_bool() {
        return Ok(TransitionTaskResult {
            task_key: task_key.to_string(),
            transition_id: transition_id.to_string(),
            success: ok,
            new_status_label: None,
            new_status_category: None,
            message: None,
            field_errors: BTreeMap::new(),
            task_url: None,
        });
    }

    let Some(obj) = val.as_object() else {
        return Err(AppError::invalid_input(
            "tracker.contract.transition_task",
            "Provider transitionTask returned an unexpected value.",
        ));
    };

    let success = obj.get("success").and_then(Value::as_bool).unwrap_or(true);
    let new_status_label = non_empty_str(obj.get("newStatusLabel").or_else(|| obj.get("statusLabel")));
    let new_status_category = non_empty_str(obj.get("newStatusCategory"))
        .map(|s| TaskStatusCategory::from_raw_or_label(Some(&s), new_status_label.as_deref().unwrap_or("")))
        .or_else(|| {
            new_status_label
                .as_deref()
                .map(TaskStatusCategory::infer_from_label)
        });
    let mut field_errors = BTreeMap::new();
    if let Some(fe) = obj.get("fieldErrors").and_then(Value::as_object) {
        for (k, v) in fe {
            if let Some(msg) = non_empty_str(Some(v)) {
                field_errors.insert(k.clone(), msg);
            }
        }
    }

    Ok(TransitionTaskResult {
        task_key: non_empty_str(obj.get("taskKey")).unwrap_or_else(|| task_key.to_string()),
        transition_id: non_empty_str(obj.get("transitionId"))
            .unwrap_or_else(|| transition_id.to_string()),
        success,
        new_status_label,
        new_status_category,
        message: non_empty_str(obj.get("message")),
        field_errors,
        task_url: non_empty_str(obj.get("taskUrl").or_else(|| obj.get("url"))),
    })
}

fn parse_add_comment_result(val: &Value, task_key: &str) -> Result<AddTaskCommentResult, AppError> {
    if val.is_null() {
        return Ok(AddTaskCommentResult {
            task_key: task_key.to_string(),
            comment_id: None,
            message: None,
        });
    }
    if let Some(obj) = val.as_object() {
        return Ok(AddTaskCommentResult {
            task_key: non_empty_str(obj.get("taskKey")).unwrap_or_else(|| task_key.to_string()),
            comment_id: non_empty_str(obj.get("commentId").or_else(|| obj.get("id"))),
            message: non_empty_str(obj.get("message")),
        });
    }
    Ok(AddTaskCommentResult {
        task_key: task_key.to_string(),
        comment_id: non_empty_str(Some(val)),
        message: None,
    })
}

fn parse_action_descriptors(val: &Value) -> Result<Vec<TaskActionDescriptor>, AppError> {
    let Some(arr) = val.as_array() else {
        if val.is_null() {
            return Ok(Vec::new());
        }
        return Err(AppError::invalid_input(
            "tracker.contract.get_actions",
            "Provider getActions(task, ctx) must return an array of action descriptors.",
        ));
    };

    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = non_empty_str(obj.get("id")) else {
            continue;
        };
        let label = non_empty_str(obj.get("label").or_else(|| obj.get("name")))
            .unwrap_or_else(|| id.clone());
        let description = non_empty_str(obj.get("description"));
        let requires_confirmation = obj
            .get("requiresConfirmation")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(TaskActionDescriptor {
            id,
            label,
            description,
            requires_confirmation,
        });
    }
    Ok(out)
}

fn parse_run_action_result(
    val: &Value,
    action_id: &str,
    task_key: &str,
) -> Result<RunTaskActionResult, AppError> {
    if val.is_null() {
        return Ok(RunTaskActionResult {
            action_id: action_id.to_string(),
            task_key: task_key.to_string(),
            success: true,
            message: None,
            open_url: None,
        });
    }
    if let Some(msg) = val.as_str() {
        return Ok(RunTaskActionResult {
            action_id: action_id.to_string(),
            task_key: task_key.to_string(),
            success: true,
            message: (!msg.trim().is_empty()).then(|| msg.to_string()),
            open_url: None,
        });
    }
    if let Some(obj) = val.as_object() {
        return Ok(RunTaskActionResult {
            action_id: non_empty_str(obj.get("actionId")).unwrap_or_else(|| action_id.to_string()),
            task_key: non_empty_str(obj.get("taskKey")).unwrap_or_else(|| task_key.to_string()),
            success: obj.get("success").and_then(Value::as_bool).unwrap_or(true),
            message: non_empty_str(obj.get("message")),
            open_url: non_empty_str(obj.get("openUrl").or_else(|| obj.get("url"))),
        });
    }
    Ok(RunTaskActionResult {
        action_id: action_id.to_string(),
        task_key: task_key.to_string(),
        success: true,
        message: None,
        open_url: None,
    })
}

/// JavaScript harness loaded into QuickJS before evaluating the external provider script.
///
/// Sets up:
/// - `console` (captured into Rust diagnostic buffer with secret redaction)
/// - CommonJS `module` / `exports`
/// - `ctx` (`config`, `userSettings`, `userEmail`, `project`, `http`)
/// - Legacy `v1` `ScriptHelper` global shim (`RequestData` / `ResponseReceived`)
/// - Capability auto-detection and async/sync dispatcher (`__gitquay_invoke`)
const JS_HOST_HARNESS: &str = r#"
(function (global) {
  "use strict";

  var init = JSON.parse(global.__gitquay_init_json || "{}");

  global.console = {
    log: function () {
      var parts = [];
      for (var i = 0; i < arguments.length; i++) {
        parts.push(typeof arguments[i] === "string" ? arguments[i] : JSON.stringify(arguments[i]));
      }
      global.__gitquay_log("info", parts.join(" "));
    },
    warn: function () {
      var parts = [];
      for (var i = 0; i < arguments.length; i++) {
        parts.push(typeof arguments[i] === "string" ? arguments[i] : JSON.stringify(arguments[i]));
      }
      global.__gitquay_log("warn", parts.join(" "));
    },
    error: function () {
      var parts = [];
      for (var i = 0; i < arguments.length; i++) {
        parts.push(typeof arguments[i] === "string" ? arguments[i] : JSON.stringify(arguments[i]));
      }
      global.__gitquay_log("error", parts.join(" "));
    },
  };

  function makeHttpError(appError) {
    var err = new Error((appError && appError.message) || "HTTP request failed");
    err.__gitquayAppError = appError;
    return err;
  }

  function executeHttpRequest(options) {
    if (typeof options === "string") {
      options = { url: options, method: "GET" };
    }
    if (!options || typeof options !== "object" || !options.url) {
      throw new Error("ctx.http.request requires an options object with a valid 'url'");
    }
    var raw = global.__gitquay_http_request(JSON.stringify(options));
    var envelope = JSON.parse(raw);
    if (!envelope || !envelope.ok) {
      throw makeHttpError(envelope && envelope.error);
    }
    var resp = envelope.response;
    return {
      ok: Boolean(resp.ok),
      status: resp.status,
      statusText: resp.statusText || "",
      url: resp.url || options.url,
      headers: resp.headers || {},
      body: resp.body || "",
      text: function () {
        return resp.body || "";
      },
      json: function () {
        return JSON.parse(resp.body || "null");
      },
    };
  }

  function mergeOptions(method, url, body, extra) {
    var opts = Object.assign({}, extra || {}, {
      method: method,
      url: url,
    });
    if (body !== undefined) {
      opts.body = body;
    }
    return opts;
  }

  var httpBridge = {
    request: executeHttpRequest,
    get: function (url, opts) {
      return executeHttpRequest(mergeOptions("GET", url, undefined, opts));
    },
    post: function (url, body, opts) {
      return executeHttpRequest(mergeOptions("POST", url, body, opts));
    },
    put: function (url, body, opts) {
      return executeHttpRequest(mergeOptions("PUT", url, body, opts));
    },
    patch: function (url, body, opts) {
      return executeHttpRequest(mergeOptions("PATCH", url, body, opts));
    },
    delete: function (url, opts) {
      return executeHttpRequest(mergeOptions("DELETE", url, undefined, opts));
    },
  };

  var hostCtx = {
    config: init.config || {},
    userSettings: init.userSettings || {},
    userEmail: init.userEmail || "",
    project: init.project || {},
    http: httpBridge,
  };

  global.module = { exports: {} };
  global.exports = global.module.exports;

  // Legacy v1 ScriptHelper compatibility shim (`RequestData` / `ResponseReceived`)
  var v1QueuedRequests = [];
  var v1CollectedTasks = [];

  function normalizeV1Request(reqOrUrl, method, headers, body) {
    if (typeof reqOrUrl === "string") {
      return {
        url: reqOrUrl,
        method: method || "GET",
        headers: headers || {},
        body: body !== undefined ? body : undefined,
      };
    }
    if (!reqOrUrl || typeof reqOrUrl !== "object") return null;
    var url = reqOrUrl.url || reqOrUrl.Url || reqOrUrl.URL || "";
    if (!url) return null;
    return {
      url: String(url),
      method: reqOrUrl.method || reqOrUrl.Method || "GET",
      headers: reqOrUrl.headers || reqOrUrl.Headers || {},
      query: reqOrUrl.query || reqOrUrl.Query || {},
      body: reqOrUrl.body !== undefined ? reqOrUrl.body : reqOrUrl.Body,
      auth: reqOrUrl.auth || reqOrUrl.Auth,
      timeoutMs: reqOrUrl.timeoutMs || reqOrUrl.TimeoutMs,
    };
  }

  function lookupCaseInsensitive(obj, key) {
    if (!obj || typeof obj !== "object" || !key) return undefined;
    if (Object.prototype.hasOwnProperty.call(obj, key)) return obj[key];
    var lower = String(key).toLowerCase();
    var keys = Object.keys(obj);
    for (var i = 0; i < keys.length; i++) {
      if (keys[i].toLowerCase() === lower) return obj[keys[i]];
    }
    return undefined;
  }

  var scriptHelper = {
    config: hostCtx.config,
    Config: hostCtx.config,
    userSettings: hostCtx.userSettings,
    UserSettings: hostCtx.userSettings,
    userEmail: hostCtx.userEmail,
    UserEmail: hostCtx.userEmail,
    LastResponse: null,
    GetConfig: function (key) {
      return lookupCaseInsensitive(hostCtx.config, key);
    },
    getConfig: function (key) {
      return lookupCaseInsensitive(hostCtx.config, key);
    },
    GetUserSetting: function (key) {
      return lookupCaseInsensitive(hostCtx.userSettings, key);
    },
    getUserSetting: function (key) {
      return lookupCaseInsensitive(hostCtx.userSettings, key);
    },
    GetUserEmail: function () {
      return hostCtx.userEmail;
    },
    getUserEmail: function () {
      return hostCtx.userEmail;
    },
    Base64Encode: function (text) {
      return global.btoa(String(text || ""));
    },
    base64Encode: function (text) {
      return global.btoa(String(text || ""));
    },
    Log: function (msg) {
      global.console.log(msg);
    },
    log: function (msg) {
      global.console.log(msg);
    },
    AddRequest: function (reqOrUrl, method, headers, body) {
      var norm = normalizeV1Request(reqOrUrl, method, headers, body);
      if (norm) v1QueuedRequests.push(norm);
    },
    QueueRequest: function (reqOrUrl, method, headers, body) {
      var norm = normalizeV1Request(reqOrUrl, method, headers, body);
      if (norm) v1QueuedRequests.push(norm);
    },
    Request: function (reqOrUrl, method, headers, body) {
      var norm = normalizeV1Request(reqOrUrl, method, headers, body);
      if (!norm) throw new Error("ScriptHelper.Request requires a URL");
      var res = executeHttpRequest(norm);
      scriptHelper.LastResponse = res;
      return res;
    },
    SendRequest: function (reqOrUrl, method, headers, body) {
      return scriptHelper.Request(reqOrUrl, method, headers, body);
    },
    HttpRequest: function (reqOrUrl, method, headers, body) {
      return scriptHelper.Request(reqOrUrl, method, headers, body);
    },
    AddTask: function (taskOrKey, title, branchHint, statusLabel, url) {
      if (taskOrKey && typeof taskOrKey === "object") {
        v1CollectedTasks.push(taskOrKey);
      } else if (taskOrKey) {
        v1CollectedTasks.push({
          key: String(taskOrKey),
          title: title != null ? String(title) : null,
          branchHint: branchHint != null ? String(branchHint) : null,
          statusLabel: statusLabel != null ? String(statusLabel) : "Unknown",
          url: url != null ? String(url) : null,
        });
      }
    },
    SetTasks: function (tasks) {
      if (Array.isArray(tasks)) {
        v1CollectedTasks = tasks.slice();
      }
    },
    OnTasksReceived: function (tasks) {
      if (Array.isArray(tasks)) {
        v1CollectedTasks = tasks.slice();
      }
    },
  };

  global.ScriptHelper = scriptHelper;

  function resolveProviderTarget() {
    var exp = global.module && global.module.exports;
    if (exp && typeof exp === "object" && exp.default && typeof exp.default === "object") {
      exp = exp.default;
    }
    return exp && typeof exp === "object" ? exp : {};
  }

  function resolveFn(name, aliases) {
    var target = resolveProviderTarget();
    var names = [name].concat(aliases || []);
    for (var i = 0; i < names.length; i++) {
      var candidate = names[i];
      if (typeof target[candidate] === "function") {
        return target[candidate];
      }
      if (typeof global[candidate] === "function") {
        return global[candidate];
      }
    }
    return null;
  }

  function detectCapabilities() {
    var hasV2Fetch = Boolean(resolveFn("fetchTasks"));
    var hasV1 =
      !hasV2Fetch &&
      Boolean(resolveFn("RequestData", ["requestData"]) || resolveFn("ResponseReceived", ["responseReceived"]));

    var baseUrl =
      lookupCaseInsensitive(hostCtx.config, "baseUrl") ||
      lookupCaseInsensitive(hostCtx.config, "url") ||
      lookupCaseInsensitive(hostCtx.config, "jiraUrl");

    return {
      contractVersion: hasV1 ? "V1_SHIM" : "V2",
      fetchTasks: hasV2Fetch || hasV1,
      getTaskUrlForBranch:
        Boolean(resolveFn("getTaskUrlForBranch", ["GetTaskUrlForBranch", "GetTaskUrl"])) ||
        (hasV1 && Boolean(baseUrl)),
      getTaskDetails: Boolean(resolveFn("getTaskDetails")),
      getTransitions: Boolean(resolveFn("getTransitions")),
      transitionTask: Boolean(resolveFn("transitionTask")),
      addComment: Boolean(resolveFn("addComment")),
      getBranchNameForTask: Boolean(resolveFn("getBranchNameForTask")),
      getCommitPrefix: Boolean(resolveFn("getCommitPrefix")),
      getActions: Boolean(resolveFn("getActions")),
      runAction: Boolean(resolveFn("runAction")),
    };
  }

  function executeV1FetchTasks() {
    v1QueuedRequests = [];
    v1CollectedTasks = [];

    var reqFn = resolveFn("RequestData", ["requestData"]);
    var respFn = resolveFn("ResponseReceived", ["responseReceived"]);

    if (!reqFn && !respFn) {
      throw new Error("Legacy v1 provider must define RequestData and/or ResponseReceived");
    }

    var reqResult = reqFn ? reqFn(scriptHelper, hostCtx) : null;
    var requests = v1QueuedRequests.slice();

    if (typeof reqResult === "string") {
      requests.push(normalizeV1Request(reqResult));
    } else if (Array.isArray(reqResult)) {
      for (var i = 0; i < reqResult.length; i++) {
        var normItem = normalizeV1Request(reqResult[i]);
        if (normItem) requests.push(normItem);
      }
    } else if (reqResult && typeof reqResult === "object") {
      var single = normalizeV1Request(reqResult);
      if (single) requests.push(single);
    }

    for (var r = 0; r < requests.length; r++) {
      var req = requests[r];
      if (!req) continue;
      var httpRes = executeHttpRequest(req);
      scriptHelper.LastResponse = httpRes;
      if (respFn) {
        var parsed = respFn(httpRes.body, httpRes.status, httpRes, scriptHelper);
        if (Array.isArray(parsed)) {
          for (var t = 0; t < parsed.length; t++) {
            v1CollectedTasks.push(parsed[t]);
          }
        } else if (parsed && typeof parsed === "object" && Array.isArray(parsed.tasks)) {
          for (var k = 0; k < parsed.tasks.length; k++) {
            v1CollectedTasks.push(parsed.tasks[k]);
          }
        }
      }
    }

    return v1CollectedTasks;
  }

  function fallbackV1TaskUrlForBranch(branchName) {
    var baseUrl =
      lookupCaseInsensitive(hostCtx.config, "baseUrl") ||
      lookupCaseInsensitive(hostCtx.config, "url") ||
      lookupCaseInsensitive(hostCtx.config, "jiraUrl");
    if (!baseUrl || typeof branchName !== "string") return null;
    var m = /(?:^|[^A-Za-z0-9])([A-Za-z][A-Za-z0-9_]+-\d+)(?:$|[^A-Za-z0-9])/.exec(branchName);
    if (!m) return null;
    return String(baseUrl).replace(/\/+$/, "") + "/browse/" + encodeURIComponent(m[1].toUpperCase());
  }

  function unsupportedError(name) {
    var err = new Error("Task tracker provider does not implement optional capability '" + name + "'.");
    err.__gitquayUnsupported = true;
    return err;
  }

  function serializeError(err) {
    if (err && typeof err === "object" && err.__gitquayAppError) {
      return { ok: false, appError: err.__gitquayAppError };
    }
    return {
      ok: false,
      unsupported: Boolean(err && err.__gitquayUnsupported),
      message: err && err.message ? String(err.message) : String(err),
      stack: err && err.stack ? String(err.stack) : null,
    };
  }

  function dispatch(opName, args) {
    var caps = detectCapabilities();

    if (opName === "inspectCapabilities") {
      return caps;
    }

    if (opName === "fetchTasks") {
      var fn = resolveFn("fetchTasks");
      if (fn) {
        var res = fn(hostCtx);
        if (res && typeof res.then === "function") {
          return res.then(function (tasks) {
            return { capabilities: caps, tasks: tasks };
          });
        }
        return { capabilities: caps, tasks: res };
      }
      if (caps.contractVersion === "V1_SHIM") {
        return { capabilities: caps, tasks: executeV1FetchTasks() };
      }
      throw new Error("Task tracker provider must export fetchTasks(ctx) or v1 RequestData/ResponseReceived");
    }

    if (opName === "getTaskUrlForBranch") {
      var urlFn = resolveFn("getTaskUrlForBranch", ["GetTaskUrlForBranch", "GetTaskUrl"]);
      if (urlFn) {
        return urlFn(args.branchName, hostCtx);
      }
      if (caps.contractVersion === "V1_SHIM") {
        return fallbackV1TaskUrlForBranch(args.branchName);
      }
      return null;
    }

    if (opName === "getTaskDetails") {
      var detailsFn = resolveFn("getTaskDetails");
      if (!detailsFn) throw unsupportedError("getTaskDetails");
      return detailsFn(args.key, hostCtx);
    }

    if (opName === "getTransitions") {
      var trFn = resolveFn("getTransitions");
      if (!trFn) throw unsupportedError("getTransitions");
      return trFn(args.key, hostCtx);
    }

    if (opName === "transitionTask") {
      var execTrFn = resolveFn("transitionTask");
      if (!execTrFn) throw unsupportedError("transitionTask");
      return execTrFn(args.key, args.transitionId, args.fields || {}, hostCtx);
    }

    if (opName === "addComment") {
      var commentFn = resolveFn("addComment");
      if (!commentFn) throw unsupportedError("addComment");
      return commentFn(args.key, args.text, hostCtx);
    }

    if (opName === "getBranchNameForTask") {
      var branchFn = resolveFn("getBranchNameForTask");
      if (!branchFn) return null;
      return branchFn(args.task, hostCtx);
    }

    if (opName === "getCommitPrefix") {
      var prefixFn = resolveFn("getCommitPrefix");
      if (!prefixFn) return null;
      return prefixFn(args.branchName, args.task || null, hostCtx);
    }

    if (opName === "getActions") {
      var actionsFn = resolveFn("getActions");
      if (!actionsFn) return [];
      return actionsFn(args.task, hostCtx);
    }

    if (opName === "runAction") {
      var runFn = resolveFn("runAction");
      if (!runFn) throw unsupportedError("runAction");
      return runFn(args.actionId, args.task, hostCtx);
    }

    throw new Error("Unknown task tracker host operation: " + opName);
  }

  global.__gitquay_invoke = function (opName, argsJson) {
    global.__gitquay_outcome = null;
    try {
      var parsedArgs = argsJson ? JSON.parse(argsJson) : {};
      var res = dispatch(opName, parsedArgs);
      if (res && typeof res.then === "function") {
        res.then(
          function (val) {
            global.__gitquay_outcome = JSON.stringify({
              ok: true,
              value: val === undefined ? null : val,
            });
          },
          function (err) {
            global.__gitquay_outcome = JSON.stringify(serializeError(err));
          },
        );
      } else {
        global.__gitquay_outcome = JSON.stringify({
          ok: true,
          value: res === undefined ? null : res,
        });
      }
    } catch (err) {
      global.__gitquay_outcome = JSON.stringify(serializeError(err));
    }
  };
})(globalThis);
"#;
