//! Structured error types returned by all Tauri IPC commands.
//!
//! Follows the specification in `docs/SPECIFICATION.md` Section 6: every backend command
//! returns `Result<T, AppError>` with a typed category, execution stage, user-facing
//! title/message, sanitized technical details, and concrete recovery actions.

use serde::{Deserialize, Serialize};
use specta::Type;

/// High-level error classification for UI presentation and recovery routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCategory {
    GitRepoOwnership,
    GitAuthSsh,
    GitAuthHttps,
    GitPushRejected,
    FsFileLocked,
    EditorRunning,
    TransactionFailed,
    InvalidInput,
    Internal,
}

/// Sanitized technical diagnostics attached to an [`AppError`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TechnicalDetails {
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub stdout_tail: Option<String>,
    pub stderr_tail: Option<String>,
    pub file_path: Option<String>,
    pub locking_process: Option<String>,
}

/// Actionable recovery hint that the UI can present to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryAction {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// Structured error returned by all GitQuay Tauri commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub category: ErrorCategory,
    pub stage: String,
    pub title: String,
    pub message: String,
    pub technical: Box<TechnicalDetails>,
    pub recovery_actions: Vec<RecoveryAction>,
    pub recoverable: bool,
}

impl AppError {
    /// Creates an internal error for unexpected backend failures.
    pub fn internal(stage: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            category: ErrorCategory::Internal,
            stage: stage.into(),
            title: "Unexpected Error".to_string(),
            message: message.into(),
            technical: Box::new(TechnicalDetails::default()),
            recovery_actions: Vec::new(),
            recoverable: false,
        }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}: {}", self.stage, self.title, self.message)
    }
}

impl std::error::Error for AppError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_error_formats_and_serializes() {
        let err = AppError::internal("app.init", "something went wrong");
        assert_eq!(err.category, ErrorCategory::Internal);
        assert!(!err.recoverable);
        assert_eq!(
            err.to_string(),
            "[app.init] Unexpected Error: something went wrong"
        );

        let json = serde_json::to_value(&err).expect("AppError should serialize");
        assert_eq!(json["category"], "INTERNAL");
        assert_eq!(json["stage"], "app.init");
    }
}
