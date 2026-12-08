//! JSON-RPC 2.0 wire types, DTOs, framing helpers, and path matching for `GitQuayEditorPlugin`.
//!
//! Specification: `docs/SPECIFICATION.md` §7 (`GitQuayEditorPlugin` Protocol).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::error::{AppError, ErrorCategory, TechnicalDetails};

/// Default localhost TCP port for the GitQuay Editor Plugin JSON-RPC 2.0 server.
pub const DEFAULT_UE_PLUGIN_TCP_PORT: u16 = 50515;

/// Current JSON-RPC 2.0 protocol version negotiated during `hello`.
pub const UE_PLUGIN_PROTOCOL_VERSION: u32 = 1;

/// Schema version written into `<AppData>/GitQuay/ipc.json`.
pub const IPC_ENDPOINT_SCHEMA_VERSION: u32 = 1;

/// Upper bound on a single newline-delimited JSON-RPC frame (4 MiB).
pub const MAX_JSONRPC_LINE_BYTES: usize = 4 * 1024 * 1024;

/// JSON-RPC method: plugin handshake registering a running UE Editor instance.
pub const METHOD_HELLO: &str = "hello";
/// JSON-RPC method: keepalive ping (bidirectional).
pub const METHOD_PING: &str = "ping";
/// JSON-RPC method: keepalive pong notification (accepted as keepalive acknowledgement).
pub const METHOD_PONG: &str = "pong";
/// JSON-RPC method: batched World Partition external asset metadata lookup.
pub const METHOD_GET_EXTERNAL_ASSET_INFO: &str = "getExternalAssetInfo";
/// JSON-RPC method: open an asset inside the connected Unreal Editor instance.
pub const METHOD_OPEN_ASSET: &str = "openAsset";
/// JSON-RPC method: launch `IAssetTools::DiffAssets` in the connected Unreal Editor instance.
pub const METHOD_DIFF_ASSETS: &str = "diffAssets";

/// Standard JSON-RPC 2.0 error codes.
pub const JSONRPC_ERR_PARSE: i32 = -32700;
pub const JSONRPC_ERR_INVALID_REQUEST: i32 = -32600;
pub const JSONRPC_ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const JSONRPC_ERR_INVALID_PARAMS: i32 = -32602;
pub const JSONRPC_ERR_INTERNAL: i32 = -32603;

/// Discovery metadata persisted atomically to `<AppData>/GitQuay/ipc.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IpcEndpointInfo {
    pub version: u32,
    pub protocol_version: u32,
    pub host: String,
    pub port: u16,
    pub pid: u32,
    pub instance_id: String,
    // TODO(remove-2027-12): Remove legacy UDP 50505 discovery metadata field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_udp_port: Option<u16>,
}

/// Transport carrying an active editor plugin session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PluginTransport {
    /// Primary localhost TCP newline-delimited JSON-RPC 2.0 transport.
    TcpJsonRpc,
    // TODO(remove-2027-12): Remove legacy UDP 50505 transport variant.
    /// Isolated legacy UDP 50505 fallback transport.
    LegacyUdp,
}

/// Metadata describing a connected Unreal Editor plugin session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedPluginSession {
    pub session_id: u64,
    pub transport: PluginTransport,
    pub protocol_version: u32,
    pub project_name: String,
    pub project_path: String,
    pub ue_version: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
}

/// Connection status reported for a specific Unreal project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginConnectionStatus {
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<ConnectedPluginSession>,
}

impl PluginConnectionStatus {
    /// Returns a disconnected status payload.
    pub fn disconnected() -> Self {
        Self {
            connected: false,
            session: None,
        }
    }

    /// Returns a connected status payload wrapping `session`.
    pub fn connected(session: ConnectedPluginSession) -> Self {
        Self {
            connected: true,
            session: Some(session),
        }
    }
}

/// Lifecycle events emitted by the plugin IPC server whenever a session connects or drops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PluginConnectionEvent {
    #[serde(rename_all = "camelCase")]
    Connected { session: ConnectedPluginSession },
    #[serde(rename_all = "camelCase")]
    Disconnected {
        session_id: u64,
        transport: PluginTransport,
        project_name: String,
        project_path: String,
        reason: String,
    },
}

/// Payload sent by `GitQuayEditorPlugin` during the initial `hello` handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginHelloParams {
    pub protocol_version: u32,
    pub project_name: String,
    pub project_path: String,
    pub ue_version: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
}

/// Server acknowledgement returned in response to a `hello` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginHelloResult {
    pub accepted: bool,
    pub protocol_version: u32,
    pub server_version: String,
    pub keepalive_interval_ms: u64,
}

/// Keepalive `pong` result payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PongResult {
    pub pong: bool,
}

/// Request payload for batched `getExternalAssetInfo` calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetExternalAssetInfoParams {
    pub paths: Vec<String>,
}

/// Single asset metadata item returned by `getExternalAssetInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExternalAssetInfo {
    pub package_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn default_focus_editor() -> bool {
    true
}

/// Request payload for `openAsset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenAssetParams {
    pub asset_path: String,
    #[serde(default = "default_focus_editor")]
    pub focus_editor: bool,
}

/// Response payload for `openAsset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenAssetResult {
    pub opened: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Request payload for `diffAssets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffAssetsParams {
    /// Path to the old/remote `.uasset` or `.umap` file on disk.
    pub old_file_path: String,
    /// Path to the new/local `.uasset` or `.umap` file on disk.
    pub new_file_path: String,
    /// Optional UE package path (e.g. `/Game/Maps/Main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_path: Option<String>,
    /// Optional revision label shown on the old/remote side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_revision: Option<String>,
    /// Optional revision label shown on the new/local side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_revision: Option<String>,
}

/// Response payload for `diffAssets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffAssetsResult {
    pub opened: bool,
    /// `true` when the connected transport/plugin cannot consume file-based diff requests
    /// (for example, legacy UDP 50505 peers) and the caller should fall back to `merge-proxy`.
    #[serde(default)]
    pub unsupported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

/// Parsed incoming JSON-RPC 2.0 message.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingJsonRpc {
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<JsonRpcError>,
    },
}

/// Encodes any serializable JSON-RPC object as a single newline-terminated UTF-8 line.
pub fn encode_jsonrpc_line<T: Serialize>(msg: &T) -> Result<String, AppError> {
    let mut encoded = serde_json::to_string(msg).map_err(|err| {
        AppError::internal(
            "ue_plugin.protocol.encode",
            format!("Failed to serialize JSON-RPC message: {err}"),
        )
    })?;
    if encoded.len() + 1 > MAX_JSONRPC_LINE_BYTES {
        return Err(AppError::invalid_input(
            "ue_plugin.protocol.encode",
            format!(
                "Serialized JSON-RPC message exceeds maximum frame size ({MAX_JSONRPC_LINE_BYTES} bytes)."
            ),
        ));
    }
    encoded.push('\n');
    Ok(encoded)
}

/// Builds a JSON-RPC 2.0 request line with numeric `id`.
pub fn build_request_line<P: Serialize>(
    id: u64,
    method: &str,
    params: &P,
) -> Result<String, AppError> {
    let params_value = serde_json::to_value(params).map_err(|err| {
        AppError::internal(
            "ue_plugin.protocol.encode",
            format!("Failed to encode params for '{method}': {err}"),
        )
    })?;
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Value::from(id),
        method: method.to_string(),
        params: Some(params_value),
    };
    encode_jsonrpc_line(&req)
}

/// Builds a JSON-RPC 2.0 success response line.
pub fn build_result_response_line<R: Serialize>(id: Value, result: &R) -> Result<String, AppError> {
    let result_value = serde_json::to_value(result).map_err(|err| {
        AppError::internal(
            "ue_plugin.protocol.encode",
            format!("Failed to encode JSON-RPC result: {err}"),
        )
    })?;
    let resp = JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result_value),
        error: None,
    };
    encode_jsonrpc_line(&resp)
}

/// Builds a JSON-RPC 2.0 error response line.
pub fn build_error_response_line(
    id: Value,
    code: i32,
    message: impl Into<String>,
) -> Result<String, AppError> {
    let resp = JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
            data: None,
        }),
    };
    encode_jsonrpc_line(&resp)
}

/// Parses a single JSON-RPC 2.0 message line.
pub fn decode_jsonrpc_line(line: &str) -> Result<IncomingJsonRpc, (Option<Value>, i32, String)> {
    let parsed: Value = serde_json::from_str(line).map_err(|err| {
        (
            None,
            JSONRPC_ERR_PARSE,
            format!("Malformed JSON-RPC message: {err}"),
        )
    })?;

    let Some(obj) = parsed.as_object() else {
        return Err((
            None,
            JSONRPC_ERR_INVALID_REQUEST,
            "JSON-RPC message must be a JSON object.".to_string(),
        ));
    };

    let id = obj.get("id").cloned();

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err((
            id,
            JSONRPC_ERR_INVALID_REQUEST,
            "Missing or unsupported 'jsonrpc' version (expected \"2.0\").".to_string(),
        ));
    }

    if let Some(method_val) = obj.get("method") {
        let Some(method) = method_val.as_str() else {
            return Err((
                id,
                JSONRPC_ERR_INVALID_REQUEST,
                "'method' must be a string.".to_string(),
            ));
        };
        if method.trim().is_empty() {
            return Err((
                id,
                JSONRPC_ERR_INVALID_REQUEST,
                "'method' must not be empty.".to_string(),
            ));
        }
        let params = obj.get("params").cloned();
        return match id {
            Some(req_id) => Ok(IncomingJsonRpc::Request {
                id: req_id,
                method: method.to_string(),
                params,
            }),
            None => Ok(IncomingJsonRpc::Notification {
                method: method.to_string(),
                params,
            }),
        };
    }

    let has_result = obj.contains_key("result");
    let has_error = obj.contains_key("error");
    if has_result || has_error {
        let Some(resp_id) = id else {
            return Err((
                None,
                JSONRPC_ERR_INVALID_REQUEST,
                "JSON-RPC response must include an 'id'.".to_string(),
            ));
        };
        let error = match obj.get("error") {
            Some(err_val) if !err_val.is_null() => {
                let decoded: JsonRpcError = serde_json::from_value(err_val.clone()).map_err(|e| {
                    (
                        Some(resp_id.clone()),
                        JSONRPC_ERR_INVALID_REQUEST,
                        format!("Invalid JSON-RPC error object: {e}"),
                    )
                })?;
                Some(decoded)
            }
            _ => None,
        };
        let result = obj.get("result").cloned();
        return Ok(IncomingJsonRpc::Response {
            id: resp_id,
            result,
            error,
        });
    }

    Err((
        id,
        JSONRPC_ERR_INVALID_REQUEST,
        "JSON-RPC message must contain either 'method', 'result', or 'error'.".to_string(),
    ))
}

/// Decodes a `getExternalAssetInfo` JSON-RPC result (accepting a direct array per spec,
/// or a wrapper object `{ "assets": [...] }` / `{ "items": [...] }`).
pub fn parse_external_asset_info_result(
    result: Value,
) -> Result<Vec<ExternalAssetInfo>, AppError> {
    if result.is_array() {
        return serde_json::from_value(result).map_err(|err| {
            AppError::new(
                ErrorCategory::Platform,
                "ue_plugin.get_external_asset_info",
                "Invalid Plugin Response",
                format!("Failed to decode getExternalAssetInfo array response: {err}"),
                TechnicalDetails::new(),
                Vec::new(),
                true,
            )
        });
    }

    if let Some(obj) = result.as_object() {
        if let Some(arr) = obj.get("assets").or_else(|| obj.get("items")) {
            return serde_json::from_value(arr.clone()).map_err(|err| {
                AppError::new(
                    ErrorCategory::Platform,
                    "ue_plugin.get_external_asset_info",
                    "Invalid Plugin Response",
                    format!("Failed to decode getExternalAssetInfo items response: {err}"),
                    TechnicalDetails::new(),
                    Vec::new(),
                    true,
                )
            });
        }
    }

    Err(AppError::new(
        ErrorCategory::Platform,
        "ue_plugin.get_external_asset_info",
        "Invalid Plugin Response",
        "Expected an array of ExternalAssetInfo items from GitQuayEditorPlugin.",
        TechnicalDetails::new(),
        Vec::new(),
        true,
    ))
}

/// Decodes an `openAsset` JSON-RPC result into [`OpenAssetResult`], turning explicit plugin
/// failure payloads (`opened: false`) into a structured [`AppError`].
pub fn parse_open_asset_result(result: Value) -> Result<OpenAssetResult, AppError> {
    let parsed: OpenAssetResult = match result {
        Value::Bool(opened) => OpenAssetResult {
            opened,
            error: None,
        },
        other => serde_json::from_value(other).map_err(|err| {
            AppError::new(
                ErrorCategory::Platform,
                "ue_plugin.open_asset",
                "Invalid Plugin Response",
                format!("Failed to decode openAsset response: {err}"),
                TechnicalDetails::new(),
                Vec::new(),
                true,
            )
        })?,
    };

    if !parsed.opened {
        let msg = parsed
            .error
            .clone()
            .unwrap_or_else(|| "Unreal Editor plugin reported failure opening asset.".to_string());
        return Err(AppError::new(
            ErrorCategory::Platform,
            "ue_plugin.open_asset",
            "Could Not Open Asset in Unreal Editor",
            msg,
            TechnicalDetails::new(),
            Vec::new(),
            true,
        ));
    }

    Ok(parsed)
}

/// Decodes a `diffAssets` JSON-RPC result into [`DiffAssetsResult`], turning explicit plugin
/// failure payloads (`opened: false`, `unsupported: false`) into a structured [`AppError`].
pub fn parse_diff_assets_result(result: Value) -> Result<DiffAssetsResult, AppError> {
    let parsed: DiffAssetsResult = match result {
        Value::Bool(opened) => DiffAssetsResult {
            opened,
            unsupported: false,
            error: None,
        },
        other => serde_json::from_value(other).map_err(|err| {
            AppError::new(
                ErrorCategory::Platform,
                "ue_plugin.diff_assets",
                "Invalid Plugin Response",
                format!("Failed to decode diffAssets response: {err}"),
                TechnicalDetails::new(),
                Vec::new(),
                true,
            )
        })?,
    };

    if parsed.unsupported {
        return Ok(parsed);
    }

    if !parsed.opened {
        let msg = parsed
            .error
            .clone()
            .unwrap_or_else(|| "Unreal Editor plugin reported failure opening asset diff.".to_string());
        return Err(AppError::new(
            ErrorCategory::Platform,
            "ue_plugin.diff_assets",
            "Could Not Diff Assets in Unreal Editor",
            msg,
            TechnicalDetails::new(),
            Vec::new(),
            true,
        ));
    }

    Ok(parsed)
}

/// Computes normalized path matching keys for a plugin-reported `projectPath`
/// (which may be either a `.uproject` file path or the project root directory).
pub fn plugin_project_match_keys(raw_project_path: &str) -> Vec<String> {
    let trimmed = raw_project_path.trim().trim_matches(['"', '\'']);
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut keys = Vec::new();
    let mut push_unique = |k: String| {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };

    let path = Path::new(trimmed);
    push_unique(normalize_path_key(trimmed));

    if let Ok(canon) = std::fs::canonicalize(path) {
        push_unique(normalize_path_key(&canon.to_string_lossy()));
    }

    // If the plugin reported `<ProjectDir>/Game.uproject`, also index `<ProjectDir>` so lookups
    // by project directory match cleanly without ambiguity across sibling projects.
    if trimmed.to_ascii_lowercase().ends_with(".uproject") {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            push_unique(normalize_path_key(&parent.to_string_lossy()));
            if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                push_unique(normalize_path_key(&canon_parent.to_string_lossy()));
            }
        }
    }

    keys
}

/// Computes normalized path matching keys for a target project lookup (`project_file` and `project_path`).
pub fn target_project_match_keys(project_path: &Path, project_file: Option<&Path>) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push_unique = |k: String| {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };

    if let Some(file) = project_file {
        for key in plugin_project_match_keys(&file.to_string_lossy()) {
            push_unique(key);
        }
    }

    for key in plugin_project_match_keys(&project_path.to_string_lossy()) {
        push_unique(key);
    }

    keys
}

/// Returns `true` if any key in `a` matches a key in `b`.
pub fn match_keys_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|key| b.contains(key))
}

/// Lexically normalizes a filesystem path across Windows and Unix separators,
/// collapsing `.` / `..`, lowercasing segments, and stripping Windows `\\?\` verbatim prefixes.
pub fn normalize_path_key(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    if trimmed.is_empty() {
        return String::new();
    }

    let without_verbatim = trimmed
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| trimmed.strip_prefix(r"\\?\").map(ToOwned::to_owned))
        .unwrap_or_else(|| trimmed.to_string());

    let slashes = without_verbatim.replace('\\', "/");

    let (prefix, rest): (String, &str) = if let Some(unc_rest) = slashes.strip_prefix("//") {
        ("//".to_string(), unc_rest)
    } else if has_windows_drive_prefix(&slashes) {
        let drive = slashes[..2].to_ascii_lowercase();
        let after = slashes[2..].trim_start_matches('/');
        (format!("{drive}/"), after)
    } else if let Some(unix_rest) = slashes.strip_prefix('/') {
        ("/".to_string(), unix_rest)
    } else {
        (String::new(), slashes.as_str())
    };

    let mut stack: Vec<String> = Vec::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if let Some(last) = stack.last() {
                if last != ".." {
                    stack.pop();
                    continue;
                }
            }
            if prefix.is_empty() {
                stack.push("..".to_string());
            }
        } else {
            stack.push(segment.to_ascii_lowercase());
        }
    }

    format!("{prefix}{}", stack.join("/"))
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}
