//! Events and operation classifications emitted by per-project state actors.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::AppError;

/// Exclusive mutation operations (`docs/SPECIFICATION.md` §3.2).
///
/// At most one [`MutationOperation`] may execute per project at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MutationOperation {
    Pull,
    Integrate,
    Commit,
    Push,
    SwitchBranch,
    CreateBranch,
    DeleteBranch,
    UpdateFavorites,
    Transaction,
    Reset,
    Revert,
    LfsLock,
    Build,
    Script,
}

/// Cancellable background / read-only operations (`docs/SPECIFICATION.md` §3.2).
///
/// Automatically cancelled and paused while the Exclusive Mutation Lane is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundOperation {
    LsRemote,
    Fetch,
    Status,
    Log,
    DiffPreview,
    LfsLocks,
    EditorPluginQuery,
    TrackerQuery,
}

/// Structured status and lifecycle events emitted by a project actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProjectEvent {
    /// An exclusive mutation acquired the Mutation Lane.
    #[serde(rename_all = "camelCase")]
    MutationStarted {
        project_id: String,
        operation: MutationOperation,
    },
    /// An exclusive mutation released the Mutation Lane.
    #[serde(rename_all = "camelCase")]
    MutationFinished {
        project_id: String,
        operation: MutationOperation,
        succeeded: bool,
    },
    /// Debounced filesystem changes detected in the working tree or watched `.git` metadata.
    #[serde(rename_all = "camelCase")]
    FsChanged {
        project_id: String,
        changed_paths: Vec<String>,
        git_metadata_changed: bool,
    },
    /// The OS filesystem watcher indicated events may have been dropped (e.g., queue overflow)
    /// and callers should perform a full repository status refresh.
    #[serde(rename_all = "camelCase")]
    FsRescanRequired {
        project_id: String,
        reason: String,
    },
    /// The filesystem watcher encountered a backend error.
    #[serde(rename_all = "camelCase")]
    FsWatcherError {
        project_id: String,
        error: AppError,
    },
    /// Remote polling completed a lightweight `git ls-remote` check.
    #[serde(rename_all = "camelCase")]
    RemotePolled {
        project_id: String,
        remote: String,
        online: bool,
        changed: bool,
    },
    /// Remote polling detected ref changes and completed `git fetch`.
    #[serde(rename_all = "camelCase")]
    RemoteUpdated {
        project_id: String,
        remote: String,
        changed_refs: Vec<String>,
    },
    /// Remote polling failed, preserving the structured [`AppError`] (category & recovery actions).
    #[serde(rename_all = "camelCase")]
    RemotePollError {
        project_id: String,
        remote: String,
        error: AppError,
    },
    /// The project actor has drained all lanes and closed cleanly.
    #[serde(rename_all = "camelCase")]
    ProjectClosed { project_id: String },
}
