//! Cross-platform OS autostart integration backed by `tauri-plugin-autostart`.
//!
//! Uses Windows Registry Run entries on Windows, LaunchAgents on macOS, and XDG `.desktop`
//! autostart entries on Linux, returning structured [`AppError`] values on any OS failure.

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Runtime};
use tauri_plugin_autostart::ManagerExt;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};

/// Snapshot of OS autostart state exposed to Settings UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AutostartStatus {
    /// Whether GitQuay is currently registered to launch automatically on OS login.
    pub enabled: bool,
    /// Whether the autostart backend is available on the current runtime.
    pub supported: bool,
}

/// Queries the real OS autostart registration state via `tauri-plugin-autostart`.
pub fn query_autostart_enabled<R: Runtime>(app: &AppHandle<R>) -> Result<bool, AppError> {
    app.autolaunch().is_enabled().map_err(|err| {
        AppError::new(
            ErrorCategory::Platform,
            "shell.autostart.query",
            "Unable to Check Autostart Status",
            format!("Failed to query OS autostart state: {err}"),
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        )
    })
}

/// Applies the requested OS autostart state via `tauri-plugin-autostart` and verifies the
/// resulting state.
pub fn apply_autostart_enabled<R: Runtime>(
    app: &AppHandle<R>,
    enabled: bool,
) -> Result<bool, AppError> {
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(|err| {
            AppError::new(
                ErrorCategory::Platform,
                "shell.autostart.enable",
                "Failed to Enable Launch on Startup",
                format!("Could not register GitQuay for OS startup: {err}"),
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            )
        })?;
    } else {
        manager.disable().map_err(|err| {
            AppError::new(
                ErrorCategory::Platform,
                "shell.autostart.disable",
                "Failed to Disable Launch on Startup",
                format!("Could not remove GitQuay from OS startup: {err}"),
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            )
        })?;
    }

    // Re-read real OS state after mutation so callers observe authoritative state.
    query_autostart_enabled(app).or(Ok(enabled))
}
