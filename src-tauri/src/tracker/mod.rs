//! Extensible Task Tracker Provider Host (`docs/SPECIFICATION.md` §2.4).
//!
//! Runs zero-dependency JavaScript provider scripts (`<Repo>/.gitquay/providers/<type>.js`,
//! `<AppDir>/providers/<type>.js`, or bundled `providers/jira.js`) inside an embedded QuickJS
//! runtime backed by Rust `reqwest` (with HTTP/HTTPS/SOCKS5 proxy, trust-bound OS Keyring
//! secrets, cooperative cancellation, and deadline enforcement).

pub mod host;
pub mod http;
pub mod loader;
pub mod service;
pub mod trust;
pub mod types;

#[cfg(test)]
mod tests;

pub use host::{ProviderExecutionContext, QuickJsTrackerHost, DEFAULT_SCRIPT_TIMEOUT};
pub use http::{
    execute_http_request, redact_with_known_secrets, sanitize_tracker_error, TrackerHttpAuth,
    TrackerHttpRequest, TrackerHttpResponse, TrackerProxySettings,
};
pub use loader::{
    app_provider_path, repo_provider_path, resolve_provider_script, validate_provider_type,
    ResolvedProviderScript, BUNDLED_JIRA_PROVIDER_JS,
};
pub use service::{
    add_tracker_comment, approve_task_tracker_trust, fetch_tracker_tasks,
    find_matched_task_for_branch, get_tracker_actions, get_tracker_branch_name,
    get_tracker_commit_prefix, get_tracker_task_details, get_tracker_task_url,
    get_tracker_transitions, run_tracker_action, transition_tracker_task,
    try_provider_commit_prefix,
};
pub use trust::{
    collect_allowed_origins, compute_trust_fingerprint, describe_trust_mismatch,
    extract_config_origins, has_saved_tracker_secrets, invalidate_stale_trust_if_unchanged,
    normalize_http_origin, normalize_origin_list, origin_required_error, script_source_key,
    sha256_hex, verify_expected_fingerprint, verify_trust, TrustVerificationError,
    VerifiedTrackerTrust,
};
pub use types::{
    AddTaskCommentRequest, AddTaskCommentResult, ApproveTaskTrackerTrustRequest,
    FetchTasksResponse, GetTaskActionsRequest, GetTaskBranchNameRequest, GetTaskDetailsRequest,
    GetTaskTransitionsRequest, GetTaskUrlRequest, GetTrackerCommitPrefixRequest,
    ProviderScriptSource, RunTaskActionRequest, RunTaskActionResult, TaskActionDescriptor,
    TaskActionsResponse, TaskBranchNameSuggestion, TaskChecklistItem, TaskCommentItem, TaskDetails,
    TaskDetailsResponse, TaskItem, TaskLinkItem, TaskStatusCategory, TaskTrackerCapabilities,
    TaskTrackerContractVersion, TaskTransition, TaskTransitionsResponse, TaskUrlResponse,
    TrackerCommitPrefixResponse, TrackerTrustFingerprint, TransitionFieldDescriptor,
    TransitionFieldOption, TransitionFieldType, TransitionFieldValue, TransitionTaskRequest,
    TransitionTaskResult,
};
