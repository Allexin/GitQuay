//! Provider script discovery and loading (`docs/SPECIFICATION.md` §2.4).
//!
//! Resolution order (highest priority first):
//! 1. Repo-local override: `<Repo>/.gitquay/providers/<type>.js`
//! 2. App-level override: `<AppDir>/providers/<type>.js`
//! 3. Installed / bundled providers directory next to the executable
//! 4. Built-in embedded provider script (e.g. bundled `providers/jira.js`)

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::tracker::types::ProviderScriptSource;

/// Embedded fallback copy of `providers/jira.js` so Jira works out of the box even when
/// running from an unpacked dev binary or tests without copying resource folders.
pub const BUNDLED_JIRA_PROVIDER_JS: &str = include_str!("../../../providers/jira.js");

/// Resolved task tracker provider script ready for QuickJS execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProviderScript {
    pub provider_type: String,
    pub source: ProviderScriptSource,
    pub path: Option<PathBuf>,
    pub script: String,
}

/// Validates a provider type identifier (e.g. `"jira"`, `"youtrack"`, `"custom-tracker"`).
///
/// Rejects path separators, parent traversal, whitespace, or empty values so provider resolution
/// can never escape `<Repo>/.gitquay/providers/` or `<AppDir>/providers/`.
pub fn validate_provider_type(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "tracker.provider.validate",
            "Task tracker provider type must not be empty.",
        ));
    }
    if trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AppError::invalid_input(
            "tracker.provider.validate",
            format!(
                "Invalid task tracker provider type '{trimmed}'. Only ASCII letters, digits, '-' and '_' are allowed."
            ),
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Returns the repo-local provider script path: `<repo_root>/.gitquay/providers/<type>.js`.
pub fn repo_provider_path(repo_root: &Path, provider_type: &str) -> PathBuf {
    repo_root
        .join(".gitquay")
        .join("providers")
        .join(format!("{provider_type}.js"))
}

/// Returns the app-level provider script path: `<app_dir>/providers/<type>.js`.
pub fn app_provider_path(app_dir: &Path, provider_type: &str) -> PathBuf {
    app_dir.join("providers").join(format!("{provider_type}.js"))
}

/// Resolves and reads a task tracker provider script according to the documented precedence:
/// 1. `<repo_root>/.gitquay/providers/<type>.js`
/// 2. `<app_dir>/providers/<type>.js`
/// 3. Bundled resource directories near the running executable
/// 4. Built-in embedded `providers/jira.js` (when `provider_type == "jira"`)
pub fn resolve_provider_script(
    raw_provider_type: &str,
    repo_root: &Path,
    app_dir: &Path,
) -> Result<ResolvedProviderScript, AppError> {
    let provider_type = validate_provider_type(raw_provider_type)?;

    let repo_candidate = repo_provider_path(repo_root, &provider_type);
    if let Some(script) = read_optional_script(&repo_candidate)? {
        return Ok(ResolvedProviderScript {
            provider_type,
            source: ProviderScriptSource::RepoLocal,
            path: Some(repo_candidate),
            script,
        });
    }

    let app_candidate = app_provider_path(app_dir, &provider_type);
    if let Some(script) = read_optional_script(&app_candidate)? {
        return Ok(ResolvedProviderScript {
            provider_type,
            source: ProviderScriptSource::AppDir,
            path: Some(app_candidate),
            script,
        });
    }

    for candidate in bundled_resource_candidates(&provider_type) {
        if let Some(script) = read_optional_script(&candidate)? {
            return Ok(ResolvedProviderScript {
                provider_type,
                source: ProviderScriptSource::Bundled,
                path: Some(candidate),
                script,
            });
        }
    }

    if let Some(embedded) = embedded_bundled_provider(&provider_type) {
        return Ok(ResolvedProviderScript {
            provider_type,
            source: ProviderScriptSource::Bundled,
            path: None,
            script: embedded.to_string(),
        });
    }

    Err(AppError::new(
        ErrorCategory::InvalidInput,
        "tracker.provider.not_found",
        "Task Tracker Provider Script Not Found",
        format!(
            "Could not find task tracker provider '{provider_type}.js' in '{}' or '{}'.",
            repo_candidate.display(),
            app_candidate.display()
        ),
        TechnicalDetails::new().with_file_path(app_candidate.display().to_string()),
        vec![RecoveryAction::OpenSettings {
            section: Some("task-tracker".to_string()),
        }],
        true,
    ))
}

fn read_optional_script(path: &Path) -> Result<Option<String>, AppError> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let stripped = content.strip_prefix('\u{feff}').unwrap_or(&content);
            Ok(Some(stripped.to_string()))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AppError::io(
            "tracker.provider.read",
            format!(
                "Failed to read task tracker provider script '{}': {err}",
                path.display()
            ),
            Some(path.display().to_string()),
        )),
    }
}

fn bundled_resource_candidates(provider_type: &str) -> Vec<PathBuf> {
    let filename = format!("{provider_type}.js");
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("providers").join(&filename));
            candidates.push(exe_dir.join("resources").join("providers").join(&filename));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("Resources").join("providers").join(&filename));
            }
        }
    }
    candidates
}

fn embedded_bundled_provider(provider_type: &str) -> Option<&'static str> {
    match provider_type {
        "jira" => Some(BUNDLED_JIRA_PROVIDER_JS),
        _ => None,
    }
}
