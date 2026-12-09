//! MCP tool catalog, JSON Schemas, and tool execution handlers for read-only inspection
//! and Human-in-the-Loop GUI workflows (`docs/SPECIFICATION.md` §2.6).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::adapter::unreal::{is_unreal_binary_asset, UNREAL_ADAPTER_ID};
use crate::commands;
use crate::config::{load_app_settings, load_projects_registry, McpTaskActionPolicy};
use crate::mcp::ipc_bridge::{McpToolDispatcher, McpUiBridge};
use crate::mcp::types::{
    McpAddCommentStatus, McpCommitStatus, McpCreateBranchStatus, McpIpcError,
    McpSimpleActionStatus, McpTransitionTaskStatus, McpUiOutcome, McpUiRequestPayload,
};
use crate::tracker::{
    self, AddTaskCommentRequest, GetTaskDetailsRequest, TransitionFieldValue,
    TransitionTaskRequest,
};
use crate::workflows::commit_revert::validate_repo_relative_path;
use crate::workflows::{
    self, LaunchDiffMethod, LaunchFileDiffRequest, ListLfsLocksRequest, PreviewBranchNameRequest,
    WorldPartitionLabelsRequest,
};
use crate::DesktopServices;

/// Default page size for paginated `get_world_partition_info` responses.
pub const DEFAULT_WP_PAGE_LIMIT: usize = 200;

/// Maximum page size allowed for a single `get_world_partition_info` call.
pub const MAX_WP_PAGE_LIMIT: usize = 500;

/// Maximum number of paths dispatched to `GitQuayEditorPlugin` in one `getExternalAssetInfo` batch
/// so editor JSON-RPC frames remain well below the 4 MiB line limit.
pub const WP_EDITOR_BATCH_SIZE: usize = 64;

/// Soft serialized byte budget (1 MiB) for a single `get_world_partition_info` page response so
/// MCP localhost IPC and stdio frames stay well below [`crate::mcp::MAX_MCP_LINE_BYTES`] (4 MiB).
pub const MAX_WP_RESPONSE_BYTES: usize = 1024 * 1024;

/// Canonical MCP tool names exposed by `gitquay mcp`.
pub const TOOL_LIST_PROJECTS: &str = "list_projects";
pub const TOOL_LIST_TASKS: &str = "list_tasks";
pub const TOOL_GET_TASK_DETAILS: &str = "get_task_details";
pub const TOOL_GET_STATUS: &str = "get_status";
pub const TOOL_GET_BRANCH_NAMING_RULES: &str = "get_branch_naming_rules";
pub const TOOL_GET_WORLD_PARTITION_INFO: &str = "get_world_partition_info";
pub const TOOL_PREPARE_CREATE_BRANCH: &str = "prepare_create_branch";
pub const TOOL_PREPARE_COMMIT: &str = "prepare_commit";
pub const TOOL_SHOW_DIFF: &str = "show_diff";
pub const TOOL_TRANSITION_TASK: &str = "transition_task";
pub const TOOL_ADD_TASK_COMMENT: &str = "add_task_comment";

const ALL_TOOL_NAMES: &[&str] = &[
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
];

/// Returns `true` if `name` is one of GitQuay's supported MCP tools.
pub fn is_known_mcp_tool(name: &str) -> bool {
    ALL_TOOL_NAMES.contains(&name)
}

/// Returns the MCP `tools/list` definitions with JSON Schema input specifications.
pub fn list_mcp_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": TOOL_LIST_PROJECTS,
            "description": "List all registered GitQuay projects with active branch, ahead/behind counts, modified count, online status, and Unreal Editor plugin state.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_LIST_TASKS,
            "description": "Query assigned tasks and provider capabilities from the project's configured external Task Tracker provider.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    }
                },
                "required": ["project"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_GET_TASK_DETAILS,
            "description": "Fetch full task card details (description, status, assignee, checklist, links, comments) from the project's Task Tracker provider.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "taskKey": {
                        "type": "string",
                        "description": "External task identifier (e.g. PROJ-123)."
                    }
                },
                "required": ["project", "taskKey"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_GET_STATUS,
            "description": "Get working-tree changes, branch status, local ignore paths, suggested commit prefix, and active Git LFS locks for a project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "includeLfsLocks": {
                        "type": "boolean",
                        "description": "Whether to query standard Git LFS locks (default: true)."
                    },
                    "verifyLfsLocks": {
                        "type": "boolean",
                        "description": "Whether to pass --verify to git lfs locks (default: false)."
                    }
                },
                "required": ["project"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_GET_BRANCH_NAMING_RULES,
            "description": "Get the project's branchNaming templates, validationRegex, validationHint, strict/soft policy, and resolved user handle.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    }
                },
                "required": ["project"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_GET_WORLD_PARTITION_INFO,
            "description": "Query Unreal Engine World Partition __ExternalActors__ / __ExternalObjects__ metadata (ActorLabel, AssetClass, OuterMap) via GitQuayEditorPlugin. Results are paginated (offset/limit) and bounded in batch and frame size; follow nextOffset while hasMore is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional repository-relative paths to query. When omitted, enumerates World Partition external assets in the project (paginated via offset/limit)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Zero-based pagination offset into the asset list (default: 0)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_WP_PAGE_LIMIT,
                        "description": "Maximum number of assets to return in this page (default: 200, max: 500)."
                    }
                },
                "required": ["project"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_PREPARE_CREATE_BRANCH,
            "description": "Human-in-the-Loop: Focus GitQuay, switch to the project, and open the Create Branch UI pre-filled with branchName (validated against branchNaming) and optional task transition. Awaits user clicking Create or Cancel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "branchName": {
                        "type": "string",
                        "description": "Suggested branch name to pre-fill and validate."
                    },
                    "taskKey": {
                        "type": "string",
                        "description": "Optional external task key associated with the branch."
                    },
                    "transitionToInProgress": {
                        "type": "boolean",
                        "description": "Optional hint to transition the linked task to In Progress after branch creation."
                    }
                },
                "required": ["project", "branchName"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_PREPARE_COMMIT,
            "description": "Human-in-the-Loop: Focus GitQuay, switch to the project, and open the Changes & Commit view with exact files pre-checked and commit message pre-filled. Awaits user clicking Commit / Send or Cancel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Exact repository-relative file paths to pre-check for commit."
                    },
                    "message": {
                        "type": "string",
                        "description": "Proposed commit message to pre-fill."
                    },
                    "push": {
                        "type": "boolean",
                        "description": "Whether to highlight Commit & Push as the recommended action (default: false)."
                    }
                },
                "required": ["project", "files", "message"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_SHOW_DIFF,
            "description": "Focus GitQuay and open the file's inline diff (or launch live Unreal Editor diff via GitQuayEditorPlugin for .uasset/.umap assets).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "filePath": {
                        "type": "string",
                        "description": "Repository-relative path of the file to inspect."
                    }
                },
                "required": ["project", "filePath"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_TRANSITION_TASK,
            "description": "Transition a Task Tracker issue to a new workflow status. Subject to GitQuay's confirmation policy (focuses GitQuay Task Transition dialog when confirmation or required fields are needed).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "taskKey": {
                        "type": "string",
                        "description": "External task key (e.g. PROJ-123)."
                    },
                    "transitionId": {
                        "type": "string",
                        "description": "Workflow transition ID from the task tracker provider."
                    },
                    "fields": {
                        "type": "object",
                        "description": "Optional pre-filled transition screen field values."
                    }
                },
                "required": ["project", "taskKey", "transitionId"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": TOOL_ADD_TASK_COMMENT,
            "description": "Add a comment to a Task Tracker issue. Subject to GitQuay's confirmation policy (focuses GitQuay confirmation dialog when required).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "Registered project ID, name, or repository path."
                    },
                    "taskKey": {
                        "type": "string",
                        "description": "External task key (e.g. PROJ-123)."
                    },
                    "text": {
                        "type": "string",
                        "description": "Comment body text to post."
                    }
                },
                "required": ["project", "taskKey", "text"],
                "additionalProperties": false
            }
        }),
    ]
}

// ---------------------------------------------------------------------------
// Tool Dispatcher Backed by DesktopServices + McpUiBridge
// ---------------------------------------------------------------------------

/// Executes all read-only and Human-in-the-Loop MCP tools against the running [`DesktopServices`].
pub struct DesktopMcpDispatcher {
    services: Arc<DesktopServices>,
    ui_bridge: Arc<McpUiBridge>,
}

impl DesktopMcpDispatcher {
    pub fn new(services: Arc<DesktopServices>, ui_bridge: Arc<McpUiBridge>) -> Self {
        Self {
            services,
            ui_bridge,
        }
    }

    /// Resolves a user/agent project reference (`id`, case-insensitive `name`, or normalized `path`)
    /// to a canonical `project_id`.
    async fn resolve_project_id(&self, project_ref: &str) -> Result<String, McpIpcError> {
        let trimmed = project_ref.trim();
        if trimmed.is_empty() {
            return Err(McpIpcError::new(
                "INVALID_PARAMS",
                "Parameter 'project' must not be empty.",
            ));
        }

        let registry = load_projects_registry(self.services.config_paths.app_dir())
            .map_err(|err| McpIpcError::from_app_error("PROJECTS_LOAD_FAILED", err))?;

        if let Some(entry) = registry.get(trimmed) {
            return Ok(entry.id.clone());
        }
        if let Some(entry) = registry
            .projects
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(trimmed))
        {
            return Ok(entry.id.clone());
        }
        if let Some(entry) = registry.find_by_path(trimmed) {
            return Ok(entry.id.clone());
        }
        if self.services.project_manager.get_project(trimmed).await.is_some() {
            return Ok(trimmed.to_string());
        }

        let available: Vec<&str> = registry.projects.iter().map(|p| p.id.as_str()).collect();
        Err(McpIpcError::new(
            "PROJECT_NOT_FOUND",
            format!(
                "Project '{trimmed}' was not found in GitQuay. Available project IDs: [{}].",
                available.join(", ")
            ),
        ))
    }

    async fn handle_list_projects(&self) -> Result<Value, McpIpcError> {
        let registry = load_projects_registry(self.services.config_paths.app_dir())
            .map_err(|err| McpIpcError::from_app_error("PROJECTS_LOAD_FAILED", err))?;

        let mut items = Vec::with_capacity(registry.projects.len());
        for entry in &registry.projects {
            match self.services.resolve_workflow_context(&entry.id).await {
                Ok(ctx) => {
                    match workflows::get_project_dashboard(
                        &ctx,
                        Some(self.services.plugin_service.as_ref()),
                    )
                    .await
                    {
                        Ok(dash) => {
                            let plugin_session = dash.plugin_status.session.as_ref().map(|s| {
                                json!({
                                    "sessionId": s.session_id,
                                    "transport": s.transport,
                                    "ueVersion": s.ue_version,
                                    "pid": s.pid,
                                    "pluginVersion": s.plugin_version,
                                })
                            });
                            items.push(json!({
                                "id": entry.id,
                                "name": entry.name,
                                "path": entry.path,
                                "adapterId": dash.adapter_id,
                                "projectFile": entry.project_file,
                                "activeBranch": dash.branch.head,
                                "detached": dash.branch.detached,
                                "ahead": dash.branch.ahead,
                                "behind": dash.branch.behind,
                                "modifiedCount": dash.modified_count,
                                "online": dash.online,
                                "editorPluginConnected": dash.plugin_status.connected,
                                "editorPlugin": plugin_session,
                                "error": Value::Null,
                            }));
                        }
                        Err(err) => {
                            items.push(json!({
                                "id": entry.id,
                                "name": entry.name,
                                "path": entry.path,
                                "adapterId": entry.adapter_id,
                                "projectFile": entry.project_file,
                                "activeBranch": Value::Null,
                                "detached": false,
                                "ahead": Value::Null,
                                "behind": Value::Null,
                                "modifiedCount": Value::Null,
                                "online": Value::Null,
                                "editorPluginConnected": false,
                                "editorPlugin": Value::Null,
                                "error": err.message,
                            }));
                        }
                    }
                }
                Err(err) => {
                    items.push(json!({
                        "id": entry.id,
                        "name": entry.name,
                        "path": entry.path,
                        "adapterId": entry.adapter_id,
                        "projectFile": entry.project_file,
                        "activeBranch": Value::Null,
                        "detached": false,
                        "ahead": Value::Null,
                        "behind": Value::Null,
                        "modifiedCount": Value::Null,
                        "online": Value::Null,
                        "editorPluginConnected": false,
                        "editorPlugin": Value::Null,
                        "error": err.message,
                    }));
                }
            }
        }

        Ok(json!({ "projects": items }))
    }

    async fn handle_list_tasks(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
        }
        let args: Args = parse_tool_args(TOOL_LIST_TASKS, arguments)?;
        let project_id = self.resolve_project_id(&args.project).await?;
        let res = commands::fetch_tracker_tasks_with_services(&project_id, &self.services)
            .await
            .map_err(|err| McpIpcError::from_app_error("TRACKER_FETCH_TASKS_FAILED", err))?;
        to_json_value(res)
    }

    async fn handle_get_task_details(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            task_key: String,
        }
        let args: Args = parse_tool_args(TOOL_GET_TASK_DETAILS, arguments)?;
        let project_id = self.resolve_project_id(&args.project).await?;
        let ctx = self
            .services
            .resolve_workflow_context(&project_id)
            .await
            .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;

        let req = GetTaskDetailsRequest {
            project_id,
            task_key: args.task_key,
        };
        let res = tracker::get_tracker_task_details(
            &ctx,
            &self.services.config_paths,
            Arc::clone(&self.services.secret_store),
            &req,
        )
        .await
        .map_err(|err| McpIpcError::from_app_error("TRACKER_DETAILS_FAILED", err))?;
        to_json_value(res)
    }

    async fn handle_get_status(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            #[serde(default = "default_true")]
            include_lfs_locks: bool,
            #[serde(default)]
            verify_lfs_locks: bool,
        }
        let args: Args = parse_tool_args(TOOL_GET_STATUS, arguments)?;
        let project_id = self.resolve_project_id(&args.project).await?;

        let changes = commands::list_local_changes_with_services(&project_id, &self.services)
            .await
            .map_err(|err| McpIpcError::from_app_error("STATUS_FAILED", err))?;

        let (lfs_locks, lfs_locks_error) = if args.include_lfs_locks {
            let ctx = self
                .services
                .resolve_workflow_context(&project_id)
                .await
                .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;
            let lfs_req = ListLfsLocksRequest {
                project_id: project_id.clone(),
                remote: None,
                verify: args.verify_lfs_locks,
                local_only: false,
                cached_only: false,
            };
            match workflows::list_lfs_locks(&ctx, &lfs_req).await {
                Ok(locks) => (Some(locks), None),
                Err(err) => (None, Some(err)),
            }
        } else {
            (None, None)
        };

        Ok(json!({
            "projectId": changes.project_id,
            "branch": changes.branch,
            "suggestedCommitPrefix": changes.suggested_commit_prefix,
            "autoPrefixEnabled": changes.auto_prefix_enabled,
            "hasUnmerged": changes.has_unmerged,
            "totalCount": changes.total_count,
            "stagedCount": changes.staged_count,
            "unstagedCount": changes.unstaged_count,
            "untrackedCount": changes.untracked_count,
            "locallyIgnoredCount": changes.locally_ignored_count,
            "items": changes.items,
            "localIgnorePaths": changes.local_ignore_paths,
            "lfsLocks": lfs_locks,
            "lfsLocksError": lfs_locks_error,
        }))
    }

    async fn handle_get_branch_naming_rules(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
        }
        let args: Args = parse_tool_args(TOOL_GET_BRANCH_NAMING_RULES, arguments)?;
        let project_id = self.resolve_project_id(&args.project).await?;
        let ctx = self
            .services
            .resolve_workflow_context(&project_id)
            .await
            .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;

        let rules = workflows::get_branch_naming_rules(&ctx)
            .await
            .map_err(|err| McpIpcError::from_app_error("BRANCH_NAMING_RULES_FAILED", err))?;
        to_json_value(rules)
    }

    async fn handle_get_world_partition_info(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            #[serde(default)]
            paths: Vec<String>,
            #[serde(default)]
            offset: usize,
            #[serde(default)]
            limit: Option<usize>,
        }
        let args: Args = parse_tool_args(TOOL_GET_WORLD_PARTITION_INFO, arguments)?;
        let project_id = self.resolve_project_id(&args.project).await?;
        let ctx = self
            .services
            .resolve_workflow_context(&project_id)
            .await
            .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;

        let assets = workflows::list_world_partition_assets(&ctx)
            .await
            .map_err(|err| McpIpcError::from_app_error("WORLD_PARTITION_ASSETS_FAILED", err))?;

        let all_paths: Vec<String> = if args.paths.is_empty() {
            assets.paths
        } else {
            let mut normalized = Vec::with_capacity(args.paths.len());
            for raw in &args.paths {
                let norm = validate_repo_relative_path(raw, "mcp.world_partition.validate")
                    .map_err(|err| McpIpcError::from_app_error("INVALID_PARAMS", err))?;
                if !normalized.contains(&norm) {
                    normalized.push(norm);
                }
            }
            normalized
        };

        let total_assets = all_paths.len();
        let effective_limit = args
            .limit
            .unwrap_or(DEFAULT_WP_PAGE_LIMIT)
            .clamp(1, MAX_WP_PAGE_LIMIT);
        let start = args.offset.min(total_assets);
        let end = start.saturating_add(effective_limit).min(total_assets);
        let page_candidates = &all_paths[start..end];

        let mut plugin_connected = assets.plugin_connected;
        let mut page_paths: Vec<String> = Vec::new();
        let mut page_items: Vec<workflows::WorldPartitionLabelItem> = Vec::new();
        let mut approx_bytes: usize = 512; // envelope overhead
        let mut truncated_by_byte_budget = false;

        // Query GitQuayEditorPlugin in bounded chunks and stop before exceeding the single-frame byte budget.
        'chunks: for chunk in page_candidates.chunks(WP_EDITOR_BATCH_SIZE) {
            if plugin_connected {
                let labels_resp = workflows::get_world_partition_labels(
                    &ctx,
                    &WorldPartitionLabelsRequest {
                        project_id: project_id.clone(),
                        paths: chunk.to_vec(),
                    },
                )
                .await
                .map_err(|err| {
                    McpIpcError::from_app_error("WORLD_PARTITION_LABELS_FAILED", err)
                })?;

                plugin_connected = labels_resp.plugin_connected;

                let mut item_by_path: std::collections::HashMap<
                    String,
                    workflows::WorldPartitionLabelItem,
                > = labels_resp
                    .items
                    .into_iter()
                    .map(|item| (item.path.clone(), item))
                    .collect();

                for path in chunk {
                    let maybe_item = item_by_path.remove(path);
                    let path_bytes = serde_json::to_string(path).map(|s| s.len() + 2).unwrap_or(path.len() + 4);
                    let item_bytes = maybe_item
                        .as_ref()
                        .and_then(|it| serde_json::to_string(it).ok())
                        .map(|s| s.len() + 2)
                        .unwrap_or(0);
                    let entry_bytes = path_bytes.saturating_add(item_bytes);

                    if !page_paths.is_empty()
                        && approx_bytes.saturating_add(entry_bytes) > MAX_WP_RESPONSE_BYTES
                    {
                        truncated_by_byte_budget = true;
                        break 'chunks;
                    }

                    approx_bytes = approx_bytes.saturating_add(entry_bytes);
                    page_paths.push(path.clone());
                    if let Some(item) = maybe_item {
                        page_items.push(item);
                    }
                }
            } else {
                for path in chunk {
                    let path_bytes = serde_json::to_string(path).map(|s| s.len() + 2).unwrap_or(path.len() + 4);
                    if !page_paths.is_empty()
                        && approx_bytes.saturating_add(path_bytes) > MAX_WP_RESPONSE_BYTES
                    {
                        truncated_by_byte_budget = true;
                        break 'chunks;
                    }
                    approx_bytes = approx_bytes.saturating_add(path_bytes);
                    page_paths.push(path.clone());
                }
            }
        }

        let returned_count = page_paths.len();
        let next_offset_val = start.saturating_add(returned_count);
        let has_more = next_offset_val < total_assets;

        Ok(json!({
            "projectId": project_id,
            "isUnreal": assets.is_unreal,
            "pluginConnected": plugin_connected,
            "totalAssets": total_assets,
            "offset": start,
            "limit": effective_limit,
            "returnedCount": returned_count,
            "hasMore": has_more,
            "nextOffset": if has_more { json!(next_offset_val) } else { Value::Null },
            "truncatedByByteBudget": truncated_by_byte_budget,
            "paths": page_paths,
            "items": page_items,
        }))
    }

    async fn handle_prepare_create_branch(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            branch_name: String,
            #[serde(default)]
            task_key: Option<String>,
            #[serde(default)]
            transition_to_in_progress: bool,
        }
        let args: Args = parse_tool_args(TOOL_PREPARE_CREATE_BRANCH, arguments)?;
        let branch_name = args.branch_name.trim().to_string();
        if branch_name.is_empty() {
            return Err(McpIpcError::new(
                "INVALID_PARAMS",
                "Parameter 'branchName' must not be empty.",
            ));
        }

        let project_id = self.resolve_project_id(&args.project).await?;
        let ctx = self
            .services
            .resolve_workflow_context(&project_id)
            .await
            .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;

        let validation_preview = workflows::preview_branch_name(
            &ctx,
            &PreviewBranchNameRequest {
                project_id: project_id.clone(),
                custom_branch_name: Some(branch_name.clone()),
                task_key: args.task_key.clone(),
                ..PreviewBranchNameRequest::default()
            },
        )
        .await
        .ok();

        let outcome = self
            .ui_bridge
            .request_ui_action(
                project_id,
                McpUiRequestPayload::PrepareCreateBranch {
                    branch_name: branch_name.clone(),
                    task_key: args.task_key,
                    transition_to_in_progress: args.transition_to_in_progress,
                    validation_preview,
                },
            )
            .await?;

        match outcome {
            McpUiOutcome::CreateBranch {
                status,
                branch_name,
                task_transitioned,
                task_transition_error,
            } => {
                let mut obj = json!({
                    "status": match status {
                        McpCreateBranchStatus::Created => "created",
                        McpCreateBranchStatus::Cancelled => "cancelled",
                    },
                    "branchName": branch_name,
                });
                if let Some(transitioned) = task_transitioned {
                    obj["taskTransitioned"] = json!(transitioned);
                }
                if let Some(err) = task_transition_error {
                    obj["taskTransitionError"] = json!(err);
                }
                Ok(obj)
            }
            other => Err(McpIpcError::new(
                "UNEXPECTED_UI_OUTCOME",
                format!("Expected CreateBranch outcome from GUI, got {other:?}."),
            )),
        }
    }

    async fn handle_prepare_commit(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            files: Vec<String>,
            message: String,
            #[serde(default)]
            push: bool,
        }
        let args: Args = parse_tool_args(TOOL_PREPARE_COMMIT, arguments)?;
        if args.files.is_empty() {
            return Err(McpIpcError::new(
                "INVALID_PARAMS",
                "Parameter 'files' must contain at least one repository-relative path.",
            ));
        }
        let mut normalized_files = Vec::with_capacity(args.files.len());
        for raw in &args.files {
            let norm = validate_repo_relative_path(raw, "mcp.prepare_commit.validate")
                .map_err(|err| McpIpcError::from_app_error("INVALID_PARAMS", err))?;
            if !normalized_files.contains(&norm) {
                normalized_files.push(norm);
            }
        }

        let project_id = self.resolve_project_id(&args.project).await?;
        let suggested_prefix =
            commands::list_local_changes_with_services(&project_id, &self.services)
                .await
                .ok()
                .and_then(|resp| resp.suggested_commit_prefix);

        let outcome = self
            .ui_bridge
            .request_ui_action(
                project_id,
                McpUiRequestPayload::PrepareCommit {
                    files: normalized_files,
                    message: args.message,
                    push: args.push,
                    suggested_prefix,
                },
            )
            .await?;

        match outcome {
            McpUiOutcome::Commit {
                status,
                commit_hash,
            } => {
                let mut obj = json!({
                    "status": match status {
                        McpCommitStatus::Committed => "committed",
                        McpCommitStatus::Pushed => "pushed",
                        McpCommitStatus::Cancelled => "cancelled",
                    },
                });
                if let Some(hash) = commit_hash {
                    obj["commitHash"] = json!(hash);
                }
                Ok(obj)
            }
            other => Err(McpIpcError::new(
                "UNEXPECTED_UI_OUTCOME",
                format!("Expected Commit outcome from GUI, got {other:?}."),
            )),
        }
    }

    async fn handle_show_diff(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            file_path: String,
        }
        let args: Args = parse_tool_args(TOOL_SHOW_DIFF, arguments)?;
        let normalized_path =
            validate_repo_relative_path(&args.file_path, "mcp.show_diff.validate")
                .map_err(|err| McpIpcError::from_app_error("INVALID_PARAMS", err))?;
        let project_id = self.resolve_project_id(&args.project).await?;
        let ctx = self
            .services
            .resolve_workflow_context(&project_id)
            .await
            .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;

        // For Unreal binary assets (.uasset / .umap), focus GitQuay and launch live UE Editor diff when connected.
        let is_ue_binary = ctx.project.adapter_id == UNREAL_ADAPTER_ID
            && is_unreal_binary_asset(Path::new(&normalized_path));
        if is_ue_binary {
            let plugin_connected = ctx
                .adapter_registry
                .unreal_adapter()
                .map(|u| u.plugin_connection_status(&ctx.project).connected)
                .unwrap_or(false);
            if plugin_connected {
                self.ui_bridge.focus_gui();
                let launch = workflows::launch_file_diff(
                    &ctx,
                    &LaunchFileDiffRequest {
                        project_id: project_id.clone(),
                        path: normalized_path.clone(),
                    },
                )
                .await
                .map_err(|err| McpIpcError::from_app_error("LAUNCH_DIFF_FAILED", err))?;

                let mode = match launch.method {
                    LaunchDiffMethod::LiveUnrealEditorPlugin => "live_unreal_editor_plugin",
                    LaunchDiffMethod::UnrealMergeProxy => "unreal_merge_proxy",
                    LaunchDiffMethod::ExternalDiffTool => "external_tool",
                };
                return Ok(json!({
                    "status": "shown",
                    "projectId": project_id,
                    "filePath": normalized_path,
                    "mode": mode,
                }));
            }
        }

        let outcome = self
            .ui_bridge
            .request_ui_action(
                project_id.clone(),
                McpUiRequestPayload::ShowDiff {
                    file_path: normalized_path.clone(),
                },
            )
            .await?;

        match outcome {
            McpUiOutcome::ShowDiff {
                status: McpSimpleActionStatus::Failed,
                file_path,
                error,
            } => Err(McpIpcError::new(
                "SHOW_DIFF_FAILED",
                error.unwrap_or_else(|| format!("Failed to open inline diff for '{file_path}'.")),
            )),
            McpUiOutcome::ShowDiff {
                status,
                file_path,
                error: _,
            } => Ok(json!({
                "status": match status {
                    McpSimpleActionStatus::Shown => "shown",
                    McpSimpleActionStatus::Cancelled => "cancelled",
                    McpSimpleActionStatus::Failed => unreachable!(),
                },
                "projectId": project_id,
                "filePath": file_path,
                "mode": "inline",
            })),
            other => Err(McpIpcError::new(
                "UNEXPECTED_UI_OUTCOME",
                format!("Expected ShowDiff outcome from GUI, got {other:?}."),
            )),
        }
    }

    async fn handle_transition_task(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            task_key: String,
            transition_id: String,
            #[serde(default)]
            fields: BTreeMap<String, Value>,
        }
        let args: Args = parse_tool_args(TOOL_TRANSITION_TASK, arguments)?;
        let task_key = args.task_key.trim().to_string();
        let transition_id = args.transition_id.trim().to_string();
        if task_key.is_empty() || transition_id.is_empty() {
            return Err(McpIpcError::new(
                "INVALID_PARAMS",
                "Parameters 'taskKey' and 'transitionId' must not be empty.",
            ));
        }

        let project_id = self.resolve_project_id(&args.project).await?;
        let typed_fields = convert_json_transition_fields(args.fields)?;
        let settings = load_app_settings(self.services.config_paths.app_dir())
            .map_err(|err| McpIpcError::from_app_error("SETTINGS_LOAD_FAILED", err))?;

        let mut fallback_reason: Option<String> = None;
        if settings.mcp.task_transition_policy == McpTaskActionPolicy::AutoApprove {
            let ctx = self
                .services
                .resolve_workflow_context(&project_id)
                .await
                .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;
            let req = TransitionTaskRequest {
                project_id: project_id.clone(),
                task_key: task_key.clone(),
                transition_id: transition_id.clone(),
                fields: typed_fields.clone(),
            };
            let res = tracker::transition_tracker_task(
                &ctx,
                &self.services.config_paths,
                Arc::clone(&self.services.secret_store),
                &req,
            )
            .await
            .map_err(|err| McpIpcError::from_app_error("TRACKER_TRANSITION_FAILED", err))?;

            if res.success {
                return Ok(json!({
                    "status": "transitioned",
                    "taskKey": res.task_key,
                    "transitionId": res.transition_id,
                    "newStatusLabel": res.new_status_label,
                    "newStatusCategory": res.new_status_category,
                    "autoApproved": true,
                }));
            }
            // Server-side validation or required fields failed -> fall back to GUI dialog.
            fallback_reason = res.message.or_else(|| {
                res.field_errors
                    .values()
                    .next()
                    .cloned()
                    .or_else(|| Some("Transition requires user input in GitQuay.".to_string()))
            });
        }

        let outcome = self
            .ui_bridge
            .request_ui_action(
                project_id,
                McpUiRequestPayload::TransitionTask {
                    task_key,
                    transition_id,
                    fields: typed_fields,
                    reason: fallback_reason,
                },
            )
            .await?;

        match outcome {
            McpUiOutcome::TransitionTask {
                status,
                task_key,
                transition_id,
                new_status_label,
                new_status_category,
            } => {
                let mut obj = json!({
                    "status": match status {
                        McpTransitionTaskStatus::Transitioned => "transitioned",
                        McpTransitionTaskStatus::Cancelled => "cancelled",
                    },
                    "taskKey": task_key,
                    "transitionId": transition_id,
                });
                if let Some(label) = new_status_label {
                    obj["newStatusLabel"] = json!(label);
                }
                if let Some(cat) = new_status_category {
                    obj["newStatusCategory"] = json!(cat);
                }
                Ok(obj)
            }
            other => Err(McpIpcError::new(
                "UNEXPECTED_UI_OUTCOME",
                format!("Expected TransitionTask outcome from GUI, got {other:?}."),
            )),
        }
    }

    async fn handle_add_task_comment(&self, arguments: Value) -> Result<Value, McpIpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Args {
            project: String,
            task_key: String,
            text: String,
        }
        let args: Args = parse_tool_args(TOOL_ADD_TASK_COMMENT, arguments)?;
        let task_key = args.task_key.trim().to_string();
        if task_key.is_empty() || args.text.trim().is_empty() {
            return Err(McpIpcError::new(
                "INVALID_PARAMS",
                "Parameters 'taskKey' and 'text' must not be empty.",
            ));
        }

        let project_id = self.resolve_project_id(&args.project).await?;
        let settings = load_app_settings(self.services.config_paths.app_dir())
            .map_err(|err| McpIpcError::from_app_error("SETTINGS_LOAD_FAILED", err))?;

        if settings.mcp.task_comment_policy == McpTaskActionPolicy::AutoApprove {
            let ctx = self
                .services
                .resolve_workflow_context(&project_id)
                .await
                .map_err(|err| McpIpcError::from_app_error("PROJECT_CONTEXT_FAILED", err))?;
            let req = AddTaskCommentRequest {
                project_id,
                task_key,
                text: args.text,
            };
            let res = tracker::add_tracker_comment(
                &ctx,
                &self.services.config_paths,
                Arc::clone(&self.services.secret_store),
                &req,
            )
            .await
            .map_err(|err| McpIpcError::from_app_error("TRACKER_COMMENT_FAILED", err))?;

            return Ok(json!({
                "status": "commented",
                "taskKey": res.task_key,
                "commentId": res.comment_id,
                "message": res.message,
                "autoApproved": true,
            }));
        }

        let outcome = self
            .ui_bridge
            .request_ui_action(
                project_id,
                McpUiRequestPayload::AddTaskComment {
                    task_key,
                    text: args.text,
                },
            )
            .await?;

        match outcome {
            McpUiOutcome::AddTaskComment {
                status,
                task_key,
                comment_id,
                message,
            } => {
                let mut obj = json!({
                    "status": match status {
                        McpAddCommentStatus::Commented => "commented",
                        McpAddCommentStatus::Cancelled => "cancelled",
                    },
                    "taskKey": task_key,
                });
                if let Some(cid) = comment_id {
                    obj["commentId"] = json!(cid);
                }
                if let Some(msg) = message {
                    obj["message"] = json!(msg);
                }
                Ok(obj)
            }
            other => Err(McpIpcError::new(
                "UNEXPECTED_UI_OUTCOME",
                format!("Expected AddTaskComment outcome from GUI, got {other:?}."),
            )),
        }
    }
}

#[async_trait]
impl McpToolDispatcher for DesktopMcpDispatcher {
    async fn call_tool(&self, tool: &str, arguments: Value) -> Result<Value, McpIpcError> {
        match tool {
            TOOL_LIST_PROJECTS => self.handle_list_projects().await,
            TOOL_LIST_TASKS => self.handle_list_tasks(arguments).await,
            TOOL_GET_TASK_DETAILS => self.handle_get_task_details(arguments).await,
            TOOL_GET_STATUS => self.handle_get_status(arguments).await,
            TOOL_GET_BRANCH_NAMING_RULES => self.handle_get_branch_naming_rules(arguments).await,
            TOOL_GET_WORLD_PARTITION_INFO => self.handle_get_world_partition_info(arguments).await,
            TOOL_PREPARE_CREATE_BRANCH => self.handle_prepare_create_branch(arguments).await,
            TOOL_PREPARE_COMMIT => self.handle_prepare_commit(arguments).await,
            TOOL_SHOW_DIFF => self.handle_show_diff(arguments).await,
            TOOL_TRANSITION_TASK => self.handle_transition_task(arguments).await,
            TOOL_ADD_TASK_COMMENT => self.handle_add_task_comment(arguments).await,
            other => Err(McpIpcError::new(
                "UNKNOWN_TOOL",
                format!("Unknown MCP tool '{other}'."),
            )),
        }
    }
}

fn default_true() -> bool {
    true
}

fn parse_tool_args<T: for<'de> Deserialize<'de>>(
    tool: &str,
    arguments: Value,
) -> Result<T, McpIpcError> {
    serde_json::from_value(arguments).map_err(|err| {
        McpIpcError::new(
            "INVALID_PARAMS",
            format!("Invalid arguments for MCP tool '{tool}': {err}"),
        )
    })
}

fn to_json_value<T: serde::Serialize>(value: T) -> Result<Value, McpIpcError> {
    serde_json::to_value(value).map_err(|err| {
        McpIpcError::new(
            "SERIALIZATION_FAILED",
            format!("Failed to serialize MCP tool result: {err}"),
        )
    })
}

fn convert_json_transition_fields(
    raw: BTreeMap<String, Value>,
) -> Result<BTreeMap<String, TransitionFieldValue>, McpIpcError> {
    let mut out = BTreeMap::new();
    for (key, value) in raw {
        let converted = match value {
            Value::String(s) => TransitionFieldValue::Text(s),
            Value::Bool(b) => TransitionFieldValue::Boolean(b),
            Value::Number(n) => {
                let f = n.as_f64().ok_or_else(|| {
                    McpIpcError::new(
                        "INVALID_PARAMS",
                        format!("Transition field '{key}' has an unsupported numeric value."),
                    )
                })?;
                TransitionFieldValue::Number(f)
            }
            Value::Array(items) => {
                let mut list = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(s) => list.push(s),
                        Value::Number(n) => list.push(n.to_string()),
                        Value::Bool(b) => list.push(b.to_string()),
                        _ => {
                            return Err(McpIpcError::new(
                                "INVALID_PARAMS",
                                format!("Transition field '{key}' array elements must be strings, numbers, or booleans."),
                            ));
                        }
                    }
                }
                TransitionFieldValue::StringList(list)
            }
            Value::Null => continue,
            Value::Object(_) => {
                // Allow already-tagged TransitionFieldValue objects too.
                if let Ok(parsed) = serde_json::from_value::<TransitionFieldValue>(value.clone()) {
                    parsed
                } else {
                    TransitionFieldValue::Text(value.to_string())
                }
            }
        };
        out.insert(key, converted);
    }
    Ok(out)
}
