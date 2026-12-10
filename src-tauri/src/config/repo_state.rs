//! Per-repository local state (`.git/gitquay/state.json`) and local ignore list
//! (`.git/gitquay/ignore`) with atomic persistence.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::config::atomic::{write_atomic_bytes, write_json_atomic};
use crate::error::{AppError, ErrorCategory, TechnicalDetails};
use crate::tx::journal::gitquay_dir;

/// Current schema version for `.git/gitquay/state.json`.
pub const REPO_STATE_VERSION: u32 = 1;

/// Filename for per-repo local state inside `.git/gitquay/`.
pub const REPO_STATE_FILENAME: &str = "state.json";

/// Filename for per-repo local ignore list inside `.git/gitquay/`.
pub const REPO_IGNORE_FILENAME: &str = "ignore";

fn default_state_version() -> u32 {
    REPO_STATE_VERSION
}

/// Non-secret proxy configuration for a repository's task tracker.
///
/// Proxy passwords are NEVER stored in `state.json`; they live in the OS Keyring under
/// `SecretManager::proxy_password_account(project_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
    /// Proxy URL (HTTP/HTTPS/SOCKS5) without embedded plaintext password.
    pub url: String,
    /// Optional proxy username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

/// User-approved trust binding for a repository's task tracker provider script and destination.
///
/// Stored locally inside `.git/gitquay/state.json` (never modified by `git checkout` or `git pull`).
/// Invalidated automatically if the resolved provider script (source or SHA-256) or the configured
/// destination origin changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TrackerTrustApproval {
    pub provider_type: String,
    pub script_source: String,
    pub script_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_origins: Vec<String>,
}

/// User preferences for a single repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPreferences {
    pub auto_prefix_commit_message: bool,
    pub branch_user_handle: Option<String>,
}

impl Default for ProjectPreferences {
    fn default() -> Self {
        Self {
            auto_prefix_commit_message: true,
            branch_user_handle: None,
        }
    }
}

/// Per-repository local user state stored in `<git_dir>/gitquay/state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoLocalState {
    #[serde(default = "default_state_version")]
    pub version: u32,
    /// User-pinned favorite branch names for this repository.
    #[serde(default)]
    pub favorite_branches: Vec<String>,
    pub preferences: ProjectPreferences,
    /// Optional per-repo task tracker proxy (non-secret fields only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tracker_proxy: Option<ProxyConfig>,
    /// Non-secret per-repo task tracker user settings (e.g., username or email).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub task_tracker_settings: BTreeMap<String, String>,
    /// User-approved trust fingerprint binding OS Keyring credentials & repo-local scripts to a
    /// verified provider script SHA-256 and tracker destination origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tracker_trust: Option<TrackerTrustApproval>,
}

impl Default for RepoLocalState {
    fn default() -> Self {
        Self {
            version: REPO_STATE_VERSION,
            favorite_branches: Vec::new(),
            preferences: ProjectPreferences::default(),
            task_tracker_proxy: None,
            task_tracker_settings: BTreeMap::new(),
            task_tracker_trust: None,
        }
    }
}

/// Returns `<git_dir>/gitquay/state.json`.
pub fn repo_state_path(git_dir: &Path) -> PathBuf {
    gitquay_dir(git_dir).join(REPO_STATE_FILENAME)
}

/// Returns `<git_dir>/gitquay/ignore`.
pub fn repo_ignore_path(git_dir: &Path) -> PathBuf {
    gitquay_dir(git_dir).join(REPO_IGNORE_FILENAME)
}

/// Loads [`RepoLocalState`] from `<git_dir>/gitquay/state.json`, returning defaults if absent.
pub fn load_repo_state(git_dir: &Path) -> Result<RepoLocalState, AppError> {
    let path = repo_state_path(git_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(RepoLocalState::default()),
        Err(err) => {
            return Err(AppError::io(
                "config.repo_state.read",
                format!(
                    "Failed to read repository state '{}': {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            ));
        }
    };

    serde_json::from_str::<RepoLocalState>(&raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "config.repo_state.parse",
            "Invalid Repository State",
            format!(
                "Repository state file '{}' could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })
}

/// Supported URL schemes for task tracker proxies.
const ALLOWED_PROXY_SCHEMES: &[&str] = &[
    "http",
    "https",
    "socks4",
    "socks4a",
    "socks5",
    "socks5h",
];

/// Validates a non-secret proxy URL before persisting it to `.git/gitquay/state.json`.
///
/// Enforces:
/// - Supported scheme (`http`, `https`, `socks4`, `socks4a`, `socks5`, `socks5h`)
/// - Non-empty authority/host without whitespace or control characters
/// - No embedded userinfo (`@`) so plaintext credentials are never persisted to disk
pub fn validate_proxy_url(url: &str, stage: &str) -> Result<(), AppError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Proxy URL must not be empty.",
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AppError::invalid_input(
            stage,
            "Proxy URL must not contain whitespace or control characters.",
        ));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(AppError::invalid_input(
            stage,
            "Proxy URL must include a scheme (http://, https://, or socks5://).",
        ));
    };
    let lower_scheme = scheme.to_ascii_lowercase();
    if !ALLOWED_PROXY_SCHEMES.contains(&lower_scheme.as_str()) {
        return Err(AppError::invalid_input(
            stage,
            format!("Unsupported proxy URL scheme '{scheme}'."),
        ));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Proxy URL must include a hostname.",
        ));
    }
    if authority.contains('@') {
        return Err(AppError::invalid_input(
            stage,
            "Proxy URL must not embed credentials; store proxy passwords in the OS keyring.",
        ));
    }
    Ok(())
}

/// Atomically persists [`RepoLocalState`] to `<git_dir>/gitquay/state.json`.
///
/// Validates any configured `task_tracker_proxy` URL before writing so plaintext credentials
/// or malformed proxy URLs are never serialized to disk.
pub fn save_repo_state(git_dir: &Path, state: &RepoLocalState) -> Result<PathBuf, AppError> {
    if let Some(ref proxy) = state.task_tracker_proxy {
        validate_proxy_url(&proxy.url, "config.repo_state.validate_proxy")?;
    }
    let path = repo_state_path(git_dir);
    write_json_atomic(&path, state, "config.repo_state.write")
}

/// Validates and normalizes a single repository-relative path passed directly to
/// [`save_local_ignore`].
///
/// Unlike [`parse_ignore_lines`] (which parses line-based ignore files containing comments and
/// blank lines), direct path validation NEVER silently trims leading or trailing whitespace:
/// - Rejects empty strings, embedded `\n`/`\r`/`\0`, raw leading or trailing whitespace
///   (e.g. `" scratch"`, `"scratch "`), leading `#`, drive prefixes (`C:...`), and `..` traversal.
/// - Normalizes `\` to `/`, collapses `.` and duplicate `/` segments, and validates the final
///   normalized form so every accepted entry round-trips identically through save and reload.
pub fn validate_and_normalize_ignore_path(raw: &str, stage: &str) -> Result<String, AppError> {
    if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') {
        return Err(AppError::invalid_input(
            stage,
            "Local ignore path must not contain newlines or NUL bytes.",
        ));
    }
    if raw.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Local ignore path must not be empty.",
        ));
    }
    if raw != raw.trim() {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' has leading or trailing whitespace and cannot round-trip cleanly in a line-based ignore file."
            ),
        ));
    }
    if raw.starts_with('\u{feff}') {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' starts with U+FEFF (BOM) and cannot round-trip cleanly in a line-based ignore file."
            ),
        ));
    }
    if raw.starts_with('#') {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' starts with '#' and cannot be represented in a line-based ignore file."
            ),
        ));
    }

    normalize_validated_ignore_segments(raw, stage)
}

fn normalize_validated_ignore_segments(raw: &str, stage: &str) -> Result<String, AppError> {
    let normalized = raw.replace('\\', "/");

    // Reject Windows drive prefixes (e.g. `C:/foo` or `C:foo`).
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(AppError::invalid_input(
            stage,
            format!("Local ignore path '{raw}' must be repository-relative, not drive-qualified."),
        ));
    }

    let mut clean_segments = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                return Err(AppError::invalid_input(
                    stage,
                    format!("Local ignore path '{raw}' must not contain '..' parent traversal."),
                ));
            }
            other => clean_segments.push(other),
        }
    }

    if clean_segments.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            format!("Local ignore path '{raw}' normalizes to an empty path."),
        ));
    }

    let final_path = clean_segments.join("/");

    // Validate the FINAL normalized form so every accepted entry round-trips identically
    // through save + reload (e.g., `./#scratch` -> `#scratch`, `./ scratch` -> ` scratch`,
    // `./C:/outside` -> `C:/outside`).
    if final_path != final_path.trim() {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' normalizes to '{final_path}', which has leading or trailing whitespace and cannot round-trip cleanly in a line-based ignore file."
            ),
        ));
    }
    if final_path.starts_with('\u{feff}') {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' normalizes to '{final_path}', which starts with U+FEFF (BOM) and cannot round-trip cleanly in a line-based ignore file."
            ),
        ));
    }
    if final_path.starts_with('#') {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' normalizes to '{final_path}', which starts with '#' and cannot be represented in a line-based ignore file."
            ),
        ));
    }
    let final_bytes = final_path.as_bytes();
    if final_bytes.len() >= 2 && final_bytes[0].is_ascii_alphabetic() && final_bytes[1] == b':' {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Local ignore path '{raw}' normalizes to drive-qualified path '{final_path}'."
            ),
        ));
    }

    Ok(final_path)
}

/// Parses and normalizes a single line from an on-disk ignore file (`.git/gitquay/ignore` or
/// legacy `.git/dgs.ignore`), trimming surrounding line whitespace and returning `None` for
/// blank lines, `#` comments, or invalid/escaping paths.
///
/// File-level UTF-8 BOM handling lives at the file boundary in [`parse_ignore_lines`], not per line.
pub fn normalize_ignore_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    validate_and_normalize_ignore_path(trimmed, "config.repo_ignore.parse").ok()
}

/// Parses a line-based ignore file into deduplicated, normalized repository-relative paths,
/// stripping an optional UTF-8 BOM once at the start of the file.
pub fn parse_ignore_lines(content: &str) -> Vec<String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in content.lines() {
        if let Some(norm) = normalize_ignore_path(line) {
            if seen.insert(norm.clone()) {
                out.push(norm);
            }
        }
    }
    out
}

/// Loads the normalized, deduplicated local ignore list from `<git_dir>/gitquay/ignore`.
///
/// Returns an empty vector if the file does not exist yet.
pub fn load_local_ignore(git_dir: &Path) -> Result<Vec<String>, AppError> {
    let path = repo_ignore_path(git_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(AppError::io(
                "config.repo_ignore.read",
                format!(
                    "Failed to read local ignore file '{}': {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            ));
        }
    };
    Ok(parse_ignore_lines(&raw))
}

/// Validates, normalizes, deduplicates, and atomically persists the local ignore list to
/// `<git_dir>/gitquay/ignore` (LF-terminated lines).
///
/// Rejects entries that cannot round-trip verbatim as a single repository-relative path
/// (including raw leading/trailing whitespace, empty strings, leading `#`, embedded newlines,
/// NUL bytes, drive-qualified paths, or `..` traversal).
pub fn save_local_ignore(git_dir: &Path, entries: &[String]) -> Result<PathBuf, AppError> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for entry in entries {
        let norm = validate_and_normalize_ignore_path(entry, "config.repo_ignore.validate")?;
        if seen.insert(norm.clone()) {
            normalized.push(norm);
        }
    }

    let mut content = normalized.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }

    let path = repo_ignore_path(git_dir);
    write_atomic_bytes(&path, content.as_bytes(), "config.repo_ignore.write")
}
