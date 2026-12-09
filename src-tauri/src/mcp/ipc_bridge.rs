//! Localhost TCP IPC bridge between the running GitQuay GUI and `gitquay mcp` stdio servers,
//! plus the [`McpUiBridge`] coordinating Human-in-the-Loop interactive UI requests with React.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::error::AppError;
use crate::mcp::discovery::{
    constant_time_eq, generate_instance_id, generate_ipc_token, read_mcp_ipc_file,
    remove_mcp_ipc_file_if_owned, write_mcp_ipc_file_private,
};
use crate::mcp::types::{
    McpIpcEndpointInfo, McpIpcError, McpIpcRequest, McpIpcRequestKind, McpIpcResponse,
    McpUiCancelledEvent, McpUiOutcome, McpUiRequestEvent, McpUiRequestPayload, MAX_MCP_LINE_BYTES,
    MCP_IPC_SCHEMA_VERSION,
};
use crate::tx::journal::utc_rfc3339_now;

/// Default maximum time to wait for a human to confirm or cancel an interactive MCP UI prompt.
pub const DEFAULT_MCP_UI_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Default TCP connect timeout from `gitquay mcp` to the running GitQuay GUI IPC server.
pub const DEFAULT_MCP_IPC_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

static NEXT_UI_REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_IPC_CLIENT_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Human-in-the-Loop UI Bridge (GUI Backend <-> React Frontend)
// ---------------------------------------------------------------------------

/// Hook invoked by [`McpUiBridge`] whenever a Human-in-the-Loop UI request must be presented
/// to the user (focuses the GitQuay window and emits [`McpUiRequestEvent`] to React).
pub type McpUiRequestSink = Arc<dyn Fn(McpUiRequestEvent) + Send + Sync>;

/// Hook invoked by [`McpUiBridge`] when a pending UI request is cancelled or timed out.
pub type McpUiCancelSink = Arc<dyn Fn(McpUiCancelledEvent) + Send + Sync>;

/// Hook invoked to focus the running GitQuay desktop window.
pub type McpWindowFocusHook = Arc<dyn Fn() + Send + Sync>;

struct PendingUiEntry {
    event: McpUiRequestEvent,
    tx: oneshot::Sender<Result<McpUiOutcome, McpIpcError>>,
}

/// Coordinates pending Human-in-the-Loop interactive MCP UI requests between the Rust IPC server
/// and the Tauri/React frontend.
pub struct McpUiBridge {
    pending: Mutex<HashMap<String, PendingUiEntry>>,
    request_sink: RwLock<Option<McpUiRequestSink>>,
    cancel_sink: RwLock<Option<McpUiCancelSink>>,
    focus_hook: RwLock<Option<McpWindowFocusHook>>,
    ui_timeout: RwLock<Duration>,
}

impl Default for McpUiBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl McpUiBridge {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            request_sink: RwLock::new(None),
            cancel_sink: RwLock::new(None),
            focus_hook: RwLock::new(None),
            ui_timeout: RwLock::new(DEFAULT_MCP_UI_TIMEOUT),
        }
    }

    /// Installs the Tauri/test sinks for emitting UI requests, cancellation notices, and
    /// bringing the GitQuay window to the foreground.
    pub fn install_hooks(
        &self,
        request_sink: McpUiRequestSink,
        cancel_sink: McpUiCancelSink,
        focus_hook: McpWindowFocusHook,
    ) {
        *self
            .request_sink
            .write()
            .unwrap_or_else(|p| p.into_inner()) = Some(request_sink);
        *self.cancel_sink.write().unwrap_or_else(|p| p.into_inner()) = Some(cancel_sink);
        *self.focus_hook.write().unwrap_or_else(|p| p.into_inner()) = Some(focus_hook);
    }

    /// Overrides the UI wait timeout (primarily for tests).
    pub fn set_ui_timeout(&self, timeout: Duration) {
        *self.ui_timeout.write().unwrap_or_else(|p| p.into_inner()) = timeout;
    }

    /// Brings the GitQuay GUI window to the foreground if a focus hook is installed.
    pub fn focus_gui(&self) {
        let hook = self
            .focus_hook
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(focus) = hook {
            focus();
        }
    }

    /// Lists all currently pending interactive UI requests (allows React to hydrate pending
    /// prompts if a request arrived before the frontend event listener mounted).
    pub fn list_pending(&self) -> Vec<McpUiRequestEvent> {
        let guard = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        let mut items: Vec<McpUiRequestEvent> =
            guard.values().map(|entry| entry.event.clone()).collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.request_id.cmp(&b.request_id)));
        items
    }

    /// Resolves a pending UI request with the human's confirm/cancel outcome.
    /// Returns `true` if a matching pending request was found and resolved.
    pub fn resolve(&self, request_id: &str, outcome: McpUiOutcome) -> bool {
        let removed = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
        if let Some(entry) = removed {
            let _ = entry.tx.send(Ok(outcome));
            true
        } else {
            false
        }
    }

    /// Dispatches an interactive UI prompt to the frontend, focuses GitQuay, and awaits the
    /// user's confirmation or cancellation.
    ///
    /// If the future is dropped early (for example, because the MCP client disconnected), an
    /// RAII guard cleans up the pending entry and emits [`McpUiCancelledEvent`] to the frontend.
    pub async fn request_ui_action(
        self: &Arc<Self>,
        project_id: impl Into<String>,
        payload: McpUiRequestPayload,
    ) -> Result<McpUiOutcome, McpIpcError> {
        let sink = self
            .request_sink
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| {
                McpIpcError::new(
                    "UI_NOT_READY",
                    "GitQuay GUI interactive UI bridge is not initialized yet.",
                )
            })?;

        let seq = NEXT_UI_REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("mcp-ui-{}-{seq}", std::process::id());
        let event = McpUiRequestEvent {
            request_id: request_id.clone(),
            project_id: project_id.into(),
            created_at: utc_rfc3339_now(),
            payload,
        };

        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            guard.insert(
                request_id.clone(),
                PendingUiEntry {
                    event: event.clone(),
                    tx,
                },
            );
        }

        // Guard cleans up pending map & notifies frontend if caller drops/cancels early.
        struct PendingGuard {
            bridge: Arc<McpUiBridge>,
            request_id: String,
            completed: bool,
        }
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                if !self.completed {
                    self.bridge.cancel_request(&self.request_id, "MCP client disconnected or cancelled request.");
                }
            }
        }
        let mut guard = PendingGuard {
            bridge: Arc::clone(self),
            request_id: request_id.clone(),
            completed: false,
        };

        // Focus GitQuay and emit the UI event to the frontend.
        self.focus_gui();
        sink(event);

        let timeout = *self.ui_timeout.read().unwrap_or_else(|p| p.into_inner());
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => {
                guard.completed = true;
                result
            }
            Ok(Err(_)) => {
                guard.completed = true;
                Err(McpIpcError::new(
                    "UI_REQUEST_CANCELLED",
                    "Interactive GitQuay UI request was cancelled before completion.",
                ))
            }
            Err(_) => {
                guard.completed = true;
                self.cancel_request(
                    &request_id,
                    "Timed out waiting for user confirmation in GitQuay.",
                );
                Err(McpIpcError::new(
                    "UI_TIMEOUT",
                    format!(
                        "Timed out after {}s waiting for user confirmation in GitQuay.",
                        timeout.as_secs()
                    ),
                ))
            }
        }
    }

    /// Cancels a single pending UI request and notifies the frontend.
    pub fn cancel_request(&self, request_id: &str, reason: impl Into<String>) {
        let removed = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
        let reason = reason.into();
        if let Some(entry) = removed {
            let _ = entry.tx.send(Err(McpIpcError::new(
                "UI_REQUEST_CANCELLED",
                reason.clone(),
            )));
            if let Some(cancel_sink) = self
                .cancel_sink
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
            {
                cancel_sink(McpUiCancelledEvent {
                    request_id: request_id.to_string(),
                    reason,
                });
            }
        }
    }

    /// Cancels all pending UI requests (called during desktop shutdown).
    pub fn cancel_all(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let entries: Vec<(String, PendingUiEntry)> = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .collect();
        let cancel_sink = self
            .cancel_sink
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();

        for (request_id, entry) in entries {
            let _ = entry.tx.send(Err(McpIpcError::new(
                "GUI_SHUTDOWN",
                reason.clone(),
            )));
            if let Some(ref sink) = cancel_sink {
                sink(McpUiCancelledEvent {
                    request_id,
                    reason: reason.clone(),
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tool Execution Dispatcher Trait
// ---------------------------------------------------------------------------

/// Executes a named MCP tool call with JSON arguments.
#[async_trait]
pub trait McpToolDispatcher: Send + Sync {
    async fn call_tool(&self, tool: &str, arguments: Value) -> Result<Value, McpIpcError>;
}

// ---------------------------------------------------------------------------
// Localhost TCP IPC Server (Runs Inside GitQuay GUI)
// ---------------------------------------------------------------------------

/// Configuration for [`McpIpcServer`].
#[derive(Debug, Clone, Default)]
pub struct McpIpcServerConfig {
    /// Optional path to write `<AppData>/GitQuay/mcp-ipc.json` (cleaned up on shutdown).
    pub discovery_file: Option<PathBuf>,
    /// Preferred TCP port on `127.0.0.1` (`0` = ephemeral OS-assigned port, recommended).
    pub port: u16,
}

/// Authenticated localhost TCP IPC server hosted by the running GitQuay GUI instance.
pub struct McpIpcServer {
    local_addr: SocketAddr,
    endpoint_info: McpIpcEndpointInfo,
    discovery_file: Option<PathBuf>,
    shutdown_tx: watch::Sender<bool>,
    cleaned_up: AtomicBool,
    accept_task: Mutex<Option<JoinHandle<()>>>,
}

impl McpIpcServer {
    /// Starts the localhost TCP IPC server on `127.0.0.1`, generates a per-instance CSPRNG token,
    /// writes the user-private discovery file (when configured), and spawns the accept loop.
    pub async fn start(
        config: McpIpcServerConfig,
        dispatcher: Arc<dyn McpToolDispatcher>,
    ) -> Result<Self, AppError> {
        let bind_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port));
        let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
            AppError::io(
                "mcp.ipc.bind",
                format!("Failed to bind MCP localhost IPC server on {bind_addr}: {err}"),
                None,
            )
        })?;
        let local_addr = listener.local_addr().map_err(|err| {
            AppError::io(
                "mcp.ipc.local_addr",
                format!("Failed to query MCP localhost IPC address: {err}"),
                None,
            )
        })?;

        let token = generate_ipc_token()?;
        let instance_id = generate_instance_id()?;
        let endpoint_info = McpIpcEndpointInfo {
            version: MCP_IPC_SCHEMA_VERSION,
            host: "127.0.0.1".to_string(),
            port: local_addr.port(),
            pid: std::process::id(),
            token: token.clone(),
            instance_id: instance_id.clone(),
            started_at: utc_rfc3339_now(),
        };

        if let Some(ref path) = config.discovery_file {
            write_mcp_ipc_file_private(path, &endpoint_info)?;
        }

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let conn_shutdown_tx = shutdown_tx.clone();
        let expected_token = Arc::new(token);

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
                            Ok((stream, _peer)) => {
                                let _ = stream.set_nodelay(true);
                                let disp = Arc::clone(&dispatcher);
                                let tok = Arc::clone(&expected_token);
                                let rx = conn_shutdown_tx.subscribe();
                                tokio::spawn(handle_ipc_connection(stream, disp, tok, rx));
                            }
                            Err(_) => {
                                // Brief backoff on transient accept error.
                                tokio::time::sleep(Duration::from_millis(25)).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            endpoint_info,
            discovery_file: config.discovery_file,
            shutdown_tx,
            cleaned_up: AtomicBool::new(false),
            accept_task: Mutex::new(Some(accept_task)),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn endpoint_info(&self) -> &McpIpcEndpointInfo {
        &self.endpoint_info
    }

    pub fn discovery_file(&self) -> Option<&Path> {
        self.discovery_file.as_deref()
    }

    /// Gracefully stops the IPC server and deletes the discovery file if still owned by this instance.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handle = self
            .accept_task
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(task) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        self.cleanup_discovery_file();
    }

    fn cleanup_discovery_file(&self) {
        if !self.cleaned_up.swap(true, Ordering::AcqRel) {
            if let Some(ref path) = self.discovery_file {
                remove_mcp_ipc_file_if_owned(path, &self.endpoint_info.instance_id);
            }
        }
    }
}

impl Drop for McpIpcServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.cleanup_discovery_file();
    }
}

async fn handle_ipc_connection(
    stream: TcpStream,
    dispatcher: Arc<dyn McpToolDispatcher>,
    expected_token: Arc<String>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let line = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = read_bounded_line(&mut reader, MAX_MCP_LINE_BYTES) => {
                match res {
                    Ok(Some(l)) => l,
                    Ok(None) | Err(_) => break,
                }
            }
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: McpIpcRequest = match serde_json::from_str(trimmed) {
            Ok(parsed) => parsed,
            Err(err) => {
                let resp = McpIpcResponse::err(
                    "",
                    McpIpcError::new(
                        "INVALID_REQUEST",
                        format!("Malformed MCP IPC request JSON: {err}"),
                    ),
                );
                let _ = write_json_line(&mut write_half, &resp).await;
                continue;
            }
        };

        if !constant_time_eq(&req.token, &expected_token) {
            let resp = McpIpcResponse::err(
                req.id,
                McpIpcError::new(
                    "UNAUTHORIZED",
                    "Invalid or missing MCP IPC authentication token.",
                ),
            );
            let _ = write_json_line(&mut write_half, &resp).await;
            break;
        }

        let req_id = req.id;
        let response = match req.payload {
            McpIpcRequestKind::Ping => McpIpcResponse::ok(
                req_id,
                json!({
                    "pong": true,
                    "pid": std::process::id(),
                    "version": env!("CARGO_PKG_VERSION"),
                }),
            ),
            McpIpcRequestKind::ToolCall { tool, arguments } => {
                // While awaiting potentially long-running Human-in-the-Loop UI calls,
                // watch for server shutdown or client socket EOF so stale prompts cancel cleanly.
                let call_fut = dispatcher.call_tool(&tool, arguments);
                tokio::pin!(call_fut);

                tokio::select! {
                    outcome = &mut call_fut => match outcome {
                        Ok(val) => McpIpcResponse::ok(req_id, val),
                        Err(err) => McpIpcResponse::err(req_id, err),
                    },
                    changed = shutdown_rx.changed() => {
                        let _ = changed;
                        let resp = McpIpcResponse::err(
                            req_id,
                            McpIpcError::new("GUI_SHUTDOWN", "GitQuay GUI is shutting down."),
                        );
                        let _ = write_json_line(&mut write_half, &resp).await;
                        break;
                    }
                    // Detect TCP peer disconnect while a Human-in-the-Loop call is pending.
                    eof_check = reader.fill_buf() => {
                        match eof_check {
                            Ok([]) => {
                                // Peer closed socket; drop `call_fut` so RAII cancels UI prompt.
                                break;
                            }
                            Err(_) => break,
                            Ok(_) => {
                                // Unexpected pipelined bytes; keep waiting for `call_fut`.
                                match call_fut.await {
                                    Ok(val) => McpIpcResponse::ok(req_id, val),
                                    Err(err) => McpIpcResponse::err(req_id, err),
                                }
                            }
                        }
                    }
                }
            }
        };

        if write_json_line(&mut write_half, &response).await.is_err() {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Localhost TCP IPC Client (Used by `gitquay mcp` Stdio Server)
// ---------------------------------------------------------------------------

/// Client connecting `gitquay mcp` to the running GitQuay GUI's [`McpIpcServer`].
#[derive(Debug, Clone)]
pub struct McpIpcClient {
    discovery_file: PathBuf,
    connect_timeout: Duration,
}

impl McpIpcClient {
    pub fn new(discovery_file: impl Into<PathBuf>) -> Self {
        Self {
            discovery_file: discovery_file.into(),
            connect_timeout: DEFAULT_MCP_IPC_CONNECT_TIMEOUT,
        }
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Reads the discovery file and sends a single authenticated IPC request to the running GUI.
    pub async fn send_request(&self, payload: McpIpcRequestKind) -> Result<Value, McpIpcError> {
        let info = read_mcp_ipc_file(&self.discovery_file).map_err(McpIpcError::gui_not_running)?;
        self.send_request_to_endpoint(&info, payload).await
    }

    /// Sends an authenticated IPC request directly to a known [`McpIpcEndpointInfo`].
    pub async fn send_request_to_endpoint(
        &self,
        info: &McpIpcEndpointInfo,
        payload: McpIpcRequestKind,
    ) -> Result<Value, McpIpcError> {
        let addr = format!("{}:{}", info.host, info.port);
        let stream = tokio::time::timeout(self.connect_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| {
                McpIpcError::gui_not_running(format!("timed out connecting to {addr}"))
            })?
            .map_err(|err| McpIpcError::gui_not_running(format!("failed to connect to {addr}: {err}")))?;

        let _ = stream.set_nodelay(true);
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let req_id = format!("req-{}", NEXT_IPC_CLIENT_REQ_SEQ.fetch_add(1, Ordering::Relaxed));
        let req = McpIpcRequest {
            id: req_id.clone(),
            token: info.token.clone(),
            payload,
        };

        write_json_line(&mut write_half, &req).await.map_err(|err| {
            McpIpcError::gui_not_running(format!("failed to send request to GitQuay GUI: {err}"))
        })?;

        let raw_line = read_bounded_line(&mut reader, MAX_MCP_LINE_BYTES)
            .await
            .map_err(|err| {
                McpIpcError::gui_not_running(format!(
                    "failed to read response from GitQuay GUI: {err}"
                ))
            })?
            .ok_or_else(|| {
                McpIpcError::gui_not_running("GitQuay GUI closed the IPC connection unexpectedly")
            })?;

        let resp: McpIpcResponse = serde_json::from_str(raw_line.trim()).map_err(|err| {
            McpIpcError::new(
                "IPC_PROTOCOL_ERROR",
                format!("Invalid JSON response from GitQuay GUI IPC server: {err}"),
            )
        })?;

        if resp.ok {
            Ok(resp.result.unwrap_or(Value::Null))
        } else {
            Err(resp.error.unwrap_or_else(|| {
                McpIpcError::new("UNKNOWN_ERROR", "GitQuay GUI returned an unspecified error.")
            }))
        }
    }

    /// Pings the running GitQuay GUI IPC server.
    pub async fn ping(&self) -> Result<Value, McpIpcError> {
        self.send_request(McpIpcRequestKind::Ping).await
    }
}

#[async_trait]
impl McpToolDispatcher for McpIpcClient {
    async fn call_tool(&self, tool: &str, arguments: Value) -> Result<Value, McpIpcError> {
        self.send_request(McpIpcRequestKind::ToolCall {
            tool: tool.to_string(),
            arguments,
        })
        .await
    }
}

// ---------------------------------------------------------------------------
// Bounded Wire Helpers
// ---------------------------------------------------------------------------

pub(crate) async fn read_bounded_line<R: AsyncBufRead + Unpin>(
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
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let to_take = pos + 1;
            if buf.len().saturating_add(to_take) > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP wire line exceeded maximum size of {max_bytes} bytes"),
                ));
            }
            buf.extend_from_slice(&available[..to_take]);
            reader.consume(to_take);
            break;
        } else {
            let len = available.len();
            if buf.len().saturating_add(len) > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP wire line exceeded maximum size of {max_bytes} bytes"),
                ));
            }
            buf.extend_from_slice(available);
            reader.consume(len);
        }
    }

    let line = String::from_utf8(buf).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid UTF-8 in MCP wire line: {err}"),
        )
    })?;
    Ok(Some(line))
}

pub(crate) async fn write_json_line<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWriteExt + Unpin,
    T: serde::Serialize,
{
    let mut encoded = serde_json::to_string(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    encoded.push('\n');
    writer.write_all(encoded.as_bytes()).await?;
    writer.flush().await
}
