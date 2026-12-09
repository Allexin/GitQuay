//! Unit and real localhost TCP/UDP + tempdir integration tests for `ue_plugin`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

use crate::adapter::unreal::{parse_uproject_file, UnrealAdapter, ACTION_INSTALL_PLUGIN};
use crate::adapter::{CommandOutput, CommandRunner, EngineAdapter, ProjectContext};
use crate::config::ConfigPaths;
use crate::error::{AppError, ErrorCategory, RecoveryAction};
use crate::platform::process::{ProcessInfo, ProcessInspector};
use crate::platform::shell::ShellLauncher;
use crate::platform::unreal::{UnrealInstall, UnrealInstallLocator};
use crate::platform::window::WindowFocuser;
use crate::ue_plugin::installer::{
    detect_plugin_status, install_or_update_plugin_in_dir, install_or_update_plugin_internal,
    normalize_line_endings, normalized_text_sha256, plugin_install_dir, LegacyPluginMigrationMode,
    PluginInstallOptions, PluginInstallStatus, BUNDLED_PLUGIN_TEMPLATES, BUNDLED_PLUGIN_VERSION,
    BUNDLED_PLUGIN_VERSION_NAME, LEGACY_DGS_PLUGIN_NAME, PLUGIN_MANIFEST_FILENAME, UE_PLUGIN_NAME,
};
use crate::ue_plugin::legacy_udp::{
    decode_legacy_command, decode_legacy_heartbeat, decode_legacy_metadata_reply,
    encode_legacy_diff_packages_request, encode_legacy_get_info_request, encode_legacy_heartbeat,
    encode_legacy_metadata_reply, encode_legacy_open_asset_request, LegacyMetadataReply,
    LegacyUdpConfig, LegacyUdpFallbackServer, LegacyUdpHeartbeat, LEGACY_UDP_MISSING_OUTER_TEXT,
};
use crate::ue_plugin::protocol::{
    IpcEndpointInfo, PluginConnectionEvent, PluginTransport, UE_PLUGIN_PROTOCOL_VERSION,
};
use crate::ue_plugin::server::{UePluginServerConfig, UePluginTcpServer};
use crate::ue_plugin::{
    DiffAssetsParams, ExternalAssetInfo, OpenAssetParams, UePluginService, UePluginServiceConfig,
};
use crate::DesktopServices;

// ---------------------------------------------------------------------------
// Deterministic test doubles for UnrealAdapter integration tests
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MockProcessInspector {
    processes: Mutex<Vec<ProcessInfo>>,
}

impl MockProcessInspector {
    fn with_processes(list: Vec<ProcessInfo>) -> Arc<Self> {
        Arc::new(Self {
            processes: Mutex::new(list),
        })
    }

    fn set_processes(&self, list: Vec<ProcessInfo>) {
        *self.processes.lock().unwrap() = list;
    }
}

impl ProcessInspector for MockProcessInspector {
    fn list_processes(&self) -> Vec<ProcessInfo> {
        self.processes.lock().unwrap().clone()
    }

    fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo> {
        self.processes
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.pid == pid)
            .cloned()
    }
}

#[derive(Default)]
struct NoopUnrealLocator;

impl UnrealInstallLocator for NoopUnrealLocator {
    fn find_by_association(&self, _association: &str) -> Result<Option<UnrealInstall>, AppError> {
        Ok(None)
    }

    fn list_installations(&self) -> Result<Vec<UnrealInstall>, AppError> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct NoopShellLauncher;

impl ShellLauncher for NoopShellLauncher {
    fn open_folder(&self, _path: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_file(&self, _path: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_terminal(&self, _cwd: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_in_ide(&self, _path: &Path, _configured_editor: Option<&str>) -> Result<(), AppError> {
        Ok(())
    }
    fn launch_detached(
        &self,
        _program: &Path,
        _args: &[OsString],
        _cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        Ok(0)
    }
}

#[derive(Default)]
struct NoopWindowFocuser;

impl WindowFocuser for NoopWindowFocuser {
    fn focus_process_window(&self, _pid: u32) -> Result<bool, AppError> {
        Ok(true)
    }
}

#[derive(Default)]
struct NoopCommandRunner;

#[async_trait]
impl CommandRunner for NoopCommandRunner {
    async fn run_command(
        &self,
        _program: &Path,
        _args: &[OsString],
        _cwd: &Path,
        _env: &HashMap<String, String>,
        _stage: &str,
    ) -> Result<CommandOutput, AppError> {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

async fn connect_and_hello(
    addr: SocketAddr,
    project_name: &str,
    project_path: &str,
    ue_version: &str,
    pid: u32,
) -> (
    BufReader<tokio::net::tcp::OwnedReadHalf>,
    tokio::net::tcp::OwnedWriteHalf,
    Value,
) {
    let stream = TcpStream::connect(addr)
        .await
        .expect("TCP connect to UePluginTcpServer should succeed");
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let hello = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "hello",
        "params": {
            "protocolVersion": UE_PLUGIN_PROTOCOL_VERSION,
            "projectName": project_name,
            "projectPath": project_path,
            "ueVersion": ue_version,
            "pid": pid,
            "pluginVersion": BUNDLED_PLUGIN_VERSION_NAME
        }
    });
    let line = format!("{hello}\n");
    write_half
        .write_all(line.as_bytes())
        .await
        .expect("hello write should succeed");
    write_half.flush().await.expect("hello flush should succeed");

    let mut resp_line = String::new();
    tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut resp_line))
        .await
        .expect("hello response should arrive promptly")
        .expect("hello response read should succeed");
    let resp: Value = serde_json::from_str(resp_line.trim()).expect("hello response valid JSON");
    (reader, write_half, resp)
}

async fn read_json_line(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    timeout: Duration,
) -> Value {
    let mut line = String::new();
    let bytes = tokio::time::timeout(timeout, reader.read_line(&mut line))
        .await
        .expect("expected JSON-RPC line before timeout")
        .expect("read_line should succeed");
    assert!(bytes > 0, "unexpected EOF while waiting for JSON-RPC line");
    serde_json::from_str(line.trim()).expect("line should be valid JSON")
}

async fn write_json_line(write_half: &mut tokio::net::tcp::OwnedWriteHalf, value: &Value) {
    let line = format!("{value}\n");
    write_half
        .write_all(line.as_bytes())
        .await
        .expect("write should succeed");
    write_half.flush().await.expect("flush should succeed");
}

// ---------------------------------------------------------------------------
// 1. Desktop startup wiring, ipc.json lifecycle, & port fallback tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_services_startup_wires_ipc_json_adapter_registry_and_shutdown() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    let ipc_path = config_paths.ipc_file();

    let proj_dir = temp.path().join("DesktopWiredGame");
    let uproj = proj_dir.join("DesktopWiredGame.uproject");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(&uproj, r#"{ "FileVersion": 3, "EngineAssociation": "5.7" }"#).unwrap();

    let services = DesktopServices::start_for_paths(config_paths.clone())
        .await
        .expect("DesktopServices should start cleanly");
    assert!(
        ipc_path.is_file(),
        "DesktopServices startup must write ConfigPaths::ipc_file()"
    );

    let parsed_ipc: IpcEndpointInfo =
        serde_json::from_str(&fs::read_to_string(&ipc_path).expect("read ipc.json"))
            .expect("parse ipc.json");
    assert_eq!(parsed_ipc.host, "127.0.0.1");
    assert_eq!(parsed_ipc.port, services.plugin_service.tcp_port());
    assert_eq!(parsed_ipc.protocol_version, UE_PLUGIN_PROTOCOL_VERSION);
    assert!(parsed_ipc.legacy_udp_port.is_some());

    let unreal = services
        .adapter_registry
        .unreal_adapter()
        .expect("AdapterRegistry must expose wired UnrealAdapter");
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);
    assert!(!unreal.plugin_connection_status(&ctx).connected);

    let endpoint_addr: SocketAddr = format!("{}:{}", parsed_ipc.host, parsed_ipc.port)
        .parse()
        .unwrap();
    let (mut reader, mut writer, ack) = connect_and_hello(
        endpoint_addr,
        "DesktopWiredGame",
        &uproj.display().to_string(),
        "5.7.0",
        31337,
    )
    .await;
    assert_eq!(ack["result"]["accepted"], true);

    let status = unreal.plugin_connection_status(&ctx);
    assert!(status.connected);
    assert_eq!(status.session.as_ref().unwrap().pid, 31337);

    let responder = tokio::spawn(async move {
        let req = read_json_line(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(req["method"], "getExternalAssetInfo");
        write_json_line(
            &mut writer,
            &json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": [{
                    "packagePath": "/Game/__ExternalActors__/Maps/Startup/0/00/A1",
                    "actorLabel": "StartupLamp",
                    "assetClass": "PointLight",
                    "outerMap": "/Game/Maps/Startup"
                }]
            }),
        )
        .await;
    });

    let info = unreal
        .get_external_asset_info(
            &ctx,
            vec!["/Game/__ExternalActors__/Maps/Startup/0/00/A1".to_string()],
        )
        .await
        .expect("wired UnrealAdapter should query connected editor plugin");
    assert_eq!(info.len(), 1);
    assert_eq!(info[0].actor_label.as_deref(), Some("StartupLamp"));
    let _ = responder.await;

    services.shutdown().await;
    assert!(
        !ipc_path.exists(),
        "DesktopServices shutdown must remove ipc.json"
    );
}

#[tokio::test]
async fn tcp_server_writes_ipc_json_falls_back_on_busy_port_and_cleans_up_on_shutdown() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    let ipc_path = config_paths.ipc_file();

    let occupied = TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("occupy port");
    let busy_port = occupied.local_addr().unwrap().port();

    let cfg = UePluginServerConfig {
        preferred_port: busy_port,
        fallback_to_ephemeral: true,
        ipc_file_path: Some(ipc_path.clone()),
        ..Default::default()
    };

    let server = UePluginTcpServer::start(cfg)
        .await
        .expect("server should fall back to ephemeral port");
    assert_ne!(server.port(), busy_port);
    assert!(ipc_path.is_file(), "ipc.json must be written atomically");

    let raw_ipc = fs::read_to_string(&ipc_path).expect("read ipc.json");
    let parsed: IpcEndpointInfo = serde_json::from_str(&raw_ipc).expect("parse ipc.json");
    assert_eq!(parsed.host, "127.0.0.1");
    assert_eq!(parsed.port, server.port());
    assert_eq!(parsed.protocol_version, UE_PLUGIN_PROTOCOL_VERSION);
    assert_eq!(parsed.pid, std::process::id());
    assert_eq!(parsed.instance_id, server.endpoint_info().instance_id);

    server.shutdown().await;
    assert!(
        !ipc_path.exists(),
        "ipc.json must be cleaned up when server shuts down"
    );
    drop(occupied);
}

#[tokio::test]
async fn tcp_client_reconnects_after_server_restart_on_new_port_via_ipc_json() {
    let temp = TempDir::new().expect("tempdir");
    let ipc_path = temp.path().join("ipc.json");
    let proj_dir = temp.path().join("RestartGame");
    fs::create_dir_all(&proj_dir).unwrap();

    let server1 = UePluginTcpServer::start(
        UePluginServerConfig::ephemeral()
            .with_ipc_file(&ipc_path)
            .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
    )
    .await
    .expect("server1");
    let port1 = server1.port();

    let (mut reader1, _writer1, ack1) = connect_and_hello(
        server1.local_addr(),
        "RestartGame",
        &proj_dir.display().to_string(),
        "5.7.0",
        5001,
    )
    .await;
    assert_eq!(ack1["result"]["accepted"], true);

    server1.shutdown().await;
    let mut eof_buf = String::new();
    let n = tokio::time::timeout(Duration::from_secs(2), reader1.read_line(&mut eof_buf))
        .await
        .expect("EOF should arrive promptly")
        .expect("read_line should return Ok(0) on graceful EOF");
    assert_eq!(n, 0, "graceful server shutdown must deliver TCP EOF");

    let hold_port1 =
        TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port1))).await;
    let server2 = UePluginTcpServer::start(
        UePluginServerConfig::ephemeral()
            .with_ipc_file(&ipc_path)
            .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
    )
    .await
    .expect("server2");
    assert_ne!(server2.port(), port1);

    let new_ipc: IpcEndpointInfo =
        serde_json::from_str(&fs::read_to_string(&ipc_path).unwrap()).unwrap();
    assert_eq!(new_ipc.port, server2.port());

    let (_reader2, _writer2, ack2) = connect_and_hello(
        format!("{}:{}", new_ipc.host, new_ipc.port).parse().unwrap(),
        "RestartGame",
        &proj_dir.display().to_string(),
        "5.7.0",
        5001,
    )
    .await;
    assert_eq!(ack2["result"]["accepted"], true);
    assert!(server2.connection_status_for_project(&proj_dir, None).connected);

    server2.shutdown().await;
    drop(hold_port1);
}

#[tokio::test]
async fn tcp_reconnect_with_inflight_asset_request_isolates_old_response_and_uses_distinct_ids() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("InflightReconnectGame");
    let uproj = proj_dir.join("InflightReconnectGame.uproject");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(&uproj, "{}").unwrap();

    let server = Arc::new(
        UePluginTcpServer::start(
            UePluginServerConfig::ephemeral()
                .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
        )
        .await
        .expect("start server"),
    );

    // Connection #1 receives an asset query, then disconnects BEFORE answering.
    let (mut reader1, writer1, _ack1) = connect_and_hello(
        server.local_addr(),
        "InflightReconnectGame",
        &uproj.display().to_string(),
        "5.7.0",
        4001,
    )
    .await;

    let s1 = Arc::clone(&server);
    let p1 = proj_dir.clone();
    let u1 = uproj.clone();
    let inflight1 = tokio::spawn(async move {
        s1.get_external_asset_info(
            &p1,
            Some(&u1),
            vec!["/Game/__ExternalActors__/Maps/M/0/00/OldAsset".to_string()],
        )
        .await
    });

    let req1 = read_json_line(&mut reader1, Duration::from_secs(2)).await;
    let id1 = req1["id"].as_u64().expect("numeric id1");
    drop(reader1);
    drop(writer1);

    let err1 = tokio::time::timeout(Duration::from_secs(2), inflight1)
        .await
        .expect("inflight1 finishes promptly")
        .expect("join ok")
        .expect_err("inflight1 must fail on disconnect");
    assert_eq!(err1.category, ErrorCategory::Network);

    // Connection #2 reconnects for the same project and receives a NEW query.
    let (mut reader2, mut writer2, _ack2) = connect_and_hello(
        server.local_addr(),
        "InflightReconnectGame",
        &uproj.display().to_string(),
        "5.7.0",
        4001,
    )
    .await;

    let s2 = Arc::clone(&server);
    let p2 = proj_dir.clone();
    let u2 = uproj.clone();
    let inflight2 = tokio::spawn(async move {
        s2.get_external_asset_info(
            &p2,
            Some(&u2),
            vec!["/Game/__ExternalActors__/Maps/M/0/00/NewAsset".to_string()],
        )
        .await
    });

    let req2 = read_json_line(&mut reader2, Duration::from_secs(2)).await;
    let id2 = req2["id"].as_u64().expect("numeric id2");
    assert_ne!(
        id1, id2,
        "Server must assign globally unique monotonic JSON-RPC IDs across reconnects"
    );

    // Even if a stray stale response for `id1` arrives on Connection #2, server ignores it
    // and only resolves `inflight2` with the true `id2` response!
    write_json_line(
        &mut writer2,
        &json!({
            "jsonrpc": "2.0",
            "id": id1,
            "result": [{
                "packagePath": "/Game/__ExternalActors__/Maps/M/0/00/OldAsset",
                "actorLabel": "STALE_RESULT"
            }]
        }),
    )
    .await;
    write_json_line(
        &mut writer2,
        &json!({
            "jsonrpc": "2.0",
            "id": id2,
            "result": [{
                "packagePath": "/Game/__ExternalActors__/Maps/M/0/00/NewAsset",
                "actorLabel": "FRESH_RESULT",
                "assetClass": "StaticMeshActor",
                "outerMap": "/Game/Maps/M"
            }]
        }),
    )
    .await;

    let res2 = tokio::time::timeout(Duration::from_secs(2), inflight2)
        .await
        .expect("inflight2 completes")
        .expect("join ok")
        .expect("inflight2 ok");
    assert_eq!(res2.len(), 1);
    assert_eq!(res2[0].actor_label.as_deref(), Some("FRESH_RESULT"));

    server.shutdown().await;
}

#[tokio::test]
async fn tcp_server_shutdown_does_not_delete_ipc_json_overwritten_by_newer_instance() {
    let temp = TempDir::new().expect("tempdir");
    let ipc_path = temp.path().join("ipc.json");

    let server_a =
        UePluginTcpServer::start(UePluginServerConfig::ephemeral().with_ipc_file(&ipc_path))
            .await
            .expect("server_a");
    let server_b =
        UePluginTcpServer::start(UePluginServerConfig::ephemeral().with_ipc_file(&ipc_path))
            .await
            .expect("server_b");

    server_a.shutdown().await;
    assert!(ipc_path.is_file(), "server_b's ipc.json must remain intact");
    let parsed: IpcEndpointInfo =
        serde_json::from_str(&fs::read_to_string(&ipc_path).unwrap()).unwrap();
    assert_eq!(parsed.instance_id, server_b.endpoint_info().instance_id);

    server_b.shutdown().await;
    assert!(!ipc_path.exists(), "server_b shutdown removes its own ipc.json");
}

#[tokio::test]
async fn tcp_hello_handshake_tracks_project_and_rejects_invalid_protocol() {
    let temp = TempDir::new().expect("tempdir");
    let project_a_dir = temp.path().join("AlphaGame");
    let project_a_uproj = project_a_dir.join("AlphaGame.uproject");
    let project_b_dir = temp.path().join("BetaGame");
    let project_b_uproj = project_b_dir.join("BetaGame.uproject");
    fs::create_dir_all(&project_a_dir).unwrap();
    fs::create_dir_all(&project_b_dir).unwrap();
    fs::write(&project_a_uproj, "{}").unwrap();
    fs::write(&project_b_uproj, "{}").unwrap();

    let server = UePluginTcpServer::start(
        UePluginServerConfig::ephemeral()
            .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
    )
    .await
    .expect("start server");
    let mut events = server.subscribe_events();

    {
        let stream = TcpStream::connect(server.local_addr()).await.unwrap();
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        write_json_line(
            &mut write_half,
            &json!({ "jsonrpc": "2.0", "id": 10, "method": "ping", "params": {} }),
        )
        .await;
        let pre_err = read_json_line(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(pre_err["error"]["code"], -32600);

        write_json_line(
            &mut write_half,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "hello",
                "params": {
                    "protocolVersion": 999,
                    "projectName": "AlphaGame",
                    "projectPath": project_a_uproj.display().to_string(),
                    "ueVersion": "5.7.0",
                    "pid": 1234
                }
            }),
        )
        .await;
        let ver_err = read_json_line(&mut reader, Duration::from_secs(2)).await;
        assert_eq!(ver_err["error"]["code"], -32602);
        assert!(server.list_sessions().is_empty());
    }

    let (_reader, _writer, hello_ack) = connect_and_hello(
        server.local_addr(),
        "AlphaGame",
        &project_a_uproj.display().to_string(),
        "5.7.0",
        9876,
    )
    .await;

    assert_eq!(hello_ack["id"], 1);
    assert_eq!(hello_ack["result"]["accepted"], true);
    assert_eq!(
        hello_ack["result"]["protocolVersion"],
        UE_PLUGIN_PROTOCOL_VERSION
    );

    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("Connected event")
        .expect("event ok");
    match event {
        PluginConnectionEvent::Connected { session } => {
            assert_eq!(session.project_name, "AlphaGame");
            assert_eq!(session.ue_version, "5.7.0");
            assert_eq!(session.pid, 9876);
            assert_eq!(session.transport, PluginTransport::TcpJsonRpc);
        }
        other => panic!("expected Connected event, got {other:?}"),
    }

    let status_by_dir = server.connection_status_for_project(&project_a_dir, None);
    assert!(status_by_dir.connected);
    assert_eq!(status_by_dir.session.as_ref().unwrap().pid, 9876);

    let status_by_file =
        server.connection_status_for_project(&project_a_dir, Some(&project_a_uproj));
    assert!(status_by_file.connected);

    let status_b = server.connection_status_for_project(&project_b_dir, Some(&project_b_uproj));
    assert!(!status_b.connected);

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 2. Keepalive ping/pong & immediate offline detection tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tcp_keepalive_ping_pong_maintains_connection_and_detects_missed_pong() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("KeepaliveGame");
    fs::create_dir_all(&proj_dir).unwrap();

    let server = UePluginTcpServer::start(
        UePluginServerConfig::ephemeral()
            .with_keepalive(Duration::from_millis(60), Duration::from_millis(120)),
    )
    .await
    .expect("start server");
    let mut events = server.subscribe_events();

    let (mut reader, mut writer, _ack) = connect_and_hello(
        server.local_addr(),
        "KeepaliveGame",
        &proj_dir.display().to_string(),
        "5.7.0",
        5555,
    )
    .await;

    let _ = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("connected event");

    write_json_line(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 77, "method": "ping", "params": {} }),
    )
    .await;
    let client_ping_reply = read_json_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(client_ping_reply["id"], 77);
    assert_eq!(client_ping_reply["result"]["pong"], true);

    let ping1 = read_json_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(ping1["method"], "ping");
    write_json_line(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": ping1["id"], "result": { "pong": true } }),
    )
    .await;

    let ping2 = read_json_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(ping2["method"], "ping");
    write_json_line(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "method": "pong", "params": {} }),
    )
    .await;

    assert!(server.connection_status_for_project(&proj_dir, None).connected);

    let ping3 = read_json_line(&mut reader, Duration::from_secs(2)).await;
    assert_eq!(ping3["method"], "ping");

    let disconnect_event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("missed pong should trigger Disconnected event")
        .expect("event ok");
    match disconnect_event {
        PluginConnectionEvent::Disconnected {
            project_name,
            reason,
            ..
        } => {
            assert_eq!(project_name, "KeepaliveGame");
            assert!(
                reason.to_ascii_lowercase().contains("keepalive")
                    || reason.to_ascii_lowercase().contains("ping"),
                "disconnect reason should mention keepalive/ping: {reason}"
            );
        }
        other => panic!("expected Disconnected event, got {other:?}"),
    }

    assert!(!server.connection_status_for_project(&proj_dir, None).connected);
    server.shutdown().await;
}

#[tokio::test]
async fn tcp_socket_close_triggers_immediate_offline_detection() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("ImmediateDropGame");
    fs::create_dir_all(&proj_dir).unwrap();

    let server = UePluginTcpServer::start(
        UePluginServerConfig::ephemeral()
            .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
    )
    .await
    .expect("start server");
    let mut events = server.subscribe_events();

    let (reader, writer, _ack) = connect_and_hello(
        server.local_addr(),
        "ImmediateDropGame",
        &proj_dir.display().to_string(),
        "5.7.0",
        6001,
    )
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(2), events.recv()).await;
    assert!(server.connection_status_for_project(&proj_dir, None).connected);

    drop(reader);
    drop(writer);

    let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
        .await
        .expect("socket close must be detected immediately (<500ms)")
        .expect("event ok");
    assert!(matches!(event, PluginConnectionEvent::Disconnected { .. }));
    assert!(!server.connection_status_for_project(&proj_dir, None).connected);

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 3. Batched getExternalAssetInfo, openAsset, and diffAssets RPC tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tcp_rpc_roundtrips_for_batched_external_assets_open_asset_and_diff_assets() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("RpcWorld");
    let uproj = proj_dir.join("RpcWorld.uproject");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(&uproj, "{}").unwrap();

    let server = Arc::new(
        UePluginTcpServer::start(
            UePluginServerConfig::ephemeral()
                .with_keepalive(Duration::from_secs(60), Duration::from_secs(5)),
        )
        .await
        .expect("start server"),
    );

    let (mut reader, mut writer, _ack) = connect_and_hello(
        server.local_addr(),
        "RpcWorld",
        &uproj.display().to_string(),
        "5.7.0",
        7777,
    )
    .await;

    let client_task = tokio::spawn(async move {
        loop {
            let mut line = String::new();
            let Ok(n) = reader.read_line(&mut line).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let msg: Value = serde_json::from_str(line.trim()).unwrap();
            let id = msg["id"].clone();
            let method = msg["method"].as_str().unwrap_or("");
            match method {
                "getExternalAssetInfo" => {
                    let paths = msg["params"]["paths"].as_array().unwrap();
                    let items: Vec<Value> = paths
                        .iter()
                        .map(|p| {
                            let s = p.as_str().unwrap();
                            if s.contains("Missing") {
                                json!({
                                    "packagePath": s,
                                    "error": "Asset not found in AssetRegistry"
                                })
                            } else {
                                json!({
                                    "packagePath": s,
                                    "actorLabel": format!("LabelFor({})", s.rsplit('/').next().unwrap_or(s)),
                                    "assetClass": "StaticMeshActor",
                                    "outerMap": "/Game/Maps/OpenWorld"
                                })
                            }
                        })
                        .collect();
                    write_json_line(
                        &mut writer,
                        &json!({ "jsonrpc": "2.0", "id": id, "result": items }),
                    )
                    .await;
                }
                "openAsset" => {
                    let asset_path = msg["params"]["assetPath"].as_str().unwrap();
                    if asset_path.contains("BadAsset") {
                        write_json_line(
                            &mut writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "opened": false, "error": "Asset does not exist" }
                            }),
                        )
                        .await;
                    } else {
                        write_json_line(
                            &mut writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "opened": true }
                            }),
                        )
                        .await;
                    }
                }
                "diffAssets" => {
                    let old_path = msg["params"]["oldFilePath"].as_str().unwrap();
                    let new_path = msg["params"]["newFilePath"].as_str().unwrap();
                    assert!(!old_path.is_empty() && !new_path.is_empty());
                    if old_path.contains("fail_launch") {
                        write_json_line(
                            &mut writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "opened": false,
                                    "error": "Failed to launch external text diff tool 'P4Merge.exe' for asset diff."
                                }
                            }),
                        )
                        .await;
                    } else {
                        write_json_line(
                            &mut writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "opened": true }
                            }),
                        )
                        .await;
                    }
                }
                _ => {}
            }
        }
    });

    let empty = server
        .get_external_asset_info(&proj_dir, Some(&uproj), vec![])
        .await
        .expect("empty batch ok");
    assert!(empty.is_empty());

    let batch = server
        .get_external_asset_info(
            &proj_dir,
            Some(&uproj),
            vec![
                "/Game/__ExternalActors__/Maps/OpenWorld/1/AB/ActorOne".to_string(),
                "/Game/__ExternalObjects__/Maps/OpenWorld/2/CD/ObjTwo".to_string(),
                "/Game/__ExternalActors__/Maps/OpenWorld/0/00/Missing".to_string(),
            ],
        )
        .await
        .expect("batched getExternalAssetInfo should succeed");
    assert_eq!(batch.len(), 3);
    assert_eq!(
        batch[0],
        ExternalAssetInfo {
            package_path: "/Game/__ExternalActors__/Maps/OpenWorld/1/AB/ActorOne".to_string(),
            actor_label: Some("LabelFor(ActorOne)".to_string()),
            asset_class: Some("StaticMeshActor".to_string()),
            outer_map: Some("/Game/Maps/OpenWorld".to_string()),
            error: None,
        }
    );
    assert_eq!(batch[1].actor_label.as_deref(), Some("LabelFor(ObjTwo)"));
    assert_eq!(
        batch[2].error.as_deref(),
        Some("Asset not found in AssetRegistry")
    );

    let opened = server
        .open_asset(
            &proj_dir,
            Some(&uproj),
            OpenAssetParams {
                asset_path: "/Game/Blueprints/BP_Hero".to_string(),
                focus_editor: true,
            },
        )
        .await
        .expect("openAsset should succeed");
    assert!(opened.opened);

    let open_err = server
        .open_asset(
            &proj_dir,
            Some(&uproj),
            OpenAssetParams {
                asset_path: "/Game/Blueprints/BadAsset".to_string(),
                focus_editor: true,
            },
        )
        .await
        .expect_err("failed openAsset must return structured AppError");
    assert_eq!(open_err.category, ErrorCategory::Platform);
    assert!(open_err.message.contains("Asset does not exist"));

    let diffed = server
        .diff_assets(
            &proj_dir,
            Some(&uproj),
            DiffAssetsParams {
                old_file_path: temp.path().join("remote.uasset").display().to_string(),
                new_file_path: temp.path().join("local.uasset").display().to_string(),
                package_path: Some("/Game/Blueprints/BP_Hero".to_string()),
                old_revision: Some("origin/main".to_string()),
                new_revision: Some("Local".to_string()),
            },
        )
        .await
        .expect("diffAssets should succeed");
    assert!(diffed.opened);
    assert!(!diffed.unsupported);

    // Failed external text diff tool launch (e.g. missing P4Merge.exe) surfaces structured AppError.
    let diff_launch_err = server
        .diff_assets(
            &proj_dir,
            Some(&uproj),
            DiffAssetsParams {
                old_file_path: temp.path().join("fail_launch_old.uasset").display().to_string(),
                new_file_path: temp.path().join("fail_launch_new.uasset").display().to_string(),
                package_path: Some("/Game/Data/DA_Config".to_string()),
                old_revision: Some("origin/main".to_string()),
                new_revision: Some("Local".to_string()),
            },
        )
        .await
        .expect_err("failed external diff tool launch must return structured AppError");
    assert_eq!(diff_launch_err.category, ErrorCategory::Platform);
    assert_eq!(diff_launch_err.stage, "ue_plugin.diff_assets");
    assert!(diff_launch_err.message.contains("P4Merge.exe"));

    server.shutdown().await;
    let _ = client_task.await;
}

// ---------------------------------------------------------------------------
// 4. Isolated Legacy UDP 50505 deployed DGS wire fixtures & correlation tests
// ---------------------------------------------------------------------------

// TODO(remove-2027-12): Remove legacy UDP 50505 wire fixture tests.
#[test]
fn legacy_udp_deployed_dgs_wire_fixtures_match_independent_raw_bytes_in_both_directions() {
    // 1. Deployed online/offline heartbeat: `0xFD<1|0>#<project>#<receive-port>\0`
    let raw_online_hb = b"\xFD1#MyGame#54321\x00";
    let decoded_hb = decode_legacy_heartbeat(raw_online_hb).expect("decode online heartbeat");
    assert_eq!(
        decoded_hb,
        LegacyUdpHeartbeat {
            online: true,
            project: "MyGame".to_string(),
            receive_port: 54321,
        }
    );
    assert_eq!(encode_legacy_heartbeat(&decoded_hb).unwrap(), raw_online_hb);

    let raw_offline_hb = b"\xFD0#MyGame#54321\x00";
    let decoded_off = decode_legacy_heartbeat(raw_offline_hb).expect("decode offline heartbeat");
    assert!(!decoded_off.online);
    assert_eq!(encode_legacy_heartbeat(&decoded_off).unwrap(), raw_offline_hb);

    // 2. Deployed GET_INFO request: `CMD&GET_INFO=<package>\0`
    let raw_get_info = b"CMD&GET_INFO=/Game/__ExternalActors__/Maps/World/0/AA/Lamp\x00";
    assert_eq!(
        encode_legacy_get_info_request("/Game/__ExternalActors__/Maps/World/0/AA/Lamp").unwrap(),
        raw_get_info
    );
    assert_eq!(
        decode_legacy_command(raw_get_info).unwrap(),
        "CMD&GET_INFO=/Game/__ExternalActors__/Maps/World/0/AA/Lamp"
    );

    // 3. Deployed OPEN asset request: bare NUL-terminated package path `<package>\0`
    let raw_open = b"/Game/Blueprints/BP_Hero\x00";
    assert_eq!(
        encode_legacy_open_asset_request("/Game/Blueprints/BP_Hero").unwrap(),
        raw_open
    );

    // 4. Deployed DIFF packages request: `<old-package>=<new-package>\0`
    let raw_diff = b"/Temp/Old_BP_Hero=/Game/Blueprints/BP_Hero\x00";
    assert_eq!(
        encode_legacy_diff_packages_request("/Temp/Old_BP_Hero", "/Game/Blueprints/BP_Hero")
            .unwrap(),
        raw_diff
    );

    // 5. Deployed metadata reply in EXACT deployed DGS field order:
    //    `0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0`
    let raw_meta_reply =
        b"\xFEMyGame#/Game/__ExternalActors__/Maps/World/0/AA/Lamp#/Game/Maps/World#StreetLamp#PointLight_0\x00";
    let decoded_meta =
        decode_legacy_metadata_reply(raw_meta_reply).expect("decode deployed 0xFE metadata reply");
    assert_eq!(
        decoded_meta,
        LegacyMetadataReply {
            project: "MyGame".to_string(),
            info: ExternalAssetInfo {
                package_path: "/Game/__ExternalActors__/Maps/World/0/AA/Lamp".to_string(),
                actor_label: Some("StreetLamp".to_string()),
                asset_class: Some("PointLight_0".to_string()),
                outer_map: Some("/Game/Maps/World".to_string()),
                error: None,
            },
        }
    );
    assert_eq!(
        encode_legacy_metadata_reply(&decoded_meta).unwrap(),
        raw_meta_reply
    );

    // 6. Exact deployed DGS missing-package response:
    //    `0xFE<project>#<package>#Package not found or invalid#no data#no data\0`
    let raw_missing_reply =
        b"\xFEMyGame#/Game/__ExternalActors__/Maps/World/0/00/Missing#Package not found or invalid#no data#no data\x00";
    let decoded_missing =
        decode_legacy_metadata_reply(raw_missing_reply).expect("decode missing-package reply");
    assert_eq!(decoded_missing.project, "MyGame");
    assert_eq!(
        decoded_missing.info.package_path,
        "/Game/__ExternalActors__/Maps/World/0/00/Missing"
    );
    assert!(decoded_missing.info.actor_label.is_none());
    assert!(decoded_missing.info.asset_class.is_none());
    assert!(decoded_missing.info.outer_map.is_none());
    assert_eq!(
        decoded_missing.info.error.as_deref(),
        Some(LEGACY_UDP_MISSING_OUTER_TEXT)
    );
    assert_eq!(
        encode_legacy_metadata_reply(&decoded_missing).unwrap(),
        raw_missing_reply
    );

    // 7. Reject malformed frames:
    assert!(decode_legacy_heartbeat(b"").is_err());
    assert!(decode_legacy_heartbeat(b"\xFE1#MyGame#54321\x00").is_err());
    assert!(decode_legacy_heartbeat(b"\xFD1#MyGame#54321").is_err());
    assert!(decode_legacy_heartbeat(b"\xFD2#MyGame#54321\x00").is_err());
    assert!(decode_legacy_heartbeat(b"\xFD1#MyGame#0\x00").is_err());
    assert!(decode_legacy_metadata_reply(b"\xFDMyGame#/Game/A###\x00").is_err());
    assert!(decode_legacy_metadata_reply(b"\xFEOnlyOneField\x00").is_err());
    assert!(decode_legacy_command(b"\xFDCMD&GET_INFO=/Game/A\x00").is_err());
}

// TODO(remove-2027-12): Remove legacy UDP 50505 deployed interoperability test.
#[tokio::test]
async fn legacy_udp_dgs_protocol_interoperates_in_deployed_format_and_yields_to_tcp() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("DualProtoGame");
    let uproj = proj_dir.join("DualProtoGame.uproject");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(&uproj, "{}").unwrap();

    let mut svc_cfg = UePluginServiceConfig::ephemeral(true);
    svc_cfg.tcp = svc_cfg
        .tcp
        .with_keepalive(Duration::from_secs(60), Duration::from_secs(5));
    svc_cfg.legacy_udp = Some(LegacyUdpConfig {
        preferred_port: 0,
        fallback_to_ephemeral: true,
        peer_ttl: Duration::from_millis(350),
        request_timeout: Duration::from_secs(2),
        // Use a distinct outbound request socket to verify fixed listener reply delivery!
        separate_request_socket: true,
    });

    let service = UePluginService::start(svc_cfg)
        .await
        .expect("start UePluginService");
    let discovery_port = service.legacy_udp_port().expect("legacy UDP port");
    let discovery_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, discovery_port));
    let request_source_addr = service
        .legacy_udp_server()
        .unwrap()
        .request_local_addr();
    assert_ne!(
        request_source_addr.port(),
        discovery_addr.port(),
        "request and reply sockets must be distinct"
    );

    // Distinct heartbeat sender socket vs advertised receive socket proves commands target `<receive-port>`.
    let heartbeat_sender_sock =
        UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap();
    let advertised_recv_sock = Arc::new(
        UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
            .await
            .unwrap(),
    );
    let advertised_port = advertised_recv_sock.local_addr().unwrap().port();

    // 1. Send deployed DGS heartbeat `0xFD1#DualProtoGame#<advertised_port>\0`.
    let mut raw_hb = vec![0xFD];
    raw_hb.extend_from_slice(format!("1#DualProtoGame#{advertised_port}").as_bytes());
    raw_hb.push(0x00);
    heartbeat_sender_sock
        .send_to(&raw_hb, discovery_addr)
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(40)).await;
    let status_udp = service.connection_status_for_project(&proj_dir, Some(&uproj));
    assert!(status_udp.connected);
    assert_eq!(
        status_udp.session.as_ref().unwrap().transport,
        PluginTransport::LegacyUdp
    );

    // Record exact raw commands received by the deployed DGS plugin mock on `advertised_recv_sock`.
    // Notice the mock plugin ALWAYS sends 0xFE replies to the FIXED `discovery_addr` listener
    // (NOT to `src`, which is the separate ephemeral request socket!), matching deployed DGS!
    let received_commands = Arc::new(Mutex::new(Vec::<String>::new()));
    let rec_clone = Arc::clone(&received_commands);
    let responder_sock = Arc::clone(&advertised_recv_sock);
    let responder_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        for _ in 0..4 {
            let Ok(Ok((len, src))) =
                tokio::time::timeout(Duration::from_secs(3), responder_sock.recv_from(&mut buf))
                    .await
            else {
                break;
            };
            assert_eq!(
                src.port(),
                request_source_addr.port(),
                "requests should originate from the distinct request socket"
            );
            assert_eq!(buf[len - 1], 0x00, "legacy request must be NUL-terminated");
            let req = std::str::from_utf8(&buf[..len - 1]).unwrap().to_string();
            rec_clone.lock().unwrap().push(req.clone());

            if let Some(pkg) = req.strip_prefix("CMD&GET_INFO=") {
                // Emit EXACT deployed DGS format to the fixed listener (`discovery_addr`):
                // Found:   0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0
                // Missing: 0xFE<project>#<package>#Package not found or invalid#no data#no data\0
                let reply_body = if pkg.contains("Missing") {
                    format!("DualProtoGame#{pkg}#Package not found or invalid#no data#no data")
                } else {
                    format!(
                        "DualProtoGame#{pkg}#/Game/Maps/LegacyMap#LegacyActor_{}#SM_Tree_0",
                        pkg.rsplit('/').next().unwrap_or(pkg)
                    )
                };
                let mut wire = vec![0xFE];
                wire.extend_from_slice(reply_body.as_bytes());
                wire.push(0x00);
                let _ = responder_sock.send_to(&wire, discovery_addr).await;
            }
            // Note: Deployed DGS sends NO acknowledgement for bare open or `<pkgA>=<pkgB>` diff!
        }
    });

    // 2. Metadata query (1 found + 1 missing) using exact deployed 0xFE format across distinct sockets.
    let info = service
        .get_external_asset_info(
            &proj_dir,
            Some(&uproj),
            vec![
                "/Game/__ExternalActors__/Maps/LegacyMap/0/AA/Tree".to_string(),
                "/Game/__ExternalActors__/Maps/LegacyMap/0/00/Missing".to_string(),
            ],
        )
        .await
        .expect("legacy UDP getExternalAssetInfo");
    assert_eq!(info.len(), 2);
    assert_eq!(
        info[0],
        ExternalAssetInfo {
            package_path: "/Game/__ExternalActors__/Maps/LegacyMap/0/AA/Tree".to_string(),
            actor_label: Some("LegacyActor_Tree".to_string()),
            asset_class: Some("SM_Tree_0".to_string()),
            outer_map: Some("/Game/Maps/LegacyMap".to_string()),
            error: None,
        }
    );
    assert_eq!(
        info[1].error.as_deref(),
        Some(LEGACY_UDP_MISSING_OUTER_TEXT)
    );
    assert!(info[1].actor_label.is_none());
    assert!(info[1].asset_class.is_none());
    assert!(info[1].outer_map.is_none());

    // 3. Open asset sends bare NUL-terminated package path (fire-and-forget, no ack).
    let opened = service
        .open_asset(
            &proj_dir,
            Some(&uproj),
            OpenAssetParams {
                asset_path: "/Game/Maps/LegacyMap".to_string(),
                focus_editor: true,
            },
        )
        .await
        .expect("legacy UDP bare openAsset");
    assert!(opened.opened);

    // 4. Package-name diff sends `<old-pkg>=<new-pkg>\0` (fire-and-forget, no ack).
    let pkg_diff = service
        .diff_assets(
            &proj_dir,
            Some(&uproj),
            DiffAssetsParams {
                old_file_path: "/Temp/Old_Map".to_string(),
                new_file_path: "/Game/Maps/LegacyMap".to_string(),
                package_path: None,
                old_revision: None,
                new_revision: None,
            },
        )
        .await
        .expect("legacy UDP package diff");
    assert!(pkg_diff.opened);
    assert!(!pkg_diff.unsupported);

    // 5. File-based diff (`.uasset` on disk) CANNOT be consumed by deployed DGS -> returns explicit
    //    `unsupported: true` so caller falls back to `gitquay merge-proxy`!
    let file_diff = service
        .diff_assets(
            &proj_dir,
            Some(&uproj),
            DiffAssetsParams {
                old_file_path: temp.path().join("remote.uasset").display().to_string(),
                new_file_path: temp.path().join("local.uasset").display().to_string(),
                package_path: Some("/Game/Maps/LegacyMap".to_string()),
                old_revision: Some("HEAD".to_string()),
                new_revision: Some("Local".to_string()),
            },
        )
        .await
        .expect("file-based diff on legacy UDP must return explicit unsupported result");
    assert!(!file_diff.opened);
    assert!(file_diff.unsupported);
    assert!(file_diff
        .error
        .as_deref()
        .unwrap_or("")
        .contains("merge-proxy"));

    let _ = responder_task.await;
    let cmds = received_commands.lock().unwrap().clone();
    assert_eq!(
        cmds,
        vec![
            "CMD&GET_INFO=/Game/__ExternalActors__/Maps/LegacyMap/0/AA/Tree",
            "CMD&GET_INFO=/Game/__ExternalActors__/Maps/LegacyMap/0/00/Missing",
            "/Game/Maps/LegacyMap",
            "/Temp/Old_Map=/Game/Maps/LegacyMap",
        ]
    );

    // 6. Connect primary TCP session for the SAME project -> service strictly prefers TCP over UDP.
    let (tcp_r, tcp_w, _ack) = connect_and_hello(
        service.tcp_local_addr(),
        "DualProtoGame",
        &uproj.display().to_string(),
        "5.7.0",
        9999,
    )
    .await;
    let status_tcp = service.connection_status_for_project(&proj_dir, Some(&uproj));
    assert!(status_tcp.connected);
    assert_eq!(
        status_tcp.session.as_ref().unwrap().transport,
        PluginTransport::TcpJsonRpc
    );

    drop(tcp_r);
    drop(tcp_w);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!service.connection_status_for_project(&proj_dir, Some(&uproj)).connected);

    service.shutdown().await;
}

// TODO(remove-2027-12): Remove legacy UDP multi-project correlation regression test.
#[tokio::test]
async fn legacy_udp_correlates_two_projects_querying_same_package_in_reverse_order_and_ignores_late_unmatched()
{
    let temp = TempDir::new().expect("tempdir");
    let dir_a = temp.path().join("ProjectA");
    let dir_b = temp.path().join("ProjectB");
    let uproj_a = dir_a.join("ProjectA.uproject");
    let uproj_b = dir_b.join("ProjectB.uproject");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::write(&uproj_a, "{}").unwrap();
    fs::write(&uproj_b, "{}").unwrap();

    let udp = Arc::new(
        LegacyUdpFallbackServer::start(LegacyUdpConfig {
            preferred_port: 0,
            fallback_to_ephemeral: true,
            peer_ttl: Duration::from_secs(10),
            request_timeout: Duration::from_secs(3),
            separate_request_socket: false,
        })
        .await
        .expect("start legacy udp"),
    );

    let sock_a = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();
    let sock_b = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();
    let stray_sock = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();

    let port_a = sock_a.local_addr().unwrap().port();
    let port_b = sock_b.local_addr().unwrap().port();

    let raw_prefixed = |prefix: u8, body: &str| -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 2);
        out.push(prefix);
        out.extend_from_slice(body.as_bytes());
        out.push(0x00);
        out
    };

    // Register BOTH ProjectA and ProjectB.
    let hb_a = raw_prefixed(0xFD, &format!("1#ProjectA#{port_a}"));
    let hb_b = raw_prefixed(0xFD, &format!("1#ProjectB#{port_b}"));
    sock_a.send_to(&hb_a, udp.local_addr()).await.unwrap();
    sock_b.send_to(&hb_b, udp.local_addr()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;

    let shared_pkg = "/Game/__ExternalActors__/Maps/Shared/0/AA/SameActor";

    // Launch BOTH queries concurrently for the EXACT SAME package path!
    let udp_a = Arc::clone(&udp);
    let dir_a_c = dir_a.clone();
    let uproj_a_c = uproj_a.clone();
    let query_a = tokio::spawn(async move {
        udp_a
            .get_external_asset_info(&dir_a_c, Some(&uproj_a_c), vec![shared_pkg.to_string()])
            .await
    });

    let udp_b = Arc::clone(&udp);
    let dir_b_c = dir_b.clone();
    let uproj_b_c = uproj_b.clone();
    let query_b = tokio::spawn(async move {
        udp_b
            .get_external_asset_info(&dir_b_c, Some(&uproj_b_c), vec![shared_pkg.to_string()])
            .await
    });

    // Both mock peers receive `CMD&GET_INFO=<shared_pkg>\0`.
    let mut buf_a = [0u8; 512];
    let mut buf_b = [0u8; 512];
    let (len_a, src_a) = tokio::time::timeout(Duration::from_secs(2), sock_a.recv_from(&mut buf_a))
        .await
        .expect("sock_a recv")
        .unwrap();
    let (len_b, src_b) = tokio::time::timeout(Duration::from_secs(2), sock_b.recv_from(&mut buf_b))
        .await
        .expect("sock_b recv")
        .unwrap();
    assert_eq!(
        &buf_a[..len_a],
        format!("CMD&GET_INFO={shared_pkg}\x00").as_bytes()
    );
    assert_eq!(
        &buf_b[..len_b],
        format!("CMD&GET_INFO={shared_pkg}\x00").as_bytes()
    );

    // Reply in REVERSE order: ProjectB replies FIRST!
    let reply_b = raw_prefixed(
        0xFE,
        &format!("ProjectB#{shared_pkg}#/Game/Maps/MapB#ActorFromB#ClassB"),
    );
    sock_b.send_to(&reply_b, src_b).await.unwrap();

    let res_b = tokio::time::timeout(Duration::from_secs(2), query_b)
        .await
        .expect("query_b finishes")
        .unwrap()
        .expect("query_b ok");
    assert_eq!(res_b[0].actor_label.as_deref(), Some("ActorFromB"));
    assert_eq!(res_b[0].outer_map.as_deref(), Some("/Game/Maps/MapB"));

    // Now ONLY ProjectA's waiter remains. Send TWO unmatched packets:
    // (1) a late packet from ProjectA for a DIFFERENT package, and
    // (2) a spoofed packet from an unknown port claiming ProjectA + shared_pkg.
    // Neither may satisfy ProjectA's waiter!
    let late_other_pkg =
        b"\xFEProjectA#/Game/__ExternalActors__/Maps/Shared/0/ZZ/LateOther#/Game/Maps/Old#WrongLate#ClassX\x00";
    sock_a.send_to(late_other_pkg, src_a).await.unwrap();
    let spoofed_sender = raw_prefixed(
        0xFE,
        &format!("ProjectA#{shared_pkg}#/Game/Maps/Spoof#WrongSpoof#ClassY"),
    );
    stray_sock
        .send_to(&spoofed_sender, udp.local_addr())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !query_a.is_finished(),
        "unmatched late or wrong-sender packet must NOT satisfy the sole remaining waiter"
    );

    // Finally send ProjectA's real reply from sock_a -> ProjectA resolves with its exact metadata.
    let reply_a = raw_prefixed(
        0xFE,
        &format!("ProjectA#{shared_pkg}#/Game/Maps/MapA#ActorFromA#ClassA"),
    );
    sock_a.send_to(&reply_a, src_a).await.unwrap();

    let res_a = tokio::time::timeout(Duration::from_secs(2), query_a)
        .await
        .expect("query_a finishes")
        .unwrap()
        .expect("query_a ok");
    assert_eq!(res_a[0].actor_label.as_deref(), Some("ActorFromA"));
    assert_eq!(res_a[0].outer_map.as_deref(), Some("/Game/Maps/MapA"));

    udp.shutdown().await;
}

// TODO(remove-2027-12): Remove standalone legacy UDP offline heartbeat test.
#[tokio::test]
async fn legacy_udp_offline_heartbeat_disconnects_peer_immediately() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("ByeGame");
    fs::create_dir_all(&proj_dir).unwrap();

    let udp = LegacyUdpFallbackServer::start(LegacyUdpConfig::ephemeral())
        .await
        .expect("start legacy udp");
    let mut events = udp.subscribe_events();
    let sock = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();

    sock.send_to(b"\xFD1#ByeGame#51000\x00", udp.local_addr())
        .await
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("connected")
        .unwrap();
    assert!(matches!(ev, PluginConnectionEvent::Connected { .. }));
    assert!(udp.connection_status_for_project(&proj_dir, None).connected);

    sock.send_to(b"\xFD0#ByeGame#51000\x00", udp.local_addr())
        .await
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("disconnected")
        .unwrap();
    assert!(matches!(ev, PluginConnectionEvent::Disconnected { .. }));
    assert!(!udp.connection_status_for_project(&proj_dir, None).connected);

    udp.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. UE C++ plugin templates, toolbar discovery, unmanaged files & DGSPlugin migration tests
// ---------------------------------------------------------------------------

#[test]
fn bundled_ue_plugin_templates_satisfy_ue57_threading_diff_and_deployed_dgs_invariants() {
    assert_eq!(BUNDLED_PLUGIN_TEMPLATES.len(), 4);

    let uplugin_tpl = BUNDLED_PLUGIN_TEMPLATES
        .iter()
        .find(|t| t.relative_path == "GitQuayEditorPlugin.uplugin")
        .expect(".uplugin template");
    let uplugin_json: Value =
        serde_json::from_str(uplugin_tpl.contents).expect(".uplugin must be valid JSON");
    assert_eq!(uplugin_json["Version"], BUNDLED_PLUGIN_VERSION);
    assert_eq!(uplugin_json["VersionName"], BUNDLED_PLUGIN_VERSION_NAME);
    assert_eq!(uplugin_json["Modules"][0]["Name"], UE_PLUGIN_NAME);

    let build_cs = BUNDLED_PLUGIN_TEMPLATES
        .iter()
        .find(|t| t.relative_path.ends_with("GitQuayEditorPlugin.Build.cs"))
        .expect("Build.cs template");
    for dep in ["Sockets", "Networking", "Json", "AssetRegistry", "AssetTools", "Slate"] {
        assert!(
            build_cs.contents.contains(dep),
            "Build.cs must depend on {dep}"
        );
    }

    let module_cpp = BUNDLED_PLUGIN_TEMPLATES
        .iter()
        .find(|t| t.relative_path.ends_with("GitQuayEditorPluginModule.cpp"))
        .expect("Module.cpp template");
    for required_token in [
        "ipc.json",
        "FTcpConnectionOutbox",
        "ConnOutbox->bConnected",
        "OpenEditorForAsset(AssetObject)",
        "GetAssetTypeActionsForClass",
        "IsMatchingDiffWindow",
        "IsDiffToolCommandAvailable",
        "ModalMessageDialog",
        "bExternalDiffPromptDeclined",
        "FGitQuayDiffDumpTracker",
        "DetectNewOrUpdatedDumps",
        "EvaluateExternalDiffOutcome",
        "FMD5Hash::HashFile",
        "FGitQuayExternalDiffLaunchTest",
        "TextDiffToolPath",
        "TStrongObjectPtr<UPackage>",
        "GetOnWindowClosedEvent",
        "ESocketWaitConditions::WaitForRead",
        "CMD&GET_INFO=",
        "Package not found or invalid#no data#no data",
        "Packet.DestPort = LegacyUdpDiscoveryPort",
        "DiffPackageNamesOnGameThread",
        "HeartbeatPrefix = 0xFD",
        "MetadataPrefix = 0xFE",
        "TODO(remove-2027-12)",
    ] {
        assert!(
            module_cpp.contents.contains(required_token),
            "GitQuayEditorPluginModule.cpp must include '{required_token}'"
        );
    }

    // Must not infer external diff launch solely from new filenames in Saved/Diff.
    assert!(
        !module_cpp.contents.contains("SnapshotDiffDirFiles"),
        "GitQuayEditorPluginModule.cpp must track mtime/size/hash, not filename-only snapshots"
    );

    assert!(
        !module_cpp.contents.contains("Future.Get()"),
        "Socket worker threads must dispatch Game Thread work asynchronously without Future.Get()"
    );
}

#[tokio::test]
async fn unreal_adapter_toolbar_discovers_guards_and_executes_install_and_update_plugin() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("SubfolderRepo");
    let game_dir = repo_dir.join("Game");
    let uproj = game_dir.join("MyGame.uproject");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(
        &uproj,
        r#"{
  "FileVersion": 3,
  "EngineAssociation": "5.7",
  "Plugins": [
    { "Name": "GitQuayEditorPlugin", "Enabled": false }
  ]
}"#,
    )
    .unwrap();

    let inspector = MockProcessInspector::with_processes(vec![ProcessInfo {
        pid: 4242,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some("T:/UE_5.7/Engine/Binaries/Win64/UnrealEditor.exe".to_string()),
        cmd: vec!["UnrealEditor.exe".to_string(), uproj.display().to_string()],
        cwd: Some(game_dir.display().to_string()),
    }]);

    let adapter = UnrealAdapter::with_dependencies(
        inspector.clone(),
        Arc::new(NoopUnrealLocator),
        Arc::new(NoopShellLauncher),
        Arc::new(NoopWindowFocuser),
        Arc::new(NoopCommandRunner),
    );
    let ctx = ProjectContext::new(&repo_dir).with_project_file(&uproj);

    let actions_while_running = adapter.toolbar_actions(&ctx);
    let install_action_guarded = actions_while_running
        .iter()
        .find(|a| a.id == ACTION_INSTALL_PLUGIN)
        .expect("ACTION_INSTALL_PLUGIN must be discoverable via toolbar_actions()");
    assert_eq!(install_action_guarded.label, "Install Editor Plugin");
    assert!(!install_action_guarded.enabled);
    assert!(install_action_guarded
        .disabled_reason
        .as_deref()
        .unwrap_or("")
        .contains("Close Unreal Editor"));

    let guard_err = adapter
        .execute_action(&ctx, &install_action_guarded.id)
        .await
        .expect_err("install must fail while Unreal Editor is running");
    assert_eq!(guard_err.category, ErrorCategory::EditorRunning);
    assert!(guard_err
        .recovery_actions
        .iter()
        .any(|a| matches!(a, RecoveryAction::FocusEditor { pid: Some(4242), .. })));
    assert!(!plugin_install_dir(&game_dir).exists());

    inspector.set_processes(vec![]);
    let actions_ready = adapter.toolbar_actions(&ctx);
    let install_action = actions_ready
        .iter()
        .find(|a| a.id == ACTION_INSTALL_PLUGIN)
        .expect("ACTION_INSTALL_PLUGIN discoverable");
    assert!(install_action.enabled);
    assert_eq!(install_action.label, "Install Editor Plugin");

    adapter
        .execute_action(&ctx, &install_action.id)
        .await
        .expect("executing discovered install action should succeed");

    let plugin_dir = plugin_install_dir(&game_dir);
    assert!(plugin_dir.join("GitQuayEditorPlugin.uplugin").is_file());
    assert!(plugin_dir.join(PLUGIN_MANIFEST_FILENAME).is_file());
    assert_eq!(
        adapter.plugin_install_status(&ctx).unwrap().status,
        PluginInstallStatus::UpToDate
    );
    assert!(adapter.plugin_install_status(&ctx).unwrap().disabled_in_uproject);

    let actions_up_to_date = adapter.toolbar_actions(&ctx);
    let up_to_date_action = actions_up_to_date
        .iter()
        .find(|a| a.id == ACTION_INSTALL_PLUGIN)
        .unwrap();
    assert!(!up_to_date_action.enabled);
    assert_eq!(up_to_date_action.label, "Editor Plugin Up to Date");

    // CRLF checkout and UE build output dirs (Binaries/Intermediate) must still report UpToDate.
    let uplugin_path = plugin_dir.join("GitQuayEditorPlugin.uplugin");
    let installed_uplugin = fs::read_to_string(&uplugin_path).unwrap();
    assert!(
        !installed_uplugin.contains("\r\n"),
        "installer must write normalized LF template files regardless of checkout line endings"
    );
    let crlf_uplugin = installed_uplugin
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    fs::write(&uplugin_path, crlf_uplugin).unwrap();
    fs::create_dir_all(plugin_dir.join("Binaries").join("Win64")).unwrap();
    fs::write(
        plugin_dir
            .join("Binaries")
            .join("Win64")
            .join("UnrealEditor-GitQuayEditorPlugin.dll"),
        b"binary",
    )
    .unwrap();
    assert_eq!(
        adapter.plugin_install_status(&ctx).unwrap().status,
        PluginInstallStatus::UpToDate
    );

    // Simulate an older unmodified 0.9.0 installation -> toolbar reports enabled "Update Editor Plugin".
    let _ = fs::remove_file(plugin_dir.join(PLUGIN_MANIFEST_FILENAME));
    fs::write(
        &uplugin_path,
        r#"{ "FileVersion": 3, "Version": 0, "VersionName": "0.9.0" }"#,
    )
    .unwrap();
    let actions_outdated = adapter.toolbar_actions(&ctx);
    let update_action = actions_outdated
        .iter()
        .find(|a| a.id == ACTION_INSTALL_PLUGIN)
        .unwrap();
    assert!(update_action.enabled);
    assert_eq!(update_action.label, "Update Editor Plugin");

    adapter
        .execute_action(&ctx, &update_action.id)
        .await
        .expect("executing discovered update action should restore UpToDate");
    assert_eq!(
        adapter.plugin_install_status(&ctx).unwrap().status,
        PluginInstallStatus::UpToDate
    );
}

#[tokio::test]
async fn installer_protects_newer_modified_and_unmanaged_user_files_and_rolls_back_on_failure() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("SafeInstallerGame");
    let uproj = proj_dir.join("SafeInstallerGame.uproject");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(&uproj, r#"{ "FileVersion": 3, "EngineAssociation": "5.7" }"#).unwrap();

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        Arc::new(NoopUnrealLocator),
        Arc::new(NoopShellLauncher),
        Arc::new(NoopWindowFocuser),
        Arc::new(NoopCommandRunner),
    );
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    adapter.install_or_update_plugin(&ctx).await.unwrap();
    let plugin_dir = plugin_install_dir(&proj_dir);
    let cpp_path = plugin_dir
        .join("Source")
        .join("GitQuayEditorPlugin")
        .join("Private")
        .join("GitQuayEditorPluginModule.cpp");
    let uplugin_path = plugin_dir.join("GitQuayEditorPlugin.uplugin");

    // 1. Unmanaged user-added files (extra source & config files) MUST be flagged and preserved!
    let extra_cfg = plugin_dir.join("Config").join("UserCustom.ini");
    let extra_cpp = plugin_dir
        .join("Source")
        .join("GitQuayEditorPlugin")
        .join("Private")
        .join("TeamCustomHelper.cpp");
    fs::create_dir_all(extra_cfg.parent().unwrap()).unwrap();
    fs::write(&extra_cfg, "[Custom]\nKey=Value\n").unwrap();
    fs::write(&extra_cpp, "// Team helper\n").unwrap();

    let unmanaged_info = adapter.plugin_install_status(&ctx).unwrap();
    assert_eq!(unmanaged_info.status, PluginInstallStatus::LocallyModified);
    assert!(unmanaged_info
        .unmanaged_files
        .contains(&"Config/UserCustom.ini".to_string()));
    assert!(unmanaged_info
        .unmanaged_files
        .contains(&"Source/GitQuayEditorPlugin/Private/TeamCustomHelper.cpp".to_string()));

    // Even if `.uplugin` is older (0.9.0), an ordinary update must STILL block and never delete
    // the user's extra unmanaged files!
    fs::write(
        &uplugin_path,
        r#"{ "FileVersion": 3, "Version": 0, "VersionName": "0.9.0" }"#,
    )
    .unwrap();
    let unmanaged_err = adapter
        .install_or_update_plugin(&ctx)
        .await
        .expect_err("ordinary update must not delete unmanaged user files");
    assert_eq!(unmanaged_err.category, ErrorCategory::InvalidInput);
    assert!(extra_cfg.is_file(), "Config/UserCustom.ini must remain intact");
    assert!(extra_cpp.is_file(), "TeamCustomHelper.cpp must remain intact");

    // Explicit overwrite approval succeeds cleanly.
    adapter
        .install_or_update_plugin_with_options(
            &ctx,
            PluginInstallOptions {
                overwrite_local_modifications: true,
                allow_downgrade: false,
                legacy_migration: LegacyPluginMigrationMode::BlockIfEnabled,
            },
        )
        .await
        .expect("explicit overwrite_local_modifications should replace plugin");
    assert_eq!(
        adapter.plugin_install_status(&ctx).unwrap().status,
        PluginInstallStatus::UpToDate
    );

    // 2. Tracked managed file edit is detected and protected.
    let custom_cpp = "// USER LOCAL CUSTOMIZATION\n";
    fs::write(&cpp_path, custom_cpp).unwrap();
    let mod_info = adapter.plugin_install_status(&ctx).unwrap();
    assert_eq!(mod_info.status, PluginInstallStatus::LocallyModified);
    assert!(mod_info
        .modified_files
        .iter()
        .any(|f| f.ends_with("GitQuayEditorPluginModule.cpp")));

    let mod_err = adapter
        .install_or_update_plugin(&ctx)
        .await
        .expect_err("default install must not overwrite locally modified plugin");
    assert_eq!(mod_err.category, ErrorCategory::InvalidInput);
    assert_eq!(fs::read_to_string(&cpp_path).unwrap(), custom_cpp);

    adapter
        .install_or_update_plugin_with_options(
            &ctx,
            PluginInstallOptions {
                overwrite_local_modifications: true,
                allow_downgrade: false,
                legacy_migration: LegacyPluginMigrationMode::BlockIfEnabled,
            },
        )
        .await
        .unwrap();

    // 3. Newer version detection & protection: Version 2 / "2.0.0" is never treated as Outdated.
    let newer_uplugin = r#"{ "FileVersion": 3, "Version": 2, "VersionName": "2.0.0" }"#;
    fs::write(&uplugin_path, newer_uplugin).unwrap();
    let newer_info = adapter.plugin_install_status(&ctx).unwrap();
    assert_eq!(newer_info.status, PluginInstallStatus::Newer);
    assert_eq!(newer_info.installed_version.as_deref(), Some("2.0.0"));

    let newer_err = adapter
        .install_or_update_plugin(&ctx)
        .await
        .expect_err("default install must not downgrade a newer plugin");
    assert_eq!(newer_err.category, ErrorCategory::InvalidInput);
    assert_eq!(fs::read_to_string(&uplugin_path).unwrap(), newer_uplugin);

    adapter
        .install_or_update_plugin_with_options(
            &ctx,
            PluginInstallOptions {
                overwrite_local_modifications: false,
                allow_downgrade: true,
                legacy_migration: LegacyPluginMigrationMode::BlockIfEnabled,
            },
        )
        .await
        .unwrap();

    // 4. Mid-staging write failure preserves previous outdated 0.9.0 installation byte-for-byte.
    let _ = fs::remove_file(plugin_dir.join(PLUGIN_MANIFEST_FILENAME));
    let prev_uplugin = r#"{ "FileVersion": 3, "Version": 0, "VersionName": "0.9.0" }"#;
    let prev_cpp = "// PREVIOUS 0.9.0 IMPLEMENTATION\n";
    fs::write(&uplugin_path, prev_uplugin).unwrap();
    fs::write(&cpp_path, prev_cpp).unwrap();
    assert_eq!(
        detect_plugin_status(&proj_dir, None).status,
        PluginInstallStatus::Outdated
    );

    let write_counter = AtomicUsize::new(0);
    let failing_writer = |target: &Path, bytes: &[u8], stage: &str| {
        if write_counter.fetch_add(1, Ordering::Relaxed) == 2 {
            return Err(AppError::io(stage, "simulated disk full on file #3", None));
        }
        crate::config::atomic::write_atomic_bytes(target, bytes, stage)
    };
    let stage_err = install_or_update_plugin_internal(
        &proj_dir,
        Some(&uproj),
        None,
        PluginInstallOptions::default(),
        &failing_writer,
        &|from, to| fs::rename(from, to),
    )
    .expect_err("mid-staging write failure must return error");
    assert_eq!(stage_err.category, ErrorCategory::Io);
    assert_eq!(fs::read_to_string(&uplugin_path).unwrap(), prev_uplugin);
    assert_eq!(fs::read_to_string(&cpp_path).unwrap(), prev_cpp);

    // 5. Final swap rename failure automatically restores backup byte-for-byte.
    let rename_counter = AtomicUsize::new(0);
    let failing_swap = |from: &Path, to: &Path| {
        let step = rename_counter.fetch_add(1, Ordering::Relaxed);
        if step == 0 {
            fs::rename(from, to)
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated swap failure",
            ))
        }
    };
    let swap_err = install_or_update_plugin_internal(
        &proj_dir,
        Some(&uproj),
        None,
        PluginInstallOptions::default(),
        &crate::config::atomic::write_atomic_bytes,
        &failing_swap,
    )
    .expect_err("failed swap must return error");
    assert_eq!(swap_err.category, ErrorCategory::Io);
    assert_eq!(fs::read_to_string(&uplugin_path).unwrap(), prev_uplugin);
    assert_eq!(fs::read_to_string(&cpp_path).unwrap(), prev_cpp);
}

// TODO(remove-2027-12): Remove legacy DGSPlugin detection & migration tests.
#[tokio::test]
async fn unreal_adapter_detects_legacy_dgs_plugin_blocks_duplicate_bridge_and_migrates_cleanly() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("LegacyDgsProject");
    let uproj = proj_dir.join("LegacyDgsProject.uproject");
    let legacy_dgs_dir = proj_dir.join("Plugins").join(LEGACY_DGS_PLUGIN_NAME);
    fs::create_dir_all(&legacy_dgs_dir).unwrap();
    fs::write(
        legacy_dgs_dir.join("DGSPlugin.uplugin"),
        r#"{ "FileVersion": 3, "Version": 1, "VersionName": "1.0" }"#,
    )
    .unwrap();
    fs::write(
        &uproj,
        r#"{
  "FileVersion": 3,
  "EngineAssociation": "5.7",
  "Category": "Games",
  "Plugins": [
    { "Name": "ModelingToolsEditorMode", "Enabled": true }
  ]
}"#,
    )
    .unwrap();

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        Arc::new(NoopUnrealLocator),
        Arc::new(NoopShellLauncher),
        Arc::new(NoopWindowFocuser),
        Arc::new(NoopCommandRunner),
    );
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    // 1. Detection surfaces enabled legacy DGSPlugin.
    let status = adapter.plugin_install_status(&ctx).unwrap();
    assert_eq!(status.status, PluginInstallStatus::NotInstalled);
    assert!(status.legacy_dgs_plugin_enabled);
    assert!(status.legacy_dgs_plugin_dir.is_some());

    // 2. Default install refuses to create two enabled bridges simultaneously!
    let conflict_err = adapter
        .install_or_update_plugin(&ctx)
        .await
        .expect_err("must block installing GitQuayEditorPlugin alongside enabled DGSPlugin");
    assert_eq!(conflict_err.category, ErrorCategory::InvalidInput);
    assert_eq!(conflict_err.stage, "ue_plugin.installer.legacy_conflict");
    assert!(!plugin_install_dir(&proj_dir).exists());

    // 3. Toolbar discovers migration action -> executing it disables DGSPlugin in .uproject
    //    (preserving existing fields/plugins) and installs GitQuayEditorPlugin so ONLY ONE bridge loads.
    let actions = adapter.toolbar_actions(&ctx);
    let migrate_action = actions
        .iter()
        .find(|a| a.id == ACTION_INSTALL_PLUGIN)
        .expect("ACTION_INSTALL_PLUGIN discoverable");
    assert!(migrate_action.enabled);
    assert_eq!(migrate_action.label, "Migrate & Install Editor Plugin");

    adapter
        .execute_action(&ctx, &migrate_action.id)
        .await
        .expect("one-click migration action should succeed");

    let after_disable = adapter.plugin_install_status(&ctx).unwrap();
    assert_eq!(after_disable.status, PluginInstallStatus::UpToDate);
    assert!(
        !after_disable.legacy_dgs_plugin_enabled,
        "DGSPlugin must be disabled so only GitQuayEditorPlugin loads"
    );
    let parsed_uproj = parse_uproject_file(&uproj).unwrap();
    assert_eq!(parsed_uproj.category.as_deref(), Some("Games"));
    assert!(parsed_uproj
        .plugins
        .iter()
        .any(|p| p.name == "ModelingToolsEditorMode" && p.enabled));
    assert!(parsed_uproj
        .plugins
        .iter()
        .any(|p| p.name == LEGACY_DGS_PLUGIN_NAME && !p.enabled));
    assert!(legacy_dgs_dir.exists(), "DisableInUproject keeps legacy folder non-destructively");

    // 4. Test RemoveLegacyDirectory migration mode on a fresh legacy project.
    let proj2_dir = temp.path().join("LegacyDgsRemoveProject");
    let uproj2 = proj2_dir.join("LegacyDgsRemoveProject.uproject");
    let legacy2_dir = proj2_dir.join("Plugins").join(LEGACY_DGS_PLUGIN_NAME);
    fs::create_dir_all(&legacy2_dir).unwrap();
    fs::write(legacy2_dir.join("DGSPlugin.uplugin"), r#"{ "FileVersion": 3 }"#).unwrap();
    fs::write(
        &uproj2,
        r#"{
  "FileVersion": 3,
  "EngineAssociation": "5.7",
  "Plugins": [
    { "Name": "DGSPlugin", "Enabled": true }
  ]
}"#,
    )
    .unwrap();
    let ctx2 = ProjectContext::new(&proj2_dir).with_project_file(&uproj2);

    let res2 = adapter
        .migrate_from_legacy_dgs_plugin(&ctx2, LegacyPluginMigrationMode::RemoveLegacyDirectory)
        .await
        .expect("RemoveLegacyDirectory migration should succeed");
    assert!(res2.migrated_legacy_dgs_plugin);
    assert_eq!(res2.new_status, PluginInstallStatus::UpToDate);
    assert!(!legacy2_dir.exists(), "legacy DGSPlugin directory must be removed");

    let status2 = adapter.plugin_install_status(&ctx2).unwrap();
    assert!(!status2.legacy_dgs_plugin_enabled);
    assert!(status2.legacy_dgs_plugin_dir.is_none());
    let parsed_uproj2 = parse_uproject_file(&uproj2).unwrap();
    assert!(!parsed_uproj2
        .plugins
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(LEGACY_DGS_PLUGIN_NAME)));

    // 5. Rollback regression: RemoveLegacyDirectory failure moving a locked DGSPlugin directory
    //    must roll back GitQuayEditorPlugin to its prior state (never leaving both installed).
    let proj3_dir = temp.path().join("LegacyRollbackLocked");
    let uproj3 = proj3_dir.join("LegacyRollbackLocked.uproject");
    let legacy3_dir = proj3_dir.join("Plugins").join(LEGACY_DGS_PLUGIN_NAME);
    let gq3_dir = plugin_install_dir(&proj3_dir);
    fs::create_dir_all(&legacy3_dir).unwrap();
    fs::create_dir_all(&gq3_dir).unwrap();
    fs::write(legacy3_dir.join("DGSPlugin.uplugin"), r#"{ "FileVersion": 3 }"#).unwrap();
    let old_gq_uplugin = r#"{ "FileVersion": 3, "Version": 0, "VersionName": "0.9.0" }"#;
    fs::write(gq3_dir.join("GitQuayEditorPlugin.uplugin"), old_gq_uplugin).unwrap();
    fs::write(&uproj3, r#"{ "FileVersion": 3, "EngineAssociation": "5.7" }"#).unwrap();

    let fail_on_legacy_move = |from: &Path, to: &Path| {
        if from == legacy3_dir {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated locked DGSPlugin directory",
            ));
        }
        fs::rename(from, to)
    };
    let locked_err = install_or_update_plugin_internal(
        &proj3_dir,
        Some(&uproj3),
        None,
        PluginInstallOptions {
            overwrite_local_modifications: false,
            allow_downgrade: false,
            legacy_migration: LegacyPluginMigrationMode::RemoveLegacyDirectory,
        },
        &crate::config::atomic::write_atomic_bytes,
        &fail_on_legacy_move,
    )
    .expect_err("locked DGSPlugin directory must fail migration");
    assert_eq!(locked_err.category, ErrorCategory::Io);
    assert!(legacy3_dir.join("DGSPlugin.uplugin").is_file());
    assert_eq!(
        fs::read_to_string(gq3_dir.join("GitQuayEditorPlugin.uplugin")).unwrap(),
        old_gq_uplugin,
        "previous 0.9.0 GitQuayEditorPlugin must be restored on locked DGSPlugin failure"
    );

    // 6. Rollback regression: RemoveLegacyDirectory failure writing/parsing `.uproject`
    //    must restore BOTH DGSPlugin from backup AND previous GitQuayEditorPlugin (absent -> absent)!
    let proj4_dir = temp.path().join("LegacyRollbackBadUproj");
    let uproj4 = proj4_dir.join("LegacyRollbackBadUproj.uproject");
    let legacy4_dir = proj4_dir.join("Plugins").join(LEGACY_DGS_PLUGIN_NAME);
    fs::create_dir_all(&legacy4_dir).unwrap();
    fs::write(legacy4_dir.join("DGSPlugin.uplugin"), r#"{ "FileVersion": 3 }"#).unwrap();
    // Corrupt `.uproject` JSON triggers failure in update_uproject_for_legacy_migration AFTER
    // `legacy4_dir` has already been moved to `.DGSPlugin.backup` and `GitQuayEditorPlugin` swapped in!
    fs::write(&uproj4, "{ INVALID JSON").unwrap();

    let uproj_err = install_or_update_plugin_internal(
        &proj4_dir,
        Some(&uproj4),
        None,
        PluginInstallOptions {
            overwrite_local_modifications: false,
            allow_downgrade: false,
            legacy_migration: LegacyPluginMigrationMode::RemoveLegacyDirectory,
        },
        &crate::config::atomic::write_atomic_bytes,
        &|from, to| fs::rename(from, to),
    )
    .expect_err("invalid .uproject during RemoveLegacyDirectory must fail and roll back");
    assert_eq!(uproj_err.category, ErrorCategory::InvalidInput);
    assert!(
        legacy4_dir.join("DGSPlugin.uplugin").is_file(),
        "DGSPlugin must be restored from backup when .uproject update fails"
    );
    assert!(
        !plugin_install_dir(&proj4_dir).exists(),
        "newly installed GitQuayEditorPlugin must be removed on migration rollback"
    );
}

#[test]
fn installer_normalizes_crlf_templates_and_keeps_crlf_checkouts_up_to_date() {
    let lf = "{\n  \"Version\": 1,\n  \"VersionName\": \"1.0.0\"\n}\n";
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(normalize_line_endings(&crlf), lf);
    assert_eq!(normalized_text_sha256(&crlf), normalized_text_sha256(lf));

    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("CrlfTemplateGame");
    fs::create_dir_all(&proj_dir).unwrap();

    install_or_update_plugin_in_dir(&proj_dir, None).expect("install should succeed");
    let plugin_dir = plugin_install_dir(&proj_dir);

    for template in BUNDLED_PLUGIN_TEMPLATES {
        let mut target = plugin_dir.clone();
        for seg in template.relative_path.split('/') {
            target.push(seg);
        }
        let installed = fs::read_to_string(&target).unwrap();
        assert!(
            !installed.contains("\r\n"),
            "installed template '{}' must use LF line endings",
            template.relative_path
        );
        // Simulate Windows `core.autocrlf=true` checking out every installed template with CRLF.
        fs::write(&target, installed.replace('\n', "\r\n")).unwrap();
    }

    let info = detect_plugin_status(&proj_dir, None);
    assert_eq!(info.status, PluginInstallStatus::UpToDate);
    assert!(info.modified_files.is_empty());
    assert!(info.outdated_reasons.is_empty());
}
