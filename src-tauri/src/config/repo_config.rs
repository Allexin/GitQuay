//! Repository-level configuration (`<Repo>/gitquay.json`, fallback `<Repo>/dgs.json`)
//! with an atomic cached copy at `<git_dir>/gitquay/config.cached.json`.
//!
//! Supports both camelCase and legacy PascalCase field aliases (`version`/`Version`,
//! `taskTracker`/`TaskTracker`, `sshPublicUrl`/`SSHPublicURL`, `lfsLocks`/`Locks`, etc.)
//! and safely ignores unknown or legacy fields.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::config::atomic::write_json_atomic;
use crate::error::{AppError, ErrorCategory, TechnicalDetails};
use crate::tx::journal::gitquay_dir;

/// Primary repository configuration filename at the repository root.
pub const REPO_CONFIG_FILENAME: &str = "gitquay.json";

/// Legacy fallback repository configuration filename at the repository root.
pub const LEGACY_REPO_CONFIG_FILENAME: &str = "dgs.json";

/// Cached copy stored inside `<git_dir>/gitquay/`.
pub const CACHED_REPO_CONFIG_FILENAME: &str = "config.cached.json";

/// User setting field descriptor declared by a repository's task tracker config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskTrackerUserSetting {
    #[serde(alias = "Key", alias = "Name", alias = "name", alias = "Id", alias = "id")]
    pub key: String,
    #[serde(alias = "Label", default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(alias = "Secret", alias = "IsSecret", alias = "isSecret", default)]
    pub secret: bool,
    #[serde(alias = "Required", default)]
    pub required: bool,
    #[serde(
        alias = "DefaultValue",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_value: Option<String>,
}

/// Task tracker provider configuration inside `gitquay.json` / `dgs.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskTrackerConfig {
    #[serde(
        rename = "type",
        alias = "Type",
        alias = "providerType",
        alias = "ProviderType",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_type: Option<String>,
    #[serde(alias = "Config", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, Value>,
    #[serde(
        alias = "UserSettings",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub user_settings: Vec<TaskTrackerUserSetting>,
    #[serde(
        alias = "HelpUrl",
        alias = "HelpURL",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub help_url: Option<String>,
}

/// Declarative branch naming rules (`docs/SPECIFICATION.md` §2.1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct BranchNamingConfig {
    #[serde(
        alias = "DefaultTemplate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_template: Option<String>,
    #[serde(
        alias = "Templates",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub templates: BTreeMap<String, String>,
    #[serde(
        alias = "ValidationRegex",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub validation_regex: Option<String>,
    #[serde(
        alias = "ValidationHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub validation_hint: Option<String>,
    #[serde(alias = "Strict", default)]
    pub strict: bool,
}

/// Optional Git LFS locking policy (`docs/SPECIFICATION.md` §2.1 & §8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct LfsLocksConfig {
    #[serde(alias = "Enabled", default)]
    pub enabled: bool,
    #[serde(alias = "UnlockOnCommit", default)]
    pub unlock_on_commit: bool,
    #[serde(alias = "UnlockOnRevert", default)]
    pub unlock_on_revert: bool,
}

/// Repository-level configuration loaded from `<Repo>/gitquay.json` or `<Repo>/dgs.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoConfig {
    #[serde(alias = "Version", default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(
        alias = "TaskTracker",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub task_tracker: Option<TaskTrackerConfig>,
    #[serde(
        alias = "BranchNaming",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_naming: Option<BranchNamingConfig>,
    #[serde(
        alias = "SSHPublicURL",
        alias = "SshPublicUrl",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub ssh_public_url: Option<String>,
    #[serde(
        alias = "CommitFilters",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub commit_filters: Vec<String>,
    #[serde(
        alias = "Locks",
        alias = "LfsLocks",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub lfs_locks: Option<LfsLocksConfig>,
}

/// Indicates which file supplied the loaded [`RepoConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepoConfigSource {
    /// Loaded from `<Repo>/gitquay.json`.
    GitQuayJson,
    /// Loaded from legacy fallback `<Repo>/dgs.json`.
    LegacyDgsJson,
    /// Loaded from `<git_dir>/gitquay/config.cached.json` because the primary file was
    /// missing or temporarily unreadable (e.g., during branch checkout).
    Cached,
    /// No repo config or cached copy existed; defaults were returned.
    Default,
}

/// Result of loading a repository's configuration, including provenance and structured warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedRepoConfig {
    pub config: RepoConfig,
    pub source: RepoConfigSource,
    /// Structured diagnostic when a fallback source (cached copy or `dgs.json`) was used
    /// because the primary file was unreadable or malformed.
    pub fallback_warning: Option<AppError>,
    /// Structured diagnostic when refreshing `<git_dir>/gitquay/config.cached.json` failed.
    pub cache_warning: Option<AppError>,
}

/// Returns `<git_dir>/gitquay/config.cached.json`.
pub fn repo_config_cache_path(git_dir: &Path) -> PathBuf {
    gitquay_dir(git_dir).join(CACHED_REPO_CONFIG_FILENAME)
}

/// Loads repository configuration with the resolution order:
/// 1. `<repo_root>/gitquay.json` (updates cached copy on success).
/// 2. If `gitquay.json` is unreadable/malformed:
///    - Prefer valid `<git_dir>/gitquay/config.cached.json` (preserves last-known-good config
///      across transient mid-checkout partial files), surfacing `fallback_warning`.
///    - If no usable cache exists, try `<repo_root>/dgs.json` (surfacing `fallback_warning`).
/// 3. If `gitquay.json` is absent:
///    - Try `<repo_root>/dgs.json` (updates cached copy on success).
///    - If `dgs.json` is absent or unreadable, try `<git_dir>/gitquay/config.cached.json`.
/// 4. If none exist, return [`RepoConfig::default()`].
///
/// Any failure updating `<git_dir>/gitquay/config.cached.json` is surfaced in `cache_warning`
/// rather than silently discarded.
pub fn load_repo_config(repo_root: &Path, git_dir: &Path) -> Result<LoadedRepoConfig, AppError> {
    let primary_path = repo_root.join(REPO_CONFIG_FILENAME);
    let legacy_path = repo_root.join(LEGACY_REPO_CONFIG_FILENAME);
    let cache_path = repo_config_cache_path(git_dir);

    match read_repo_config_file(&primary_path) {
        Ok(Some(config)) => {
            let cache_warning = refresh_repo_config_cache(&cache_path, &config).err();
            Ok(LoadedRepoConfig {
                config,
                source: RepoConfigSource::GitQuayJson,
                fallback_warning: None,
                cache_warning,
            })
        }
        Ok(None) => {
            // Primary absent: try legacy `dgs.json`, then cached copy, then default.
            match read_repo_config_file(&legacy_path) {
                Ok(Some(config)) => {
                    let cache_warning = refresh_repo_config_cache(&cache_path, &config).err();
                    Ok(LoadedRepoConfig {
                        config,
                        source: RepoConfigSource::LegacyDgsJson,
                        fallback_warning: None,
                        cache_warning,
                    })
                }
                Ok(None) => match read_repo_config_file(&cache_path) {
                    Ok(Some(config)) => Ok(LoadedRepoConfig {
                        config,
                        source: RepoConfigSource::Cached,
                        fallback_warning: None,
                        cache_warning: None,
                    }),
                    Ok(None) => Ok(LoadedRepoConfig {
                        config: RepoConfig::default(),
                        source: RepoConfigSource::Default,
                        fallback_warning: None,
                        cache_warning: None,
                    }),
                    Err(cache_err) => Err(cache_err),
                },
                Err(legacy_err) => match read_repo_config_file(&cache_path) {
                    Ok(Some(config)) => Ok(LoadedRepoConfig {
                        config,
                        source: RepoConfigSource::Cached,
                        fallback_warning: Some(legacy_err),
                        cache_warning: None,
                    }),
                    Ok(None) | Err(_) => Err(legacy_err),
                },
            }
        }
        Err(primary_err) => {
            // Primary unreadable/corrupt: prefer valid cached copy first (transient checkout safety),
            // otherwise try legacy `dgs.json` before failing.
            if let Ok(Some(config)) = read_repo_config_file(&cache_path) {
                return Ok(LoadedRepoConfig {
                    config,
                    source: RepoConfigSource::Cached,
                    fallback_warning: Some(primary_err),
                    cache_warning: None,
                });
            }

            if let Ok(Some(config)) = read_repo_config_file(&legacy_path) {
                let cache_warning = refresh_repo_config_cache(&cache_path, &config).err();
                return Ok(LoadedRepoConfig {
                    config,
                    source: RepoConfigSource::LegacyDgsJson,
                    fallback_warning: Some(primary_err),
                    cache_warning,
                });
            }

            Err(primary_err)
        }
    }
}

fn refresh_repo_config_cache(path: &Path, config: &RepoConfig) -> Result<(), AppError> {
    // The project watcher observes this file. Rewriting an unchanged copy invalidates
    // the very dashboard read that refreshed it, creating a self-sustaining refresh loop.
    if read_repo_config_file_raw(path).is_ok_and(|cached| cached.as_ref() == Some(config)) {
        return Ok(());
    }
    write_json_atomic(path, config, "config.repo.cache_write").map(|_| ())
}

fn read_repo_config_file(path: &Path) -> Result<Option<RepoConfig>, AppError> {
    let mut config = read_repo_config_file_raw(path)?;
    if let Some(tracker) = config
        .as_mut()
        .and_then(|config| config.task_tracker.as_mut())
    {
        normalize_legacy_jira(tracker, path.ends_with(LEGACY_REPO_CONFIG_FILENAME));
    }
    Ok(config)
}

fn read_repo_config_file_raw(path: &Path) -> Result<Option<RepoConfig>, AppError> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(AppError::io(
                "config.repo.read",
                format!("Failed to read repository config '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };

    // Strip UTF-8 BOM if present in legacy files.
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let config = serde_json::from_str::<RepoConfig>(trimmed).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "config.repo.parse",
            "Invalid Repository Configuration",
            format!(
                "Repository configuration '{}' could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })?;

    Ok(Some(config))
}

// TODO(remove-2027-12): Translate DGS Jira settings, including cached legacy configs.
fn normalize_legacy_jira(tracker: &mut TaskTrackerConfig, legacy_file: bool) {
    if !tracker
        .provider_type
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("jira"))
    {
        return;
    }
    let legacy_url = tracker.config.get("RestAPI").and_then(Value::as_str);
    if !legacy_file && legacy_url.is_none() {
        return;
    }
    if let Some(url) = legacy_url.filter(|url| !url.trim().is_empty()) {
        let standard_url = ["baseUrl", "BaseUrl", "url", "Url", "jiraUrl", "JiraUrl"];
        if !standard_url.iter().any(|key| {
            tracker
                .config
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        }) {
            tracker
                .config
                .insert("baseUrl".into(), Value::String(url.trim().into()));
        }
    }
    for field in &mut tracker.user_settings {
        if field.key.eq_ignore_ascii_case("apiToken") {
            field.secret = true;
            field.default_value = None;
        }
    }
}
