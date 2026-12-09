//! Application exit guard protecting active exclusive Git/transaction mutations and clones.
//!
//! Per `docs/SPECIFICATION.md` §2.5 & §3.2, GitQuay must warn/block immediate exit while any
//! project holds its Exclusive Mutation Lane (Pull, Integrate, Commit, Push, Switch Branch,
//! Reset, Revert, Build, Script) or an active repository clone is in flight, rather than killing
//! an in-progress mutation mid-flight.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;

use crate::project::{ActiveProjectMutation, MutationOperation, ProjectManager};
use crate::workflows::CloneManager;

/// Summary of a single active exclusive mutation blocking immediate application exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ActiveMutationSummary {
    pub project_id: String,
    pub operation: MutationOperation,
}

impl From<ActiveProjectMutation> for ActiveMutationSummary {
    fn from(value: ActiveProjectMutation) -> Self {
        Self {
            project_id: value.project_id,
            operation: value.operation,
        }
    }
}

/// Snapshot describing whether GitQuay can exit immediately or has active mutations/clones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExitGuardStatus {
    /// `true` when no project has an active exclusive mutation and no clone is running.
    pub can_exit_immediately: bool,
    /// Active per-project exclusive mutations currently running on Mutation Lanes.
    pub active_mutations: Vec<ActiveMutationSummary>,
    /// Number of active repository clone operations currently in flight.
    pub active_clones: u32,
    /// Human-readable summary when `can_exit_immediately` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Typed event emitted to the frontend when a window-close or tray-Quit request is intercepted
/// by the Exit Guard because an exclusive mutation or clone is still running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct ExitGuardTriggeredEvent {
    pub status: ExitGuardStatus,
    /// Source of the intercepted exit request (`"window_close"`, `"tray_quit"`, or `"app_exit"`).
    pub source: String,
}

/// Result of calling the `request_app_exit` IPC command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RequestExitResult {
    /// `true` if exit was permitted and initiated; `false` if blocked by active mutations.
    pub exiting: bool,
    pub status: ExitGuardStatus,
}

/// Coordinates exit-guard decisions and explicit user-confirmed force-exit overrides.
#[derive(Debug, Default)]
pub struct ExitGuardController {
    force_exit_allowed: AtomicBool,
}

impl ExitGuardController {
    /// Creates a new [`ExitGuardController`] with force-exit disabled.
    pub fn new() -> Self {
        Self {
            force_exit_allowed: AtomicBool::new(false),
        }
    }

    /// Marks that the user explicitly confirmed quitting (or an update restart is in progress),
    /// allowing the next window-close / `ExitRequested` event to proceed without re-blocking.
    pub fn allow_force_exit(&self) {
        self.force_exit_allowed.store(true, Ordering::SeqCst);
    }

    /// Resets the force-exit override flag.
    pub fn reset_force_exit(&self) {
        self.force_exit_allowed.store(false, Ordering::SeqCst);
    }

    /// Returns `true` if a user-confirmed quit or update restart has bypassed the guard.
    pub fn is_force_exit_allowed(&self) -> bool {
        self.force_exit_allowed.load(Ordering::SeqCst)
    }
}

/// Evaluates whether GitQuay can safely exit right now based on active [`ProjectManager`]
/// exclusive mutations and in-flight [`CloneManager`] operations.
pub async fn evaluate_exit_guard(
    project_manager: &ProjectManager,
    clone_manager: &CloneManager,
) -> ExitGuardStatus {
    let active_mutations: Vec<ActiveMutationSummary> = project_manager
        .active_mutations()
        .await
        .into_iter()
        .map(ActiveMutationSummary::from)
        .collect();
    let active_clones = u32::try_from(clone_manager.active_count()).unwrap_or(u32::MAX);
    build_exit_guard_status(active_mutations, active_clones)
}

/// Pure status builder shared by async evaluation and unit tests.
pub fn build_exit_guard_status(
    active_mutations: Vec<ActiveMutationSummary>,
    active_clones: u32,
) -> ExitGuardStatus {
    let can_exit_immediately = active_mutations.is_empty() && active_clones == 0;
    let message = if can_exit_immediately {
        None
    } else {
        let mut parts = Vec::new();
        if !active_mutations.is_empty() {
            let list = active_mutations
                .iter()
                .map(|m| format!("{} ({})", m.project_id, format_mutation_op(m.operation)))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!(
                "{} active exclusive operation(s): {list}",
                active_mutations.len()
            ));
        }
        if active_clones > 0 {
            parts.push(format!("{active_clones} active repository clone(s)"));
        }
        Some(format!(
            "GitQuay is currently running {}. Wait for operations to finish before exiting so repositories are not interrupted mid-flight.",
            parts.join(" and ")
        ))
    };

    ExitGuardStatus {
        can_exit_immediately,
        active_mutations,
        active_clones,
        message,
    }
}

fn format_mutation_op(op: MutationOperation) -> &'static str {
    match op {
        MutationOperation::Pull => "Update from Server",
        MutationOperation::Integrate => "Integrate",
        MutationOperation::Commit => "Commit",
        MutationOperation::Push => "Push",
        MutationOperation::SwitchBranch => "Switch Branch",
        MutationOperation::CreateBranch => "Create Branch",
        MutationOperation::DeleteBranch => "Delete Branch",
        MutationOperation::UpdateFavorites => "Update Favorites",
        MutationOperation::Transaction => "Transaction",
        MutationOperation::Reset => "Reset",
        MutationOperation::Revert => "Revert",
        MutationOperation::LfsLock => "LFS Lock",
        MutationOperation::Build => "Build",
        MutationOperation::Script => "Script",
    }
}
