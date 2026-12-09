//! Standard Model Context Protocol (MCP) JSON-RPC 2.0 server over `stdio`.
//!
//! Handles newline-delimited JSON-RPC 2.0 messages per MCP stdio transport specification:
//! - `initialize`
//! - `notifications/initialized`
//! - `notifications/cancelled` (cancels matching in-flight `tools/call` and its IPC socket)
//! - `ping`
//! - `tools/list`
//! - `tools/call` (runs concurrently so `ping`, `notifications/cancelled`, and stdin EOF
//!   are processed immediately while a Human-in-the-Loop GUI prompt is open)
//!
//! Tool invocations are forwarded to an [`McpToolDispatcher`] (in production, [`McpIpcClient`]
//! connected to the running GitQuay GUI's localhost IPC server).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::mcp::discovery::resolve_default_mcp_ipc_file;
use crate::mcp::ipc_bridge::{read_bounded_line, write_json_line, McpIpcClient, McpToolDispatcher};
use crate::mcp::tools::{is_known_mcp_tool, list_mcp_tool_definitions};
use crate::mcp::types::MAX_MCP_LINE_BYTES;

/// Default MCP protocol version advertised by GitQuay.
pub const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Supported MCP protocol versions for negotiation during `initialize`.
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

const JSONRPC_PARSE_ERROR: i32 = -32700;
const JSONRPC_INVALID_REQUEST: i32 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i32 = -32601;
const JSONRPC_INVALID_PARAMS: i32 = -32602;

#[derive(Debug, Deserialize)]
struct JsonRpcIncoming {
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcSuccessResponse {
    jsonrpc: &'static str,
    id: Value,
    result: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcErrorResponse {
    jsonrpc: &'static str,
    id: Value,
    error: JsonRpcErrorObject,
}

#[derive(Debug, Serialize)]
struct JsonRpcErrorObject {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

struct InFlightEntry {
    seq: u64,
    abort_handle: AbortHandle,
}

/// Runs the production `gitquay mcp` stdio server blocking on a Tokio runtime until EOF.
pub fn run_mcp_stdio_blocking() -> Result<(), String> {
    let discovery_path = resolve_default_mcp_ipc_file().map_err(|err| err.message)?;
    let client = Arc::new(McpIpcClient::new(discovery_path));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("Failed to start async runtime for gitquay mcp: {err}"))?;

    rt.block_on(async move {
        let stdin = BufReader::new(tokio::io::stdin());
        let stdout = tokio::io::stdout();
        serve_mcp_stdio(stdin, stdout, client)
            .await
            .map_err(|err| format!("gitquay mcp stdio loop failed: {err}"))
    })
}

/// Canonical string key for JSON-RPC request IDs so `notifications/cancelled` matches both
/// numeric (`1`) and string (`"req-1"`) IDs consistently.
fn canonical_request_id(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

fn serialize_success_line(id: Value, result: Value) -> Result<String, std::io::Error> {
    serde_json::to_string(&JsonRpcSuccessResponse {
        jsonrpc: "2.0",
        id,
        result,
    })
    .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

fn serialize_error_line(id: Value, error: JsonRpcErrorObject) -> Result<String, std::io::Error> {
    serde_json::to_string(&JsonRpcErrorResponse {
        jsonrpc: "2.0",
        id,
        error,
    })
    .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// Serves newline-delimited MCP JSON-RPC 2.0 messages from `reader` and writes responses to `writer`.
///
/// Tool calls execute in background tasks so the stdio reader loop continuously processes `ping`,
/// `notifications/cancelled`, additional requests, and `stdin` EOF even while a Human-in-the-Loop
/// GUI prompt is open. Cancelling a request or closing `stdin` immediately aborts the matching
/// in-flight task(s), closing their localhost IPC socket so GitQuay dismisses any stale prompt.
pub async fn serve_mcp_stdio<R, W>(
    mut reader: R,
    mut writer: W,
    dispatcher: Arc<dyn McpToolDispatcher>,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWriteExt + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();

    let writer_task = tokio::spawn(async move {
        while let Some(mut line) = out_rx.recv().await {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });

    let in_flight: Arc<Mutex<HashMap<String, InFlightEntry>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut next_seq: u64 = 1;

    let read_result: std::io::Result<()> = async {
        while let Some(line) = read_bounded_line(&mut reader, MAX_MCP_LINE_BYTES).await? {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let parsed: JsonRpcIncoming = match serde_json::from_str(trimmed) {
                Ok(msg) => msg,
                Err(err) => {
                    let encoded = serialize_error_line(
                        Value::Null,
                        JsonRpcErrorObject {
                            code: JSONRPC_PARSE_ERROR,
                            message: format!("Parse error: {err}"),
                            data: None,
                        },
                    )?;
                    let _ = out_tx.send(encoded);
                    continue;
                }
            };

            let is_notification = parsed.id.is_none();
            let req_id = parsed.id.unwrap_or(Value::Null);

            if parsed.jsonrpc.as_deref() != Some("2.0") {
                if !is_notification {
                    let encoded = serialize_error_line(
                        req_id,
                        JsonRpcErrorObject {
                            code: JSONRPC_INVALID_REQUEST,
                            message: "Invalid Request: 'jsonrpc' must be '2.0'.".to_string(),
                            data: None,
                        },
                    )?;
                    let _ = out_tx.send(encoded);
                }
                continue;
            }

            let Some(method) = parsed.method else {
                if !is_notification {
                    let encoded = serialize_error_line(
                        req_id,
                        JsonRpcErrorObject {
                            code: JSONRPC_INVALID_REQUEST,
                            message: "Invalid Request: missing 'method'.".to_string(),
                            data: None,
                        },
                    )?;
                    let _ = out_tx.send(encoded);
                }
                continue;
            };

            // Notifications must never receive a JSON-RPC response.
            if is_notification {
                if method == "notifications/cancelled" {
                    if let Some(cancel_id) = parsed
                        .params
                        .as_ref()
                        .and_then(|p| p.get("requestId"))
                        .filter(|v| !v.is_null())
                    {
                        let key = canonical_request_id(cancel_id);
                        let removed = in_flight
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&key);
                        if let Some(entry) = removed {
                            entry.abort_handle.abort();
                        }
                    }
                }
                continue;
            }

            match method.as_str() {
                "initialize" => {
                    let requested_version = parsed
                        .params
                        .as_ref()
                        .and_then(|p| p.get("protocolVersion"))
                        .and_then(Value::as_str);
                    let protocol_version = requested_version
                        .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                        .unwrap_or(DEFAULT_MCP_PROTOCOL_VERSION);

                    let encoded = serialize_success_line(
                        req_id,
                        json!({
                            "protocolVersion": protocol_version,
                            "capabilities": {
                                "tools": {
                                    "listChanged": false
                                }
                            },
                            "serverInfo": {
                                "name": "gitquay",
                                "version": env!("CARGO_PKG_VERSION")
                            }
                        }),
                    )?;
                    let _ = out_tx.send(encoded);
                }
                "ping" => {
                    let encoded = serialize_success_line(req_id, json!({}))?;
                    let _ = out_tx.send(encoded);
                }
                "tools/list" => {
                    let encoded = serialize_success_line(
                        req_id,
                        json!({
                            "tools": list_mcp_tool_definitions()
                        }),
                    )?;
                    let _ = out_tx.send(encoded);
                }
                "tools/call" => {
                    match parse_tool_call_params(parsed.params) {
                        Err(err_obj) => {
                            let encoded = serialize_error_line(req_id, err_obj)?;
                            let _ = out_tx.send(encoded);
                        }
                        Ok((tool_name, arguments)) => {
                            let id_key = canonical_request_id(&req_id);
                            let seq = next_seq;
                            next_seq = next_seq.wrapping_add(1);

                            let disp = Arc::clone(&dispatcher);
                            let out_tx_task = out_tx.clone();
                            let in_flight_task = Arc::clone(&in_flight);
                            let id_key_task = id_key.clone();
                            let req_id_task = req_id.clone();

                            // Hold the map lock while inserting the new task's AbortHandle so
                            // a fast-completing task cannot race ahead of insertion.
                            let mut map = in_flight.lock().unwrap_or_else(|p| p.into_inner());
                            let handle = tokio::spawn(async move {
                                let outcome = disp.call_tool(&tool_name, arguments).await;

                                // Only emit a response if this exact invocation is still active
                                // (i.e. was not cancelled by `notifications/cancelled` or EOF).
                                let still_active = {
                                    let mut guard = in_flight_task
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner());
                                    if guard.get(&id_key_task).is_some_and(|e| e.seq == seq) {
                                        guard.remove(&id_key_task);
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if !still_active {
                                    return;
                                }

                                let result = match outcome {
                                    Ok(result_value) => {
                                        let text = serde_json::to_string_pretty(&result_value)
                                            .unwrap_or_else(|_| result_value.to_string());
                                        json!({
                                            "content": [
                                                {
                                                    "type": "text",
                                                    "text": text
                                                }
                                            ],
                                            "structuredContent": result_value,
                                            "isError": false
                                        })
                                    }
                                    Err(ipc_err) => {
                                        let err_payload = json!({
                                            "error": {
                                                "code": ipc_err.code,
                                                "message": ipc_err.message,
                                                "appError": ipc_err.app_error,
                                            }
                                        });
                                        let text = serde_json::to_string_pretty(&err_payload)
                                            .unwrap_or_else(|_| ipc_err.message.clone());
                                        json!({
                                            "content": [
                                                {
                                                    "type": "text",
                                                    "text": text
                                                }
                                            ],
                                            "structuredContent": err_payload,
                                            "isError": true
                                        })
                                    }
                                };

                                if let Ok(encoded) = serialize_success_line(req_id_task, result) {
                                    let _ = out_tx_task.send(encoded);
                                }
                            });

                            if let Some(prev) = map.insert(
                                id_key,
                                InFlightEntry {
                                    seq,
                                    abort_handle: handle.abort_handle(),
                                },
                            ) {
                                prev.abort_handle.abort();
                            }
                        }
                    }
                }
                _ => {
                    let encoded = serialize_error_line(
                        req_id,
                        JsonRpcErrorObject {
                            code: JSONRPC_METHOD_NOT_FOUND,
                            message: format!("Method not found: '{method}'."),
                            data: None,
                        },
                    )?;
                    let _ = out_tx.send(encoded);
                }
            }
        }
        Ok(())
    }
    .await;

    // Stdin reached EOF (or read failed): cancel all in-flight tool calls immediately so any
    // open Human-in-the-Loop GUI prompt is dismissed via TCP socket close.
    {
        let mut map = in_flight.lock().unwrap_or_else(|p| p.into_inner());
        for (_, entry) in map.drain() {
            entry.abort_handle.abort();
        }
    }

    // Drop the sender so the writer task flushes all already-queued responses and exits cleanly.
    drop(out_tx);
    let write_result = match writer_task.await {
        Ok(res) => res,
        Err(_) => Ok(()),
    };

    read_result?;
    write_result?;
    Ok(())
}

/// Ensures `write_json_line` remains referenced cleanly when tests use it directly.
#[allow(dead_code)]
pub(crate) async fn write_stdio_json_line<W, T>(writer: &mut W, value: &T) -> std::io::Result<()>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    write_json_line(writer, value).await
}

fn parse_tool_call_params(params: Option<Value>) -> Result<(String, Value), JsonRpcErrorObject> {
    let params_obj = params
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(|| JsonRpcErrorObject {
            code: JSONRPC_INVALID_PARAMS,
            message: "Invalid params: 'tools/call' requires an object with 'name'.".to_string(),
            data: None,
        })?;

    let tool_name = params_obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| JsonRpcErrorObject {
            code: JSONRPC_INVALID_PARAMS,
            message: "Invalid params: 'tools/call' requires a non-empty string 'name'.".to_string(),
            data: None,
        })?;

    if !is_known_mcp_tool(tool_name) {
        return Err(JsonRpcErrorObject {
            code: JSONRPC_INVALID_PARAMS,
            message: format!("Unknown MCP tool '{tool_name}'."),
            data: None,
        });
    }

    let arguments = match params_obj.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(val @ Value::Object(_)) => val.clone(),
        Some(_) => {
            return Err(JsonRpcErrorObject {
                code: JSONRPC_INVALID_PARAMS,
                message: "Invalid params: 'arguments' must be a JSON object.".to_string(),
                data: None,
            });
        }
    };

    Ok((tool_name.to_string(), arguments))
}
