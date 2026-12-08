//! Localhost TCP newline-delimited JSON-RPC 2.0 server for `GitQuayEditorPlugin`.
//!
//! Responsibilities (`docs/SPECIFICATION.md` §7):
//! - Binds on `127.0.0.1` (default port `50515`, optional ephemeral fallback on `AddrInUse` or port `0`).
//! - Atomically writes endpoint discovery metadata to `<AppData>/GitQuay/ipc.json` and removes it on shutdown.
//! - Tracks connected Unreal Editor instances registered via `hello`.
//! - Runs a 5-second `ping`/`pong` keepalive loop with immediate offline detection on socket close or missed pong.
//! - Dispatches batched `getExternalAssetInfo`, `openAsset`, and `diffAssets` RPCs to the matching project session.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::config::atomic::write_json_atomic;
use crate::config::ConfigPaths;
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::ue_plugin::protocol::{
    build_error_response_line, build_request_line, build_result_response_line, decode_jsonrpc_line,
    match_keys_overlap, parse_diff_assets_result, parse_external_asset_info_result,
    parse_open_asset_result, plugin_project_match_keys, target_project_match_keys,
    ConnectedPluginSession, DiffAssetsParams, DiffAssetsResult, ExternalAssetInfo,
    GetExternalAssetInfoParams, IncomingJsonRpc, IpcEndpointInfo, OpenAssetParams, OpenAssetResult,
    PluginConnectionEvent, PluginConnectionStatus, PluginHelloParams, PluginHelloResult,
    PluginTransport, PongResult, DEFAULT_UE_PLUGIN_TCP_PORT, IPC_ENDPOINT_SCHEMA_VERSION,
    JSONRPC_ERR_INVALID_PARAMS, JSONRPC_ERR_INVALID_REQUEST, JSONRPC_ERR_METHOD_NOT_FOUND,
    MAX_JSONRPC_LINE_BYTES, METHOD_DIFF_ASSETS, METHOD_GET_EXTERNAL_ASSET_INFO, METHOD_HELLO,
    METHOD_OPEN_ASSET, METHOD_PING, METHOD_PONG, UE_PLUGIN_PROTOCOL_VERSION,
};

/// Default interval between server-initiated keepalive `ping` probes (5 seconds per spec).
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);

/// Default timeout awaiting a keepalive `pong` before marking a session offline.
pub const DEFAULT_PONG_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for a newly accepted TCP connection to complete its `hello` handshake.
pub const DEFAULT_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Default timeout for server -> plugin JSON-RPC requests.
pub const DEFAULT_RPC_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Outbound queue capacity per connected TCP plugin session.
const SESSION_OUTBOUND_QUEUE_CAPACITY: usize = 64;

/// Broadcast channel capacity for [`PluginConnectionEvent`] subscribers.
const EVENT_CHANNEL_CAPACITY: usize = 64;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);
/// Global monotonic JSON-RPC request ID generator so IDs are never reused across reconnects.
static NEXT_GLOBAL_RPC_ID: AtomicU64 = AtomicU64::new(1);

/// Configuration for [`UePluginTcpServer`].
#[derive(Debug, Clone)]
pub struct UePluginServerConfig {
    /// Preferred TCP port on `127.0.0.1` (`50515` by default; pass `0` for an ephemeral port).
    pub preferred_port: u16,
    /// Automatically fall back to an OS-assigned ephemeral port (`127.0.0.1:0`) if `preferred_port`
    /// is already bound (`AddrInUse`).
    pub fallback_to_ephemeral: bool,
    /// Optional path to write `<AppData>/GitQuay/ipc.json` atomically on startup and remove on shutdown.
    pub ipc_file_path: Option<PathBuf>,
    /// Keepalive `ping` interval (default 5s).
    pub keepalive_interval: Duration,
    /// Maximum wait for a `pong` response before declaring the peer offline (default 5s).
    pub pong_timeout: Duration,
    /// Maximum wait for a new TCP connection to send its `hello` handshake (default 10s).
    pub hello_timeout: Duration,
    /// Default timeout for server -> plugin RPC calls (default 15s).
    pub request_timeout: Duration,
    // TODO(remove-2027-12): Remove optional legacy UDP port field from IPC endpoint metadata.
    /// Optional legacy UDP fallback port recorded in `ipc.json` when enabled.
    pub legacy_udp_port: Option<u16>,
}

impl Default for UePluginServerConfig {
    fn default() -> Self {
        Self {
            preferred_port: DEFAULT_UE_PLUGIN_TCP_PORT,
            fallback_to_ephemeral: true,
            ipc_file_path: ConfigPaths::resolve_default().ok().map(|p| p.ipc_file()),
            keepalive_interval: DEFAULT_KEEPALIVE_INTERVAL,
            pong_timeout: DEFAULT_PONG_TIMEOUT,
            hello_timeout: DEFAULT_HELLO_TIMEOUT,
            request_timeout: DEFAULT_RPC_REQUEST_TIMEOUT,
            legacy_udp_port: None,
        }
    }
}

impl UePluginServerConfig {
    /// Returns a configuration bound to `127.0.0.1:50515` (with ephemeral fallback) writing
    /// endpoint metadata to `paths.ipc_file()`.
    pub fn for_config_paths(paths: &ConfigPaths) -> Self {
        Self {
            ipc_file_path: Some(paths.ipc_file()),
            ..Self::default()
        }
    }

    /// Returns a test-friendly configuration bound to an ephemeral port with no host AppData writes.
    pub fn ephemeral() -> Self {
        Self {
            preferred_port: 0,
            fallback_to_ephemeral: true,
            ipc_file_path: None,
            ..Self::default()
        }
    }

    /// Sets the `ipc.json` file path.
    pub fn with_ipc_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.ipc_file_path = Some(path.into());
        self
    }

    /// Overrides the keepalive `ping` interval and `pong` timeout.
    pub fn with_keepalive(mut self, interval: Duration, pong_timeout: Duration) -> Self {
        self.keepalive_interval = interval;
        self.pong_timeout = pong_timeout;
        self
    }
}

type PendingRpcMap = HashMap<u64, oneshot::Sender<Result<Value, AppError>>>;

/// Internal handle for a registered TCP plugin session.
struct TcpSessionEntry {
    info: ConnectedPluginSession,
    match_keys: Vec<String>,
    outbound_tx: mpsc::Sender<String>,
    pending: Arc<Mutex<PendingRpcMap>>,
    active_ping_id: Arc<Mutex<Option<u64>>>,
    disconnect_tx: watch::Sender<bool>,
}

impl TcpSessionEntry {
    async fn send_rpc<P: Serialize>(
        &self,
        method: &str,
        params: &P,
        timeout: Duration,
        is_keepalive_ping: bool,
    ) -> Result<Value, AppError> {
        let rpc_id = NEXT_GLOBAL_RPC_ID.fetch_add(1, Ordering::Relaxed);
        let wire_line = build_request_line(rpc_id, method, params)?;
        let (tx, rx) = oneshot::channel();

        {
            let mut pending = self.pending.lock().unwrap();
            pending.insert(rpc_id, tx);
        }
        if is_keepalive_ping {
            *self.active_ping_id.lock().unwrap() = Some(rpc_id);
        }

        if self.outbound_tx.send(wire_line).await.is_err() {
            self.pending.lock().unwrap().remove(&rpc_id);
            if is_keepalive_ping {
                let mut guard = self.active_ping_id.lock().unwrap();
                if *guard == Some(rpc_id) {
                    *guard = None;
                }
            }
            return Err(disconnected_rpc_error(
                method,
                "Unreal Editor plugin connection closed before request could be sent.",
            ));
        }

        let response = tokio::time::timeout(timeout, rx).await;
        if is_keepalive_ping {
            let mut guard = self.active_ping_id.lock().unwrap();
            if *guard == Some(rpc_id) {
                *guard = None;
            }
        }

        match response {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(err),
            Ok(Err(_)) => Err(disconnected_rpc_error(
                method,
                "Unreal Editor plugin disconnected while awaiting response.",
            )),
            Err(_) => {
                self.pending.lock().unwrap().remove(&rpc_id);
                Err(AppError::new(
                    ErrorCategory::Network,
                    format!("ue_plugin.{method}"),
                    "Unreal Editor Plugin Request Timed Out",
                    format!(
                        "Timed out after {}ms waiting for GitQuayEditorPlugin response to '{method}'.",
                        timeout.as_millis()
                    ),
                    TechnicalDetails::new(),
                    vec![RecoveryAction::Retry],
                    true,
                ))
            }
        }
    }

    fn force_disconnect(&self) {
        let _ = self.disconnect_tx.send(true);
    }
}

/// Shared state across the TCP accept loop and all active connections.
struct ServerSharedState {
    sessions: RwLock<HashMap<u64, Arc<TcpSessionEntry>>>,
    events_tx: broadcast::Sender<PluginConnectionEvent>,
    config: UePluginServerConfig,
}

impl ServerSharedState {
    fn register_session(&self, entry: Arc<TcpSessionEntry>) {
        let info = entry.info.clone();
        self.sessions
            .write()
            .unwrap()
            .insert(info.session_id, entry);
        let _ = self
            .events_tx
            .send(PluginConnectionEvent::Connected { session: info });
    }

    fn unregister_session(&self, session_id: u64, reason: impl Into<String>) {
        let removed = self.sessions.write().unwrap().remove(&session_id);
        if let Some(entry) = removed {
            let reason = reason.into();
            fail_all_pending(&entry.pending, &reason);
            let _ = self.events_tx.send(PluginConnectionEvent::Disconnected {
                session_id: entry.info.session_id,
                transport: entry.info.transport,
                project_name: entry.info.project_name.clone(),
                project_path: entry.info.project_path.clone(),
                reason,
            });
        }
    }

    fn find_session_for_project(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
    ) -> Option<Arc<TcpSessionEntry>> {
        let target_keys = target_project_match_keys(project_path, project_file);
        if target_keys.is_empty() {
            return None;
        }

        let sessions = self.sessions.read().unwrap();
        // Prefer the most recently registered matching session (highest session_id) so reconnects
        // immediately supersede a stale socket whose FIN hasn't arrived yet.
        sessions
            .values()
            .filter(|entry| match_keys_overlap(&entry.match_keys, &target_keys))
            .max_by_key(|entry| entry.info.session_id)
            .cloned()
    }

    fn list_sessions(&self) -> Vec<ConnectedPluginSession> {
        let sessions = self.sessions.read().unwrap();
        let mut out: Vec<ConnectedPluginSession> =
            sessions.values().map(|s| s.info.clone()).collect();
        out.sort_by_key(|s| s.session_id);
        out
    }

    fn disconnect_all(&self) {
        let entries: Vec<Arc<TcpSessionEntry>> = self
            .sessions
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for entry in entries {
            entry.force_disconnect();
        }
    }
}

/// Localhost TCP JSON-RPC 2.0 server communicating with `GitQuayEditorPlugin`.
pub struct UePluginTcpServer {
    local_addr: SocketAddr,
    endpoint_info: IpcEndpointInfo,
    ipc_file_path: Option<PathBuf>,
    ipc_cleaned_up: Arc<AtomicBool>,
    shared: Arc<ServerSharedState>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
}

impl UePluginTcpServer {
    /// Binds on `127.0.0.1`, writes `ipc.json` (if configured), and starts accepting plugin sessions.
    pub async fn start(config: UePluginServerConfig) -> Result<Self, AppError> {
        let listener = bind_loopback_listener(config.preferred_port, config.fallback_to_ephemeral)
            .await?;
        let local_addr = listener.local_addr().map_err(|err| {
            AppError::platform(
                "ue_plugin.server.bind",
                format!("Failed to inspect bound TCP listener address: {err}"),
            )
        })?;

        let instance_id = generate_instance_id(local_addr.port());
        let endpoint_info = IpcEndpointInfo {
            version: IPC_ENDPOINT_SCHEMA_VERSION,
            protocol_version: UE_PLUGIN_PROTOCOL_VERSION,
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: local_addr.port(),
            pid: std::process::id(),
            instance_id,
            legacy_udp_port: config.legacy_udp_port,
        };

        let ipc_file_path = config.ipc_file_path.clone();
        if let Some(ipc_path) = &ipc_file_path {
            write_json_atomic(ipc_path, &endpoint_info, "ue_plugin.ipc_write")?;
        }

        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let shared = Arc::new(ServerSharedState {
            sessions: RwLock::new(HashMap::new()),
            events_tx,
            config,
        });
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let accept_shared = Arc::clone(&shared);
        let accept_shutdown = shutdown_tx.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer_addr)) => {
                                let _ = stream.set_nodelay(true);
                                let conn_shared = Arc::clone(&accept_shared);
                                let conn_shutdown_rx = accept_shutdown.subscribe();
                                tokio::spawn(async move {
                                    handle_tcp_connection(stream, conn_shared, conn_shutdown_rx).await;
                                });
                            }
                            Err(_) => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            endpoint_info,
            ipc_file_path,
            ipc_cleaned_up: Arc::new(AtomicBool::new(false)),
            shared,
            shutdown_tx,
            accept_task: Mutex::new(Some(accept_task)),
        })
    }

    /// Returns the actual bound localhost TCP socket address (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the actual bound TCP port.
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    /// Returns the endpoint metadata written to `ipc.json`.
    pub fn endpoint_info(&self) -> &IpcEndpointInfo {
        &self.endpoint_info
    }

    /// Returns the configured `ipc.json` path, if any.
    pub fn ipc_file_path(&self) -> Option<&Path> {
        self.ipc_file_path.as_deref()
    }

    /// Subscribes to live [`PluginConnectionEvent`] connect/disconnect notifications.
    pub fn subscribe_events(&self) -> broadcast::Receiver<PluginConnectionEvent> {
        self.shared.events_tx.subscribe()
    }

    /// Lists all currently connected TCP JSON-RPC plugin sessions.
    pub fn list_sessions(&self) -> Vec<ConnectedPluginSession> {
        self.shared.list_sessions()
    }

    /// Returns connection status for a specific Unreal project.
    pub fn connection_status_for_project(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
    ) -> PluginConnectionStatus {
        match self
            .shared
            .find_session_for_project(project_path, project_file)
        {
            Some(entry) => PluginConnectionStatus::connected(entry.info.clone()),
            None => PluginConnectionStatus::disconnected(),
        }
    }

    /// Queries batched World Partition external asset metadata (`__ExternalActors__` /
    /// `__ExternalObjects__`) from the connected plugin session for `project_path`.
    pub async fn get_external_asset_info(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        paths: Vec<String>,
    ) -> Result<Vec<ExternalAssetInfo>, AppError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }

        let entry = self
            .shared
            .find_session_for_project(project_path, project_file)
            .ok_or_else(|| plugin_not_connected_error("ue_plugin.get_external_asset_info"))?;

        let raw = entry
            .send_rpc(
                METHOD_GET_EXTERNAL_ASSET_INFO,
                &GetExternalAssetInfoParams { paths },
                self.shared.config.request_timeout,
                false,
            )
            .await?;
        parse_external_asset_info_result(raw)
    }

    /// Asks the connected Unreal Editor plugin to open `params.asset_path`.
    pub async fn open_asset(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: OpenAssetParams,
    ) -> Result<OpenAssetResult, AppError> {
        if params.asset_path.trim().is_empty() {
            return Err(AppError::invalid_input(
                "ue_plugin.open_asset",
                "Asset path must not be empty.",
            ));
        }

        let entry = self
            .shared
            .find_session_for_project(project_path, project_file)
            .ok_or_else(|| plugin_not_connected_error("ue_plugin.open_asset"))?;

        let raw = entry
            .send_rpc(
                METHOD_OPEN_ASSET,
                &params,
                self.shared.config.request_timeout,
                false,
            )
            .await?;
        parse_open_asset_result(raw)
    }

    /// Asks the connected Unreal Editor plugin to open `IAssetTools::DiffAssets`.
    pub async fn diff_assets(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: DiffAssetsParams,
    ) -> Result<DiffAssetsResult, AppError> {
        if params.old_file_path.trim().is_empty() || params.new_file_path.trim().is_empty() {
            return Err(AppError::invalid_input(
                "ue_plugin.diff_assets",
                "Both oldFilePath and newFilePath are required for diffAssets.",
            ));
        }

        let entry = self
            .shared
            .find_session_for_project(project_path, project_file)
            .ok_or_else(|| plugin_not_connected_error("ue_plugin.diff_assets"))?;

        let raw = entry
            .send_rpc(
                METHOD_DIFF_ASSETS,
                &params,
                self.shared.config.request_timeout,
                false,
            )
            .await?;
        parse_diff_assets_result(raw)
    }

    /// Gracefully stops the TCP accept loop, disconnects active sessions, and cleans up `ipc.json`.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.shared.disconnect_all();

        let task = self.accept_task.lock().unwrap().take();
        if let Some(handle) = task {
            let _ = handle.await;
        }

        self.cleanup_ipc_file_once();
    }

    fn cleanup_ipc_file_once(&self) {
        if self.ipc_cleaned_up.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(ipc_path) = &self.ipc_file_path {
            cleanup_owned_ipc_file(ipc_path, &self.endpoint_info.instance_id);
        }
    }
}

impl Drop for UePluginTcpServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.shared.disconnect_all();
        if let Some(handle) = self.accept_task.lock().unwrap().take() {
            handle.abort();
        }
        self.cleanup_ipc_file_once();
    }
}

async fn bind_loopback_listener(
    preferred_port: u16,
    fallback_to_ephemeral: bool,
) -> Result<TcpListener, AppError> {
    let preferred_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, preferred_port));
    match TcpListener::bind(preferred_addr).await {
        Ok(listener) => Ok(listener),
        Err(err)
            if preferred_port != 0
                && fallback_to_ephemeral
                && err.kind() == ErrorKind::AddrInUse =>
        {
            let ephemeral_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            TcpListener::bind(ephemeral_addr).await.map_err(|ephem_err| {
                AppError::platform(
                    "ue_plugin.server.bind",
                    format!(
                        "Failed to bind localhost TCP IPC server on port {preferred_port} ({err}) and ephemeral fallback failed ({ephem_err})."
                    ),
                )
            })
        }
        Err(err) => Err(AppError::platform(
            "ue_plugin.server.bind",
            format!("Failed to bind localhost TCP IPC server on {preferred_addr}: {err}"),
        )),
    }
}

async fn handle_tcp_connection(
    stream: TcpStream,
    shared: Arc<ServerSharedState>,
    mut server_shutdown_rx: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<String>(SESSION_OUTBOUND_QUEUE_CAPACITY);
    let (conn_disconnect_tx, mut conn_disconnect_rx) = watch::channel(false);

    // Spawn dedicated writer task so reader and keepalive/RPC callers never contend on the socket.
    let writer_disconnect_tx = conn_disconnect_tx.clone();
    let mut writer_shutdown_rx = conn_disconnect_tx.subscribe();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = writer_shutdown_rx.changed() => {
                    if changed.is_err() || *writer_shutdown_rx.borrow() {
                        break;
                    }
                }
                maybe_line = outbound_rx.recv() => {
                    let Some(line) = maybe_line else {
                        break;
                    };
                    if write_half.write_all(line.as_bytes()).await.is_err()
                        || write_half.flush().await.is_err()
                    {
                        let _ = writer_disconnect_tx.send(true);
                        break;
                    }
                }
            }
        }
        let _ = write_half.shutdown().await;
    });

    // Phase 1: Complete `hello` handshake within `hello_timeout`.
    let hello_result = tokio::time::timeout(shared.config.hello_timeout, async {
        loop {
            let line = tokio::select! {
                changed = server_shutdown_rx.changed() => {
                    if changed.is_err() || *server_shutdown_rx.borrow() {
                        return Err("server shutdown".to_string());
                    }
                    continue;
                }
                res = read_bounded_line(&mut reader, MAX_JSONRPC_LINE_BYTES) => {
                    match res {
                        Ok(Some(line)) => line,
                        Ok(None) => return Err("socket closed before hello".to_string()),
                        Err(err) => return Err(format!("read error before hello: {err}")),
                    }
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            match decode_jsonrpc_line(trimmed) {
                Ok(IncomingJsonRpc::Request { id, method, params }) => {
                    if method != METHOD_HELLO {
                        if let Ok(err_line) = build_error_response_line(
                            id,
                            JSONRPC_ERR_INVALID_REQUEST,
                            "Handshake required: send 'hello' before invoking other methods.",
                        ) {
                            let _ = outbound_tx.send(err_line).await;
                        }
                        continue;
                    }
                    match validate_hello_params(params) {
                        Ok(hello_params) => {
                            let ack = PluginHelloResult {
                                accepted: true,
                                protocol_version: UE_PLUGIN_PROTOCOL_VERSION,
                                server_version: env!("CARGO_PKG_VERSION").to_string(),
                                keepalive_interval_ms: shared.config.keepalive_interval.as_millis()
                                    as u64,
                            };
                            if let Ok(ok_line) = build_result_response_line(id, &ack) {
                                let _ = outbound_tx.send(ok_line).await;
                            }
                            return Ok(hello_params);
                        }
                        Err(reason) => {
                            if let Ok(err_line) =
                                build_error_response_line(id, JSONRPC_ERR_INVALID_PARAMS, &reason)
                            {
                                let _ = outbound_tx.send(err_line).await;
                            }
                            return Err(reason);
                        }
                    }
                }
                Ok(IncomingJsonRpc::Notification { method, params }) if method == METHOD_HELLO => {
                    match validate_hello_params(params) {
                        Ok(hello_params) => return Ok(hello_params),
                        Err(reason) => return Err(reason),
                    }
                }
                Ok(_) => {
                    continue;
                }
                Err((maybe_id, code, msg)) => {
                    if let Ok(err_line) =
                        build_error_response_line(maybe_id.unwrap_or(Value::Null), code, msg)
                    {
                        let _ = outbound_tx.send(err_line).await;
                    }
                    return Err("invalid JSON-RPC during hello".to_string());
                }
            }
        }
    })
    .await;

    let hello_params = match hello_result {
        Ok(Ok(params)) => params,
        _ => {
            // Give writer a brief moment to flush any error response before shutting down.
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = conn_disconnect_tx.send(true);
            let _ = writer_task.await;
            return;
        }
    };

    // Phase 2: Register connected session and start keepalive task.
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    let match_keys = plugin_project_match_keys(&hello_params.project_path);
    let session_info = ConnectedPluginSession {
        session_id,
        transport: PluginTransport::TcpJsonRpc,
        protocol_version: hello_params.protocol_version,
        project_name: hello_params.project_name.trim().to_string(),
        project_path: hello_params.project_path.trim().to_string(),
        ue_version: hello_params.ue_version.trim().to_string(),
        pid: hello_params.pid,
        plugin_version: hello_params
            .plugin_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    };

    let entry = Arc::new(TcpSessionEntry {
        info: session_info,
        match_keys,
        outbound_tx: outbound_tx.clone(),
        pending: Arc::new(Mutex::new(HashMap::new())),
        active_ping_id: Arc::new(Mutex::new(None)),
        disconnect_tx: conn_disconnect_tx.clone(),
    });
    shared.register_session(Arc::clone(&entry));

    // Spawn keepalive ping/pong monitor.
    let keepalive_entry = Arc::clone(&entry);
    let keepalive_interval = shared.config.keepalive_interval;
    let pong_timeout = shared.config.pong_timeout;
    let keepalive_reason = Arc::new(Mutex::new(None::<String>));
    let keepalive_reason_writer = Arc::clone(&keepalive_reason);
    let mut keepalive_stop_rx = conn_disconnect_tx.subscribe();
    let keepalive_task = tokio::spawn(async move {
        if keepalive_interval.is_zero() {
            return;
        }
        let mut ticker =
            tokio::time::interval_at(Instant::now() + keepalive_interval, keepalive_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                changed = keepalive_stop_rx.changed() => {
                    if changed.is_err() || *keepalive_stop_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let ping_res = keepalive_entry
                        .send_rpc(METHOD_PING, &json!({}), pong_timeout, true)
                        .await;
                    if let Err(err) = ping_res {
                        *keepalive_reason_writer.lock().unwrap() = Some(format!(
                            "keepalive ping failed: {}",
                            err.message
                        ));
                        keepalive_entry.force_disconnect();
                        break;
                    }
                }
            }
        }
    });

    // Phase 3: Main reader loop for responses and incoming plugin requests/notifications.
    let disconnect_reason = loop {
        tokio::select! {
            changed = server_shutdown_rx.changed() => {
                if changed.is_err() || *server_shutdown_rx.borrow() {
                    break "server shutdown".to_string();
                }
            }
            changed = conn_disconnect_rx.changed() => {
                if changed.is_err() || *conn_disconnect_rx.borrow() {
                    let reason = keepalive_reason
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap_or_else(|| "connection closed".to_string());
                    break reason;
                }
            }
            read_res = read_bounded_line(&mut reader, MAX_JSONRPC_LINE_BYTES) => {
                let line = match read_res {
                    Ok(Some(line)) => line,
                    Ok(None) => break "socket closed by peer".to_string(),
                    Err(err) => break format!("socket read error: {err}"),
                };

                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                match decode_jsonrpc_line(trimmed) {
                    Ok(IncomingJsonRpc::Response { id, result, error }) => {
                        if let Some(rpc_id) = id.as_u64() {
                            if let Some(tx) = entry.pending.lock().unwrap().remove(&rpc_id) {
                                let outcome = match error {
                                    Some(rpc_err) => Err(AppError::new(
                                        ErrorCategory::Platform,
                                        "ue_plugin.rpc",
                                        "Unreal Editor Plugin Error",
                                        format!(
                                            "GitQuayEditorPlugin returned JSON-RPC error {}: {}",
                                            rpc_err.code, rpc_err.message
                                        ),
                                        TechnicalDetails::new(),
                                        vec![RecoveryAction::Retry],
                                        true,
                                    )),
                                    None => Ok(result.unwrap_or(Value::Null)),
                                };
                                let _ = tx.send(outcome);
                            }
                        }
                    }
                    Ok(IncomingJsonRpc::Request { id, method, params: _ }) => {
                        if method == METHOD_PING {
                            if let Ok(resp) =
                                build_result_response_line(id, &PongResult { pong: true })
                            {
                                let _ = outbound_tx.send(resp).await;
                            }
                        } else if method == METHOD_HELLO {
                            let ack = PluginHelloResult {
                                accepted: true,
                                protocol_version: UE_PLUGIN_PROTOCOL_VERSION,
                                server_version: env!("CARGO_PKG_VERSION").to_string(),
                                keepalive_interval_ms: shared.config.keepalive_interval.as_millis()
                                    as u64,
                            };
                            if let Ok(resp) = build_result_response_line(id, &ack) {
                                let _ = outbound_tx.send(resp).await;
                            }
                        } else if let Ok(resp) = build_error_response_line(
                            id,
                            JSONRPC_ERR_METHOD_NOT_FOUND,
                            format!("Unsupported server method '{method}'."),
                        ) {
                            let _ = outbound_tx.send(resp).await;
                        }
                    }
                    Ok(IncomingJsonRpc::Notification { method, params: _ }) => {
                        if method == METHOD_PONG {
                            // Satisfy an in-flight keepalive ping if the plugin sent a `pong`
                            // notification instead of a JSON-RPC response.
                            let ping_id = entry.active_ping_id.lock().unwrap().take();
                            if let Some(rpc_id) = ping_id {
                                if let Some(tx) = entry.pending.lock().unwrap().remove(&rpc_id) {
                                    let _ = tx.send(Ok(json!({ "pong": true })));
                                }
                            }
                        }
                    }
                    Err((maybe_id, code, msg)) => {
                        if let Ok(resp) = build_error_response_line(
                            maybe_id.unwrap_or(Value::Null),
                            code,
                            msg,
                        ) {
                            let _ = outbound_tx.send(resp).await;
                        }
                    }
                }
            }
        }
    };

    let _ = conn_disconnect_tx.send(true);
    shared.unregister_session(session_id, disconnect_reason);
    let _ = keepalive_task.await;
    drop(outbound_tx);
    let _ = writer_task.await;
}

fn validate_hello_params(params: Option<Value>) -> Result<PluginHelloParams, String> {
    let raw = params.ok_or_else(|| "Missing 'params' object in 'hello' request.".to_string())?;
    let parsed: PluginHelloParams = serde_json::from_value(raw)
        .map_err(|err| format!("Invalid 'hello' parameters: {err}"))?;

    if parsed.protocol_version != UE_PLUGIN_PROTOCOL_VERSION {
        return Err(format!(
            "Unsupported protocolVersion {} (expected {UE_PLUGIN_PROTOCOL_VERSION}).",
            parsed.protocol_version
        ));
    }
    if parsed.project_name.trim().is_empty() {
        return Err("'hello.projectName' must not be empty.".to_string());
    }
    if parsed.project_path.trim().is_empty() {
        return Err("'hello.projectPath' must not be empty.".to_string());
    }
    Ok(parsed)
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        if let Some(newline_pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + newline_pos + 1 > max_bytes {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("JSON-RPC line exceeded maximum allowed size ({max_bytes} bytes)."),
                ));
            }
            buf.extend_from_slice(&available[..newline_pos]);
            reader.consume(newline_pos + 1);
            break;
        }

        if buf.len() + available.len() > max_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("JSON-RPC line exceeded maximum allowed size ({max_bytes} bytes)."),
            ));
        }

        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }

    String::from_utf8(buf)
        .map(Some)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, format!("Invalid UTF-8: {err}")))
}

fn fail_all_pending(pending: &Mutex<PendingRpcMap>, reason: &str) {
    let drained: Vec<oneshot::Sender<Result<Value, AppError>>> =
        pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
    for tx in drained {
        let _ = tx.send(Err(disconnected_rpc_error("rpc", reason)));
    }
}

fn disconnected_rpc_error(method: &str, detail: &str) -> AppError {
    AppError::new(
        ErrorCategory::Network,
        format!("ue_plugin.{method}"),
        "Unreal Editor Plugin Disconnected",
        detail,
        TechnicalDetails::new(),
        vec![RecoveryAction::Retry],
        true,
    )
}

pub(crate) fn plugin_not_connected_error(stage: &str) -> AppError {
    AppError::new(
        ErrorCategory::Network,
        stage,
        "Unreal Editor Plugin Not Connected",
        "No live GitQuayEditorPlugin session is currently connected for this project. Open the project in Unreal Editor (and ensure GitQuayEditorPlugin is installed) to use live Editor features.",
        TechnicalDetails::new(),
        vec![RecoveryAction::Retry],
        true,
    )
}

fn generate_instance_id(port: u16) -> String {
    let seq = NEXT_INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("gq-{}-{port}-{seq}-{nanos:x}", std::process::id())
}

fn cleanup_owned_ipc_file(ipc_path: &Path, expected_instance_id: &str) {
    let Ok(raw) = std::fs::read_to_string(ipc_path) else {
        return;
    };
    let should_remove = serde_json::from_str::<IpcEndpointInfo>(&raw)
        .map(|info| info.instance_id == expected_instance_id)
        .unwrap_or(false);
    if should_remove {
        let _ = std::fs::remove_file(ipc_path);
    }
}
