//! Configuration and storage layout for GitQuay (`docs/SPECIFICATION.md` §8).
//!
//! Covers:
//! - Application settings (`<config_dir>/GitQuay/settings.json`)
//! - Projects registry (`<config_dir>/GitQuay/projects.json`)
//! - Repository configuration (`<Repo>/gitquay.json` with `<Repo>/dgs.json` fallback and
//!   `.git/gitquay/config.cached.json` cache)
//! - Per-repository local state (`.git/gitquay/state.json`) and local ignore (`.git/gitquay/ignore`)

pub mod atomic;
pub mod projects;
pub mod repo_config;
pub mod repo_state;
pub mod settings;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use crate::error::AppError;

pub use projects::{
    load_projects_registry, projects_registry_path, save_projects_registry, ProjectEntry,
    ProjectsRegistry, DEFAULT_ADAPTER_ID, PROJECTS_REGISTRY_FILENAME, PROJECTS_REGISTRY_VERSION,
};
pub use repo_config::{
    load_repo_config, repo_config_cache_path, BranchNamingConfig, LfsLocksConfig, LoadedRepoConfig,
    RepoConfig, RepoConfigSource, TaskTrackerConfig, TaskTrackerUserSetting,
    CACHED_REPO_CONFIG_FILENAME, LEGACY_REPO_CONFIG_FILENAME, REPO_CONFIG_FILENAME,
};
pub use repo_state::{
    load_local_ignore, load_repo_state, normalize_ignore_path, parse_ignore_lines,
    repo_ignore_path, repo_state_path, save_local_ignore, save_repo_state,
    validate_and_normalize_ignore_path, validate_proxy_url, ProxyConfig, RepoLocalState,
    TrackerTrustApproval, REPO_IGNORE_FILENAME, REPO_STATE_FILENAME, REPO_STATE_VERSION,
};
pub use settings::{
    app_settings_path, load_app_settings, save_app_settings, AppSettings, ExternalToolsConfig,
    Language, McpSettings, McpTaskActionPolicy, ThemeMode, TraySettings, UiLayout, UpdateChannel,
    APP_SETTINGS_FILENAME, APP_SETTINGS_VERSION, DEFAULT_REMOTE_POLL_INTERVAL_SECS,
};

/// Application directory name under the OS configuration root.
pub const APP_CONFIG_DIR_NAME: &str = "GitQuay";

/// Filename storing active localhost IPC server discovery metadata (`<AppData>/GitQuay/ipc.json`).
pub const IPC_INFO_FILENAME: &str = "ipc.json";

/// Filename storing active MCP localhost GUI IPC discovery metadata (`<AppData>/GitQuay/mcp-ipc.json`).
pub const MCP_IPC_INFO_FILENAME: &str = "mcp-ipc.json";

/// Resolved GitQuay configuration directory wrapper with injectable root for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    app_config_dir: PathBuf,
}

impl ConfigPaths {
    /// Creates a [`ConfigPaths`] rooted at `<base_dir>/GitQuay`.
    ///
    /// Use this in tests with a temporary directory so host config files are never touched.
    pub fn from_base_dir(base_dir: impl AsRef<Path>) -> Self {
        Self {
            app_config_dir: base_dir.as_ref().join(APP_CONFIG_DIR_NAME),
        }
    }

    /// Creates a [`ConfigPaths`] pointing directly at the given application config directory.
    pub fn from_app_dir(app_config_dir: impl Into<PathBuf>) -> Self {
        Self {
            app_config_dir: app_config_dir.into(),
        }
    }

    /// Resolves the default OS-native configuration directory:
    /// - Windows: `%AppData%/GitQuay`
    /// - macOS: `~/Library/Application Support/GitQuay`
    /// - Linux / other Unix: `$XDG_CONFIG_HOME/GitQuay` or `~/.config/GitQuay`
    pub fn resolve_default() -> Result<Self, AppError> {
        let base = default_os_config_base_dir()?;
        Ok(Self::from_base_dir(base))
    }

    /// Returns `<config_dir>/GitQuay`.
    pub fn app_dir(&self) -> &Path {
        &self.app_config_dir
    }

    /// Returns `<config_dir>/GitQuay/settings.json`.
    pub fn settings_file(&self) -> PathBuf {
        app_settings_path(&self.app_config_dir)
    }

    /// Returns `<config_dir>/GitQuay/projects.json`.
    pub fn projects_file(&self) -> PathBuf {
        projects_registry_path(&self.app_config_dir)
    }

    /// Returns `<config_dir>/GitQuay/logs`.
    pub fn logs_dir(&self) -> PathBuf {
        self.app_config_dir.join("logs")
    }

    /// Returns `<config_dir>/GitQuay/scripts` (global custom scripts directory).
    pub fn scripts_dir(&self) -> PathBuf {
        self.app_config_dir.join("scripts")
    }

    /// Returns `<config_dir>/GitQuay/providers` (app-level external task tracker providers).
    pub fn providers_dir(&self) -> PathBuf {
        self.app_config_dir.join("providers")
    }

    /// Returns `<config_dir>/GitQuay/ipc.json` (localhost IPC server connection metadata).
    pub fn ipc_file(&self) -> PathBuf {
        self.app_config_dir.join(IPC_INFO_FILENAME)
    }

    /// Returns `<config_dir>/GitQuay/mcp-ipc.json` (MCP GUI IPC discovery metadata & auth token).
    pub fn mcp_ipc_file(&self) -> PathBuf {
        self.app_config_dir.join(MCP_IPC_INFO_FILENAME)
    }
}

fn default_os_config_base_dir() -> Result<PathBuf, AppError> {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(appdata));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(profile).join("AppData").join("Roaming"));
        }
        Err(AppError::platform(
            "config.paths.resolve",
            "Could not resolve Windows %APPDATA% or %USERPROFILE% configuration directory.",
        ))
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home)
                .join("Library")
                .join("Application Support"));
        }
        Err(AppError::platform(
            "config.paths.resolve",
            "Could not resolve macOS HOME directory for configuration storage.",
        ))
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return Ok(p);
            }
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".config"));
        }
        Err(AppError::platform(
            "config.paths.resolve",
            "Could not resolve XDG_CONFIG_HOME or HOME directory for configuration storage.",
        ))
    }
}
