//! Application-level settings persisted at `<config_dir>/GitQuay/settings.json`.
//!
//! All fields carry `#[serde(default)]` and unknown fields are ignored so upgrades,
//! downgrades, or hand-edited files degrade cleanly without data loss.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::config::atomic::write_json_atomic;
use crate::error::{AppError, TechnicalDetails};

/// Current schema version for `settings.json`.
pub const APP_SETTINGS_VERSION: u32 = 1;

/// Filename for persisted application settings.
pub const APP_SETTINGS_FILENAME: &str = "settings.json";

/// Default remote polling interval in seconds.
pub const DEFAULT_REMOTE_POLL_INTERVAL_SECS: u64 = 60;

/// UI color theme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

/// Supported UI localization languages (`docs/SPECIFICATION.md` §2.5 & §8).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Ru,
}

/// Switchable UI layout mode (`docs/SPECIFICATION.md` §9.1).
///
/// Stored as `Option<UiLayout>` in [`AppSettings`]: `None` triggers the first-launch
/// visual layout picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum UiLayout {
    Classic,
    Modern,
}

/// Release update channel (`docs/SPECIFICATION.md` §2.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Qa,
}

/// External diff, merge, and text editor tool overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ExternalToolsConfig {
    pub diff_tool: Option<String>,
    pub merge_tool: Option<String>,
    pub text_editor: Option<String>,
}

/// System tray and autostart preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct TraySettings {
    pub minimize_to_tray: bool,
    pub start_minimized: bool,
    pub autostart: bool,
}

/// Confirmation policy for MCP task tracker actions (`transition_task`, `add_task_comment`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum McpTaskActionPolicy {
    /// Focus GitQuay and require explicit human review/confirmation in the GUI (default).
    #[default]
    AlwaysConfirm,
    /// Execute directly without a GUI prompt (still falls back to GUI if required fields fail).
    AutoApprove,
}

/// MCP Server (`gitquay mcp`) Human-in-the-Loop confirmation policy settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct McpSettings {
    #[serde(default)]
    pub task_transition_policy: McpTaskActionPolicy,
    #[serde(default)]
    pub task_comment_policy: McpTaskActionPolicy,
}

fn default_version() -> u32 {
    APP_SETTINGS_VERSION
}

fn default_poll_interval() -> u64 {
    DEFAULT_REMOTE_POLL_INTERVAL_SECS
}

fn default_true() -> bool {
    true
}

/// Global GitQuay application settings (`<config_dir>/GitQuay/settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub language: Language,
    /// `None` until the user picks Classic or Modern on first launch.
    #[serde(default)]
    pub ui_layout: Option<UiLayout>,
    #[serde(default)]
    pub external_tools: ExternalToolsConfig,
    /// Optional user-configured Git executable override.
    #[serde(default)]
    pub git_path_override: Option<String>,
    /// Interval in seconds for background `git ls-remote` -> `git fetch` polling (`0` disables).
    #[serde(default = "default_poll_interval")]
    pub remote_poll_interval_secs: u64,
    /// Automatically regenerate `.sln` after updates adding/removing C++/C# files.
    #[serde(default = "default_true")]
    pub auto_regen_sln: bool,
    /// Automatically prefix commit messages with the branch/task key.
    #[serde(default = "default_true")]
    pub auto_prefix_commit_message: bool,
    /// Optional user handle override for `{user}` branch naming templates.
    #[serde(default)]
    pub branch_user_handle: Option<String>,
    /// Automatically unlock Git LFS locks on committed files (standard Git LFS).
    #[serde(default)]
    pub lfs_auto_unlock_on_commit: bool,
    /// Automatically unlock Git LFS locks on reverted files (standard Git LFS).
    #[serde(default)]
    pub lfs_auto_unlock_on_revert: bool,
    #[serde(default)]
    pub tray: TraySettings,
    #[serde(default)]
    pub update_channel: UpdateChannel,
    /// MCP Server Human-in-the-Loop confirmation policies for task tracker actions.
    #[serde(default)]
    pub mcp: McpSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: APP_SETTINGS_VERSION,
            theme: ThemeMode::default(),
            language: Language::default(),
            ui_layout: None,
            external_tools: ExternalToolsConfig::default(),
            git_path_override: None,
            remote_poll_interval_secs: DEFAULT_REMOTE_POLL_INTERVAL_SECS,
            auto_regen_sln: true,
            auto_prefix_commit_message: true,
            branch_user_handle: None,
            lfs_auto_unlock_on_commit: false,
            lfs_auto_unlock_on_revert: false,
            tray: TraySettings::default(),
            update_channel: UpdateChannel::default(),
            mcp: McpSettings::default(),
        }
    }
}

/// Returns `<app_config_dir>/settings.json`.
pub fn app_settings_path(app_config_dir: &Path) -> PathBuf {
    app_config_dir.join(APP_SETTINGS_FILENAME)
}

/// Loads [`AppSettings`] from `<app_config_dir>/settings.json`.
///
/// Returns [`AppSettings::default()`] if the file does not exist yet.
pub fn load_app_settings(app_config_dir: &Path) -> Result<AppSettings, AppError> {
    let path = app_settings_path(app_config_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(AppSettings::default()),
        Err(err) => {
            return Err(AppError::io(
                "config.settings.read",
                format!("Failed to read application settings '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };

    serde_json::from_str::<AppSettings>(&raw).map_err(|err| {
        AppError::new(
            crate::error::ErrorCategory::InvalidInput,
            "config.settings.parse",
            "Invalid Application Settings",
            format!(
                "Application settings file '{}' could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            vec![crate::error::RecoveryAction::OpenSettings { section: None }],
            true,
        )
    })
}

/// Atomically persists [`AppSettings`] to `<app_config_dir>/settings.json`.
pub fn save_app_settings(
    app_config_dir: &Path,
    settings: &AppSettings,
) -> Result<PathBuf, AppError> {
    let path = app_settings_path(app_config_dir);
    write_json_atomic(&path, settings, "config.settings.write")
}
