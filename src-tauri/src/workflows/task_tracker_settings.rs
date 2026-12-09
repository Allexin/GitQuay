//! Per-repository Task Tracker settings workflows (`docs/SPECIFICATION.md` §§8, 9.2).
//!
//! Reads provider metadata and declared `userSettings` fields from `<Repo>/gitquay.json`
//! (with `<Repo>/dgs.json` and `.git/gitquay/config.cached.json` fallbacks), persists
//! non-secret user values and proxy URL in `.git/gitquay/state.json`, and stores all
//! secret fields and proxy passwords exclusively in the OS Keyring (`SecretStore`) —
//! never plaintext on disk and never echoed back over IPC.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::config::{
    load_repo_config, load_repo_state, save_repo_state, validate_proxy_url, ProxyConfig,
    RepoConfigSource, TaskTrackerConfig,
};
use crate::error::AppError;
use crate::platform::keyring::{SecretManager, SecretStore, DEFAULT_KEYRING_SERVICE};
use crate::project::BackgroundOperation;
use crate::tracker::{
    collect_allowed_origins, compute_trust_fingerprint, describe_trust_mismatch,
    has_saved_tracker_secrets, resolve_provider_script, ProviderScriptSource,
};
use crate::workflows::commit_revert::WorkflowContext;

/// Single user-configurable task tracker setting field declared by the repository config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTrackerSettingField {
    pub key: String,
    pub label: String,
    pub secret: bool,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    /// Current non-secret value (always `None` when `secret == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `true` when `secret == true` and a value is currently stored in the OS Keyring.
    pub has_secret: bool,
}

/// Read-only provider metadata loaded from `<Repo>/gitquay.json` (or `dgs.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTrackerProviderInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help_url: Option<String>,
    #[serde(default)]
    pub config_summary: BTreeMap<String, String>,
}

/// Aggregated repository task tracker configuration and persisted user settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTrackerSettingsResponse {
    pub project_id: String,
    pub config_source: RepoConfigSource,
    pub is_configured: bool,
    pub provider: TaskTrackerProviderInfo,
    pub fields: Vec<TaskTrackerSettingField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyConfig>,
    pub has_proxy_password: bool,
    /// `true` when the active provider script & destination are currently approved for credentials/execution.
    #[serde(default)]
    pub trust_approved: bool,
    /// `true` when explicit user approval is required (repo-local script or saved Keyring secrets).
    #[serde(default)]
    pub trust_requires_approval: bool,
    /// User-facing explanation when approval is missing or was invalidated by a script/destination change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_reason: Option<String>,
    /// Resolved provider script provenance (`REPO_LOCAL`, `APP_DIR`, `BUNDLED`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_script_source: Option<ProviderScriptSource>,
    /// SHA-256 hex digest of the currently resolved provider script on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_script_sha256: Option<String>,
    /// Primary normalized destination origin extracted from `gitquay.json` / `dgs.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_destination_origin: Option<String>,
    /// Complete sorted list of normalized HTTP/HTTPS origins that will be approved for outbound requests.
    #[serde(default)]
    pub resolved_allowed_origins: Vec<String>,
}

/// Request payload for persisting per-repository task tracker user settings and secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SaveTaskTrackerSettingsRequest {
    pub project_id: String,
    /// Non-secret user setting values persisted to `.git/gitquay/state.json`.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    /// Secret field updates persisted strictly to the OS Keyring:
    /// - key absent: leave existing secret untouched
    /// - `Some(non_empty)`: store/overwrite in OS Keyring
    /// - `Some("")` or `None`: delete from OS Keyring
    #[serde(default)]
    pub secret_updates: BTreeMap<String, Option<String>>,
    /// Optional proxy configuration (`None` clears proxy in `.git/gitquay/state.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyConfig>,
    /// Optional proxy password update:
    /// - `None`: leave existing proxy password untouched
    /// - `Some(non_empty)`: store/overwrite in OS Keyring
    /// - `Some("")`: delete from OS Keyring
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_password: Option<String>,
}

fn format_config_value(val: &Value) -> String {
    match val {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => val.to_string(),
    }
}

fn build_provider_info(tracker: Option<&TaskTrackerConfig>) -> TaskTrackerProviderInfo {
    let Some(cfg) = tracker else {
        return TaskTrackerProviderInfo::default();
    };
    let mut summary = BTreeMap::new();
    for (k, v) in &cfg.config {
        summary.insert(k.clone(), format_config_value(v));
    }
    TaskTrackerProviderInfo {
        provider_type: cfg.provider_type.clone(),
        help_url: cfg.help_url.clone(),
        config_summary: summary,
    }
}

fn read_tracker_settings_snapshot<S: SecretStore + ?Sized>(
    project_id: &str,
    repo_root: &std::path::Path,
    git_dir: &std::path::Path,
    secret_store: &S,
    app_dir: Option<&std::path::Path>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let loaded_config = load_repo_config(repo_root, git_dir)?;
    let state = load_repo_state(git_dir)?;

    let tracker = loaded_config.config.task_tracker.as_ref();
    let provider = build_provider_info(tracker);
    let is_configured = tracker
        .map(|t| {
            t.provider_type
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
                || !t.user_settings.is_empty()
                || !t.config.is_empty()
        })
        .unwrap_or(false);

    let mut fields = Vec::new();
    let mut seen_keys = HashSet::new();

    if let Some(cfg) = tracker {
        for decl in &cfg.user_settings {
            let key = decl.key.trim();
            if key.is_empty() || !seen_keys.insert(key.to_string()) {
                continue;
            }
            let label = decl
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key)
                .to_string();

            if decl.secret {
                let account = SecretManager::<crate::platform::keyring::OsKeyringStore>::tracker_secret_account(
                    project_id,
                    key,
                );
                let has_secret = secret_store
                    .get_secret(DEFAULT_KEYRING_SERVICE, &account)?
                    .is_some();
                fields.push(TaskTrackerSettingField {
                    key: key.to_string(),
                    label,
                    secret: true,
                    required: decl.required,
                    default_value: None,
                    value: None,
                    has_secret,
                });
            } else {
                let value = state
                    .task_tracker_settings
                    .get(key)
                    .cloned()
                    .or_else(|| decl.default_value.clone());
                fields.push(TaskTrackerSettingField {
                    key: key.to_string(),
                    label,
                    secret: false,
                    required: decl.required,
                    default_value: decl.default_value.clone(),
                    value,
                    has_secret: false,
                });
            }
        }
    }

    let proxy_account =
        SecretManager::<crate::platform::keyring::OsKeyringStore>::proxy_password_account(
            project_id,
        );
    let has_proxy_password = secret_store
        .get_secret(DEFAULT_KEYRING_SERVICE, &proxy_account)?
        .is_some();

    let mut trust_approved = true;
    let mut trust_requires_approval = false;
    let mut trust_reason = None;
    let mut resolved_script_source = None;
    let mut resolved_script_sha256 = None;
    let mut resolved_destination_origin = None;
    let mut resolved_allowed_origins = Vec::new();

    if let (Some(cfg), Some(dir)) = (tracker, app_dir) {
        if let Some(raw_type) = cfg
            .provider_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(resolved) = resolve_provider_script(raw_type, repo_root, dir) {
                let current = compute_trust_fingerprint(&resolved, cfg);
                let current_origins = collect_allowed_origins(&current);
                resolved_script_source = Some(resolved.source);
                resolved_script_sha256 = Some(current.script_sha256.clone());
                resolved_destination_origin = current.destination_origin.clone();
                resolved_allowed_origins = current_origins.clone();
                let has_secrets = has_saved_tracker_secrets(project_id, cfg, &state, secret_store)?;
                let needs_approval =
                    resolved.source == ProviderScriptSource::RepoLocal || has_secrets;
                if needs_approval {
                    trust_requires_approval = true;
                    if has_secrets && current_origins.is_empty() {
                        trust_approved = false;
                        trust_reason = Some(describe_trust_mismatch(
                            state.task_tracker_trust.as_ref(),
                            &current,
                            has_secrets,
                        ));
                    } else if state.task_tracker_trust.as_ref() == Some(&current) {
                        trust_approved = true;
                    } else {
                        trust_approved = false;
                        trust_reason = Some(describe_trust_mismatch(
                            state.task_tracker_trust.as_ref(),
                            &current,
                            has_secrets,
                        ));
                    }
                }
            }
        }
    }

    Ok(TaskTrackerSettingsResponse {
        project_id: project_id.to_string(),
        config_source: loaded_config.source,
        is_configured,
        provider,
        fields,
        proxy: state.task_tracker_proxy,
        has_proxy_password,
        trust_approved,
        trust_requires_approval,
        trust_reason,
        resolved_script_source,
        resolved_script_sha256,
        resolved_destination_origin,
        resolved_allowed_origins,
    })
}

/// Loads the repository's Task Tracker provider info, declared `userSettings` fields,
/// persisted non-secret values (`.git/gitquay/state.json`), and OS Keyring secret presence flags.
pub async fn get_task_tracker_settings(
    ctx: &WorkflowContext,
    secret_store: std::sync::Arc<dyn SecretStore>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    get_task_tracker_settings_with_app_dir(ctx, secret_store, None).await
}

/// Loads the repository's Task Tracker settings along with resolved script trust state.
pub async fn get_task_tracker_settings_with_app_dir(
    ctx: &WorkflowContext,
    secret_store: std::sync::Arc<dyn SecretStore>,
    app_dir: Option<&std::path::Path>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let repo_root = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let app_dir_owned = app_dir.map(std::path::Path::to_path_buf);

    ctx.handle
        .run_background(BackgroundOperation::TrackerQuery, move |_cancel| async move {
            read_tracker_settings_snapshot(
                &project_id,
                &repo_root,
                &git_dir,
                secret_store.as_ref(),
                app_dir_owned.as_deref(),
            )
        })
        .await
}

/// Persists non-secret task tracker user settings & proxy config into `.git/gitquay/state.json`
/// and stores/deletes secret fields & proxy passwords exclusively in the OS Keyring (`SecretStore`).
///
/// Captures prior `state.json` and keyring values before mutating so any mid-save keyring or
/// readback failure rolls back previously applied state and credentials cleanly.
pub async fn save_task_tracker_settings(
    ctx: &WorkflowContext,
    request: &SaveTaskTrackerSettingsRequest,
    secret_store: std::sync::Arc<dyn SecretStore>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    save_task_tracker_settings_with_app_dir(ctx, request, secret_store, None).await
}

/// Persists task tracker settings and secrets without recording trust approval.
///
/// Explicit provider & destination approval is kept separate (`approve_task_tracker_trust`) so
/// saving a first credential always surfaces the complete script fingerprint and allowed origins
/// for user review before credentials are released to any provider script.
pub async fn save_task_tracker_settings_with_app_dir(
    ctx: &WorkflowContext,
    request: &SaveTaskTrackerSettingsRequest,
    secret_store: std::sync::Arc<dyn SecretStore>,
    app_dir: Option<&std::path::Path>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let repo_root = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let app_dir_owned = app_dir.map(std::path::Path::to_path_buf);
    let req = request.clone();

    ctx.handle
        .with_repo_state_lock(move || async move {
                let loaded_config = load_repo_config(&repo_root, &git_dir)?;
                let original_state = load_repo_state(&git_dir)?;
                let mut new_state = original_state.clone();

                // Identify all declared secret keys so they are NEVER persisted in plaintext state.json.
                let mut secret_keys: HashSet<String> = HashSet::new();
                if let Some(ref tracker) = loaded_config.config.task_tracker {
                    for decl in &tracker.user_settings {
                        if decl.secret {
                            let k = decl.key.trim();
                            if !k.is_empty() {
                                secret_keys.insert(k.to_string());
                            }
                        }
                    }
                }
                for key in req.secret_updates.keys() {
                    let k = key.trim();
                    if !k.is_empty() {
                        secret_keys.insert(k.to_string());
                    }
                }

                // Update non-secret values in `.git/gitquay/state.json` (never writing secret keys).
                for (raw_key, raw_val) in &req.values {
                    let key = raw_key.trim();
                    if key.is_empty() || secret_keys.contains(key) {
                        continue;
                    }
                    let val = raw_val.trim();
                    if val.is_empty() {
                        new_state.task_tracker_settings.remove(key);
                    } else {
                        new_state
                            .task_tracker_settings
                            .insert(key.to_string(), val.to_string());
                    }
                }
                // Defensively strip any secret key that might have existed in legacy state.
                for sk in &secret_keys {
                    new_state.task_tracker_settings.remove(sk);
                }

                // Normalize & pre-validate proxy config before any mutations.
                new_state.task_tracker_proxy = req.proxy.and_then(|p| {
                    let url = p.url.trim().to_string();
                    if url.is_empty() {
                        None
                    } else {
                        let username = p
                            .username
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        Some(ProxyConfig { url, username })
                    }
                });
                if let Some(ref proxy) = new_state.task_tracker_proxy {
                    validate_proxy_url(&proxy.url, "config.repo_state.validate_proxy")?;
                }

                // Plan all OS Keyring mutations and snapshot their prior values before mutating anything.
                let mut planned_keyring_ops: Vec<(String, Option<String>, Option<String>)> =
                    Vec::new();
                for (raw_key, maybe_secret) in &req.secret_updates {
                    let key = raw_key.trim();
                    if key.is_empty() {
                        continue;
                    }
                    let account =
                        SecretManager::<crate::platform::keyring::OsKeyringStore>::tracker_secret_account(
                            &project_id,
                            key,
                        );
                    let prior = secret_store.get_secret(DEFAULT_KEYRING_SERVICE, &account)?;
                    let desired = maybe_secret
                        .as_deref()
                        .filter(|val| !val.is_empty())
                        .map(ToOwned::to_owned);
                    planned_keyring_ops.push((account, prior, desired));
                }

                let proxy_account =
                    SecretManager::<crate::platform::keyring::OsKeyringStore>::proxy_password_account(
                        &project_id,
                    );
                if let Some(pw) = req.proxy_password.as_deref() {
                    if new_state.task_tracker_proxy.is_some() || pw.is_empty() {
                        let prior =
                            secret_store.get_secret(DEFAULT_KEYRING_SERVICE, &proxy_account)?;
                        let desired = if pw.is_empty() {
                            None
                        } else {
                            Some(pw.to_string())
                        };
                        planned_keyring_ops.push((proxy_account, prior, desired));
                    }
                }

                let rollback_all =
                    |mut err: AppError,
                     state_written: bool,
                     applied: &[(String, Option<String>)]|
                     -> AppError {
                        let mut rollback_issues: Vec<String> = Vec::new();
                        for (account, prior) in applied.iter().rev() {
                            let res = match prior.as_deref() {
                                Some(old_val) => secret_store.set_secret(
                                    DEFAULT_KEYRING_SERVICE,
                                    account,
                                    old_val,
                                ),
                                None => secret_store
                                    .delete_secret(DEFAULT_KEYRING_SERVICE, account)
                                    .map(|_| ()),
                            };
                            if let Err(rb_err) = res {
                                rollback_issues.push(format!(
                                    "failed to restore keyring entry '{account}': {}",
                                    rb_err.message
                                ));
                            }
                        }
                        if state_written {
                            if let Err(rb_err) = save_repo_state(&git_dir, &original_state) {
                                rollback_issues.push(format!(
                                    "failed to restore state.json: {}",
                                    rb_err.message
                                ));
                            }
                        }
                        if !rollback_issues.is_empty() {
                            err.message = format!(
                                "{} (Rollback warnings: {})",
                                err.message,
                                rollback_issues.join("; ")
                            );
                        }
                        err
                    };

                // 1. Persist repo-local state.json.
                save_repo_state(&git_dir, &new_state)?;

                // 2. Apply planned keyring updates with transactional rollback on failure.
                let mut applied_keyring: Vec<(String, Option<String>)> = Vec::new();
                for (account, prior, desired) in planned_keyring_ops {
                    let apply_res = match desired.as_deref() {
                        Some(val) => {
                            secret_store.set_secret(DEFAULT_KEYRING_SERVICE, &account, val)
                        }
                        None => secret_store
                            .delete_secret(DEFAULT_KEYRING_SERVICE, &account)
                            .map(|_| ()),
                    };
                    if let Err(err) = apply_res {
                        return Err(rollback_all(err, true, &applied_keyring));
                    }
                    applied_keyring.push((account, prior));
                }

                // 3. Re-read verified snapshot; roll back if verification fails.
                match read_tracker_settings_snapshot(
                    &project_id,
                    &repo_root,
                    &git_dir,
                    secret_store.as_ref(),
                    app_dir_owned.as_deref(),
                ) {
                    Ok(snapshot) => Ok(snapshot),
                    Err(err) => Err(rollback_all(err, true, &applied_keyring)),
                }
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::*;
    use crate::adapter::{AdapterRegistry, ProjectContext};
    use crate::config::repo_state_path;
    use crate::git::{GitCommand, GitRunner};
    use crate::platform::keyring::InMemorySecretStore;
    use crate::project::{FsWatcherConfig, ProjectActorConfig, ProjectManager, RemotePollConfig};

    async fn setup_repo_ctx(project_id: &str) -> (TempDir, ProjectManager, WorkflowContext) {
        let dir = TempDir::new().expect("tempdir should be created");
        let git = GitRunner::resolve_default(None)
            .await
            .expect("git should resolve");
        git.run(GitCommand::new("init").cwd(dir.path()).stage("test.init"))
            .await
            .expect("git init should succeed");
        let pm = ProjectManager::new();
        let handle = pm
            .open_project(ProjectActorConfig {
                project_id: project_id.to_string(),
                repo_path: dir.path().to_path_buf(),
                git_dirs: None,
                git_runner: git,
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open_project should succeed");
        let mut proj_ctx = ProjectContext::new(dir.path());
        proj_ctx.project_id = project_id.to_string();
        proj_ctx.project_name = "TestProj".to_string();
        proj_ctx.adapter_id = "generic".to_string();
        let ctx = WorkflowContext::new(
            handle,
            proj_ctx,
            Arc::new(AdapterRegistry::with_defaults()),
        );
        (dir, pm, ctx)
    }

    #[tokio::test]
    async fn loads_repo_tracker_config_and_persists_non_secret_vs_keyring_secrets() {
        let (dir, _pm, ctx) = setup_repo_ctx("proj-tracker").await;
        let secrets = Arc::new(InMemorySecretStore::new());

        fs::write(
            dir.path().join("gitquay.json"),
            r#"{
              "version": 1,
              "taskTracker": {
                "type": "jira",
                "helpUrl": "https://docs.studio.dev/jira",
                "config": {
                  "baseUrl": "https://jira.studio.dev",
                  "projectKey": "PROJ"
                },
                "userSettings": [
                  { "key": "email", "label": "Jira Email", "secret": false, "required": true },
                  { "key": "apiToken", "label": "API Token", "secret": true, "required": true }
                ]
              }
            }"#,
        )
        .expect("gitquay.json should be written");

        let initial = get_task_tracker_settings(&ctx, secrets.clone())
            .await
            .expect("initial load should succeed");
        assert!(initial.is_configured);
        assert_eq!(initial.config_source, RepoConfigSource::GitQuayJson);
        assert_eq!(initial.provider.provider_type.as_deref(), Some("jira"));
        assert_eq!(
            initial.provider.config_summary.get("baseUrl").map(String::as_str),
            Some("https://jira.studio.dev")
        );
        assert_eq!(initial.fields.len(), 2);
        assert!(!initial.fields[1].has_secret);

        // Save non-secret email + secret apiToken + proxy + proxy password
        let mut values = BTreeMap::new();
        values.insert("email".to_string(), "allex@studio.dev".to_string());
        // Even if caller mistakenly puts secret key into `values`, backend must NOT write it to state.json
        values.insert("apiToken".to_string(), "should-never-hit-disk".to_string());

        let mut secret_updates = BTreeMap::new();
        secret_updates.insert("apiToken".to_string(), Some("super-secret-token".to_string()));

        let saved = save_task_tracker_settings(
            &ctx,
            &SaveTaskTrackerSettingsRequest {
                project_id: "proj-tracker".to_string(),
                values,
                secret_updates,
                proxy: Some(ProxyConfig {
                    url: "http://proxy.studio.dev:8080".to_string(),
                    username: Some("proxyuser".to_string()),
                }),
                proxy_password: Some("proxy-secret-pass".to_string()),
            },
            secrets.clone(),
        )
        .await
        .expect("save should succeed");

        assert_eq!(saved.fields[0].value.as_deref(), Some("allex@studio.dev"));
        assert_eq!(saved.fields[1].value, None);
        assert!(saved.fields[1].has_secret);
        assert_eq!(
            saved.proxy.as_ref().map(|p| p.url.as_str()),
            Some("http://proxy.studio.dev:8080")
        );
        assert!(saved.has_proxy_password);

        // Verify disk state.json contains email & proxy URL, and ZERO secrets
        let raw_state = fs::read_to_string(repo_state_path(ctx.handle.git_dir()))
            .expect("state.json should exist");
        assert!(raw_state.contains("allex@studio.dev"));
        assert!(raw_state.contains("http://proxy.studio.dev:8080"));
        assert!(!raw_state.contains("super-secret-token"));
        assert!(!raw_state.contains("should-never-hit-disk"));
        assert!(!raw_state.contains("proxy-secret-pass"));

        // Verify secrets exist in keyring store
        let token_acct =
            SecretManager::<crate::platform::keyring::OsKeyringStore>::tracker_secret_account(
                "proj-tracker",
                "apiToken",
            );
        assert_eq!(
            secrets
                .get_secret(DEFAULT_KEYRING_SERVICE, &token_acct)
                .unwrap()
                .as_deref(),
            Some("super-secret-token")
        );

        // Re-read settings and confirm persistence across reopen
        let reopened = get_task_tracker_settings(&ctx, secrets.clone())
            .await
            .expect("reopen should succeed");
        assert_eq!(reopened.fields[0].value.as_deref(), Some("allex@studio.dev"));
        assert_eq!(reopened.fields[1].value, None);
        assert!(reopened.fields[1].has_secret);
        assert!(reopened.has_proxy_password);

        // Delete secret by passing Some("")
        let mut clear_secret = BTreeMap::new();
        clear_secret.insert("apiToken".to_string(), Some(String::new()));
        let after_clear = save_task_tracker_settings(
            &ctx,
            &SaveTaskTrackerSettingsRequest {
                project_id: "proj-tracker".to_string(),
                values: BTreeMap::from([("email".to_string(), "allex@studio.dev".to_string())]),
                secret_updates: clear_secret,
                proxy: None,
                proxy_password: Some(String::new()),
            },
            secrets.clone(),
        )
        .await
        .expect("clear secret should succeed");
        assert!(!after_clear.fields[1].has_secret);
        assert!(!after_clear.has_proxy_password);
    }

    #[tokio::test]
    async fn rolls_back_state_and_earlier_keyring_writes_when_later_keyring_write_fails() {
        use std::sync::Mutex;

        /// SecretStore wrapper that fails a specific account on `set_secret` to simulate a
        /// mid-save OS Keyring error after an earlier credential and `state.json` succeeded.
        struct FailOnAccountSecretStore {
            inner: InMemorySecretStore,
            fail_account_substr: Mutex<Option<String>>,
        }

        impl SecretStore for FailOnAccountSecretStore {
            fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), AppError> {
                if let Some(ref needle) = *self.fail_account_substr.lock().unwrap() {
                    if account.contains(needle) {
                        return Err(AppError::keyring(
                            "keyring.set",
                            format!("Simulated OS keyring failure for '{account}'"),
                        ));
                    }
                }
                self.inner.set_secret(service, account, secret)
            }

            fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, AppError> {
                self.inner.get_secret(service, account)
            }

            fn delete_secret(&self, service: &str, account: &str) -> Result<bool, AppError> {
                self.inner.delete_secret(service, account)
            }
        }

        let (dir, _pm, ctx) = setup_repo_ctx("proj-rollback").await;
        let store = Arc::new(FailOnAccountSecretStore {
            inner: InMemorySecretStore::new(),
            fail_account_substr: Mutex::new(None),
        });

        fs::write(
            dir.path().join("gitquay.json"),
            r#"{
              "version": 1,
              "taskTracker": {
                "type": "jira",
                "userSettings": [
                  { "key": "email", "label": "Jira Email", "secret": false },
                  { "key": "apiToken", "label": "API Token", "secret": true },
                  { "key": "secondToken", "label": "Second Token", "secret": true }
                ]
              }
            }"#,
        )
        .expect("gitquay.json should be written");

        // Seed initial committed state + secret
        save_task_tracker_settings(
            &ctx,
            &SaveTaskTrackerSettingsRequest {
                project_id: "proj-rollback".to_string(),
                values: BTreeMap::from([("email".to_string(), "old@studio.dev".to_string())]),
                secret_updates: BTreeMap::from([(
                    "apiToken".to_string(),
                    Some("old-token".to_string()),
                )]),
                proxy: Some(ProxyConfig {
                    url: "http://old-proxy.studio.dev:8080".to_string(),
                    username: None,
                }),
                proxy_password: Some("old-proxy-pw".to_string()),
            },
            store.clone(),
        )
        .await
        .expect("seed save should succeed");

        // Now fail on `secondToken` AFTER `state.json` AND `apiToken` have already been updated!
        *store.fail_account_substr.lock().unwrap() = Some("secondToken".to_string());

        let err = save_task_tracker_settings(
            &ctx,
            &SaveTaskTrackerSettingsRequest {
                project_id: "proj-rollback".to_string(),
                values: BTreeMap::from([("email".to_string(), "new@studio.dev".to_string())]),
                secret_updates: BTreeMap::from([
                    ("apiToken".to_string(), Some("new-token-should-rollback".to_string())),
                    ("secondToken".to_string(), Some("triggers-failure".to_string())),
                ]),
                proxy: Some(ProxyConfig {
                    url: "http://new-proxy.studio.dev:9090".to_string(),
                    username: Some("newuser".to_string()),
                }),
                proxy_password: Some("new-proxy-pw".to_string()),
            },
            store.clone(),
        )
        .await
        .expect_err("mid-save keyring error must fail the save");

        assert_eq!(err.category, crate::error::ErrorCategory::Keyring);

        // Disable fault injection and verify BOTH state.json AND earlier keyring entry were restored!
        *store.fail_account_substr.lock().unwrap() = None;

        let after = get_task_tracker_settings(&ctx, store.clone())
            .await
            .expect("read after rollback should succeed");
        assert_eq!(after.fields[0].value.as_deref(), Some("old@studio.dev"));
        assert_eq!(
            after.proxy.as_ref().map(|p| p.url.as_str()),
            Some("http://old-proxy.studio.dev:8080")
        );
        assert!(after.fields[1].has_secret);
        assert!(!after.fields[2].has_secret);

        let token_acct =
            SecretManager::<crate::platform::keyring::OsKeyringStore>::tracker_secret_account(
                "proj-rollback",
                "apiToken",
            );
        assert_eq!(
            store
                .get_secret(DEFAULT_KEYRING_SERVICE, &token_acct)
                .unwrap()
                .as_deref(),
            Some("old-token"),
            "earlier keyring mutation must be rolled back to its prior value"
        );
    }
}
