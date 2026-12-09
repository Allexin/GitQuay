//! Credential-to-provider trust binding and destination origin validation.
//!
//! Prevents working-tree modifications (`git checkout` / `git pull` replacing a repo-local
//! `.gitquay/providers/<type>.js` script or changing any configured destination URL in
//! `gitquay.json`) from disclosing saved OS Keyring secrets or executing unapproved repository
//! JavaScript.

use std::collections::BTreeSet;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{
    load_repo_state, save_repo_state, RepoLocalState, TaskTrackerConfig, TrackerTrustApproval,
};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::platform::keyring::{
    OsKeyringStore, SecretManager, SecretStore, DEFAULT_KEYRING_SERVICE,
};
use crate::project::ProjectHandle;
use crate::tracker::loader::ResolvedProviderScript;
use crate::tracker::types::{ProviderScriptSource, TrackerTrustFingerprint};

const DESTINATION_CONFIG_KEYS: &[&str] = &[
    "baseUrl",
    "BaseUrl",
    "url",
    "Url",
    "jiraUrl",
    "JiraUrl",
    "apiUrl",
    "ApiUrl",
    "endpoint",
    "Endpoint",
];

/// Outcome of a read-only trust verification pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTrackerTrust {
    /// Approved outbound HTTP origins enforced by `http.rs`.
    /// `Some(origins)` is always enforced (an empty `Some(vec![])` blocks all outbound HTTP).
    pub allowed_origins: Option<Vec<String>>,
    /// Whether any saved OS Keyring secret (tracker secret field or proxy password) is present.
    pub has_secrets: bool,
}

/// Structured failure returned by read-only [`verify_trust`], carrying any stale approval
/// snapshot so callers can perform a serialized, conditional invalidation on `.git/gitquay/state.json`.
#[derive(Debug)]
pub struct TrustVerificationError {
    pub error: AppError,
    pub stale_approval: Option<TrackerTrustApproval>,
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Normalizes an HTTP/HTTPS URL into its canonical origin string (`scheme://host[:port]`).
pub fn normalize_http_origin(raw_url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw_url.trim()).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let default_port = if scheme == "https" { 443 } else { 80 };
    let origin = match parsed.port() {
        Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    };
    Some(origin)
}

/// Formats [`ProviderScriptSource`] into a stable string key for `.git/gitquay/state.json`.
pub fn script_source_key(source: ProviderScriptSource) -> &'static str {
    match source {
        ProviderScriptSource::RepoLocal => "REPO_LOCAL",
        ProviderScriptSource::AppDir => "APP_DIR",
        ProviderScriptSource::Bundled => "BUNDLED",
    }
}

fn collect_origins_from_json(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(s) => {
            if let Some(origin) = normalize_http_origin(s) {
                out.insert(origin);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_origins_from_json(item, out);
            }
        }
        Value::Object(map) => {
            for val in map.values() {
                collect_origins_from_json(val, out);
            }
        }
        _ => {}
    }
}

/// Extracts the primary normalized destination origin and all additional normalized HTTP/HTTPS
/// origins discovered anywhere in `cfg.config` (including standard `baseUrl`/`allowedOrigins`
/// as well as custom provider keys such as `serverUrl`).
pub fn extract_config_origins(cfg: &TaskTrackerConfig) -> (Option<String>, Vec<String>) {
    let mut discovered = BTreeSet::new();
    for val in cfg.config.values() {
        collect_origins_from_json(val, &mut discovered);
    }

    let primary = DESTINATION_CONFIG_KEYS
        .iter()
        .find_map(|key| cfg.config.get(*key).and_then(Value::as_str))
        .and_then(normalize_http_origin)
        .or_else(|| discovered.iter().next().cloned());

    if let Some(ref p) = primary {
        discovered.remove(p);
    }

    (primary, discovered.into_iter().collect())
}

/// Computes the canonical trust fingerprint for the currently resolved script and repo config.
pub fn compute_trust_fingerprint(
    resolved: &ResolvedProviderScript,
    cfg: &TaskTrackerConfig,
) -> TrackerTrustApproval {
    let (destination_origin, allowed_origins) = extract_config_origins(cfg);
    TrackerTrustApproval {
        provider_type: resolved.provider_type.clone(),
        script_source: script_source_key(resolved.source).to_string(),
        script_sha256: sha256_hex(resolved.script.as_bytes()),
        destination_origin,
        allowed_origins,
    }
}

/// Collects all approved outbound HTTP origins (`destination_origin` + `allowed_origins`),
/// sorted and deduplicated.
pub fn collect_allowed_origins(approval: &TrackerTrustApproval) -> Vec<String> {
    let mut set = BTreeSet::new();
    if let Some(ref primary) = approval.destination_origin {
        if let Some(norm) = normalize_http_origin(primary) {
            set.insert(norm);
        }
    }
    for extra in &approval.allowed_origins {
        if let Some(norm) = normalize_http_origin(extra) {
            set.insert(norm);
        }
    }
    set.into_iter().collect()
}

/// Normalizes a list of caller-supplied origin strings into a canonical sorted/deduplicated list.
pub fn normalize_origin_list(raw_origins: &[String]) -> Result<Vec<String>, AppError> {
    let mut set = BTreeSet::new();
    for raw in raw_origins {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(norm) = normalize_http_origin(trimmed) else {
            return Err(AppError::invalid_input(
                "tracker.trust.origin_invalid",
                format!("Invalid HTTP/HTTPS origin '{trimmed}' in trust approval."),
            ));
        };
        set.insert(norm);
    }
    Ok(set.into_iter().collect())
}

/// Verifies that an IPC-submitted user-reviewed [`TrackerTrustFingerprint`] exactly matches the
/// current on-disk provider script and resolved destination origins.
pub fn verify_expected_fingerprint(
    actual: &TrackerTrustApproval,
    expected: &TrackerTrustFingerprint,
) -> Result<(), AppError> {
    let expected_origins = normalize_origin_list(&expected.allowed_origins)?;
    let actual_origins = collect_allowed_origins(actual);

    let provider_matches = actual.provider_type == expected.provider_type.trim();
    let source_matches = actual.script_source == script_source_key(expected.script_source);
    let sha_matches = actual
        .script_sha256
        .eq_ignore_ascii_case(expected.script_sha256.trim());
    let origins_match = actual_origins == expected_origins;

    if provider_matches && source_matches && sha_matches && origins_match {
        return Ok(());
    }

    Err(AppError::new(
        ErrorCategory::InvalidInput,
        "tracker.trust.stale",
        "Task Tracker Configuration Changed",
        "The task tracker provider script or approved destination origins changed on disk since Settings loaded. Review the updated fingerprint and origins before approving.",
        TechnicalDetails::default(),
        vec![RecoveryAction::Retry],
        true,
    ))
}

/// Returns a structured error explaining that saved credentials cannot be released without at least
/// one explicit HTTP/HTTPS origin.
pub fn origin_required_error(provider_type: &str) -> AppError {
    AppError::new(
        ErrorCategory::InvalidInput,
        "tracker.trust.origin_required",
        "Task Tracker Destination Origin Required",
        format!(
            "Task tracker provider '{provider_type}' has saved OS Keyring credentials but no HTTP/HTTPS destination origin was found in gitquay.json. Configure 'baseUrl' or 'allowedOrigins' in gitquay.json and approve it in Settings > Task Tracker before credentials can be released."
        ),
        TechnicalDetails::default(),
        vec![RecoveryAction::OpenSettings {
            section: Some("task-tracker".to_string()),
        }],
        true,
    )
}

/// Returns `true` if any per-repository OS Keyring secret (tracker secret field or proxy password)
/// is currently stored for `project_id`.
pub fn has_saved_tracker_secrets<S: SecretStore + ?Sized>(
    project_id: &str,
    cfg: &TaskTrackerConfig,
    state: &RepoLocalState,
    secret_store: &S,
) -> Result<bool, AppError> {
    for decl in &cfg.user_settings {
        if !decl.secret {
            continue;
        }
        let key = decl.key.trim();
        if key.is_empty() {
            continue;
        }
        let account = SecretManager::<OsKeyringStore>::tracker_secret_account(project_id, key);
        if secret_store
            .get_secret(DEFAULT_KEYRING_SERVICE, &account)?
            .filter(|s| !s.is_empty())
            .is_some()
        {
            return Ok(true);
        }
    }

    if state.task_tracker_proxy.is_some() {
        let proxy_account = SecretManager::<OsKeyringStore>::proxy_password_account(project_id);
        if secret_store
            .get_secret(DEFAULT_KEYRING_SERVICE, &proxy_account)?
            .filter(|s| !s.is_empty())
            .is_some()
        {
            return Ok(true);
        }
    }

    Ok(false)
}

/// Describes why an existing trust approval no longer matches the current provider/destination.
pub fn describe_trust_mismatch(
    approved: Option<&TrackerTrustApproval>,
    current: &TrackerTrustApproval,
    has_secrets: bool,
) -> String {
    let current_origins = collect_allowed_origins(current);
    if has_secrets && current_origins.is_empty() {
        return format!(
            "Task tracker provider '{}' has saved OS Keyring credentials, but no HTTP/HTTPS destination origin is configured in gitquay.json. Add 'baseUrl' or 'allowedOrigins' before approving.",
            current.provider_type
        );
    }

    match approved {
        None => {
            if current.script_source == "REPO_LOCAL" {
                format!(
                    "Repository-local task tracker provider '{}' requires explicit approval before running or accessing credentials.",
                    current.provider_type
                )
            } else {
                let dest = if current_origins.is_empty() {
                    "configured destination".to_string()
                } else {
                    current_origins.join(", ")
                };
                format!(
                    "Task tracker provider '{}' targeting {} requires approval before accessing saved OS Keyring credentials.",
                    current.provider_type, dest
                )
            }
        }
        Some(prev) => {
            let mut reasons = Vec::new();
            if prev.provider_type != current.provider_type {
                reasons.push(format!(
                    "provider type changed from '{}' to '{}'",
                    prev.provider_type, current.provider_type
                ));
            }
            if prev.script_source != current.script_source
                || prev.script_sha256 != current.script_sha256
            {
                reasons.push(format!(
                    "provider script changed ({} -> {})",
                    prev.script_source, current.script_source
                ));
            }
            let prev_origins = collect_allowed_origins(prev);
            if prev_origins != current_origins {
                reasons.push(format!(
                    "tracker destination changed from '{}' to '{}'",
                    if prev_origins.is_empty() {
                        "none".to_string()
                    } else {
                        prev_origins.join(", ")
                    },
                    if current_origins.is_empty() {
                        "none".to_string()
                    } else {
                        current_origins.join(", ")
                    }
                ));
            }
            let suffix = if has_secrets {
                " Saved OS Keyring credentials were withheld and previous approval has been invalidated."
            } else {
                " Previous approval has been invalidated."
            };
            format!(
                "Task tracker approval invalidated because {}. Re-approve in Settings > Task Tracker.{}",
                reasons.join(" and "),
                suffix
            )
        }
    }
}

/// Purely read-only verification that the current provider script and destination are user-approved
/// whenever:
/// - the script comes from the repository working tree (`ProviderScriptSource::RepoLocal`), OR
/// - any saved OS Keyring secret (tracker secret or proxy password) is present in the caller's
///   pre-read credential snapshot (`has_secrets`).
///
/// Never reads `SecretStore` itself (preventing TOCTOU drift between verification and runtime
/// credential injection) and never mutates `.git/gitquay/state.json`. When a stale approval is
/// detected, callers clear it via [`invalidate_stale_trust_if_unchanged`], which serializes on
/// `repo_state_lock` and conditionally updates only if the stored approval has not already been
/// replaced.
pub fn verify_trust(
    resolved: &ResolvedProviderScript,
    cfg: &TaskTrackerConfig,
    state: &RepoLocalState,
    has_secrets: bool,
) -> Result<VerifiedTrackerTrust, Box<TrustVerificationError>> {
    let current = compute_trust_fingerprint(resolved, cfg);
    let current_origins = collect_allowed_origins(&current);
    let requires_approval = resolved.source == ProviderScriptSource::RepoLocal || has_secrets;

    // Never release saved Keyring credentials when no explicit HTTP/HTTPS destination origin exists.
    if has_secrets && current_origins.is_empty() {
        return Err(Box::new(TrustVerificationError {
            error: origin_required_error(&current.provider_type),
            stale_approval: state.task_tracker_trust.clone(),
        }));
    }

    if !requires_approval {
        return Ok(VerifiedTrackerTrust {
            allowed_origins: (!current_origins.is_empty()).then_some(current_origins),
            has_secrets: false,
        });
    }

    if state.task_tracker_trust.as_ref() == Some(&current) {
        // Always enforce the exact approved origin allowlist (`Some(vec![])` blocks all outbound HTTP).
        return Ok(VerifiedTrackerTrust {
            allowed_origins: Some(current_origins),
            has_secrets,
        });
    }

    let message = describe_trust_mismatch(state.task_tracker_trust.as_ref(), &current, has_secrets);
    let mut tech = TechnicalDetails::default();
    if let Some(ref path) = resolved.path {
        tech = tech.with_file_path(path.display().to_string());
    }

    Err(Box::new(TrustVerificationError {
        error: AppError::new(
            ErrorCategory::InvalidInput,
            "tracker.trust.approval_required",
            "Task Tracker Approval Required",
            message,
            tech,
            vec![RecoveryAction::OpenSettings {
                section: Some("task-tracker".to_string()),
            }],
            true,
        ),
        stale_approval: state.task_tracker_trust.clone(),
    }))
}

/// Conditionally clears a stale `task_tracker_trust` entry under the project's serialized
/// `repo_state_lock`, re-reading the latest `.git/gitquay/state.json` so concurrent Settings saves
/// or favorite branch toggles are never overwritten.
pub async fn invalidate_stale_trust_if_unchanged(
    handle: &ProjectHandle,
    stale_approval: &TrackerTrustApproval,
) -> Result<(), AppError> {
    let git_dir = handle.git_dir().to_path_buf();
    let expected_stale = stale_approval.clone();
    handle
        .with_repo_state_lock(move || async move {
            let mut latest = load_repo_state(&git_dir)?;
            if latest.task_tracker_trust.as_ref() == Some(&expected_stale) {
                latest.task_tracker_trust = None;
                save_repo_state(&git_dir, &latest)?;
            }
            Ok(())
        })
        .await
}
