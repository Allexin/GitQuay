//! Shared wire, tool, and Tauri UI bridge types for the GitQuay MCP server (`gitquay mcp`).
//!
//! All Tauri IPC types derive [`specta::Type`] so `tauri-specta` generates exact TypeScript bindings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use tauri_specta::Event;

use crate::error::AppError;
use crate::tracker::{TaskStatusCategory, TransitionFieldValue};
use crate::workflows::BranchNamePreview;

/// Discovery schema version for `<AppData>/GitQuay/mcp-ipc.json`.
pub const MCP_IPC_SCHEMA_VERSION: u32 = 1;

/// Maximum wire line size (4 MiB) for both localhost IPC and MCP stdio JSON-RPC framing.
pub const MAX_MCP_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Environment variable allowing tests or advanced setups to override `<AppData>/GitQuay/mcp-ipc.json`.
pub const MCP_IPC_FILE_ENV_VAR: &str = "GITQUAY_MCP_IPC_FILE";

// ---------------------------------------------------------------------------
// Localhost GUI IPC Discovery & Framing Protocol
// ---------------------------------------------------------------------------

/// Persisted discovery metadata written atomically to `<AppData>/GitQuay/mcp-ipc.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIpcEndpointInfo {
    pub version: u32,
    pub host: String,
    pub port: u16,
    pub pid: u32,
    pub token: String,
    pub instance_id: String,
    pub started_at: String,
}

/// Request sent by `gitquay mcp` to the running GitQuay GUI IPC server over localhost TCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIpcRequest {
    pub id: String,
    pub token: String,
    #[serde(flatten)]
    pub payload: McpIpcRequestKind,
}

/// Operation payload inside an [`McpIpcRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum McpIpcRequestKind {
    Ping,
    ToolCall {
        tool: String,
        #[serde(default)]
        arguments: Value,
    },
}

/// Structured error returned over the localhost GUI IPC bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIpcError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_error: Option<Box<AppError>>,
}

impl McpIpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            app_error: None,
        }
    }

    pub fn from_app_error(code: impl Into<String>, err: AppError) -> Self {
        Self {
            code: code.into(),
            message: err.message.clone(),
            app_error: Some(Box::new(err)),
        }
    }

    pub fn gui_not_running(detail: impl Into<String>) -> Self {
        Self {
            code: "GUI_NOT_RUNNING".to_string(),
            message: format!(
                "GitQuay GUI is not running or unreachable ({}). Launch GitQuay and retry.",
                detail.into()
            ),
            app_error: None,
        }
    }
}

/// Response returned by the running GitQuay GUI IPC server to `gitquay mcp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpIpcError>,
}

impl McpIpcResponse {
    pub fn ok(id: impl Into<String>, result: Value) -> Self {
        Self {
            id: id.into(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: impl Into<String>, error: McpIpcError) -> Self {
        Self {
            id: id.into(),
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

// ---------------------------------------------------------------------------
// Tauri Frontend Human-in-the-Loop UI Events & Resolution Commands
// ---------------------------------------------------------------------------

/// Event emitted from the Rust MCP bridge to the React frontend when an AI agent
/// invokes a Human-in-the-Loop interactive UI tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct McpUiRequestEvent {
    pub request_id: String,
    pub project_id: String,
    pub created_at: String,
    pub payload: McpUiRequestPayload,
}

/// Event emitted when a pending Human-in-the-Loop MCP UI request is cancelled externally
/// (e.g., MCP client disconnected or request timed out) so the GUI can dismiss stale prompts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct McpUiCancelledEvent {
    pub request_id: String,
    pub reason: String,
}

/// Typed interactive UI request payload dispatched to the React frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum McpUiRequestPayload {
    /// Opens Create Branch dialog pre-filled with the agent's suggested branch name & task key.
    #[serde(rename_all = "camelCase")]
    PrepareCreateBranch {
        branch_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_key: Option<String>,
        #[serde(default)]
        transition_to_in_progress: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        validation_preview: Option<BranchNamePreview>,
    },
    /// Navigates to Changes & Commit view with exact files pre-checked and commit message pre-filled.
    #[serde(rename_all = "camelCase")]
    PrepareCommit {
        files: Vec<String>,
        message: String,
        #[serde(default)]
        push: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggested_prefix: Option<String>,
    },
    /// Navigates to Changes & Commit view and opens the target file's inline diff.
    #[serde(rename_all = "camelCase")]
    ShowDiff { file_path: String },
    /// Opens Task Transition dialog pre-selected to `transition_id` with optional pre-filled fields.
    #[serde(rename_all = "camelCase")]
    TransitionTask {
        task_key: String,
        transition_id: String,
        #[serde(default)]
        fields: BTreeMap<String, TransitionFieldValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Opens Task Comment confirmation dialog pre-filled with the proposed comment text.
    #[serde(rename_all = "camelCase")]
    AddTaskComment { task_key: String, text: String },
}

/// Command request sent from the React frontend back to Rust to resolve a pending
/// Human-in-the-Loop MCP UI request after user confirmation or cancellation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResolveMcpUiRequest {
    pub request_id: String,
    pub outcome: McpUiOutcome,
}

/// Final Human-in-the-Loop UI outcome reported by the React frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum McpUiOutcome {
    #[serde(rename_all = "camelCase")]
    CreateBranch {
        /// `"created"` or `"cancelled"`.
        status: McpCreateBranchStatus,
        branch_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_transitioned: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_transition_error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Commit {
        /// `"committed"`, `"pushed"`, or `"cancelled"`.
        status: McpCommitStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit_hash: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ShowDiff {
        /// `"shown"`, `"cancelled"`, or `"failed"`.
        status: McpSimpleActionStatus,
        file_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    TransitionTask {
        /// `"transitioned"` or `"cancelled"`.
        status: McpTransitionTaskStatus,
        task_key: String,
        transition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_status_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_status_category: Option<TaskStatusCategory>,
    },
    #[serde(rename_all = "camelCase")]
    AddTaskComment {
        /// `"commented"` or `"cancelled"`.
        status: McpAddCommentStatus,
        task_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

/// Result status for `prepare_create_branch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum McpCreateBranchStatus {
    Created,
    Cancelled,
}

/// Result status for `prepare_commit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum McpCommitStatus {
    Committed,
    Pushed,
    Cancelled,
}

/// Result status for `show_diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum McpSimpleActionStatus {
    Shown,
    Cancelled,
    Failed,
}

/// Result status for `transition_task`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum McpTransitionTaskStatus {
    Transitioned,
    Cancelled,
}

/// Result status for `add_task_comment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum McpAddCommentStatus {
    Commented,
    Cancelled,
}

/// Response returned by [`crate::commands::resolve_mcp_ui_request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResolveMcpUiResult {
    pub request_id: String,
    pub resolved: bool,
}
