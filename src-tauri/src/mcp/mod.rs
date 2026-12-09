//! Built-in Model Context Protocol (MCP) Server (`gitquay mcp`) and Human-in-the-Loop
//! GUI localhost IPC bridge (`docs/SPECIFICATION.md` §§2.6, 3.3).

pub mod discovery;
pub mod ipc_bridge;
pub mod stdio;
pub mod tools;
pub mod types;

#[cfg(test)]
mod tests;

pub use discovery::{
    constant_time_eq, generate_instance_id, generate_ipc_token, read_mcp_ipc_file,
    remove_mcp_ipc_file_if_owned, resolve_default_mcp_ipc_file, write_mcp_ipc_file_private,
};
pub use ipc_bridge::{
    McpIpcClient, McpIpcServer, McpIpcServerConfig, McpToolDispatcher, McpUiBridge,
    McpUiCancelSink, McpUiRequestSink, McpWindowFocusHook, DEFAULT_MCP_IPC_CONNECT_TIMEOUT,
    DEFAULT_MCP_UI_TIMEOUT,
};
pub use stdio::{run_mcp_stdio_blocking, serve_mcp_stdio, DEFAULT_MCP_PROTOCOL_VERSION};
pub use tools::{
    is_known_mcp_tool, list_mcp_tool_definitions, DesktopMcpDispatcher, DEFAULT_WP_PAGE_LIMIT,
    MAX_WP_PAGE_LIMIT, MAX_WP_RESPONSE_BYTES, TOOL_ADD_TASK_COMMENT,
    TOOL_GET_BRANCH_NAMING_RULES, TOOL_GET_STATUS, TOOL_GET_TASK_DETAILS,
    TOOL_GET_WORLD_PARTITION_INFO, TOOL_LIST_PROJECTS, TOOL_LIST_TASKS, TOOL_PREPARE_COMMIT,
    TOOL_PREPARE_CREATE_BRANCH, TOOL_SHOW_DIFF, TOOL_TRANSITION_TASK, WP_EDITOR_BATCH_SIZE,
};
pub use types::{
    McpAddCommentStatus, McpCommitStatus, McpCreateBranchStatus, McpIpcEndpointInfo, McpIpcError,
    McpIpcRequest, McpIpcRequestKind, McpIpcResponse, McpSimpleActionStatus,
    McpTransitionTaskStatus, McpUiCancelledEvent, McpUiOutcome, McpUiRequestEvent,
    McpUiRequestPayload, ResolveMcpUiRequest, ResolveMcpUiResult, MAX_MCP_LINE_BYTES,
    MCP_IPC_FILE_ENV_VAR, MCP_IPC_SCHEMA_VERSION,
};
