//! Strongly-typed data models for the Extensible Task Tracker Provider Host (`v2` contract & `v1` shim).
//!
//! All IPC-facing types derive [`specta::Type`] so `tauri-specta` exports exact TypeScript bindings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use specta::Type;

/// Normalized workflow status category (`docs/SPECIFICATION.md` §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusCategory {
    #[default]
    Todo,
    InProgress,
    Review,
    Testing,
    Ready,
    Blocked,
    Custom,
}

impl TaskStatusCategory {
    /// Parses a provider-supplied status category string or falls back to inferring from status label.
    pub fn from_raw_or_label(raw: Option<&str>, label: &str) -> Self {
        if let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            match value.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
                "todo" | "to_do" | "new" | "open" | "backlog" => return Self::Todo,
                "in_progress" | "inprogress" | "indeterminate" | "active" => {
                    return Self::InProgress
                }
                "review" | "in_review" | "code_review" => return Self::Review,
                "testing" | "qa" | "in_testing" => return Self::Testing,
                "ready" | "done" | "closed" | "resolved" | "complete" | "completed" => {
                    return Self::Ready
                }
                "blocked" | "on_hold" | "hold" => return Self::Blocked,
                "custom" => return Self::Custom,
                _ => {}
            }
        }
        Self::infer_from_label(label)
    }

    /// Infers a canonical [`TaskStatusCategory`] from a human-readable status label (used by `v1` shim).
    pub fn infer_from_label(label: &str) -> Self {
        let lower = label.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Self::Custom;
        }
        if lower.contains("block") || lower.contains("hold") {
            Self::Blocked
        } else if lower.contains("review") {
            Self::Review
        } else if lower.contains("test") || lower.contains("qa") || lower.contains("verify") {
            Self::Testing
        } else if lower.contains("ready")
            || lower.contains("done")
            || lower.contains("closed")
            || lower.contains("resolved")
        {
            Self::Ready
        } else if lower.contains("progress") || lower.contains("dev") || lower.contains("active") {
            Self::InProgress
        } else if lower.contains("to do")
            || lower.contains("todo")
            || lower.contains("open")
            || lower.contains("backlog")
            || lower.contains("new")
        {
            Self::Todo
        } else {
            Self::Custom
        }
    }
}

/// Which provider contract version was detected for the loaded script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskTrackerContractVersion {
    #[default]
    V2,
    V1Shim,
}

/// Where the active provider script was resolved from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderScriptSource {
    RepoLocal,
    AppDir,
    Bundled,
}

/// Automatically detected capabilities exposed by a task tracker provider script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTrackerCapabilities {
    pub contract_version: TaskTrackerContractVersion,
    pub fetch_tasks: bool,
    pub get_task_url_for_branch: bool,
    pub get_task_details: bool,
    pub get_transitions: bool,
    pub transition_task: bool,
    pub add_comment: bool,
    pub get_branch_name_for_task: bool,
    pub get_commit_prefix: bool,
    pub get_actions: bool,
    pub run_action: bool,
}

/// Task summary item returned by `fetchTasks(ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskItem {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_hint: Option<String>,
    pub status_label: String,
    #[serde(default)]
    pub status_category: TaskStatusCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Checklist entry inside a full [`TaskDetails`] card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskChecklistItem {
    pub label: String,
    #[serde(default)]
    pub completed: bool,
}

/// External or related-issue link inside a [`TaskDetails`] card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskLinkItem {
    pub label: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Comment item inside a [`TaskDetails`] card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskCommentItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Full task card details returned by `getTaskDetails(key, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskDetails {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_label: Option<String>,
    #[serde(default)]
    pub status_category: TaskStatusCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reporter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub checklist: Vec<TaskChecklistItem>,
    #[serde(default)]
    pub links: Vec<TaskLinkItem>,
    #[serde(default)]
    pub comments: Vec<TaskCommentItem>,
}

/// Input control type for a dynamic transition screen field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TransitionFieldType {
    #[default]
    Text,
    Textarea,
    Select,
    MultiSelect,
    Number,
    Boolean,
    Date,
    User,
}

impl TransitionFieldType {
    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .replace('-', "_")
            .as_str()
        {
            "textarea" | "multiline" | "longtext" => Self::Textarea,
            "select" | "option" | "enum" | "single_select" => Self::Select,
            "multi_select" | "multiselect" | "array" => Self::MultiSelect,
            "number" | "integer" | "float" | "numeric" => Self::Number,
            "boolean" | "bool" | "checkbox" => Self::Boolean,
            "date" | "datetime" => Self::Date,
            "user" | "assignee" => Self::User,
            _ => Self::Text,
        }
    }
}

/// Selectable option for `select` / `multi_select` transition fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransitionFieldOption {
    pub value: String,
    pub label: String,
}

/// Transition screen field descriptor (`{ id, label, type, required, options?, defaultValue? }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransitionFieldDescriptor {
    pub id: String,
    pub label: String,
    #[serde(rename = "type", default)]
    pub field_type: TransitionFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub options: Vec<TransitionFieldOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

/// Workflow transition descriptor returned by `getTransitions(key, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTransition {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_status: Option<String>,
    #[serde(default)]
    pub target_category: TaskStatusCategory,
    #[serde(default)]
    pub fields: Vec<TransitionFieldDescriptor>,
}

/// Outcome of executing `transitionTask(key, transitionId, fields?, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransitionTaskResult {
    pub task_key: String,
    pub transition_id: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_status_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_status_category: Option<TaskStatusCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub field_errors: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_url: Option<String>,
}

/// Outcome of executing `addComment(key, text, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AddTaskCommentResult {
    pub task_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Custom team action descriptor returned by `getActions(task, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskActionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub requires_confirmation: bool,
}

/// Outcome of executing `runAction(actionId, task, ctx)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunTaskActionResult {
    pub action_id: String,
    pub task_key: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_url: Option<String>,
}

// ---------------------------------------------------------------------------
// Typed IPC Request & Response Payloads
// ---------------------------------------------------------------------------

/// Aggregated response returned by `fetch_tracker_tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FetchTasksResponse {
    pub project_id: String,
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_source: Option<ProviderScriptSource>,
    pub capabilities: TaskTrackerCapabilities,
    pub tasks: Vec<TaskItem>,
}

/// Request payload for `get_tracker_task_url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTaskUrlRequest {
    pub project_id: String,
    pub branch_name: String,
}

/// Response payload for `get_tracker_task_url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskUrlResponse {
    pub project_id: String,
    pub branch_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Request payload for `get_tracker_task_details`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTaskDetailsRequest {
    pub project_id: String,
    pub task_key: String,
}

/// Response payload for `get_tracker_task_details`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskDetailsResponse {
    pub project_id: String,
    pub details: TaskDetails,
}

/// Request payload for `get_tracker_transitions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTaskTransitionsRequest {
    pub project_id: String,
    pub task_key: String,
}

/// Response payload for `get_tracker_transitions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskTransitionsResponse {
    pub project_id: String,
    pub task_key: String,
    pub transitions: Vec<TaskTransition>,
}

/// Typed value submitted for a dynamic transition screen field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum TransitionFieldValue {
    Text(String),
    Number(f64),
    Boolean(bool),
    StringList(Vec<String>),
}

/// Request payload for `transition_tracker_task`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransitionTaskRequest {
    pub project_id: String,
    pub task_key: String,
    pub transition_id: String,
    #[serde(default)]
    pub fields: BTreeMap<String, TransitionFieldValue>,
}

/// Request payload for `add_tracker_comment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AddTaskCommentRequest {
    pub project_id: String,
    pub task_key: String,
    pub text: String,
}

/// Request payload for `get_tracker_branch_name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTaskBranchNameRequest {
    pub project_id: String,
    pub task: TaskItem,
}

/// Response payload for `get_tracker_branch_name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskBranchNameSuggestion {
    pub project_id: String,
    pub task_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub from_provider: bool,
}

/// Request payload for `get_tracker_commit_prefix`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTrackerCommitPrefixRequest {
    pub project_id: String,
    pub branch_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskItem>,
}

/// Response payload for `get_tracker_commit_prefix`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TrackerCommitPrefixResponse {
    pub project_id: String,
    pub branch_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub from_provider: bool,
}

/// Request payload for `get_tracker_actions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetTaskActionsRequest {
    pub project_id: String,
    pub task: TaskItem,
}

/// Response payload for `get_tracker_actions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskActionsResponse {
    pub project_id: String,
    pub task_key: String,
    pub actions: Vec<TaskActionDescriptor>,
}

/// Request payload for `run_tracker_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunTaskActionRequest {
    pub project_id: String,
    pub action_id: String,
    pub task: TaskItem,
}

/// User-reviewed provider & destination fingerprint submitted when approving tracker trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TrackerTrustFingerprint {
    pub provider_type: String,
    pub script_source: ProviderScriptSource,
    pub script_sha256: String,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
}

/// Request payload for `approve_task_tracker_trust`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApproveTaskTrackerTrustRequest {
    pub project_id: String,
    pub expected: TrackerTrustFingerprint,
}
