//! Integration tests for the GitQuay MCP server (`gitquay mcp`), authenticated localhost GUI IPC
//! bridge, read-only inspection tools, and Human-in-the-Loop interactive UI flows.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::config::{
    load_app_settings, save_app_settings, save_projects_registry, ConfigPaths, McpSettings,
    McpTaskActionPolicy, ProjectEntry, ProjectsRegistry,
};
use crate::git::{GitCommand, GitRunner};
use crate::mcp::discovery::{
    constant_time_eq, generate_ipc_token, read_mcp_ipc_file, remove_mcp_ipc_file_if_owned,
    write_mcp_ipc_file_private,
};
use crate::mcp::ipc_bridge::{
    McpIpcClient, McpIpcServer, McpIpcServerConfig, McpToolDispatcher, McpUiCancelSink,
    McpUiRequestSink, McpWindowFocusHook,
};
use crate::mcp::stdio::serve_mcp_stdio;
use crate::mcp::tools::{
    DesktopMcpDispatcher, TOOL_ADD_TASK_COMMENT, TOOL_GET_BRANCH_NAMING_RULES, TOOL_GET_STATUS,
    TOOL_GET_TASK_DETAILS, TOOL_GET_WORLD_PARTITION_INFO, TOOL_LIST_PROJECTS, TOOL_LIST_TASKS,
    TOOL_PREPARE_COMMIT, TOOL_PREPARE_CREATE_BRANCH, TOOL_SHOW_DIFF, TOOL_TRANSITION_TASK,
    WP_EDITOR_BATCH_SIZE,
};
use crate::mcp::types::{
    McpAddCommentStatus, McpCommitStatus, McpCreateBranchStatus, McpIpcEndpointInfo, McpIpcRequest,
    McpIpcRequestKind, McpIpcResponse, McpSimpleActionStatus, McpTransitionTaskStatus,
    McpUiCancelledEvent, McpUiOutcome, McpUiRequestEvent, McpUiRequestPayload,
    MCP_IPC_SCHEMA_VERSION,
};
use crate::platform::keyring::{InMemorySecretStore, SecretStore};
use crate::tracker::{
    approve_task_tracker_trust, ApproveTaskTrackerTrustRequest, ProviderScriptSource,
    TaskStatusCategory, TrackerTrustFingerprint,
};
use crate::ue_plugin::{UePluginServiceConfig, UE_PLUGIN_PROTOCOL_VERSION};
use crate::workflows::get_task_tracker_settings_with_app_dir;
use crate::DesktopServices;

// ---------------------------------------------------------------------------
// Test Helpers
// ---------------------------------------------------------------------------

async fn run_git(git: &GitRunner, repo: &Path, args: &[&str]) -> String {
    let mut cmd = GitCommand::new(args[0]).cwd(repo);
    for a in &args[1..] {
        cmd = cmd.arg(*a);
    }
    let out = git
        .run(cmd)
        .await
        .unwrap_or_else(|e| panic!("git {:?} failed: {}", args, e.message));
    String::from_utf8_lossy(&out.stdout).to_string()
}

async fn init_temp_git_repo(dir: &Path) -> GitRunner {
    let git = GitRunner::resolve_default(None)
        .await
        .expect("git should be installed for integration tests");

    run_git(&git, dir, &["init", "-b", "main"]).await;
    run_git(&git, dir, &["config", "user.name", "Allex"]).await;
    run_git(&git, dir, &["config", "user.email", "allex@studio.dev"]).await;
    fs::write(dir.join("README.md"), "# Test Repo\n").unwrap();
    fs::write(
        dir.join("gitquay.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "branchNaming": {
                "defaultTemplate": "feature/{taskKey}",
                "templates": {
                    "feature": "feature/{taskKey}",
                    "bugfix": "bugfix/{taskKey}",
                    "personal": "{user}/{name:PascalCase}"
                },
                "validationRegex": "^(feature|bugfix)/[A-Z]+-[0-9]+$",
                "validationHint": "Use feature/PROJ-123 or bugfix/PROJ-123",
                "strict": false
            },
            "taskTracker": {
                "type": "mock_mcp",
                "config": {
                    "baseUrl": "https://tracker.local"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    run_git(&git, dir, &["add", "."]).await;
    run_git(&git, dir, &["commit", "-m", "Initial commit"]).await;
    git
}

async fn send_stdio_messages(
    messages: &[Value],
    dispatcher: Arc<dyn McpToolDispatcher>,
) -> Vec<Value> {
    let (mut client_in, server_in) = tokio::io::duplex(256 * 1024);
    let (server_out, client_out) = tokio::io::duplex(256 * 1024);

    let server_task = tokio::spawn(async move {
        serve_mcp_stdio(BufReader::new(server_in), server_out, dispatcher).await
    });

    let mut out_reader = BufReader::new(client_out);
    let mut responses = Vec::new();
    for msg in messages {
        let mut line = serde_json::to_string(msg).unwrap();
        line.push('\n');
        client_in.write_all(line.as_bytes()).await.unwrap();
        client_in.flush().await.unwrap();

        if msg.get("id").is_some() {
            let mut resp_line = String::new();
            let n = tokio::time::timeout(Duration::from_secs(15), out_reader.read_line(&mut resp_line))
                .await
                .expect("timed out waiting for MCP stdio response")
                .expect("stdio response read should succeed");
            assert!(n > 0, "unexpected EOF waiting for response to {msg}");
            responses.push(
                serde_json::from_str::<Value>(resp_line.trim())
                    .expect("each output line should be JSON"),
            );
        }
    }

    drop(client_in);
    server_task
        .await
        .expect("server task should not panic")
        .expect("serve_mcp_stdio should succeed");
    responses
}

async fn setup_desktop_with_project(
    adapter_id: &str,
    project_file: Option<&str>,
) -> (TempDir, TempDir, Arc<DesktopServices>, Arc<McpIpcServer>, PathBuf) {
    let app_tmp = tempfile::tempdir().expect("app tempdir");
    let repo_tmp = tempfile::tempdir().expect("repo tempdir");
    let config_paths = ConfigPaths::from_base_dir(app_tmp.path());

    let git = init_temp_git_repo(repo_tmp.path()).await;

    if let Some(pf) = project_file {
        fs::write(
            repo_tmp.path().join(pf),
            r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#,
        )
        .unwrap();
        let wp_dir = repo_tmp
            .path()
            .join("Content")
            .join("__ExternalActors__")
            .join("Maps")
            .join("TestMap")
            .join("0")
            .join("AB");
        fs::create_dir_all(&wp_dir).unwrap();
        fs::write(wp_dir.join("Actor01.uasset"), b"FAKE_UASSET_DATA").unwrap();
        run_git(&git, repo_tmp.path(), &["add", "."]).await;
        run_git(&git, repo_tmp.path(), &["commit", "-m", "Add UE project files"]).await;
    }

    let mut registry = ProjectsRegistry::default();
    registry
        .add(ProjectEntry {
            id: "proj-test".to_string(),
            name: "TestProject".to_string(),
            path: repo_tmp.path().display().to_string(),
            project_file: project_file.map(ToOwned::to_owned),
            adapter_id: adapter_id.to_string(),
            engine_path_override: None,
            custom_overrides: BTreeMap::new(),
        })
        .unwrap();
    save_projects_registry(config_paths.app_dir(), &registry).unwrap();

    // Install a mock v2 Task Tracker provider in app_dir/providers/mock_mcp.js
    let providers_dir = config_paths.providers_dir();
    fs::create_dir_all(&providers_dir).unwrap();
    let provider_js = r#"
function fetchTasks(ctx) {
  return [
    {
      key: "PROJ-42",
      title: "Implement MCP server",
      taskType: "Story",
      branchHint: "feature/PROJ-42",
      statusLabel: "To Do",
      statusCategory: "todo",
      priority: "High",
      url: "https://tracker.local/browse/PROJ-42"
    }
  ];
}
function getTaskUrlForBranch(branchName, ctx) {
  return "https://tracker.local/browse/PROJ-42";
}
function getTaskDetails(key, ctx) {
  return {
    key: key,
    title: "Implement MCP server",
    description: "Build stdio MCP server and GUI IPC flows.",
    statusLabel: "To Do",
    statusCategory: "todo",
    taskType: "Story",
    assignee: "Allex",
    priority: "High",
    url: "https://tracker.local/browse/" + key,
    labels: ["mcp", "ai"],
    checklist: [{ label: "Stdio server", completed: true }],
    links: [],
    comments: []
  };
}
function transitionTask(key, transitionId, fields, ctx) {
  if (transitionId === "needs-field" && (!fields || !fields.resolution)) {
    return {
      taskKey: key,
      transitionId: transitionId,
      success: false,
      message: "Resolution field is required",
      fieldErrors: { resolution: "Required" }
    };
  }
  return {
    taskKey: key,
    transitionId: transitionId,
    success: true,
    newStatusLabel: "In Progress",
    newStatusCategory: "in_progress"
  };
}
function addComment(key, text, ctx) {
  return {
    taskKey: key,
    commentId: "cmt-101",
    message: "Posted: " + text
  };
}
function getCommitPrefix(branchName, task, ctx) {
  return "PROJ-42 #comment ";
}
"#;
    fs::write(providers_dir.join("mock_mcp.js"), provider_js).unwrap();

    let ue_cfg = UePluginServiceConfig::ephemeral(false);
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let services = Arc::new(
        DesktopServices::start_with_config(config_paths.clone(), ue_cfg)
            .await
            .expect("DesktopServices should start")
            .with_secret_store(Arc::clone(&secrets)),
    );

    // Approve tracker trust for the test repo so tracker tools run without trust error.
    let wf_ctx = services
        .resolve_workflow_context("proj-test")
        .await
        .expect("workflow context");
    let snap = get_task_tracker_settings_with_app_dir(
        &wf_ctx,
        Arc::clone(&secrets),
        Some(config_paths.app_dir()),
    )
    .await
    .expect("tracker settings snapshot");
    let fp = TrackerTrustFingerprint {
        provider_type: snap.provider.provider_type.unwrap_or_default(),
        script_source: snap
            .resolved_script_source
            .unwrap_or(ProviderScriptSource::AppDir),
        script_sha256: snap.resolved_script_sha256.unwrap_or_default(),
        allowed_origins: snap.resolved_allowed_origins,
    };
    approve_task_tracker_trust(
        &wf_ctx,
        &config_paths,
        secrets,
        &ApproveTaskTrackerTrustRequest {
            project_id: "proj-test".to_string(),
            expected: fp,
        },
    )
    .await
    .expect("trust approval should succeed");

    let discovery_file = config_paths.mcp_ipc_file();
    let server = services
        .start_mcp_ipc_server(McpIpcServerConfig {
            discovery_file: Some(discovery_file.clone()),
            port: 0,
        })
        .await
        .expect("MCP IPC server should start");

    (app_tmp, repo_tmp, services, server, discovery_file)
}

use std::path::PathBuf;

// ---------------------------------------------------------------------------
// 1. Discovery File, Token Security & IPC Auth Tests
// ---------------------------------------------------------------------------

#[test]
fn discovery_file_write_read_and_conditional_remove() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("GitQuay").join("mcp-ipc.json");
    let token = generate_ipc_token().expect("token should generate");
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(constant_time_eq(&token, &token));
    assert!(!constant_time_eq(&token, "wrong-token"));

    let info = McpIpcEndpointInfo {
        version: MCP_IPC_SCHEMA_VERSION,
        host: "127.0.0.1".to_string(),
        port: 49999,
        pid: std::process::id(),
        token: token.clone(),
        instance_id: "inst-a".to_string(),
        started_at: "2026-12-09T08:00:00Z".to_string(),
    };
    write_mcp_ipc_file_private(&path, &info).expect("write discovery file");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "mcp-ipc.json should be user-private 0600 on Unix");
    }

    let read_back = read_mcp_ipc_file(&path).expect("read discovery file");
    assert_eq!(read_back, info);

    // Non-matching instance ID must NOT remove the file.
    remove_mcp_ipc_file_if_owned(&path, "inst-other");
    assert!(path.exists());

    // Matching instance ID removes the file cleanly.
    remove_mcp_ipc_file_if_owned(&path, "inst-a");
    assert!(!path.exists());
}

#[tokio::test]
async fn ipc_server_rejects_unauthorized_tokens_and_cleans_up_on_shutdown() {
    let (_app_tmp, _repo_tmp, services, server, discovery_file) =
        setup_desktop_with_project("generic", None).await;

    assert!(discovery_file.exists());
    let endpoint = server.endpoint_info().clone();

    // Send request with wrong token directly over TCP.
    let stream = TcpStream::connect(server.local_addr())
        .await
        .expect("connect to MCP IPC server");
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let bad_req = McpIpcRequest {
        id: "bad-1".to_string(),
        token: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
        payload: McpIpcRequestKind::Ping,
    };
    let line = format!("{}\n", serde_json::to_string(&bad_req).unwrap());
    write_half.write_all(line.as_bytes()).await.unwrap();
    write_half.flush().await.unwrap();

    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.unwrap();
    let resp: McpIpcResponse = serde_json::from_str(resp_line.trim()).unwrap();
    assert!(!resp.ok);
    assert_eq!(resp.error.as_ref().unwrap().code, "UNAUTHORIZED");

    // Valid client ping succeeds.
    let client = McpIpcClient::new(&discovery_file);
    let pong = client.ping().await.expect("valid token ping should succeed");
    assert_eq!(pong["pong"], json!(true));
    assert_eq!(endpoint.host, "127.0.0.1");

    // Shutting down DesktopServices removes mcp-ipc.json and makes subsequent calls report GUI_NOT_RUNNING.
    services.shutdown().await;
    assert!(
        !discovery_file.exists(),
        "mcp-ipc.json must be cleaned up on GUI shutdown"
    );

    let err = client
        .ping()
        .await
        .expect_err("ping after shutdown should fail with GUI_NOT_RUNNING");
    assert_eq!(err.code, "GUI_NOT_RUNNING");
}

// ---------------------------------------------------------------------------
// 2. MCP Stdio JSON-RPC Discovery & GUI-Not-Running Error
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_stdio_handles_initialize_notifications_ping_tools_list_and_gui_offline_error() {
    let dir = tempfile::tempdir().unwrap();
    let missing_ipc = dir.path().join("mcp-ipc.json");
    let client = Arc::new(McpIpcClient::new(&missing_ipc));

    let responses = send_stdio_messages(
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "test-client", "version": "1.0" }
                }
            }),
            // Notification (no id) must produce NO response.
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "ping"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "list_projects", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "nonexistent_tool", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "unknown/method"
            }),
        ],
        client,
    )
    .await;

    assert_eq!(responses.len(), 6, "notification must not emit a response");

    // 1. initialize
    assert_eq!(responses[0]["id"], json!(1));
    assert_eq!(responses[0]["result"]["protocolVersion"], json!("2024-11-05"));
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], json!("gitquay"));

    // 2. ping
    assert_eq!(responses[1]["id"], json!(2));
    assert_eq!(responses[1]["result"], json!({}));

    // 3. tools/list
    assert_eq!(responses[2]["id"], json!(3));
    let tools = responses[2]["result"]["tools"]
        .as_array()
        .expect("tools array");
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        TOOL_LIST_PROJECTS,
        TOOL_LIST_TASKS,
        TOOL_GET_TASK_DETAILS,
        TOOL_GET_STATUS,
        TOOL_GET_BRANCH_NAMING_RULES,
        TOOL_GET_WORLD_PARTITION_INFO,
        TOOL_PREPARE_CREATE_BRANCH,
        TOOL_PREPARE_COMMIT,
        TOOL_SHOW_DIFF,
        TOOL_TRANSITION_TASK,
        TOOL_ADD_TASK_COMMENT,
    ] {
        assert!(names.contains(&expected), "tools/list missing {expected}");
    }

    // 4. tools/call while GUI is offline -> structured MCP error (isError: true, GUI_NOT_RUNNING)
    assert_eq!(responses[3]["id"], json!(4));
    assert_eq!(responses[3]["result"]["isError"], json!(true));
    assert_eq!(
        responses[3]["result"]["structuredContent"]["error"]["code"],
        json!("GUI_NOT_RUNNING")
    );

    // 5. unknown tool -> JSON-RPC -32602
    assert_eq!(responses[4]["id"], json!(5));
    assert_eq!(responses[4]["error"]["code"], json!(-32602));

    // 6. unknown method -> JSON-RPC -32601
    assert_eq!(responses[5]["id"], json!(6));
    assert_eq!(responses[5]["error"]["code"], json!(-32601));
}

// ---------------------------------------------------------------------------
// 3. All 6 Read-Only MCP Tools End-to-End via Stdio -> Localhost IPC -> GUI
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_read_only_tools_return_structured_json_over_stdio_and_localhost_ipc() {
    let (_app_tmp, repo_tmp, services, _server, discovery_file) =
        setup_desktop_with_project("unreal", Some("MyGame.uproject")).await;

    // Create a local working-tree modification and an untracked file.
    fs::write(repo_tmp.path().join("README.md"), "# Modified\n").unwrap();
    fs::write(repo_tmp.path().join("notes.txt"), "hello world\n").unwrap();

    // Connect a mock GitQuayEditorPlugin client to the desktop's UePluginService so
    // `get_world_partition_info` and `list_projects` report live editor plugin metadata!
    let ue_addr = services.plugin_service.tcp_server().local_addr();
    let plugin_stream = TcpStream::connect(ue_addr)
        .await
        .expect("connect mock UE plugin");
    let (p_read, mut p_write) = plugin_stream.into_split();
    let mut p_reader = BufReader::new(p_read);

    let hello_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": {
                "protocolVersion": UE_PLUGIN_PROTOCOL_VERSION,
                "projectName": "MyGame",
                "projectPath": repo_tmp.path().display().to_string(),
                "ueVersion": "5.4",
                "pid": 4242,
                "pluginVersion": "1.0.0"
            }
        })
    );
    p_write.write_all(hello_line.as_bytes()).await.unwrap();
    p_write.flush().await.unwrap();
    let mut hello_ack = String::new();
    p_reader.read_line(&mut hello_ack).await.unwrap();
    assert!(hello_ack.contains("\"accepted\":true"));

    // Spawn mock UE plugin RPC responder for `getExternalAssetInfo` and `diffAssets`.
    let plugin_task = tokio::spawn(async move {
        let mut line = String::new();
        while p_reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if let Ok(req) = serde_json::from_str::<Value>(line.trim()) {
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap_or("");
                let resp = match method {
                    "getExternalAssetInfo" => {
                        let paths = req["params"]["paths"].as_array().cloned().unwrap_or_default();
                        let items: Vec<Value> = paths
                            .iter()
                            .map(|p| {
                                json!({
                                    "packagePath": p.as_str().unwrap_or(""),
                                    "actorLabel": "BP_PlayerStart_01",
                                    "assetClass": "PlayerStart",
                                    "outerMap": "/Game/Maps/TestMap"
                                })
                            })
                            .collect();
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "items": items } })
                    }
                    "diffAssets" => {
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "opened": true } })
                    }
                    "ping" => {
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "pong": true } })
                    }
                    _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                };
                let encoded = format!("{resp}\n");
                if p_write.write_all(encoded.as_bytes()).await.is_err() {
                    break;
                }
                let _ = p_write.flush().await;
            }
            line.clear();
        }
    });

    let client = Arc::new(McpIpcClient::new(&discovery_file));
    let responses = send_stdio_messages(
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": TOOL_LIST_PROJECTS, "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": TOOL_LIST_TASKS, "arguments": { "project": "TestProject" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": TOOL_GET_TASK_DETAILS,
                    "arguments": { "project": "proj-test", "taskKey": "PROJ-42" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": TOOL_GET_STATUS, "arguments": { "project": "proj-test" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": {
                    "name": TOOL_GET_BRANCH_NAMING_RULES,
                    "arguments": { "project": "proj-test" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": {
                    "name": TOOL_GET_WORLD_PARTITION_INFO,
                    "arguments": { "project": "proj-test" }
                }
            }),
        ],
        client,
    )
    .await;

    assert_eq!(responses.len(), 6);

    // 1. list_projects
    assert_eq!(responses[0]["result"]["isError"], json!(false));
    let projects = &responses[0]["result"]["structuredContent"]["projects"];
    assert_eq!(projects[0]["id"], json!("proj-test"));
    assert_eq!(projects[0]["activeBranch"], json!("main"));
    assert_eq!(projects[0]["modifiedCount"], json!(2));
    assert_eq!(projects[0]["editorPluginConnected"], json!(true));

    // 2. list_tasks (resolved by project name "TestProject")
    assert_eq!(responses[1]["result"]["isError"], json!(false));
    let tasks = &responses[1]["result"]["structuredContent"]["tasks"];
    assert_eq!(tasks[0]["key"], json!("PROJ-42"));
    assert_eq!(tasks[0]["statusCategory"], json!("todo"));

    // 3. get_task_details
    assert_eq!(responses[2]["result"]["isError"], json!(false));
    let details = &responses[2]["result"]["structuredContent"]["details"];
    assert_eq!(details["key"], json!("PROJ-42"));
    assert_eq!(details["assignee"], json!("Allex"));

    // 4. get_status
    assert_eq!(responses[3]["result"]["isError"], json!(false));
    let status = &responses[3]["result"]["structuredContent"];
    assert_eq!(status["branch"]["head"], json!("main"));
    assert_eq!(status["totalCount"], json!(2));
    assert_eq!(status["suggestedCommitPrefix"], json!("PROJ-42 #comment "));

    // 5. get_branch_naming_rules
    assert_eq!(responses[4]["result"]["isError"], json!(false));
    let rules = &responses[4]["result"]["structuredContent"];
    assert_eq!(rules["isConfigured"], json!(true));
    assert_eq!(
        rules["rules"]["defaultTemplate"],
        json!("feature/{taskKey}")
    );
    assert_eq!(rules["rules"]["strict"], json!(false));

    // 6. get_world_partition_info
    assert_eq!(responses[5]["result"]["isError"], json!(false));
    let wp = &responses[5]["result"]["structuredContent"];
    assert_eq!(wp["isUnreal"], json!(true));
    assert_eq!(wp["pluginConnected"], json!(true));
    assert_eq!(wp["totalAssets"], json!(1));
    assert_eq!(wp["items"][0]["actorLabel"], json!("BP_PlayerStart_01"));
    assert_eq!(wp["items"][0]["assetClass"], json!("PlayerStart"));
    assert_eq!(wp["items"][0]["outerMap"], json!("/Game/Maps/TestMap"));

    // Also verify `show_diff` on a `.uasset` focuses GitQuay AND routes to live UE Editor plugin!
    let live_focus_count = Arc::new(AtomicUsize::new(0));
    let live_focus_clone = Arc::clone(&live_focus_count);
    services.mcp_ui_bridge.install_hooks(
        Arc::new(|_| {}),
        Arc::new(|_| {}),
        Arc::new(move || {
            live_focus_clone.fetch_add(1, Ordering::Relaxed);
        }),
    );

    let live_diff_res = send_stdio_messages(
        &[json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": TOOL_SHOW_DIFF,
                "arguments": {
                    "project": "proj-test",
                    "filePath": "Content/__ExternalActors__/Maps/TestMap/0/AB/Actor01.uasset"
                }
            }
        })],
        Arc::new(McpIpcClient::new(&discovery_file)),
    )
    .await;
    assert_eq!(live_diff_res[0]["result"]["isError"], json!(false));
    assert_eq!(
        live_diff_res[0]["result"]["structuredContent"]["mode"],
        json!("live_unreal_editor_plugin")
    );
    assert_eq!(
        live_focus_count.load(Ordering::Relaxed),
        1,
        "show_diff live UE Editor path must also focus GitQuay"
    );

    // Ensure zero stash ref was created (and we never invoke `git stash`).
    assert!(
        !repo_tmp.path().join(".git").join("refs").join("stash").exists(),
        "refs/stash must never exist"
    );

    plugin_task.abort();
    services.shutdown().await;
}

// ---------------------------------------------------------------------------
// 4. All 5 Human-in-the-Loop Interactive UI Tools (Confirm, Cancel, AutoApprove)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_human_in_the_loop_tools_focus_gui_and_return_confirm_and_cancel_outcomes() {
    let (_app_tmp, _repo_tmp, services, _server, discovery_file) =
        setup_desktop_with_project("generic", None).await;

    let focus_count = Arc::new(AtomicUsize::new(0));
    let captured_events = Arc::new(Mutex::new(Vec::<McpUiRequestEvent>::new()));
    let ui_bridge_for_hook = Arc::clone(&services.mcp_ui_bridge);
    let captured_clone = Arc::clone(&captured_events);

    // Simulate GUI: alternate Confirm and Cancel depending on payload values so we test both paths!
    let request_sink: McpUiRequestSink = Arc::new(move |ev: McpUiRequestEvent| {
        captured_clone.lock().unwrap().push(ev.clone());
        let bridge = Arc::clone(&ui_bridge_for_hook);
        let outcome = match &ev.payload {
            McpUiRequestPayload::PrepareCreateBranch {
                branch_name,
                transition_to_in_progress,
                ..
            } => {
                if branch_name.contains("cancel") {
                    McpUiOutcome::CreateBranch {
                        status: McpCreateBranchStatus::Cancelled,
                        branch_name: branch_name.clone(),
                        task_transitioned: None,
                        task_transition_error: None,
                    }
                } else {
                    McpUiOutcome::CreateBranch {
                        status: McpCreateBranchStatus::Created,
                        branch_name: branch_name.clone(),
                        task_transitioned: Some(*transition_to_in_progress),
                        task_transition_error: None,
                    }
                }
            }
            McpUiRequestPayload::PrepareCommit { message, push, .. } => {
                if message.contains("CANCEL") {
                    McpUiOutcome::Commit {
                        status: McpCommitStatus::Cancelled,
                        commit_hash: None,
                    }
                } else if *push {
                    McpUiOutcome::Commit {
                        status: McpCommitStatus::Pushed,
                        commit_hash: Some("abcdef1234567890".to_string()),
                    }
                } else {
                    McpUiOutcome::Commit {
                        status: McpCommitStatus::Committed,
                        commit_hash: Some("1122334455667788".to_string()),
                    }
                }
            }
            McpUiRequestPayload::ShowDiff { file_path } => {
                if file_path.contains("broken") {
                    McpUiOutcome::ShowDiff {
                        status: McpSimpleActionStatus::Failed,
                        file_path: file_path.clone(),
                        error: Some(format!("Failed to load diff for '{file_path}'")),
                    }
                } else {
                    McpUiOutcome::ShowDiff {
                        status: McpSimpleActionStatus::Shown,
                        file_path: file_path.clone(),
                        error: None,
                    }
                }
            }
            McpUiRequestPayload::TransitionTask {
                task_key,
                transition_id,
                ..
            } => {
                if transition_id == "cancel-tr" {
                    McpUiOutcome::TransitionTask {
                        status: McpTransitionTaskStatus::Cancelled,
                        task_key: task_key.clone(),
                        transition_id: transition_id.clone(),
                        new_status_label: None,
                        new_status_category: None,
                    }
                } else {
                    McpUiOutcome::TransitionTask {
                        status: McpTransitionTaskStatus::Transitioned,
                        task_key: task_key.clone(),
                        transition_id: transition_id.clone(),
                        new_status_label: Some("In Progress".to_string()),
                        new_status_category: Some(TaskStatusCategory::InProgress),
                    }
                }
            }
            McpUiRequestPayload::AddTaskComment { task_key, text } => {
                if text.contains("CANCEL") {
                    McpUiOutcome::AddTaskComment {
                        status: McpAddCommentStatus::Cancelled,
                        task_key: task_key.clone(),
                        comment_id: None,
                        message: None,
                    }
                } else {
                    McpUiOutcome::AddTaskComment {
                        status: McpAddCommentStatus::Commented,
                        task_key: task_key.clone(),
                        comment_id: Some("cmt-999".to_string()),
                        message: Some("Comment posted".to_string()),
                    }
                }
            }
        };
        bridge.resolve(&ev.request_id, outcome);
    });

    let cancel_sink: McpUiCancelSink = Arc::new(|_ev: McpUiCancelledEvent| {});
    let focus_clone = Arc::clone(&focus_count);
    let focus_hook: McpWindowFocusHook = Arc::new(move || {
        focus_clone.fetch_add(1, Ordering::Relaxed);
    });
    services
        .mcp_ui_bridge
        .install_hooks(request_sink, cancel_sink, focus_hook);

    let client = Arc::new(McpIpcClient::new(&discovery_file));
    let responses = send_stdio_messages(
        &[
            // 1. prepare_create_branch -> Created
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": TOOL_PREPARE_CREATE_BRANCH,
                    "arguments": {
                        "project": "proj-test",
                        "branchName": "feature/PROJ-42",
                        "taskKey": "PROJ-42",
                        "transitionToInProgress": true
                    }
                }
            }),
            // 2. prepare_create_branch -> Cancelled
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": TOOL_PREPARE_CREATE_BRANCH,
                    "arguments": {
                        "project": "proj-test",
                        "branchName": "feature/cancel-me"
                    }
                }
            }),
            // 3. prepare_commit (push: true) -> Pushed
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": TOOL_PREPARE_COMMIT,
                    "arguments": {
                        "project": "proj-test",
                        "files": ["README.md"],
                        "message": "Update README",
                        "push": true
                    }
                }
            }),
            // 4. prepare_commit -> Cancelled
            json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {
                    "name": TOOL_PREPARE_COMMIT,
                    "arguments": {
                        "project": "proj-test",
                        "files": ["README.md"],
                        "message": "CANCEL this commit"
                    }
                }
            }),
            // 5. show_diff -> Shown (inline)
            json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": {
                    "name": TOOL_SHOW_DIFF,
                    "arguments": { "project": "proj-test", "filePath": "README.md" }
                }
            }),
            // 6. transition_task (default AlwaysConfirm) -> Transitioned
            json!({
                "jsonrpc": "2.0", "id": 6, "method": "tools/call",
                "params": {
                    "name": TOOL_TRANSITION_TASK,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "transitionId": "start-work"
                    }
                }
            }),
            // 7. transition_task -> Cancelled
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {
                    "name": TOOL_TRANSITION_TASK,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "transitionId": "cancel-tr"
                    }
                }
            }),
            // 8. add_task_comment (default AlwaysConfirm) -> Commented
            json!({
                "jsonrpc": "2.0", "id": 8, "method": "tools/call",
                "params": {
                    "name": TOOL_ADD_TASK_COMMENT,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "text": "Ready for review"
                    }
                }
            }),
            // 9. add_task_comment -> Cancelled
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": {
                    "name": TOOL_ADD_TASK_COMMENT,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "text": "CANCEL comment"
                    }
                }
            }),
        ],
        Arc::clone(&client) as Arc<dyn McpToolDispatcher>,
    )
    .await;

    assert_eq!(responses.len(), 9);
    assert_eq!(focus_count.load(Ordering::Relaxed), 9);

    assert_eq!(responses[0]["result"]["structuredContent"]["status"], json!("created"));
    assert_eq!(responses[0]["result"]["structuredContent"]["branchName"], json!("feature/PROJ-42"));
    assert_eq!(responses[0]["result"]["structuredContent"]["taskTransitioned"], json!(true));

    assert_eq!(responses[1]["result"]["structuredContent"]["status"], json!("cancelled"));

    assert_eq!(responses[2]["result"]["structuredContent"]["status"], json!("pushed"));
    assert_eq!(responses[2]["result"]["structuredContent"]["commitHash"], json!("abcdef1234567890"));

    assert_eq!(responses[3]["result"]["structuredContent"]["status"], json!("cancelled"));

    assert_eq!(responses[4]["result"]["structuredContent"]["status"], json!("shown"));
    assert_eq!(responses[4]["result"]["structuredContent"]["mode"], json!("inline"));

    assert_eq!(responses[5]["result"]["structuredContent"]["status"], json!("transitioned"));
    assert_eq!(responses[5]["result"]["structuredContent"]["newStatusLabel"], json!("In Progress"));

    assert_eq!(responses[6]["result"]["structuredContent"]["status"], json!("cancelled"));

    assert_eq!(responses[7]["result"]["structuredContent"]["status"], json!("commented"));
    assert_eq!(responses[7]["result"]["structuredContent"]["commentId"], json!("cmt-999"));

    assert_eq!(responses[8]["result"]["structuredContent"]["status"], json!("cancelled"));

    // Verify validation preview was attached to prepare_create_branch event!
    {
        let evs = captured_events.lock().unwrap();
        match &evs[0].payload {
            McpUiRequestPayload::PrepareCreateBranch {
                validation_preview, ..
            } => {
                let preview = validation_preview
                    .as_ref()
                    .expect("validation_preview should be computed for prepare_create_branch");
                assert!(preview.can_create);
                assert_eq!(preview.candidate, "feature/PROJ-42");
            }
            other => panic!("expected PrepareCreateBranch, got {other:?}"),
        }
    }

    // Now test AutoApprove policy for transition_task & add_task_comment + fallback on required field!
    let mut settings = load_app_settings(services.config_paths.app_dir()).unwrap();
    settings.mcp = McpSettings {
        task_transition_policy: McpTaskActionPolicy::AutoApprove,
        task_comment_policy: McpTaskActionPolicy::AutoApprove,
    };
    save_app_settings(services.config_paths.app_dir(), &settings).unwrap();

    let focus_before = focus_count.load(Ordering::Relaxed);
    let auto_responses = send_stdio_messages(
        &[
            // Direct auto-approved transition -> no GUI focus needed!
            json!({
                "jsonrpc": "2.0", "id": 20, "method": "tools/call",
                "params": {
                    "name": TOOL_TRANSITION_TASK,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "transitionId": "start-work"
                    }
                }
            }),
            // Direct auto-approved comment -> no GUI focus needed!
            json!({
                "jsonrpc": "2.0", "id": 21, "method": "tools/call",
                "params": {
                    "name": TOOL_ADD_TASK_COMMENT,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "text": "Automated CI comment"
                    }
                }
            }),
            // AutoApprove transition missing a required field -> MUST fall back to GUI!
            json!({
                "jsonrpc": "2.0", "id": 22, "method": "tools/call",
                "params": {
                    "name": TOOL_TRANSITION_TASK,
                    "arguments": {
                        "project": "proj-test",
                        "taskKey": "PROJ-42",
                        "transitionId": "needs-field"
                    }
                }
            }),
        ],
        Arc::clone(&client) as Arc<dyn McpToolDispatcher>,
    )
    .await;

    assert_eq!(auto_responses[0]["result"]["structuredContent"]["status"], json!("transitioned"));
    assert_eq!(auto_responses[0]["result"]["structuredContent"]["autoApproved"], json!(true));
    assert_eq!(auto_responses[1]["result"]["structuredContent"]["status"], json!("commented"));
    assert_eq!(auto_responses[1]["result"]["structuredContent"]["commentId"], json!("cmt-101"));
    assert_eq!(auto_responses[1]["result"]["structuredContent"]["autoApproved"], json!(true));
    assert_eq!(auto_responses[2]["result"]["structuredContent"]["status"], json!("transitioned"));
    // Exactly 1 additional GUI focus happened (for the required-field fallback).
    assert_eq!(focus_count.load(Ordering::Relaxed), focus_before + 1);

    // Verify show_diff load failure surfaces structured MCP error (isError: true, SHOW_DIFF_FAILED)
    let failed_diff = send_stdio_messages(
        &[json!({
            "jsonrpc": "2.0", "id": 30, "method": "tools/call",
            "params": {
                "name": TOOL_SHOW_DIFF,
                "arguments": { "project": "proj-test", "filePath": "broken.txt" }
            }
        })],
        Arc::clone(&client) as Arc<dyn McpToolDispatcher>,
    )
    .await;
    assert_eq!(failed_diff[0]["result"]["isError"], json!(true));
    assert_eq!(
        failed_diff[0]["result"]["structuredContent"]["error"]["code"],
        json!("SHOW_DIFF_FAILED")
    );
    assert!(failed_diff[0]["result"]["structuredContent"]["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("broken.txt"));

    services.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. Stdio Concurrency, `ping`, `notifications/cancelled`, and EOF Cancellation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_stdio_processes_ping_and_cancels_gui_prompt_on_cancelled_notification_and_eof() {
    let (_app_tmp, _repo_tmp, services, _server, discovery_file) =
        setup_desktop_with_project("generic", None).await;

    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel::<McpUiRequestEvent>();
    let (cancel_tx, mut cancel_rx) = tokio::sync::mpsc::unbounded_channel::<McpUiCancelledEvent>();

    services.mcp_ui_bridge.install_hooks(
        Arc::new(move |ev| {
            let _ = req_tx.send(ev);
        }),
        Arc::new(move |ev| {
            let _ = cancel_tx.send(ev);
        }),
        Arc::new(|| {}),
    );

    let (mut client_in, server_in) = tokio::io::duplex(64 * 1024);
    let (server_out, client_out) = tokio::io::duplex(64 * 1024);
    let dispatcher: Arc<dyn McpToolDispatcher> = Arc::new(McpIpcClient::new(&discovery_file));

    let server_task = tokio::spawn(async move {
        serve_mcp_stdio(BufReader::new(server_in), server_out, dispatcher).await
    });
    let mut out_reader = BufReader::new(client_out);

    // 1. Send a blocking Human-in-the-Loop tool call over stdio.
    let call_1 = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": "branch-req-1",
            "method": "tools/call",
            "params": {
                "name": TOOL_PREPARE_CREATE_BRANCH,
                "arguments": {
                    "project": "proj-test",
                    "branchName": "feature/PROJ-701"
                }
            }
        })
    );
    client_in.write_all(call_1.as_bytes()).await.unwrap();
    client_in.flush().await.unwrap();

    // Wait until the GUI receives the pending prompt.
    let ui_ev_1 = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .expect("GUI should receive first UI prompt")
        .expect("channel open");
    assert_eq!(services.mcp_ui_bridge.list_pending().len(), 1);

    // 2. While the GUI prompt is still open, send `ping` over stdio -> MUST respond immediately!
    let ping_line = format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": 99, "method": "ping" })
    );
    client_in.write_all(ping_line.as_bytes()).await.unwrap();
    client_in.flush().await.unwrap();

    let mut pong_line = String::new();
    tokio::time::timeout(Duration::from_secs(5), out_reader.read_line(&mut pong_line))
        .await
        .expect("ping must not be blocked by open GUI prompt")
        .expect("read pong");
    let pong_json: Value = serde_json::from_str(pong_line.trim()).unwrap();
    assert_eq!(pong_json["id"], json!(99));
    assert_eq!(pong_json["result"], json!({}));

    // 3. Send `notifications/cancelled` for "branch-req-1" -> cancels IPC call & dismisses GUI prompt!
    let cancel_notif = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {
                "requestId": "branch-req-1",
                "reason": "User aborted agent turn"
            }
        })
    );
    client_in.write_all(cancel_notif.as_bytes()).await.unwrap();
    client_in.flush().await.unwrap();

    let cancel_ev_1 = tokio::time::timeout(Duration::from_secs(5), cancel_rx.recv())
        .await
        .expect("GUI should receive cancellation event after notifications/cancelled")
        .expect("channel open");
    assert_eq!(cancel_ev_1.request_id, ui_ev_1.request_id);
    assert!(services.mcp_ui_bridge.list_pending().is_empty());

    // 4. Send a second blocking Human-in-the-Loop call, then close stdin (EOF) -> cancels GUI prompt!
    let call_2 = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 202,
            "method": "tools/call",
            "params": {
                "name": TOOL_PREPARE_CREATE_BRANCH,
                "arguments": {
                    "project": "proj-test",
                    "branchName": "feature/PROJ-702"
                }
            }
        })
    );
    client_in.write_all(call_2.as_bytes()).await.unwrap();
    client_in.flush().await.unwrap();

    let ui_ev_2 = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .expect("GUI should receive second UI prompt")
        .expect("channel open");
    assert_eq!(services.mcp_ui_bridge.list_pending().len(), 1);

    // Close stdin (EOF).
    drop(client_in);

    let cancel_ev_2 = tokio::time::timeout(Duration::from_secs(5), cancel_rx.recv())
        .await
        .expect("GUI should receive cancellation event on stdio EOF")
        .expect("channel open");
    assert_eq!(cancel_ev_2.request_id, ui_ev_2.request_id);
    assert!(services.mcp_ui_bridge.list_pending().is_empty());

    // Server loop exits cleanly on EOF without emitting responses for cancelled calls.
    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .expect("serve_mcp_stdio should exit promptly on EOF")
        .expect("no panic")
        .expect("clean exit");

    let mut trailing = String::new();
    assert_eq!(
        out_reader.read_line(&mut trailing).await.unwrap(),
        0,
        "cancelled requests must not emit trailing JSON-RPC responses: {trailing}"
    );

    services.shutdown().await;
}

// ---------------------------------------------------------------------------
// 6. World Partition Pagination & Multi-Frame (> 4 MiB Total) Response Test
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_world_partition_paginates_large_dataset_exceeding_single_ipc_frame() {
    let (_app_tmp, repo_tmp, services, _server, discovery_file) =
        setup_desktop_with_project("unreal", Some("LargeWorld.uproject")).await;

    // Create 129 additional external actor assets (130 total including Actor01.uasset).
    let git = GitRunner::resolve_default(None).await.unwrap();
    let wp_dir = repo_tmp
        .path()
        .join("Content")
        .join("__ExternalActors__")
        .join("Maps")
        .join("TestMap")
        .join("0")
        .join("AB");
    for i in 2..=130u32 {
        fs::write(wp_dir.join(format!("Actor{i:03}.uasset")), b"FAKE_UASSET").unwrap();
    }
    run_git(&git, repo_tmp.path(), &["add", "."]).await;
    run_git(&git, repo_tmp.path(), &["commit", "-m", "Add 130 WP actors"]).await;

    // Connect a mock GitQuayEditorPlugin that records batch sizes and returns ~42 KiB per item
    // (130 * ~42 KiB ~= 5.4 MiB > 4 MiB MAX_MCP_LINE_BYTES if sent in one frame!).
    let ue_addr = services.plugin_service.tcp_server().local_addr();
    let plugin_stream = TcpStream::connect(ue_addr).await.unwrap();
    let (p_read, mut p_write) = plugin_stream.into_split();
    let mut p_reader = BufReader::new(p_read);

    let hello_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": {
                "protocolVersion": UE_PLUGIN_PROTOCOL_VERSION,
                "projectName": "LargeWorld",
                "projectPath": repo_tmp.path().display().to_string(),
                "ueVersion": "5.4",
                "pid": 9090,
                "pluginVersion": "1.0.0"
            }
        })
    );
    p_write.write_all(hello_line.as_bytes()).await.unwrap();
    p_write.flush().await.unwrap();
    let mut hello_ack = String::new();
    p_reader.read_line(&mut hello_ack).await.unwrap();
    assert!(hello_ack.contains("\"accepted\":true"));

    let recorded_batch_sizes = Arc::new(Mutex::new(Vec::<usize>::new()));
    let recorded_batches_clone = Arc::clone(&recorded_batch_sizes);
    let big_label_padding = "X".repeat(42 * 1024);

    let plugin_task = tokio::spawn(async move {
        let mut line = String::new();
        while p_reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if let Ok(req) = serde_json::from_str::<Value>(line.trim()) {
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap_or("");
                let resp = match method {
                    "getExternalAssetInfo" => {
                        let paths = req["params"]["paths"].as_array().cloned().unwrap_or_default();
                        recorded_batches_clone.lock().unwrap().push(paths.len());
                        let items: Vec<Value> = paths
                            .iter()
                            .map(|p| {
                                let pkg = p.as_str().unwrap_or("");
                                json!({
                                    "packagePath": pkg,
                                    "actorLabel": format!("Actor_{pkg}_{big_label_padding}"),
                                    "assetClass": "StaticMeshActor",
                                    "outerMap": "/Game/Maps/TestMap"
                                })
                            })
                            .collect();
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "items": items } })
                    }
                    "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": { "pong": true } }),
                    _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                };
                let encoded = format!("{resp}\n");
                if p_write.write_all(encoded.as_bytes()).await.is_err() {
                    break;
                }
                let _ = p_write.flush().await;
            }
            line.clear();
        }
    });

    // Walk every page via stdio + localhost IPC with default limit (200) -> byte budget MUST
    // split the > 5.4 MiB dataset into multiple bounded frames without ever exceeding 4 MiB!
    let client: Arc<dyn McpToolDispatcher> = Arc::new(McpIpcClient::new(&discovery_file));
    let mut offset: usize = 0;
    let mut pages = 0usize;
    let mut collected_paths = std::collections::HashSet::new();
    let mut saw_byte_budget_truncation = false;

    loop {
        pages += 1;
        assert!(pages <= 20, "pagination loop should converge cleanly");

        let res = send_stdio_messages(
            &[json!({
                "jsonrpc": "2.0",
                "id": pages,
                "method": "tools/call",
                "params": {
                    "name": TOOL_GET_WORLD_PARTITION_INFO,
                    "arguments": {
                        "project": "proj-test",
                        "offset": offset
                    }
                }
            })],
            Arc::clone(&client),
        )
        .await;

        assert_eq!(res[0]["result"]["isError"], json!(false), "page {pages} failed: {}", res[0]);
        let content = &res[0]["result"]["structuredContent"];
        assert_eq!(content["totalAssets"], json!(130));
        assert_eq!(content["offset"], json!(offset));
        let returned_count = content["returnedCount"].as_u64().unwrap() as usize;
        assert!(returned_count > 0);
        assert!(returned_count < 130, "total > 5.4 MiB must span multiple pages");

        if content["truncatedByByteBudget"].as_bool() == Some(true) {
            saw_byte_budget_truncation = true;
        }

        let items = content["items"].as_array().unwrap();
        assert_eq!(items.len(), returned_count);
        for item in items {
            let p = item["path"].as_str().unwrap().to_string();
            assert!(
                collected_paths.insert(p.clone()),
                "duplicate path across pages: {p}"
            );
        }

        if content["hasMore"].as_bool() == Some(true) {
            let next_offset = content["nextOffset"].as_u64().unwrap() as usize;
            assert_eq!(next_offset, offset + returned_count);
            offset = next_offset;
        } else {
            assert!(content["nextOffset"].is_null());
            break;
        }
    }

    assert!(pages >= 5, "5.4 MiB dataset should require >= 5 1 MiB pages, took {pages}");
    assert!(saw_byte_budget_truncation);
    assert_eq!(collected_paths.len(), 130);

    let batch_sizes = recorded_batch_sizes.lock().unwrap().clone();
    assert!(!batch_sizes.is_empty());
    assert!(
        batch_sizes.iter().all(|&sz| sz > 0 && sz <= WP_EDITOR_BATCH_SIZE),
        "every editor RPC batch must be <= {WP_EDITOR_BATCH_SIZE}, got {batch_sizes:?}"
    );

    plugin_task.abort();
    services.shutdown().await;
}

// ---------------------------------------------------------------------------
// 7. Raw TCP Client Disconnect Cancels Stale Pending UI Request Cleanly
// ---------------------------------------------------------------------------

#[tokio::test]
async fn client_disconnect_cancels_pending_ui_request_and_notifies_frontend() {
    let (_app_tmp, _repo_tmp, services, server, _discovery_file) =
        setup_desktop_with_project("generic", None).await;

    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel::<McpUiRequestEvent>();
    let (cancel_tx, mut cancel_rx) = tokio::sync::mpsc::unbounded_channel::<McpUiCancelledEvent>();

    services.mcp_ui_bridge.install_hooks(
        Arc::new(move |ev| {
            let _ = req_tx.send(ev);
        }),
        Arc::new(move |ev| {
            let _ = cancel_tx.send(ev);
        }),
        Arc::new(|| {}),
    );

    // Connect directly over TCP and send a blocking Human-in-the-Loop request, then drop the socket.
    let mut stream = TcpStream::connect(server.local_addr()).await.unwrap();
    let req = McpIpcRequest {
        id: "disconnect-1".to_string(),
        token: server.endpoint_info().token.clone(),
        payload: McpIpcRequestKind::ToolCall {
            tool: TOOL_PREPARE_CREATE_BRANCH.to_string(),
            arguments: json!({
                "project": "proj-test",
                "branchName": "feature/PROJ-77"
            }),
        },
    };
    let wire = format!("{}\n", serde_json::to_string(&req).unwrap());
    stream.write_all(wire.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    // Wait until the GUI bridge receives the pending UI request.
    let ui_ev = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .expect("should receive UI event")
        .expect("channel open");
    assert_eq!(services.mcp_ui_bridge.list_pending().len(), 1);

    // Now abruptly close the MCP client socket.
    drop(stream);

    // Frontend must receive McpUiCancelledEvent and pending list must become empty.
    let cancel_ev = tokio::time::timeout(Duration::from_secs(5), cancel_rx.recv())
        .await
        .expect("should receive cancellation event on client disconnect")
        .expect("channel open");
    assert_eq!(cancel_ev.request_id, ui_ev.request_id);
    assert!(services.mcp_ui_bridge.list_pending().is_empty());

    services.shutdown().await;
}

#[tokio::test]
async fn desktop_dispatcher_unit_check_for_invalid_paths_and_unknown_project() {
    let (_app_tmp, _repo_tmp, services, _server, _discovery_file) =
        setup_desktop_with_project("generic", None).await;
    let dispatcher = DesktopMcpDispatcher::new(
        Arc::clone(&services),
        Arc::clone(&services.mcp_ui_bridge),
    );

    let err = dispatcher
        .call_tool(TOOL_GET_STATUS, json!({ "project": "no-such-project" }))
        .await
        .expect_err("unknown project should fail");
    assert_eq!(err.code, "PROJECT_NOT_FOUND");

    let err = dispatcher
        .call_tool(
            TOOL_PREPARE_COMMIT,
            json!({
                "project": "proj-test",
                "files": ["../outside.txt"],
                "message": "bad path"
            }),
        )
        .await
        .expect_err("path traversal should fail");
    assert_eq!(err.code, "INVALID_PARAMS");

    services.shutdown().await;
}
