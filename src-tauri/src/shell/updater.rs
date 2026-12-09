//! GitHub Releases auto-updater service (`docs/SPECIFICATION.md` §2.5).
//!
//! Powered by `tauri-plugin-updater` with mandatory Ed25519 (`minisign`) cryptographic
//! signature verification and selectable **Stable** and **QA** GitHub Releases channels.

use std::sync::Arc;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use tauri_specta::Event;
use tokio::sync::Mutex as AsyncMutex;

use crate::config::UpdateChannel;
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::shell::exit_guard::ExitGuardStatus;

/// GitHub Releases manifest endpoint for the Stable release channel.
pub const STABLE_UPDATER_ENDPOINT: &str =
    "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json";

/// GitHub Releases manifest endpoint for the rolling QA prerelease channel.
pub const QA_UPDATER_ENDPOINT: &str =
    "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json";

/// Signature algorithm description surfaced in update metadata.
pub const UPDATER_SIGNATURE_ALGORITHM: &str = "Ed25519 (minisign)";

/// Result of checking GitHub Releases for a signed update on a target channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub channel: UpdateChannel,
    pub endpoint: String,
    pub current_version: String,
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    /// Cryptographic signature policy enforced before installation (not yet verified until download).
    pub signature_policy: String,
}

/// Lifecycle stage of an in-progress update download & installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UpdateProgressStage {
    Checking,
    Downloading,
    Verifying,
    Installing,
    ReadyToRestart,
    Failed,
}

/// Real-time progress event emitted during `install_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub channel: UpdateChannel,
    pub version: String,
    pub stage: UpdateProgressStage,
    pub downloaded_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Result returned when an update bundle has been verified (Ed25519) and installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallResult {
    pub channel: UpdateChannel,
    pub installed_version: String,
    pub requires_restart: bool,
    pub signature_verified_by: String,
}

/// Progress callback sink for [`install_update`].
pub type UpdateProgressSink = Arc<dyn Fn(UpdateProgressEvent) + Send + Sync>;

struct CachedPendingUpdate {
    channel: UpdateChannel,
    update: Update,
}

/// Manages cached verified update metadata between `check_for_updates` and `install_update`,
/// and serializes concurrent update installations / restarts.
#[derive(Default)]
pub struct UpdaterService {
    pending: AsyncMutex<Option<CachedPendingUpdate>>,
    install_lock: AsyncMutex<()>,
}

impl UpdaterService {
    /// Creates an empty [`UpdaterService`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempts to acquire the exclusive update install/restart lock without waiting.
    ///
    /// Prevents concurrent update downloads, installations, or restarts from racing.
    pub fn try_lock_install(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, AppError> {
        self.install_lock.try_lock().map_err(|_| {
            AppError::new(
                ErrorCategory::InvalidInput,
                "updater.install.in_progress",
                "Update Already In Progress",
                "Another update installation or restart is already running. Wait for it to finish.",
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            )
        })
    }

    async fn store_pending(&self, channel: UpdateChannel, update: Option<Update>) {
        let mut guard = self.pending.lock().await;
        *guard = update.map(|u| CachedPendingUpdate { channel, update: u });
    }

    async fn take_pending(&self, channel: UpdateChannel) -> Option<Update> {
        let mut guard = self.pending.lock().await;
        if guard.as_ref().is_some_and(|p| p.channel == channel) {
            guard.take().map(|p| p.update)
        } else {
            None
        }
    }
}

/// Resolves the canonical GitHub Releases `latest.json` endpoint for `channel`.
pub fn update_endpoint_for_channel(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => STABLE_UPDATER_ENDPOINT,
        UpdateChannel::Qa => QA_UPDATER_ENDPOINT,
    }
}

/// Checks GitHub Releases for a signed update on `channel` using `tauri-plugin-updater`.
pub async fn check_for_updates<R: Runtime>(
    app: &AppHandle<R>,
    channel: UpdateChannel,
    service: &UpdaterService,
) -> Result<UpdateCheckResult, AppError> {
    let endpoint = update_endpoint_for_channel(channel);
    let current_version = app.package_info().version.to_string();
    let url = tauri::Url::parse(endpoint).map_err(|err| {
        AppError::internal(
            "updater.endpoint",
            format!("Invalid updater endpoint URL '{endpoint}': {err}"),
        )
    })?;

    let updater = app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|err| map_updater_error("updater.configure", err))?
        .build()
        .map_err(|err| map_updater_error("updater.build", err))?;

    let maybe_update = updater
        .check()
        .await
        .map_err(|err| map_updater_error("updater.check", err))?;

    let result = match &maybe_update {
        Some(update) => UpdateCheckResult {
            channel,
            endpoint: endpoint.to_string(),
            current_version,
            update_available: true,
            version: Some(update.version.clone()),
            pub_date: update.date.map(|d| d.to_string()),
            release_notes: update.body.clone(),
            signature_policy: UPDATER_SIGNATURE_ALGORITHM.to_string(),
        },
        None => UpdateCheckResult {
            channel,
            endpoint: endpoint.to_string(),
            current_version,
            update_available: false,
            version: None,
            pub_date: None,
            release_notes: None,
            signature_policy: UPDATER_SIGNATURE_ALGORITHM.to_string(),
        },
    };

    service.store_pending(channel, maybe_update).await;
    Ok(result)
}

/// Helper verifying an [`ExitGuardStatus`] is idle before installing or restarting.
pub fn ensure_exit_guard_idle(
    stage: &str,
    exit_guard_status: &ExitGuardStatus,
    fallback_msg: &str,
) -> Result<(), AppError> {
    if !exit_guard_status.can_exit_immediately {
        return Err(AppError::new(
            ErrorCategory::InvalidInput,
            stage,
            "Active Operation In Progress",
            exit_guard_status
                .message
                .clone()
                .unwrap_or_else(|| fallback_msg.to_string()),
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        ));
    }
    Ok(())
}

/// Downloads, cryptographically verifies (Ed25519 minisign), and installs the latest update
/// for `channel`.
///
/// Serializes installs via [`UpdaterService::try_lock_install`], checks the Exit Guard before
/// downloading, then freezes new mutation & clone admission and re-verifies the Exit Guard
/// AFTER download completes so no in-flight Git mutation can be interrupted if the installer
/// exits the process directly (as on Windows).
pub async fn install_update<R: Runtime>(
    app: &AppHandle<R>,
    channel: UpdateChannel,
    services: &crate::DesktopServices,
    progress_sink: Option<UpdateProgressSink>,
) -> Result<UpdateInstallResult, AppError> {
    let _install_guard = services.updater_service.try_lock_install()?;

    // Fast pre-download check so we don't download when an operation is already running.
    let pre_status = services.check_exit_guard().await;
    ensure_exit_guard_idle(
        "updater.install.busy",
        &pre_status,
        "Wait for active Git or clone operations to finish before installing an update.",
    )?;

    let update = match services.updater_service.take_pending(channel).await {
        Some(cached) => cached,
        None => {
            let endpoint = update_endpoint_for_channel(channel);
            let url = tauri::Url::parse(endpoint).map_err(|err| {
                AppError::internal(
                    "updater.endpoint",
                    format!("Invalid updater endpoint URL '{endpoint}': {err}"),
                )
            })?;
            let updater = app
                .updater_builder()
                .endpoints(vec![url])
                .map_err(|err| map_updater_error("updater.configure", err))?
                .build()
                .map_err(|err| map_updater_error("updater.build", err))?;

            match updater
                .check()
                .await
                .map_err(|err| map_updater_error("updater.check", err))?
            {
                Some(u) => u,
                None => {
                    return Err(AppError::invalid_input(
                        "updater.install.up_to_date",
                        "GitQuay is already up to date on the selected release channel.",
                    ));
                }
            }
        }
    };

    let target_version = update.version.clone();
    emit_progress(
        progress_sink.as_ref(),
        UpdateProgressEvent {
            channel,
            version: target_version.clone(),
            stage: UpdateProgressStage::Downloading,
            downloaded_bytes: 0,
            total_bytes: None,
            percent: Some(0),
            message: Some(format!("Downloading GitQuay v{target_version}...")),
        },
    );

    let mut downloaded_total: u64 = 0;
    let sink_for_chunk = progress_sink.clone();
    let version_for_chunk = target_version.clone();

    let sink_for_verify = progress_sink.clone();
    let version_for_verify = target_version.clone();

    // `download` streams chunks and cryptographically verifies the Ed25519 minisign signature
    // before returning the verified payload bytes.
    let verified_bytes = match update
        .download(
            move |chunk_len, content_len| {
                downloaded_total = downloaded_total.saturating_add(chunk_len as u64);
                let percent = content_len.and_then(|total| {
                    if total == 0 {
                        None
                    } else {
                        Some(((downloaded_total.saturating_mul(100)) / total).min(100) as u8)
                    }
                });
                emit_progress(
                    sink_for_chunk.as_ref(),
                    UpdateProgressEvent {
                        channel,
                        version: version_for_chunk.clone(),
                        stage: UpdateProgressStage::Downloading,
                        downloaded_bytes: downloaded_total,
                        total_bytes: content_len,
                        percent,
                        message: None,
                    },
                );
            },
            move || {
                emit_progress(
                    sink_for_verify.as_ref(),
                    UpdateProgressEvent {
                        channel,
                        version: version_for_verify.clone(),
                        stage: UpdateProgressStage::Verifying,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        percent: Some(100),
                        message: Some("Verifying Ed25519 signature...".to_string()),
                    },
                );
            },
        )
        .await
    {
        Ok(bytes) => bytes,
        Err(err) => {
            let app_err = map_updater_error("updater.download_verify", err);
            emit_progress(
                progress_sink.as_ref(),
                UpdateProgressEvent {
                    channel,
                    version: target_version,
                    stage: UpdateProgressStage::Failed,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    percent: None,
                    message: Some(app_err.message.clone()),
                },
            );
            return Err(app_err);
        }
    };

    // Freeze new mutation & clone admission BEFORE rechecking Exit Guard so no new operation
    // can start between the check and `update.install(&verified_bytes)`.
    let _admission_freeze = services.pause_mutation_and_clone_admission();
    let post_download_status = services.check_exit_guard().await;
    if let Err(busy_err) = ensure_exit_guard_idle(
        "updater.install.busy",
        &post_download_status,
        "An active Git or clone operation started while the update was downloading. Wait for it to finish and retry installation.",
    ) {
        // Re-cache the update so the user can retry without re-checking the manifest.
        services
            .updater_service
            .store_pending(channel, Some(update))
            .await;
        emit_progress(
            progress_sink.as_ref(),
            UpdateProgressEvent {
                channel,
                version: target_version,
                stage: UpdateProgressStage::Failed,
                downloaded_bytes: verified_bytes.len() as u64,
                total_bytes: Some(verified_bytes.len() as u64),
                percent: None,
                message: Some(busy_err.message.clone()),
            },
        );
        return Err(busy_err);
    }

    emit_progress(
        progress_sink.as_ref(),
        UpdateProgressEvent {
            channel,
            version: target_version.clone(),
            stage: UpdateProgressStage::Installing,
            downloaded_bytes: verified_bytes.len() as u64,
            total_bytes: Some(verified_bytes.len() as u64),
            percent: Some(100),
            message: Some(format!("Installing verified GitQuay v{target_version}...")),
        },
    );

    // On Windows, `update.install` invokes the installer and exits the app directly after
    // `on_before_exit`, so allow exit while the admission freeze guarantees zero active mutations.
    services.exit_guard.allow_force_exit();
    if let Err(err) = update.install(&verified_bytes) {
        services.exit_guard.reset_force_exit();
        let app_err = map_updater_error("updater.install", err);
        emit_progress(
            progress_sink.as_ref(),
            UpdateProgressEvent {
                channel,
                version: target_version,
                stage: UpdateProgressStage::Failed,
                downloaded_bytes: verified_bytes.len() as u64,
                total_bytes: Some(verified_bytes.len() as u64),
                percent: None,
                message: Some(app_err.message.clone()),
            },
        );
        return Err(app_err);
    }

    // On platforms where install returns and waits for explicit restart, restore normal exit guard.
    services.exit_guard.reset_force_exit();

    emit_progress(
        progress_sink.as_ref(),
        UpdateProgressEvent {
            channel,
            version: target_version.clone(),
            stage: UpdateProgressStage::ReadyToRestart,
            downloaded_bytes: verified_bytes.len() as u64,
            total_bytes: Some(verified_bytes.len() as u64),
            percent: Some(100),
            message: Some(format!(
                "GitQuay v{target_version} installed and verified. Restart to finish."
            )),
        },
    );

    Ok(UpdateInstallResult {
        channel,
        installed_version: target_version,
        requires_restart: true,
        signature_verified_by: UPDATER_SIGNATURE_ALGORITHM.to_string(),
    })
}

fn emit_progress(sink: Option<&UpdateProgressSink>, event: UpdateProgressEvent) {
    if let Some(cb) = sink {
        cb(event);
    }
}

/// Maps `tauri_plugin_updater::Error` into a structured [`AppError`] with actionable recovery.
pub fn map_updater_error(stage: &str, err: tauri_plugin_updater::Error) -> AppError {
    let raw = err.to_string();
    let (category, title, message) = match err {
        tauri_plugin_updater::Error::Minisign(_)
        | tauri_plugin_updater::Error::Base64(_)
        | tauri_plugin_updater::Error::SignatureUtf8(_) => (
            ErrorCategory::Platform,
            "Update Signature Verification Failed",
            "The downloaded update failed Ed25519 signature verification and was rejected for security.".to_string(),
        ),
        tauri_plugin_updater::Error::Reqwest(_)
        | tauri_plugin_updater::Error::Network(_)
        | tauri_plugin_updater::Error::EmptyEndpoints => (
            ErrorCategory::Network,
            "Unable to Reach Update Server",
            format!("Could not fetch update metadata from GitHub Releases: {raw}"),
        ),
        tauri_plugin_updater::Error::Io(_) => (
            ErrorCategory::Io,
            "Update Installation I/O Error",
            format!("A filesystem error occurred while applying the update: {raw}"),
        ),
        _ => (
            ErrorCategory::Platform,
            "Update Failed",
            format!("GitQuay updater encountered an error: {raw}"),
        ),
    };

    AppError::new(
        category,
        stage,
        title,
        message,
        TechnicalDetails::new().with_stderr(raw),
        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
        true,
    )
}

/// Validates that `encoded` is a Tauri-compatible base64-encoded minisign Ed25519 public key
/// (`untrusted comment: ...\n<base64(RW + 8-byte key_id + 32-byte ed25519 pubkey)>`).
pub fn validate_minisign_pubkey_b64(encoded: &str) -> Result<(), String> {
    let decoded_bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|err| format!("Updater pubkey is not valid base64: {err}"))?;
    let decoded_str = String::from_utf8(decoded_bytes)
        .map_err(|err| format!("Decoded updater pubkey is not valid UTF-8: {err}"))?;

    let mut lines = decoded_str.lines();
    let comment_line = lines
        .next()
        .ok_or_else(|| "Minisign public key is missing untrusted comment header line".to_string())?;
    if !comment_line.starts_with("untrusted comment:") {
        return Err(
            "Minisign public key first line must start with 'untrusted comment:'".to_string(),
        );
    }

    let key_line = lines
        .next()
        .ok_or_else(|| "Minisign public key is missing key payload line".to_string())?;
    let key_bytes = base64::engine::general_purpose::STANDARD
        .decode(key_line.trim())
        .map_err(|err| format!("Minisign public key payload is not valid base64: {err}"))?;

    if key_bytes.len() != 42 {
        return Err(format!(
            "Minisign Ed25519 public key must decode to 42 bytes (2-byte algorithm + 8-byte key ID + 32-byte key), got {}",
            key_bytes.len()
        ));
    }
    if &key_bytes[..2] != b"Ed" {
        return Err(format!(
            "Minisign public key must use Ed25519 algorithm prefix 'Ed' (base64 'RW...'), got {:?}",
            &key_bytes[..2]
        ));
    }

    Ok(())
}

/// Validates a release version string (`X.Y.Z` for Stable; `X.Y.Z-qa.N` or `X.Y.Z-<pre>` for QA)
/// and returns `(clean_semver, git_tag)`.
pub fn validate_release_version(
    channel: UpdateChannel,
    raw_version: &str,
) -> Result<(String, String), String> {
    let trimmed = raw_version.trim();
    let bare = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if bare.is_empty() {
        return Err("Release version must not be empty.".to_string());
    }

    let (core, prerelease) = match bare.split_once('-') {
        Some((c, pre)) => (c, Some(pre)),
        None => (bare, None),
    };

    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return Err(format!(
            "Version '{raw_version}' must use semantic version format MAJOR.MINOR.PATCH (e.g. 1.2.0 or 1.2.0-qa.1)."
        ));
    }

    match channel {
        UpdateChannel::Stable => {
            if prerelease.is_some() {
                return Err(format!(
                    "Stable channel version '{raw_version}' must not contain a prerelease suffix."
                ));
            }
        }
        UpdateChannel::Qa => {
            let Some(pre) = prerelease else {
                return Err(format!(
                    "QA channel version '{raw_version}' must include a prerelease suffix (e.g. {core}-qa.1)."
                ));
            };
            if pre.is_empty()
                || !pre
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                return Err(format!(
                    "QA prerelease suffix '{pre}' contains invalid characters."
                ));
            }
        }
    }

    Ok((bare.to_string(), format!("v{bare}")))
}
