//! Isolated one-time, strictly non-destructive legacy settings importer.
//!
//! TODO(remove-2027-12): Remove legacy migration module.
//!
//! Imports legacy configuration files without modifying or deleting any source files:
//! - Global `projects.lst` -> `<config_dir>/GitQuay/projects.json`
//! - Per-repo `.git/dgs.ignore` -> `.git/gitquay/ignore`
//! - Per-repo `.git/dgs.branchfacorites` -> `.git/gitquay/state.json`
//! - Per-repo `.git/dgs.usersettings` -> OS Keyring (API tokens / declared secrets / proxy
//!   passwords, never plaintext on disk) + `.git/gitquay/state.json` (validated non-secret proxy
//!   and allowlisted/declared non-secret settings)
//!
//! Records durable one-time completion markers per scope only after all writes succeed so:
//! - Partial failures remain safely retryable.
//! - Deliberate user removals after a completed migration are never restored on restart.

// TODO(remove-2027-12): Remove legacy migration module.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::atomic::write_json_atomic;
use crate::config::projects::normalize_project_path_key;
use crate::config::{
    load_local_ignore, load_projects_registry, load_repo_state, parse_ignore_lines,
    save_local_ignore, save_projects_registry, save_repo_state, validate_proxy_url, ProjectEntry,
    ProxyConfig, RepoConfig, DEFAULT_ADAPTER_ID,
};
use crate::error::{AppError, ErrorCategory, TechnicalDetails};
use crate::platform::keyring::{SecretManager, SecretStore};
use crate::tx::journal::{gitquay_dir, sha256_hex};

/// Legacy global project list filename (`projects.lst`).
pub const LEGACY_PROJECTS_FILENAME: &str = "projects.lst";

/// Legacy per-repo local ignore filename inside `.git/`.
pub const LEGACY_IGNORE_FILENAME: &str = "dgs.ignore";

/// Legacy per-repo favorite branches filename inside `.git/` (preserving historical spelling).
pub const LEGACY_BRANCH_FAVORITES_FILENAME: &str = "dgs.branchfacorites";

/// Legacy per-repo task tracker user settings filename inside `.git/`.
pub const LEGACY_USER_SETTINGS_FILENAME: &str = "dgs.usersettings";

/// Durable one-time migration completion state filename (isolated per scope).
pub const MIGRATION_STATE_FILENAME: &str = "migration.state.json";

/// Explicit allowlist of safe non-secret scalar keys when not explicitly declared in `RepoConfig`.
const SAFE_NON_SECRET_KEYS: &[&str] = &[
    "username",
    "user",
    "email",
    "login",
    "account",
    "domain",
    "project",
    "projectkey",
    "project_key",
    "board",
    "baseurl",
    "base_url",
    "url",
    "host",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GlobalMigrationState {
    version: u32,
    legacy_projects_imported: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RepoMigrationState {
    version: u32,
    legacy_repo_imported: bool,
}

/// Summary of importing a legacy `projects.lst` file into `projects.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyProjectsImportReport {
    /// Whether the one-time global migration had already completed previously.
    pub already_completed: bool,
    /// Whether the source `projects.lst` existed.
    pub source_found: bool,
    /// Number of new projects added to `projects.json`.
    pub imported_count: usize,
    /// Number of entries skipped because they already existed in `projects.json`.
    pub skipped_existing: usize,
}

/// Summary of importing per-repository `.git/dgs.*` files into `.git/gitquay/*` and OS Keyring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyRepoImportReport {
    /// Whether the one-time per-repo migration had already completed previously.
    pub already_completed: bool,
    pub ignore_imported: usize,
    pub ignore_skipped: usize,
    pub favorites_imported: usize,
    pub favorites_skipped: usize,
    pub secrets_imported: usize,
    pub secrets_skipped: usize,
    pub proxy_imported: bool,
    pub proxy_skipped: bool,
    pub settings_imported: usize,
    pub settings_skipped: usize,
    /// Number of unrecognized scalar keys kept out of plaintext `state.json`.
    pub unknown_skipped: usize,
    /// `true` when completion was deferred because `repo_config` metadata was unavailable
    /// while unrecognized custom user settings existed in `dgs.usersettings`.
    pub deferred_for_repo_config: bool,
}

#[derive(Debug, Deserialize)]
struct LegacyProjectJsonEntry {
    #[serde(alias = "Name")]
    name: Option<String>,
    #[serde(alias = "Path", alias = "RepoPath", alias = "repoPath")]
    path: String,
    #[serde(alias = "ProjectFile", alias = "projectFile")]
    project_file: Option<String>,
}

fn global_migration_state_path(app_config_dir: &Path) -> PathBuf {
    app_config_dir.join(MIGRATION_STATE_FILENAME)
}

fn repo_migration_state_path(git_dir: &Path) -> PathBuf {
    gitquay_dir(git_dir).join(MIGRATION_STATE_FILENAME)
}

fn read_global_migration_state(app_config_dir: &Path) -> Result<GlobalMigrationState, AppError> {
    let path = global_migration_state_path(app_config_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(GlobalMigrationState::default()),
        Err(err) => {
            return Err(AppError::io(
                "migration.state.read",
                format!(
                    "Failed to read global migration state '{}': {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            ));
        }
    };
    serde_json::from_str::<GlobalMigrationState>(&raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "migration.state.parse",
            "Corrupted Migration State",
            format!(
                "Global migration state '{}' is malformed and could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })
}

fn read_repo_migration_state(git_dir: &Path) -> Result<RepoMigrationState, AppError> {
    let path = repo_migration_state_path(git_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(RepoMigrationState::default()),
        Err(err) => {
            return Err(AppError::io(
                "migration.state.read",
                format!(
                    "Failed to read repository migration state '{}': {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            ));
        }
    };
    serde_json::from_str::<RepoMigrationState>(&raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "migration.state.parse",
            "Corrupted Migration State",
            format!(
                "Repository migration state '{}' is malformed and could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })
}

/// Non-destructively imports projects from `legacy_projects_lst` into `<app_config_dir>/projects.json`.
///
/// - Never modifies or deletes `legacy_projects_lst`.
/// - One-time & durable: records completion only after all writes succeed so deliberate user
///   removals survive restart and subsequent import calls, while partial failures remain retryable.
/// - Preserves platform-aware path case sensitivity (e.g., `/repos/Game` vs `/repos/game` on Unix).
pub fn import_legacy_projects_list(
    legacy_projects_lst: &Path,
    app_config_dir: &Path,
) -> Result<LegacyProjectsImportReport, AppError> {
    let state = read_global_migration_state(app_config_dir)?;
    if state.legacy_projects_imported {
        return Ok(LegacyProjectsImportReport {
            already_completed: true,
            ..LegacyProjectsImportReport::default()
        });
    }

    let raw = match fs::read_to_string(legacy_projects_lst) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(LegacyProjectsImportReport::default());
        }
        Err(err) => {
            return Err(AppError::io(
                "migration.legacy_projects.read",
                format!(
                    "Failed to read legacy projects list '{}': {err}",
                    legacy_projects_lst.display()
                ),
                Some(legacy_projects_lst.display().to_string()),
            ));
        }
    };

    let parsed_entries = parse_legacy_projects_list(&raw);
    let mut registry = load_projects_registry(app_config_dir)?;
    let mut report = LegacyProjectsImportReport {
        already_completed: false,
        source_found: true,
        imported_count: 0,
        skipped_existing: 0,
    };

    for (explicit_name, raw_path, project_file) in parsed_entries {
        let trimmed_path = raw_path.trim().to_string();
        if trimmed_path.is_empty() {
            continue;
        }

        if registry.find_by_path(&trimmed_path).is_some() {
            report.skipped_existing += 1;
            continue;
        }

        let id = deterministic_legacy_project_id(&trimmed_path);
        if registry.get(&id).is_some() {
            report.skipped_existing += 1;
            continue;
        }

        let name = explicit_name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| derive_project_name(&trimmed_path));

        registry.add(ProjectEntry {
            id,
            name,
            path: trimmed_path,
            project_file,
            adapter_id: DEFAULT_ADAPTER_ID.to_string(),
            engine_path_override: None,
            custom_overrides: BTreeMap::new(),
        })?;
        report.imported_count += 1;
    }

    if report.imported_count > 0 {
        save_projects_registry(app_config_dir, &registry)?;
    }

    // Record durable completion only after all writes succeed.
    write_json_atomic(
        &global_migration_state_path(app_config_dir),
        &GlobalMigrationState {
            version: 1,
            legacy_projects_imported: true,
        },
        "migration.state.write",
    )?;

    Ok(report)
}

/// Non-destructively imports per-repository legacy files from `git_dir`:
/// - `<git_dir>/dgs.ignore` -> `<git_dir>/gitquay/ignore`
/// - `<git_dir>/dgs.branchfacorites` -> `<git_dir>/gitquay/state.json`
/// - `<git_dir>/dgs.usersettings` -> OS Keyring (declared secrets, secret heuristics, proxy
///   passwords) + `<git_dir>/gitquay/state.json` (validated non-secret proxy & allowlisted/declared
///   non-secret settings; unrecognized fields are kept out of plaintext disk)
///
/// Never modifies or deletes any source `dgs.*` file, never overwrites existing GitQuay data,
/// and records durable one-time completion only after all writes succeed.
pub fn import_legacy_repo_settings<S: SecretStore>(
    git_dir: &Path,
    project_id: &str,
    repo_config: Option<&RepoConfig>,
    secret_manager: &SecretManager<S>,
) -> Result<LegacyRepoImportReport, AppError> {
    let mig_state = read_repo_migration_state(git_dir)?;
    if mig_state.legacy_repo_imported {
        return Ok(LegacyRepoImportReport {
            already_completed: true,
            ..LegacyRepoImportReport::default()
        });
    }

    let has_any_source = git_dir.join(LEGACY_IGNORE_FILENAME).exists()
        || git_dir.join(LEGACY_BRANCH_FAVORITES_FILENAME).exists()
        || git_dir.join(LEGACY_USER_SETTINGS_FILENAME).exists();
    if !has_any_source {
        return Ok(LegacyRepoImportReport::default());
    }

    let mut report = LegacyRepoImportReport::default();

    import_legacy_ignore(git_dir, &mut report)?;

    let mut state = load_repo_state(git_dir)?;
    let mut state_dirty = false;

    if import_legacy_branch_favorites(git_dir, &mut state.favorite_branches, &mut report)? {
        state_dirty = true;
    }

    // When `repo_config` metadata is unavailable (`None`) and `dgs.usersettings` exists,
    // defer importing user settings completely so no provider-declared secret (such as a
    // repo declaring `proxyUsername` or `username` as secret) can ever be written to
    // plaintext `state.json` before metadata is consulted.
    let deferred_user_settings = if repo_config.is_none()
        && git_dir.join(LEGACY_USER_SETTINGS_FILENAME).exists()
    {
        report.deferred_for_repo_config = true;
        true
    } else {
        if import_legacy_user_settings(
            git_dir,
            project_id,
            repo_config,
            secret_manager,
            &mut state.task_tracker_proxy,
            &mut state.task_tracker_settings,
            &mut report,
        )? {
            state_dirty = true;
        }
        false
    };

    if state_dirty {
        save_repo_state(git_dir, &state)?;
    }

    if deferred_user_settings {
        return Ok(report);
    }

    // Record durable completion only after every write (ignore, keyring, state) succeeded.
    write_json_atomic(
        &repo_migration_state_path(git_dir),
        &RepoMigrationState {
            version: 1,
            legacy_repo_imported: true,
        },
        "migration.state.write",
    )?;

    Ok(report)
}

fn import_legacy_ignore(
    git_dir: &Path,
    report: &mut LegacyRepoImportReport,
) -> Result<(), AppError> {
    let legacy_path = git_dir.join(LEGACY_IGNORE_FILENAME);
    let raw = match fs::read_to_string(&legacy_path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(AppError::io(
                "migration.legacy_ignore.read",
                format!(
                    "Failed to read legacy ignore file '{}': {err}",
                    legacy_path.display()
                ),
                Some(legacy_path.display().to_string()),
            ));
        }
    };

    let legacy_entries = parse_ignore_lines(&raw);
    if legacy_entries.is_empty() {
        return Ok(());
    }

    let mut existing = load_local_ignore(git_dir)?;
    let mut seen: HashSet<String> = existing.iter().cloned().collect();
    let mut added = 0usize;

    for entry in legacy_entries {
        if seen.insert(entry.clone()) {
            existing.push(entry);
            added += 1;
        } else {
            report.ignore_skipped += 1;
        }
    }

    if added > 0 {
        save_local_ignore(git_dir, &existing)?;
        report.ignore_imported = added;
    }

    Ok(())
}

fn import_legacy_branch_favorites(
    git_dir: &Path,
    favorites: &mut Vec<String>,
    report: &mut LegacyRepoImportReport,
) -> Result<bool, AppError> {
    let legacy_path = git_dir.join(LEGACY_BRANCH_FAVORITES_FILENAME);
    let raw = match fs::read_to_string(&legacy_path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(AppError::io(
                "migration.legacy_favorites.read",
                format!(
                    "Failed to read legacy branch favorites '{}': {err}",
                    legacy_path.display()
                ),
                Some(legacy_path.display().to_string()),
            ));
        }
    };

    let parsed = parse_string_list(&raw);
    if parsed.is_empty() {
        return Ok(false);
    }

    let mut seen: HashSet<String> = favorites.iter().cloned().collect();
    let mut dirty = false;

    for branch in parsed {
        if seen.insert(branch.clone()) {
            favorites.push(branch);
            report.favorites_imported += 1;
            dirty = true;
        } else {
            report.favorites_skipped += 1;
        }
    }

    Ok(dirty)
}

fn import_legacy_user_settings<S: SecretStore>(
    git_dir: &Path,
    project_id: &str,
    repo_config: Option<&RepoConfig>,
    secret_manager: &SecretManager<S>,
    proxy_slot: &mut Option<ProxyConfig>,
    settings_map: &mut BTreeMap<String, String>,
    report: &mut LegacyRepoImportReport,
) -> Result<bool, AppError> {
    let legacy_path = git_dir.join(LEGACY_USER_SETTINGS_FILENAME);
    let raw = match fs::read_to_string(&legacy_path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(AppError::io(
                "migration.legacy_user_settings.read",
                format!(
                    "Failed to read legacy user settings '{}': {err}",
                    legacy_path.display()
                ),
                Some(legacy_path.display().to_string()),
            ));
        }
    };

    let declared_meta = DeclaredSettingMetadata::from_repo_config(repo_config);
    let parsed = parse_legacy_user_settings(&raw, &declared_meta);
    let mut state_dirty = false;

    // 1. Import proxy configuration (extracting any embedded credentials into OS Keyring).
    let mut extracted_proxy_password = parsed.proxy_password;
    let mut proxy_matches_existing = false;
    if let Some(raw_proxy_url) = parsed.proxy_url {
        let (sanitized_url, embedded_user, embedded_pass) =
            split_proxy_url_credentials(&raw_proxy_url);
        if extracted_proxy_password.is_none() {
            extracted_proxy_password = embedded_pass;
        }
        let username = parsed.proxy_username.or(embedded_user);

        // Validate sanitized proxy URL before persisting to state.json.
        if validate_proxy_url(&sanitized_url, "migration.legacy_user_settings.proxy").is_ok() {
            match proxy_slot {
                None => {
                    *proxy_slot = Some(ProxyConfig {
                        url: sanitized_url,
                        username,
                    });
                    report.proxy_imported = true;
                    state_dirty = true;
                }
                Some(existing) => {
                    proxy_matches_existing = existing.url.eq_ignore_ascii_case(&sanitized_url)
                        && existing.username == username;
                    report.proxy_skipped = true;
                }
            }
        } else {
            report.unknown_skipped += 1;
        }
    }

    // Import proxy password ONLY when the legacy proxy was imported or matches the existing
    // GitQuay proxy endpoint and username (never attach an old password to a different proxy).
    if let Some(proxy_pass) = extracted_proxy_password {
        if !proxy_pass.is_empty() {
            if report.proxy_imported || proxy_matches_existing {
                let account = SecretManager::<S>::proxy_password_account(project_id);
                if secret_manager.get(&account)?.is_none() {
                    secret_manager.set(&account, &proxy_pass)?;
                    report.secrets_imported += 1;
                } else {
                    report.secrets_skipped += 1;
                }
            } else {
                report.secrets_skipped += 1;
            }
        }
    }

    // 2. Import API tokens and declared/heuristic secret keys into OS Keyring (never to disk).
    for (key, secret_value) in parsed.secrets {
        if secret_value.is_empty() {
            continue;
        }
        let account = SecretManager::<S>::tracker_secret_account(project_id, &key);
        if secret_manager.get(&account)?.is_none() {
            secret_manager.set(&account, &secret_value)?;
            report.secrets_imported += 1;
        } else {
            report.secrets_skipped += 1;
        }
    }

    // 3. Import explicitly declared or allowlisted non-secret user settings into state.json.
    for (key, value) in parsed.non_secrets {
        match settings_map.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(value);
                report.settings_imported += 1;
                state_dirty = true;
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                report.settings_skipped += 1;
            }
        }
    }

    report.unknown_skipped += parsed.unknown_count;

    Ok(state_dirty)
}

#[derive(Default)]
struct DeclaredSettingMetadata {
    declared_secrets: HashSet<String>,
    declared_non_secrets: HashSet<String>,
}

impl DeclaredSettingMetadata {
    fn from_repo_config(repo_config: Option<&RepoConfig>) -> Self {
        let mut meta = Self::default();
        if let Some(tracker) = repo_config.and_then(|c| c.task_tracker.as_ref()) {
            for field in &tracker.user_settings {
                let key = field.key.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                if field.secret {
                    meta.declared_secrets.insert(key);
                } else {
                    meta.declared_non_secrets.insert(key);
                }
            }
        }
        meta
    }
}

#[derive(Default)]
struct ParsedLegacyUserSettings {
    proxy_url: Option<String>,
    proxy_username: Option<String>,
    proxy_password: Option<String>,
    secrets: BTreeMap<String, String>,
    non_secrets: BTreeMap<String, String>,
    unknown_count: usize,
}

fn parse_legacy_user_settings(
    raw: &str,
    declared: &DeclaredSettingMetadata,
) -> ParsedLegacyUserSettings {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return ParsedLegacyUserSettings::default();
    }

    // Try JSON object first.
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            return parse_legacy_user_settings_json(&map, declared);
        }
    }

    // Fallback: key=value / INI-style lines.
    let mut out = ParsedLegacyUserSettings::default();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || (line.starts_with('[') && line.ends_with(']'))
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            if !key.is_empty() && !val.is_empty() {
                classify_user_setting_kv(key, val, declared, &mut out);
            }
        }
    }
    out
}

fn parse_legacy_user_settings_json(
    map: &serde_json::Map<String, Value>,
    declared: &DeclaredSettingMetadata,
) -> ParsedLegacyUserSettings {
    let mut out = ParsedLegacyUserSettings::default();
    for (key, value) in map {
        let lower = key.to_ascii_lowercase();
        if lower == "proxy" && !declared.declared_secrets.contains(&lower) {
            match value {
                Value::String(s) if !s.trim().is_empty() => {
                    out.proxy_url = Some(s.trim().to_string());
                }
                Value::Object(proxy_obj) => {
                    for (pk, pv) in proxy_obj {
                        if let Some(s) = value_as_non_empty_string(pv) {
                            match pk.to_ascii_lowercase().as_str() {
                                "url" | "address" | "host" => out.proxy_url = Some(s),
                                "user" | "username" => out.proxy_username = Some(s),
                                "pass" | "password" => out.proxy_password = Some(s),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        if let Some(val_str) = value_as_non_empty_string(value) {
            classify_user_setting_kv(key, &val_str, declared, &mut out);
        }
    }
    out
}

fn value_as_non_empty_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn classify_user_setting_kv(
    key: &str,
    value: &str,
    declared: &DeclaredSettingMetadata,
    out: &mut ParsedLegacyUserSettings,
) {
    let lower = key.to_ascii_lowercase();

    // Check explicitly declared secret metadata FIRST, before interpreting any proxy or
    // non-secret aliases, so a provider-declared secret key can never leak into `state.json`.
    if declared.declared_secrets.contains(&lower) {
        out.secrets.insert(key.to_string(), value.to_string());
        return;
    }

    match lower.as_str() {
        "proxy" | "proxyurl" | "proxy_url" | "httpproxy" | "http_proxy" | "httpsproxy"
        | "https_proxy" => {
            out.proxy_url = Some(value.to_string());
        }
        "proxyuser" | "proxy_user" | "proxyusername" | "proxy_username" => {
            out.proxy_username = Some(value.to_string());
        }
        "proxypass" | "proxy_pass" | "proxypassword" | "proxy_password" => {
            out.proxy_password = Some(value.to_string());
        }
        _ if is_secret_setting_key(&lower) => {
            out.secrets.insert(key.to_string(), value.to_string());
        }
        _ if declared.declared_non_secrets.contains(&lower)
            || SAFE_NON_SECRET_KEYS.contains(&lower.as_str()) =>
        {
            out.non_secrets.insert(key.to_string(), value.to_string());
        }
        _ => {
            // Keep unrecognized fields out of plaintext state.json to prevent accidental secret leaks.
            out.unknown_count += 1;
        }
    }
}

fn is_secret_setting_key(lower_key: &str) -> bool {
    lower_key.contains("token")
        || lower_key.contains("secret")
        || lower_key.contains("password")
        || lower_key.contains("passwd")
        || lower_key.contains("apikey")
        || lower_key.contains("api_key")
        || lower_key == "pat"
        || lower_key == "auth"
        || lower_key.contains("credential")
}

/// Extracts optional `user:pass@` userinfo from a proxy URL (supporting both schemed
/// `http://user:pass@host:port` and schemeless `user:pass@host:port` legacy strings),
/// returning `(sanitized_url_with_scheme, username, password)`.
fn split_proxy_url_credentials(raw_url: &str) -> (String, Option<String>, Option<String>) {
    let trimmed = raw_url.trim();
    let (scheme_prefix, rest) = match trimmed.find("://") {
        Some(idx) => (&trimmed[..idx + 3], &trimmed[idx + 3..]),
        None => ("http://", trimmed),
    };

    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];

    let Some(at_idx) = authority.rfind('@') else {
        return (format!("{scheme_prefix}{rest}"), None, None);
    };

    let userinfo = &authority[..at_idx];
    let host_part = &authority[at_idx + 1..];
    let sanitized_url = format!("{scheme_prefix}{host_part}{tail}");

    let (username, password) = match userinfo.split_once(':') {
        Some((u, p)) => (
            (!u.is_empty()).then(|| u.to_string()),
            (!p.is_empty()).then(|| p.to_string()),
        ),
        None => ((!userinfo.is_empty()).then(|| userinfo.to_string()), None),
    };

    (sanitized_url, username, password)
}

fn parse_legacy_projects_list(raw: &str) -> Vec<(Option<String>, String, Option<String>)> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Try JSON array of strings or project objects first.
    if trimmed.starts_with('[') {
        if let Ok(strings) = serde_json::from_str::<Vec<String>>(trimmed) {
            return strings.into_iter().map(|p| (None, p, None)).collect();
        }
        if let Ok(entries) = serde_json::from_str::<Vec<LegacyProjectJsonEntry>>(trimmed) {
            return entries
                .into_iter()
                .map(|e| (e.name, e.path, e.project_file))
                .collect();
        }
    }

    // Line-based format: `<path>`, `<name>|<path>`, or `<name>=<path>`.
    let mut out = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((name, path)) = line.split_once('|') {
            out.push((
                Some(name.trim().to_string()),
                path.trim().to_string(),
                None,
            ));
        } else if let Some((name, path)) = line.split_once('=') {
            out.push((
                Some(name.trim().to_string()),
                path.trim().to_string(),
                None,
            ));
        } else {
            out.push((None, line.to_string(), None));
        }
    }
    out
}

fn parse_string_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        if let Ok(list) = serde_json::from_str::<Vec<String>>(trimmed) {
            return list
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToString::to_string)
        .collect()
}

/// Computes a deterministic legacy project ID using the registry's platform-aware path identity
/// (case-insensitive on Windows, case-sensitive on Unix/macOS).
pub(crate) fn deterministic_legacy_project_id(path: &str) -> String {
    let key = normalize_project_path_key(path);
    let digest = sha256_hex(key.as_bytes());
    format!("legacy-{}", &digest[..12])
}

fn derive_project_name(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Project")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        load_local_ignore, load_projects_registry, load_repo_state, repo_state_path,
        TaskTrackerConfig, TaskTrackerUserSetting,
    };
    use crate::platform::keyring::{InMemorySecretStore, DEFAULT_KEYRING_SERVICE};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct FlakySecretStore {
        fail: Arc<AtomicBool>,
        inner: InMemorySecretStore,
    }

    impl SecretStore for FlakySecretStore {
        fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), AppError> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(AppError::keyring("test.fail", "simulated keyring outage"));
            }
            self.inner.set_secret(service, account, secret)
        }

        fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, AppError> {
            self.inner.get_secret(service, account)
        }

        fn delete_secret(&self, service: &str, account: &str) -> Result<bool, AppError> {
            self.inner.delete_secret(service, account)
        }
    }

    #[test]
    fn legacy_projects_import_is_non_destructive_and_preserves_deliberate_removals() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let app_config_dir = dir.path().join("GitQuay");
        let legacy_lst = dir.path().join(LEGACY_PROJECTS_FILENAME);

        let original_content = "\
# Legacy projects list
/repos/AlphaGame
BetaCustom|/repos/BetaGame
";
        fs::write(&legacy_lst, original_content).expect("write legacy projects.lst");

        let report1 = import_legacy_projects_list(&legacy_lst, &app_config_dir)
            .expect("first import should succeed");
        assert!(!report1.already_completed);
        assert!(report1.source_found);
        assert_eq!(report1.imported_count, 2);

        // Source file MUST remain untouched (read-only guarantee).
        assert_eq!(
            fs::read_to_string(&legacy_lst).expect("read legacy file"),
            original_content
        );

        // Deliberately remove AlphaGame and customize BetaGame.
        let mut registry =
            load_projects_registry(&app_config_dir).expect("load imported projects.json");
        let alpha_id = registry.list()[0].id.clone();
        assert!(registry.remove(&alpha_id));
        let mut beta = registry.list()[0].clone();
        beta.name = "BetaRenamedByUser".to_string();
        registry.update(beta).expect("update beta");
        save_projects_registry(&app_config_dir, &registry).expect("save customized registry");

        // Re-running import after restart MUST NOT restore deleted AlphaGame or overwrite Beta.
        let report2 = import_legacy_projects_list(&legacy_lst, &app_config_dir)
            .expect("second import should observe completion marker");
        assert!(report2.already_completed);
        assert_eq!(report2.imported_count, 0);

        let reloaded = load_projects_registry(&app_config_dir).expect("reload registry");
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.list()[0].name, "BetaRenamedByUser");
        assert_eq!(
            fs::read_to_string(&legacy_lst).expect("legacy source still untouched"),
            original_content
        );
    }

    #[test]
    fn legacy_repo_import_respects_declared_secrets_schemeless_proxies_and_completion_state() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("create .git dir");

        let ignore_path = git_dir.join(LEGACY_IGNORE_FILENAME);
        let favorites_path = git_dir.join(LEGACY_BRANCH_FAVORITES_FILENAME);
        let user_settings_path = git_dir.join(LEGACY_USER_SETTINGS_FILENAME);

        let ignore_src = "# local scratch\n.\\Content\\Temp.uasset\nSource/Debug.cpp\n";
        let favorites_src = "main\nfeature/PROJ-101\n";
        let user_settings_src = r#"{
            "customProviderHeader": "declared-secret-value-xyz",
            "apiToken": "super-secret-jira-token-999",
            "proxy": "proxyuser:proxy-secret-pw@proxy.corp.local:8080",
            "username": "allex",
            "mysteryUnrecognizedKey": "must-not-hit-plaintext-disk"
        }"#;

        fs::write(&ignore_path, ignore_src).expect("write dgs.ignore");
        fs::write(&favorites_path, favorites_src).expect("write dgs.branchfacorites");
        fs::write(&user_settings_path, user_settings_src).expect("write dgs.usersettings");

        let repo_config = RepoConfig {
            task_tracker: Some(TaskTrackerConfig {
                user_settings: vec![TaskTrackerUserSetting {
                    key: "customProviderHeader".to_string(),
                    label: Some("Custom Auth Header".to_string()),
                    secret: true,
                    required: true,
                    default_value: None,
                }],
                ..TaskTrackerConfig::default()
            }),
            ..RepoConfig::default()
        };

        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());
        let project_id = "proj-legacy-1";

        let report1 =
            import_legacy_repo_settings(&git_dir, project_id, Some(&repo_config), &secrets)
                .expect("legacy repo import should succeed");
        assert!(!report1.already_completed);
        assert_eq!(report1.ignore_imported, 2);
        assert_eq!(report1.favorites_imported, 2);
        assert_eq!(report1.secrets_imported, 3); // customProviderHeader + apiToken + schemeless proxy pw
        assert!(report1.proxy_imported);
        assert_eq!(report1.settings_imported, 1); // username
        assert_eq!(report1.unknown_skipped, 1); // mysteryUnrecognizedKey kept out of plaintext state

        // Verify raw state.json contains NO secrets, NO proxy password, and NO unrecognized key.
        let state_raw = fs::read_to_string(repo_state_path(&git_dir)).expect("read raw state.json");
        assert!(!state_raw.contains("declared-secret-value-xyz"));
        assert!(!state_raw.contains("super-secret-jira-token-999"));
        assert!(!state_raw.contains("proxy-secret-pw"));
        assert!(!state_raw.contains("mysteryUnrecognizedKey"));
        assert!(!state_raw.contains("must-not-hit-plaintext-disk"));

        let state = load_repo_state(&git_dir).expect("load state.json");
        assert_eq!(
            state.task_tracker_proxy,
            Some(ProxyConfig {
                url: "http://proxy.corp.local:8080".to_string(),
                username: Some("proxyuser".to_string()),
            })
        );
        assert_eq!(
            state.task_tracker_settings.get("username").map(String::as_str),
            Some("allex")
        );

        // Verify declared secret, heuristic token, and schemeless proxy password landed in keyring.
        let custom_acct = SecretManager::<InMemorySecretStore>::tracker_secret_account(
            project_id,
            "customProviderHeader",
        );
        let token_acct =
            SecretManager::<InMemorySecretStore>::tracker_secret_account(project_id, "apiToken");
        let proxy_pw_acct = SecretManager::<InMemorySecretStore>::proxy_password_account(project_id);
        assert_eq!(
            secrets.get(&custom_acct).unwrap().as_deref(),
            Some("declared-secret-value-xyz")
        );
        assert_eq!(
            secrets.get(&token_acct).unwrap().as_deref(),
            Some("super-secret-jira-token-999")
        );
        assert_eq!(
            secrets.get(&proxy_pw_acct).unwrap().as_deref(),
            Some("proxy-secret-pw")
        );

        // Source files must be untouched.
        assert_eq!(fs::read_to_string(&ignore_path).unwrap(), ignore_src);
        assert_eq!(fs::read_to_string(&favorites_path).unwrap(), favorites_src);
        assert_eq!(
            fs::read_to_string(&user_settings_path).unwrap(),
            user_settings_src
        );

        // Deliberately remove a favorite, an ignore entry, and a credential.
        save_local_ignore(&git_dir, &["Source/Debug.cpp".to_string()]).expect("trim ignore");
        let mut updated_state = state;
        updated_state.favorite_branches.retain(|b| b != "main");
        save_repo_state(&git_dir, &updated_state).expect("trim favorite");
        secrets.delete(&token_acct).expect("delete token");

        // Re-running import MUST NOT restore any deliberately removed entries.
        let report2 =
            import_legacy_repo_settings(&git_dir, project_id, Some(&repo_config), &secrets)
                .expect("second import should skip completed scope");
        assert!(report2.already_completed);
        assert_eq!(
            load_local_ignore(&git_dir).unwrap(),
            vec!["Source/Debug.cpp".to_string()]
        );
        assert_eq!(
            load_repo_state(&git_dir).unwrap().favorite_branches,
            vec!["feature/PROJ-101".to_string()]
        );
        assert_eq!(secrets.get(&token_acct).unwrap(), None);
    }

    #[test]
    fn partial_failure_does_not_mark_migration_complete_and_allows_retry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("create .git");
        fs::write(
            git_dir.join(LEGACY_USER_SETTINGS_FILENAME),
            r#"{ "apiToken": "retry-token-123" }"#,
        )
        .expect("write usersettings");

        let fail_flag = Arc::new(AtomicBool::new(true));
        let flaky = FlakySecretStore {
            fail: Arc::clone(&fail_flag),
            inner: InMemorySecretStore::new(),
        };
        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, flaky);

        // First attempt fails at keyring write -> must NOT mark migration complete.
        let default_cfg = RepoConfig::default();
        assert!(import_legacy_repo_settings(&git_dir, "proj-retry", Some(&default_cfg), &secrets).is_err());

        // Clear fault and retry -> succeeds and completes migration.
        fail_flag.store(false, Ordering::SeqCst);
        let report = import_legacy_repo_settings(&git_dir, "proj-retry", Some(&default_cfg), &secrets)
            .expect("retry should succeed");
        assert!(!report.already_completed);
        assert_eq!(report.secrets_imported, 1);

        let acct =
            SecretManager::<FlakySecretStore>::tracker_secret_account("proj-retry", "apiToken");
        assert_eq!(secrets.get(&acct).unwrap().as_deref(), Some("retry-token-123"));
    }

    #[cfg(not(windows))]
    #[test]
    fn legacy_projects_import_preserves_case_distinct_paths_on_case_sensitive_os() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_config_dir = dir.path().join("GitQuay");
        let legacy_lst = dir.path().join(LEGACY_PROJECTS_FILENAME);
        fs::write(&legacy_lst, "/repos/Game\n/repos/game\n").expect("write projects.lst");

        let report = import_legacy_projects_list(&legacy_lst, &app_config_dir)
            .expect("import should succeed");
        assert_eq!(report.imported_count, 2);
        assert_eq!(report.skipped_existing, 0);

        let reg = load_projects_registry(&app_config_dir).expect("load registry");
        assert_eq!(reg.list().len(), 2);
        assert_ne!(reg.list()[0].id, reg.list()[1].id);
    }

    #[test]
    fn legacy_user_settings_supports_key_value_format_and_missing_files_are_noop() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("create .git dir");

        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());

        // Missing files produce empty no-op report.
        let empty = import_legacy_repo_settings(&git_dir, "proj-empty", None, &secrets)
            .expect("missing files should be no-op");
        assert_eq!(empty, LegacyRepoImportReport::default());

        // INI / key=value format for dgs.usersettings.
        let kv_src =
            "JiraToken=tok-kv-123\nProxyUrl=socks5://127.0.0.1:9050\nEmail=dev@example.com\n";
        let kv_path = git_dir.join(LEGACY_USER_SETTINGS_FILENAME);
        fs::write(&kv_path, kv_src).expect("write kv usersettings");

        let default_cfg = RepoConfig::default();
        let report = import_legacy_repo_settings(&git_dir, "proj-kv", Some(&default_cfg), &secrets)
            .expect("kv import should succeed");
        assert_eq!(report.secrets_imported, 1);
        assert!(report.proxy_imported);
        assert_eq!(report.settings_imported, 1);

        let token_acct =
            SecretManager::<InMemorySecretStore>::tracker_secret_account("proj-kv", "JiraToken");
        assert_eq!(
            secrets.get(&token_acct).unwrap().as_deref(),
            Some("tok-kv-123")
        );
        assert_eq!(fs::read_to_string(&kv_path).unwrap(), kv_src);
    }

    #[test]
    fn declared_secret_beats_proxy_alias_and_missing_repo_config_defers_in_same_repo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("create .git");

        fs::write(
            git_dir.join(LEGACY_USER_SETTINGS_FILENAME),
            r#"{
                "proxy": "http://proxy.corp:8080",
                "proxyUsername": "secret-proxy-user",
                "username": "secret-tracker-user",
                "customWorkspace": "team-alpha"
            }"#,
        )
        .expect("write dgs.usersettings");

        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());

        // 1. First call with repo_config = None -> MUST defer ALL user settings so neither
        //    `proxyUsername` nor `username` reaches plaintext state.json before repo metadata
        //    is consulted, and MUST NOT write the completion marker.
        let r1 = import_legacy_repo_settings(&git_dir, "proj-same", None, &secrets)
            .expect("import without repo_config should defer cleanly");
        assert!(r1.deferred_for_repo_config);
        assert!(
            !repo_state_path(&git_dir).exists(),
            "state.json must NOT be written with ambiguous user settings when repo_config is None"
        );
        assert!(
            !repo_migration_state_path(&git_dir).exists(),
            "completion marker must NOT be written while user settings are deferred"
        );

        // 2. Second call against the SAME repository with RepoConfig declaring BOTH
        //    `proxyUsername` and `username` as secret and `customWorkspace` as non-secret.
        let repo_cfg = RepoConfig {
            task_tracker: Some(TaskTrackerConfig {
                user_settings: vec![
                    TaskTrackerUserSetting {
                        key: "proxyUsername".to_string(),
                        label: None,
                        secret: true,
                        required: false,
                        default_value: None,
                    },
                    TaskTrackerUserSetting {
                        key: "username".to_string(),
                        label: None,
                        secret: true,
                        required: false,
                        default_value: None,
                    },
                    TaskTrackerUserSetting {
                        key: "customWorkspace".to_string(),
                        label: None,
                        secret: false,
                        required: false,
                        default_value: None,
                    },
                ],
                ..TaskTrackerConfig::default()
            }),
            ..RepoConfig::default()
        };

        let r2 = import_legacy_repo_settings(&git_dir, "proj-same", Some(&repo_cfg), &secrets)
            .expect("retry with repo_config on same repo should succeed");
        assert!(!r2.deferred_for_repo_config);
        assert_eq!(r2.secrets_imported, 2);
        assert_eq!(r2.settings_imported, 1);
        assert!(repo_migration_state_path(&git_dir).exists());

        let raw_state = fs::read_to_string(repo_state_path(&git_dir)).unwrap();
        assert!(
            !raw_state.contains("secret-proxy-user"),
            "declared secret 'proxyUsername' must NEVER be written to state.json"
        );
        assert!(
            !raw_state.contains("secret-tracker-user"),
            "declared secret 'username' must NEVER be written to state.json"
        );
        let proxy_user_acct = SecretManager::<InMemorySecretStore>::tracker_secret_account(
            "proj-same",
            "proxyUsername",
        );
        let user_acct = SecretManager::<InMemorySecretStore>::tracker_secret_account(
            "proj-same",
            "username",
        );
        assert_eq!(
            secrets.get(&proxy_user_acct).unwrap().as_deref(),
            Some("secret-proxy-user")
        );
        assert_eq!(
            secrets.get(&user_acct).unwrap().as_deref(),
            Some("secret-tracker-user")
        );
        let state = load_repo_state(&git_dir).unwrap();
        assert_eq!(
            state
                .task_tracker_settings
                .get("customWorkspace")
                .map(String::as_str),
            Some("team-alpha")
        );
    }

    #[test]
    fn different_existing_proxy_leaves_keyring_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("create .git");

        // Existing GitQuay proxy points to a different host & user.
        save_repo_state(
            &git_dir,
            &crate::config::RepoLocalState {
                task_tracker_proxy: Some(ProxyConfig {
                    url: "http://new-proxy.corp:8080".to_string(),
                    username: Some("bob".to_string()),
                }),
                ..crate::config::RepoLocalState::default()
            },
        )
        .expect("save existing proxy");

        fs::write(
            git_dir.join(LEGACY_USER_SETTINGS_FILENAME),
            r#"{ "proxy": "http://alice:old-proxy-pw@old-proxy.corp:8080" }"#,
        )
        .expect("write legacy usersettings");

        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());
        let default_cfg = RepoConfig::default();
        let report =
            import_legacy_repo_settings(&git_dir, "proj-diff-proxy", Some(&default_cfg), &secrets)
                .expect("import should succeed");
        assert!(report.proxy_skipped);
        assert_eq!(report.secrets_imported, 0);

        let proxy_pw_acct =
            SecretManager::<InMemorySecretStore>::proxy_password_account("proj-diff-proxy");
        assert_eq!(
            secrets.get(&proxy_pw_acct).unwrap(),
            None,
            "legacy proxy password must NOT be attached to a different existing proxy"
        );
    }

    #[test]
    fn malformed_migration_markers_return_parse_error_and_do_not_resurrect_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_config_dir = dir.path().join("GitQuay");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&app_config_dir).unwrap();
        fs::create_dir_all(gitquay_dir(&git_dir)).unwrap();

        let legacy_lst = dir.path().join(LEGACY_PROJECTS_FILENAME);
        fs::write(&legacy_lst, "/repos/DeletedProject\n").unwrap();
        fs::write(git_dir.join(LEGACY_BRANCH_FAVORITES_FILENAME), "deleted-fav\n").unwrap();

        // Corrupt both completion markers.
        fs::write(global_migration_state_path(&app_config_dir), "{ corrupt").unwrap();
        fs::write(repo_migration_state_path(&git_dir), "{ corrupt").unwrap();

        let err_global = import_legacy_projects_list(&legacy_lst, &app_config_dir)
            .expect_err("malformed global marker must fail");
        assert_eq!(err_global.stage, "migration.state.parse");
        assert!(load_projects_registry(&app_config_dir).unwrap().list().is_empty());

        let secrets = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());
        let err_repo = import_legacy_repo_settings(&git_dir, "proj-bad-marker", None, &secrets)
            .expect_err("malformed repo marker must fail");
        assert_eq!(err_repo.stage, "migration.state.parse");
        assert!(load_repo_state(&git_dir).unwrap().favorite_branches.is_empty());
    }
}
