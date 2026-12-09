//! Clone Project Wizard backend workflows (`docs/SPECIFICATION.md` §§2.1, 3.2, 5, 6, 7, 9.2).
//!
//! Covers all 4 wizard stages:
//! 1. Git URL detection & parsing (SSH SCP-style, `ssh://`, HTTPS/HTTP, `git://`, `file://`, local),
//!    extracting host, port, owner, repository name, provider classification, and SSH settings URL.
//! 2. SSH key discovery (`~/.ssh/id_*`), `ed25519` keypair generation via `ssh-keygen`,
//!    non-destructive `~/.ssh/config` host setup, and public key export for clipboard copying.
//! 3. Remote branch listing (`git ls-remote --symref`) and smart project root detection via
//!    shallow blobless `git ls-tree` combined with registered [`EngineAdapter`]s.
//! 4. Cancellable `git clone --progress` with real-time typed progress events, clean process-tree
//!    termination on cancel, repo-local `user.name`/`user.email` setup (zero global `~/.gitconfig`
//!    mutation), and optional project registration.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;
use tempfile::TempDir;
use tokio::process::Command;

use crate::adapter::unreal::{parse_uproject_file, UNREAL_ADAPTER_ID};
use crate::adapter::{AdapterRegistry, DetectedProject};
use crate::config::projects::normalize_project_path_key;
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, GitCommand, GitProgress, GitRunner, ProgressCallback};
use crate::platform::fs_ops::{create_private_dir, rename_no_replace};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::platform::shell::find_executable_on_path;
use crate::workflows::commit_revert::validate_repo_relative_path;

/// Monotonic sequence counter for auto-generated clone operation identifiers and staging dirs.
static CLONE_ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Process-wide lock serializing read-modify-write updates to `~/.ssh/config` and key replacement.
static SSH_CONFIG_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Callback sink invoked for every real-time [`CloneProgressEvent`] during a clone operation.
pub type CloneProgressSink = Arc<dyn Fn(CloneProgressEvent) + Send + Sync>;

// ---------------------------------------------------------------------------
// Public DTOs & Typed Events (tauri-specta IPC contracts)
// ---------------------------------------------------------------------------

/// Protocol detected from a Git clone URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CloneUrlProtocol {
    Ssh,
    Https,
    Http,
    Git,
    File,
    Local,
}

/// Recognized Git hosting provider for SSH settings deep links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GitHostingProvider {
    GitHub,
    GitLab,
    Bitbucket,
    AzureDevOps,
    GiteaOrForgejo,
    Custom,
}

/// Structured result of parsing and analyzing a Git clone URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ParsedGitUrl {
    pub original_url: String,
    pub normalized_url: String,
    pub protocol: CloneUrlProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub repo_name: String,
    pub suggested_folder_name: String,
    pub provider: GitHostingProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_settings_url: Option<String>,
    pub requires_ssh_setup: bool,
}

/// Metadata for a discovered or newly generated SSH keypair in `~/.ssh`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyInfo {
    pub name: String,
    pub private_key_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key_path: Option<String>,
    pub key_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub has_public_key: bool,
}

/// Result of discovering SSH keys in `~/.ssh` and checking `~/.ssh/config` for an optional host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyDiscoveryResponse {
    pub ssh_dir: String,
    pub ssh_config_path: String,
    pub keys: Vec<SshKeyInfo>,
    pub host_configured_in_ssh_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_identity_file: Option<String>,
}

/// Outcome of non-destructively configuring a `Host` entry in `~/.ssh/config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SshConfigUpdateStatus {
    Created,
    Updated,
    AlreadyConfigured,
}

/// Request payload for generating a new `ed25519` SSH keypair via `ssh-keygen`.
///
/// Generates standard passwordless `ed25519` keys (`-N ""`) so no secret passphrase is ever
/// passed in process arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSshKeyRequest {
    /// Key filename under `~/.ssh` (defaults to `"id_ed25519"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_name: Option<String>,
    /// Key comment (typically the user's email; defaults to `"gitquay"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Must be `true` to replace an existing key file with the same name.
    #[serde(default)]
    pub overwrite: bool,
    /// Optional SSH host to configure automatically in `~/.ssh/config` using the new key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configure_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// Result returned after generating an `ed25519` SSH keypair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSshKeyResult {
    pub key: SshKeyInfo,
    pub ssh_config_updated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_config_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_entry_status: Option<SshConfigUpdateStatus>,
}

/// Request payload for non-destructively setting up a `Host` block in `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupSshConfigRequest {
    /// Target hostname (written to `HostName` and default `Host`).
    pub host: String,
    /// Path to the SSH private key (`IdentityFile`).
    pub identity_file: String,
    /// Optional SSH `User` (defaults to `"git"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Optional custom SSH port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Optional `Host` alias (defaults to `host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_alias: Option<String>,
    /// Whether to write `IdentitiesOnly yes` (defaults to `true`).
    #[serde(default = "default_true")]
    pub identities_only: bool,
    /// When `false` (default), existing `IdentityFile` entries in a matching `Host` block are
    /// preserved and the new key is appended if absent. Set `true` to explicitly replace existing
    /// `IdentityFile` lines in that `Host` block.
    #[serde(default)]
    pub replace_existing_identity: bool,
}

fn default_true() -> bool {
    true
}

/// Result returned by [`setup_ssh_config_host`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupSshConfigResult {
    pub config_path: String,
    pub host: String,
    pub identity_file: String,
    pub status: SshConfigUpdateStatus,
}

/// Single remote branch advertised by `git ls-remote`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBranchInfo {
    pub name: String,
    pub refname: String,
    pub oid: String,
    pub is_default: bool,
}

/// Request payload for listing remote branches via `git ls-remote`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListRemoteBranchesRequest {
    pub url: String,
    /// Optional per-invocation SSH private key override (`-c core.sshCommand=...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key_path: Option<String>,
}

/// Result returned by [`list_remote_branches`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListRemoteBranchesResponse {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    pub branches: Vec<RemoteBranchInfo>,
}

/// Request payload for smart project root detection prior to full clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectProjectRootsRequest {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
}

/// Candidate project root discovered via `git ls-tree` + registered `EngineAdapter`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRootCandidate {
    pub adapter_id: String,
    pub adapter_display_name: String,
    pub project_name: String,
    /// Repository-relative project root (`"."` for repository root, or subfolder such as `"Game"`).
    pub project_root: String,
    /// Optional repository-relative descriptor file (e.g., `"MyGame.uproject"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    pub is_recommended: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

/// Result returned by [`detect_clone_project_roots`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectProjectRootsResponse {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub candidates: Vec<ProjectRootCandidate>,
    pub inspected_file_count: u32,
    pub used_blobless_filter: bool,
}

/// High-level lifecycle stage of a clone operation emitted in [`CloneProgressEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CloneStage {
    Preparing,
    Cloning,
    Configuring,
    DetectingProject,
    Completed,
    Cancelled,
    Failed,
}

/// Real-time progress event emitted during [`clone_repository`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct CloneProgressEvent {
    pub clone_id: String,
    pub stage: CloneStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<GitProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Request payload for executing a cancellable repository clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CloneRepositoryRequest {
    /// Optional client-supplied clone ID used to match progress events and invoke [`cancel_clone`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_id: Option<String>,
    pub url: String,
    /// Target directory path to clone into (must not exist yet or must be an empty directory).
    pub destination_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Optional repo-local `user.name` (written strictly with `--local`, never `~/.gitconfig`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    /// Optional repo-local `user.email` (written strictly with `--local`, never `~/.gitconfig`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_email: Option<String>,
    /// Optional per-invocation SSH private key override (`-c core.sshCommand=...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key_path: Option<String>,
    /// Optional shallow clone depth (`--depth <N>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Optional adapter ID chosen in Step 3 of the Clone Wizard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_id: Option<String>,
    /// Optional repository-relative project descriptor file chosen in Step 3 (e.g., `"Game/MyGame.uproject"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// Whether to register the cloned repository in `projects.json` and open it (defaults to `true`).
    #[serde(default = "default_true")]
    pub register_project: bool,
}

/// Outcome returned when [`clone_repository`] completes successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CloneRepositoryResult {
    pub clone_id: String,
    pub repo_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_project: Option<DetectedProject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_project_id: Option<String>,
    pub progress_events_count: u32,
}

/// Outcome returned by [`cancel_clone`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CancelCloneResult {
    pub clone_id: String,
    pub cancelled: bool,
}

// ---------------------------------------------------------------------------
// Active Clone Registry (cancellation tracking)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ActiveCloneEntry {
    token: CancellationToken,
    dest_key: String,
    /// `true` while cancellation can still abort the operation; atomically flipped to `false`
    /// right before publishing to `destination_dir` and running post-clone registration.
    cancellable: bool,
}

#[derive(Debug, Default)]
struct CloneRegistryState {
    active: HashMap<String, ActiveCloneEntry>,
    reserved_destinations: HashSet<String>,
}

/// RAII guard that pauses admission of new clone operations until dropped.
pub struct CloneAdmissionGuard {
    paused: Arc<AtomicUsize>,
}

impl Drop for CloneAdmissionGuard {
    fn drop(&mut self) {
        self.paused.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Coordinates cancellation tokens and destination reservations for all in-flight clone operations.
#[derive(Debug, Default)]
pub struct CloneManager {
    state: Mutex<CloneRegistryState>,
    admission_paused: Arc<AtomicUsize>,
}

impl CloneManager {
    /// Creates an empty [`CloneManager`].
    pub fn new() -> Self {
        Self {
            state: Mutex::new(CloneRegistryState::default()),
            admission_paused: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Pauses admission of new clone operations until the returned RAII guard is dropped
    /// (used during signed update install & app restart).
    pub fn pause_admission(&self) -> CloneAdmissionGuard {
        self.admission_paused.fetch_add(1, Ordering::SeqCst);
        CloneAdmissionGuard {
            paused: Arc::clone(&self.admission_paused),
        }
    }

    /// Returns `true` if new clone admission is currently paused for application maintenance.
    pub fn is_admission_paused(&self) -> bool {
        self.admission_paused.load(Ordering::SeqCst) > 0
    }

    /// Atomically reserves both `clone_id` and normalized `destination_dir` for an in-flight
    /// clone operation, returning `(clone_id, token, RAII guard)`.
    pub fn register(
        self: &Arc<Self>,
        requested_id: Option<&str>,
        destination_dir: &Path,
    ) -> Result<(String, CancellationToken, CloneRegistrationGuard), AppError> {
        let clone_id = match requested_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => {
                if id.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err(AppError::invalid_input(
                        "clone.validate.id",
                        "Clone ID must not contain whitespace or control characters.",
                    ));
                }
                id.to_string()
            }
            None => generate_clone_id(),
        };

        let dest_key = normalize_destination_key(destination_dir);
        let token = CancellationToken::new();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.admission_paused.load(Ordering::SeqCst) > 0 {
                return Err(AppError::new(
                    ErrorCategory::InvalidInput,
                    "clone.updating",
                    "Application Update In Progress",
                    "Cannot start a repository clone while GitQuay is installing an update or restarting.",
                    TechnicalDetails::default(),
                    vec![RecoveryAction::Retry],
                    true,
                ));
            }
            if guard.active.contains_key(&clone_id) {
                return Err(AppError::invalid_input(
                    "clone.duplicate_id",
                    format!("A clone operation with ID '{clone_id}' is already running."),
                ));
            }
            if guard.reserved_destinations.contains(&dest_key) {
                return Err(AppError::invalid_input(
                    "clone.destination_in_use",
                    format!(
                        "Another clone operation is already targeting '{}'. Wait for it to finish or choose a different folder.",
                        destination_dir.display()
                    ),
                ));
            }
            guard.reserved_destinations.insert(dest_key.clone());
            guard.active.insert(
                clone_id.clone(),
                ActiveCloneEntry {
                    token: token.clone(),
                    dest_key,
                    cancellable: true,
                },
            );
        }

        let reg_guard = CloneRegistrationGuard {
            manager: Arc::clone(self),
            clone_id: clone_id.clone(),
        };
        Ok((clone_id, token, reg_guard))
    }

    /// Atomically verifies that `clone_id` has not been cancelled and transitions it into the
    /// non-cancellable publication/registration phase under the registry lock.
    ///
    /// Once this returns `Ok(())`, any subsequent [`Self::cancel`] for `clone_id` is guaranteed
    /// to return `false`, eliminating the race where `cancel_clone` reports `cancelled: true`
    /// while the clone still finishes with `Completed`.
    pub fn begin_non_cancellable_finalization(&self, clone_id: &str) -> Result<(), AppError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = guard.active.get_mut(clone_id) else {
            return Err(clone_cancelled_error("clone.publish"));
        };
        if entry.token.is_cancelled() {
            return Err(clone_cancelled_error("clone.publish"));
        }
        entry.cancellable = false;
        Ok(())
    }

    /// Signals cancellation for the active clone identified by `clone_id`.
    ///
    /// Returns `true` if a running cancellable clone was found and signalled, or `false` if the
    /// clone does not exist or has already entered non-cancellable finalization/registration.
    pub fn cancel(&self, clone_id: &str) -> bool {
        let trimmed = clone_id.trim();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = guard.active.get_mut(trimmed) else {
            return false;
        };
        if !entry.cancellable {
            return false;
        }
        entry.token.cancel();
        true
    }

    /// Signals cancellation for every active clone operation (used during app shutdown).
    pub fn cancel_all(&self) {
        let tokens: Vec<CancellationToken> = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.active.values().map(|e| e.token.clone()).collect()
        };
        for token in tokens {
            token.cancel();
        }
    }

    /// Returns the number of currently active clone operations.
    pub fn active_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active
            .len()
    }

    fn unregister(&self, clone_id: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.active.remove(clone_id) {
            guard.reserved_destinations.remove(&entry.dest_key);
        }
    }
}

/// Normalizes a destination directory path (resolving `.`/`..` and canonicalizing the deepest
/// existing ancestor) for reliable duplicate-destination detection.
fn normalize_destination_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut existing = abs.clone();
    let mut tail_components = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail_components.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = fs::canonicalize(&existing).unwrap_or(existing);
    for comp in tail_components.into_iter().rev() {
        resolved.push(comp);
    }
    let mut cleaned = PathBuf::new();
    for comp in resolved.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    normalize_project_path_key(&cleaned.display().to_string())
}

/// RAII guard removing a clone entry from [`CloneManager`] once the operation finishes or drops.
pub struct CloneRegistrationGuard {
    manager: Arc<CloneManager>,
    clone_id: String,
}

impl Drop for CloneRegistrationGuard {
    fn drop(&mut self) {
        self.manager.unregister(&self.clone_id);
    }
}

fn generate_clone_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = CLONE_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("clone-{ts}-{seq}")
}

// ---------------------------------------------------------------------------
// 1. URL Detection & Parsing
// ---------------------------------------------------------------------------

/// Parses and classifies a Git repository URL (SSH SCP-style, `ssh://`, HTTPS/HTTP, `git://`,
/// `file://`, or local filesystem path), extracting host, port, repo name, and provider SSH
/// settings link.
///
/// Tolerates a copied `git clone <url>` snippet by extracting the repository URL token.
pub fn parse_clone_url(raw_input: &str) -> Result<ParsedGitUrl, AppError> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            "Repository URL must not be empty.",
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            "Repository URL must not contain control characters.",
        ));
    }

    let extracted = extract_url_from_clipboard_snippet(trimmed)?;
    if extracted.starts_with('-') {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            format!("Invalid repository URL '{extracted}': URL must not start with '-'."),
        ));
    }
    reject_embedded_url_credentials(extracted, "clone.url.embedded_credentials")?;

    // 1. Scheme URLs (`ssh://`, `https://`, `http://`, `git://`, `file://`).
    if let Some((scheme, rest)) = extracted.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        let protocol = match scheme_lower.as_str() {
            "ssh" => CloneUrlProtocol::Ssh,
            "https" => CloneUrlProtocol::Https,
            "http" => CloneUrlProtocol::Http,
            "git" => CloneUrlProtocol::Git,
            "file" => CloneUrlProtocol::File,
            _ => {
                return Err(AppError::invalid_input(
                    "clone.url.parse",
                    format!("Unsupported Git URL scheme '{scheme}://'."),
                ));
            }
        };

        if protocol == CloneUrlProtocol::File {
            let clean_path = rest.trim_end_matches('/');
            if clean_path.is_empty() {
                return Err(AppError::invalid_input(
                    "clone.url.parse",
                    "File URL must specify a repository path.",
                ));
            }
            let (owner, repo_name) = extract_owner_and_repo(clean_path)?;
            let suggested_folder_name = sanitize_folder_name(&repo_name);
            return Ok(ParsedGitUrl {
                original_url: raw_input.to_string(),
                normalized_url: extracted.to_string(),
                protocol,
                host: None,
                port: None,
                user: None,
                owner,
                repo_name,
                suggested_folder_name,
                provider: GitHostingProvider::Custom,
                ssh_settings_url: None,
                requires_ssh_setup: false,
            });
        }

        // Network scheme: `[user[:pass]@]host[:port]/path...`
        let (authority, path_part) = rest.split_once('/').ok_or_else(|| {
            AppError::invalid_input(
                "clone.url.parse",
                format!("Repository URL '{extracted}' is missing a repository path."),
            )
        })?;
        let path_trimmed = path_part.split(['?', '#']).next().unwrap_or(path_part);
        let (user, host, port) = parse_authority(authority)?;
        let (owner, repo_name) = extract_owner_and_repo(path_trimmed)?;
        let (provider, ssh_settings_url) = classify_provider(&host);
        let suggested_folder_name = sanitize_folder_name(&repo_name);

        return Ok(ParsedGitUrl {
            original_url: raw_input.to_string(),
            normalized_url: extracted.to_string(),
            protocol,
            host: Some(host),
            port,
            user,
            owner,
            repo_name,
            suggested_folder_name,
            provider,
            ssh_settings_url,
            requires_ssh_setup: protocol == CloneUrlProtocol::Ssh,
        });
    }

    // 2. Local Windows drive path (`C:\...` or `C:/...`) or POSIX absolute path (`/...`) or UNC (`\\...`).
    if is_local_filesystem_path(extracted) {
        let normalized_slashes = extracted.replace('\\', "/");
        let (owner, repo_name) = extract_owner_and_repo(&normalized_slashes)?;
        let suggested_folder_name = sanitize_folder_name(&repo_name);
        return Ok(ParsedGitUrl {
            original_url: raw_input.to_string(),
            normalized_url: extracted.to_string(),
            protocol: CloneUrlProtocol::Local,
            host: None,
            port: None,
            user: None,
            owner,
            repo_name,
            suggested_folder_name,
            provider: GitHostingProvider::Custom,
            ssh_settings_url: None,
            requires_ssh_setup: false,
        });
    }

    // 3. SCP-style SSH URL: `[user@]host:path` (e.g. `git@github.com:Allexin/GitQuay.git`).
    if let Some((left, path_part)) = extracted.split_once(':') {
        if !left.is_empty() && !path_part.is_empty() && !left.contains('/') && !left.contains('\\') {
            let (user, host_raw) = match left.rsplit_once('@') {
                Some((u, h)) if !u.is_empty() && !h.is_empty() => {
                    (Some(u.to_string()), h)
                }
                Some(_) => {
                    return Err(AppError::invalid_input(
                        "clone.url.parse",
                        format!("Malformed SSH URL '{extracted}'."),
                    ));
                }
                None => (None, left),
            };
            let host = host_raw.trim().to_string();
            validate_hostname(&host)?;
            let (owner, repo_name) = extract_owner_and_repo(path_part)?;
            let (provider, ssh_settings_url) = classify_provider(&host);
            let suggested_folder_name = sanitize_folder_name(&repo_name);

            return Ok(ParsedGitUrl {
                original_url: raw_input.to_string(),
                normalized_url: extracted.to_string(),
                protocol: CloneUrlProtocol::Ssh,
                host: Some(host),
                port: None,
                user,
                owner,
                repo_name,
                suggested_folder_name,
                provider,
                ssh_settings_url,
                requires_ssh_setup: true,
            });
        }
    }

    Err(AppError::invalid_input(
        "clone.url.parse",
        format!("Could not recognize '{extracted}' as a valid SSH, HTTPS, or Git repository URL."),
    ))
}

fn extract_url_from_clipboard_snippet(trimmed: &str) -> Result<&str, AppError> {
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(trimmed)
        .trim();

    if let Some(after_cmd) = unquoted.strip_prefix("git clone ") {
        // Find the first non-flag argument after `git clone`.
        let mut iter = after_cmd.split_whitespace().peekable();
        while let Some(tok) = iter.next() {
            if matches!(
                tok,
                "-b" | "--branch" | "--depth" | "-o" | "--origin" | "-c" | "--config" | "--filter"
            ) {
                let _ = iter.next();
                continue;
            }
            if tok.starts_with('-') {
                continue;
            }
            let cleaned = tok.trim_matches(['"', '\'']);
            if !cleaned.is_empty() {
                return Ok(cleaned);
            }
        }
        return Err(AppError::invalid_input(
            "clone.url.parse",
            "Clipboard 'git clone' snippet did not contain a repository URL.",
        ));
    }

    if unquoted.chars().any(char::is_whitespace) && !is_local_filesystem_path(unquoted) {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            "Repository URL must not contain whitespace.",
        ));
    }

    Ok(unquoted)
}

fn is_local_filesystem_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    s.starts_with('/') || s.starts_with("\\\\")
}

fn parse_authority(authority: &str) -> Result<(Option<String>, String, Option<u16>), AppError> {
    if authority.is_empty() {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            "Repository URL is missing a host name.",
        ));
    }

    let (user_opt, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, hp)) => {
            // Strip any embedded password so secrets are never echoed in ParsedGitUrl::user.
            let user_only = userinfo.split_once(':').map_or(userinfo, |(u, _)| u);
            let user = (!user_only.is_empty()).then(|| user_only.to_string());
            (user, hp)
        }
        None => (None, authority),
    };

    // Handle bracketed IPv6 `[::1]:2222` or standard `host[:port]`.
    let (host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let (addr, after_bracket) = rest.split_once(']').ok_or_else(|| {
            AppError::invalid_input("clone.url.parse", "Malformed IPv6 host in repository URL.")
        })?;
        let port = if let Some(p_str) = after_bracket.strip_prefix(':') {
            Some(p_str.parse::<u16>().map_err(|_| {
                AppError::invalid_input(
                    "clone.url.parse",
                    format!("Invalid port '{p_str}' in repository URL."),
                )
            })?)
        } else if after_bracket.is_empty() {
            None
        } else {
            return Err(AppError::invalid_input(
                "clone.url.parse",
                "Malformed host/port in repository URL.",
            ));
        };
        (addr.to_string(), port)
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        let port = p_str.parse::<u16>().map_err(|_| {
            AppError::invalid_input(
                "clone.url.parse",
                format!("Invalid port '{p_str}' in repository URL."),
            )
        })?;
        (h.to_string(), Some(port))
    } else {
        (host_port.to_string(), None)
    };

    validate_hostname(&host)?;
    Ok((user_opt, host, port))
}

fn validate_hostname(host: &str) -> Result<(), AppError> {
    if host.is_empty()
        || host.starts_with('-')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '*' | '?'))
    {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            format!("Invalid host name '{host}' in repository URL."),
        ));
    }
    Ok(())
}

fn extract_owner_and_repo(raw_path: &str) -> Result<(Option<String>, String), AppError> {
    let trimmed = raw_path.trim_matches('/');
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    let last = *segments.last().ok_or_else(|| {
        AppError::invalid_input(
            "clone.url.parse",
            "Repository URL does not specify a repository name.",
        )
    })?;

    let stripped = last
        .get(last.len().saturating_sub(4)..)
        .filter(|tail| tail.eq_ignore_ascii_case(".git"))
        .map(|_| &last[..last.len() - 4])
        .unwrap_or(last);
    if stripped.is_empty() || stripped == "." || stripped == ".." {
        return Err(AppError::invalid_input(
            "clone.url.parse",
            format!("Invalid repository name '{last}' in URL."),
        ));
    }

    let owner = if segments.len() > 1 {
        // Filter out Azure DevOps `_git` marker when building the owner prefix.
        let owner_parts: Vec<&str> = segments[..segments.len() - 1]
            .iter()
            .copied()
            .filter(|s| *s != "_git")
            .collect();
        (!owner_parts.is_empty()).then(|| owner_parts.join("/"))
    } else {
        None
    };

    Ok((owner, stripped.to_string()))
}

fn classify_provider(host: &str) -> (GitHostingProvider, Option<String>) {
    let lower = host.to_ascii_lowercase();
    if lower == "github.com" || lower.ends_with(".github.com") {
        return (
            GitHostingProvider::GitHub,
            Some("https://github.com/settings/ssh/new".to_string()),
        );
    }
    if lower == "gitlab.com" || lower.contains("gitlab") {
        return (
            GitHostingProvider::GitLab,
            Some(format!("https://{host}/-/user_settings/ssh_keys")),
        );
    }
    if lower == "bitbucket.org" || lower.ends_with(".bitbucket.org") {
        return (
            GitHostingProvider::Bitbucket,
            Some("https://bitbucket.org/account/settings/ssh-keys/".to_string()),
        );
    }
    if lower == "dev.azure.com"
        || lower == "ssh.dev.azure.com"
        || lower.ends_with(".visualstudio.com")
    {
        return (
            GitHostingProvider::AzureDevOps,
            Some("https://dev.azure.com/_usersSettings/keys".to_string()),
        );
    }
    if lower == "codeberg.org" || lower.contains("gitea") || lower.contains("forgejo") {
        return (
            GitHostingProvider::GiteaOrForgejo,
            Some(format!("https://{host}/user/settings/keys")),
        );
    }
    (GitHostingProvider::Custom, None)
}

fn sanitize_folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "repository".to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// 2. SSH Key Discovery, ed25519 Generation & Non-Destructive ~/.ssh/config Setup
// ---------------------------------------------------------------------------

/// Resolves the current user's default `~/.ssh` directory cross-platform.
pub fn resolve_default_ssh_dir() -> Result<PathBuf, AppError> {
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(profile).join(".ssh"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".ssh"));
        }
        Err(AppError::platform(
            "clone.ssh.resolve_dir",
            "Could not resolve user home directory (%USERPROFILE% or %HOME%) for ~/.ssh.",
        ))
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".ssh"));
        }
        Err(AppError::platform(
            "clone.ssh.resolve_dir",
            "Could not resolve user HOME directory for ~/.ssh.",
        ))
    }
}

/// Discovers SSH keys in `~/.ssh` (`id_*` and any keypair with a `.pub` sibling) and checks
/// whether `host` already has a `Host` block in `~/.ssh/config`.
pub fn list_ssh_keys(host: Option<&str>) -> Result<SshKeyDiscoveryResponse, AppError> {
    let ssh_dir = resolve_default_ssh_dir()?;
    list_ssh_keys_in_dir(&ssh_dir, host)
}

/// Testable implementation of [`list_ssh_keys`] operating on an explicit `ssh_dir`.
pub fn list_ssh_keys_in_dir(
    ssh_dir: &Path,
    host: Option<&str>,
) -> Result<SshKeyDiscoveryResponse, AppError> {
    let ssh_config_path = ssh_dir.join("config");
    let mut keys = Vec::new();

    if ssh_dir.is_dir() {
        let entries = fs::read_dir(ssh_dir).map_err(|err| {
            AppError::io(
                "clone.ssh.discover",
                format!("Failed to read SSH directory '{}': {err}", ssh_dir.display()),
                Some(ssh_dir.display().to_string()),
            )
        })?;

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if is_non_private_ssh_file(name) {
                continue;
            }

            let pub_path = PathBuf::from(format!("{}.pub", path.display()));
            let has_pub = pub_path.is_file();
            let is_standard_id_key = name.starts_with("id_");

            // Include all `id_*` private keys as well as any custom private key that has a `.pub` sibling.
            if !is_standard_id_key && !has_pub {
                continue;
            }

            let pub_text = if has_pub {
                fs::read_to_string(&pub_path)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            };

            let (key_type, comment) = parse_public_key_metadata(name, pub_text.as_deref());
            keys.push(SshKeyInfo {
                name: name.to_string(),
                private_key_path: path.display().to_string(),
                public_key_path: has_pub.then(|| pub_path.display().to_string()),
                key_type,
                public_key_text: pub_text,
                comment,
                has_public_key: has_pub,
            });
        }
    }

    // Prioritize `id_ed25519`, then other `id_*` keys, then custom keys alphabetically.
    keys.sort_by(|a, b| {
        let rank = |k: &SshKeyInfo| -> u8 {
            if k.name == "id_ed25519" {
                0
            } else if k.name.starts_with("id_ed25519") {
                1
            } else if k.name.starts_with("id_") {
                2
            } else {
                3
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });

    let configured_identity_file = match host.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target_host) if ssh_config_path.is_file() => fs::read_to_string(&ssh_config_path)
            .ok()
            .and_then(|content| find_host_identity_file_in_ssh_config(&content, target_host)),
        _ => None,
    };

    Ok(SshKeyDiscoveryResponse {
        ssh_dir: ssh_dir.display().to_string(),
        ssh_config_path: ssh_config_path.display().to_string(),
        keys,
        host_configured_in_ssh_config: configured_identity_file.is_some(),
        configured_identity_file,
    })
}

fn is_non_private_ssh_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".pub")
        || lower.ends_with(".old")
        || lower.ends_with(".bak")
        || lower.ends_with(".tmp")
        || lower.starts_with('.')
        || matches!(
            lower.as_str(),
            "config"
                | "known_hosts"
                | "known_hosts2"
                | "authorized_keys"
                | "authorized_keys2"
                | "environment"
                | "rc"
        )
}

fn parse_public_key_metadata(name: &str, pub_text: Option<&str>) -> (String, Option<String>) {
    if let Some(text) = pub_text {
        let mut parts = text.splitn(3, char::is_whitespace);
        let algo = parts.next().unwrap_or("");
        let _key_b64 = parts.next();
        let comment = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let key_type = match algo {
            "ssh-ed25519" | "sk-ssh-ed25519@openssh.com" => "ed25519".to_string(),
            "ssh-rsa" => "rsa".to_string(),
            s if s.starts_with("ecdsa-sha2-") || s.starts_with("sk-ecdsa-sha2-") => {
                "ecdsa".to_string()
            }
            "ssh-dss" => "dsa".to_string(),
            other if !other.is_empty() => other.to_string(),
            _ => infer_key_type_from_filename(name),
        };
        return (key_type, comment);
    }

    (infer_key_type_from_filename(name), None)
}

fn infer_key_type_from_filename(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("ed25519") {
        "ed25519".to_string()
    } else if lower.contains("ecdsa") {
        "ecdsa".to_string()
    } else if lower.contains("rsa") {
        "rsa".to_string()
    } else if lower.contains("dsa") {
        "dsa".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Generates a new `ed25519` SSH keypair in `~/.ssh` via `ssh-keygen`, optionally configuring
/// a matching `Host` block in `~/.ssh/config`, and returns the public key text for copying.
pub async fn generate_ssh_key(
    request: &GenerateSshKeyRequest,
) -> Result<GenerateSshKeyResult, AppError> {
    let ssh_dir = resolve_default_ssh_dir()?;
    generate_ssh_key_in_dir(&ssh_dir, request).await
}

/// Testable implementation of [`generate_ssh_key`] operating on an explicit `ssh_dir`.
pub async fn generate_ssh_key_in_dir(
    ssh_dir: &Path,
    request: &GenerateSshKeyRequest,
) -> Result<GenerateSshKeyResult, AppError> {
    generate_ssh_key_in_dir_with_keygen(ssh_dir, request, None).await
}

/// Internal implementation supporting an optional `ssh_keygen_override` for deterministic testing
/// of missing or failing `ssh-keygen` binaries without touching existing keys.
pub(crate) async fn generate_ssh_key_in_dir_with_keygen(
    ssh_dir: &Path,
    request: &GenerateSshKeyRequest,
    ssh_keygen_override: Option<&Path>,
) -> Result<GenerateSshKeyResult, AppError> {
    let key_name = request
        .key_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("id_ed25519");
    validate_ssh_key_name(key_name)?;

    let comment = request
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("gitquay");
    if comment.chars().any(char::is_control) {
        return Err(AppError::invalid_input(
            "clone.ssh.keygen.validate",
            "SSH key comment must not contain control characters.",
        ));
    }

    ensure_ssh_dir_exists(ssh_dir, "clone.ssh.keygen.dir")?;

    let private_path = ssh_dir.join(key_name);
    let public_path = PathBuf::from(format!("{}.pub", private_path.display()));

    // Check existing targets BEFORE running ssh-keygen:
    // - Refuse overwriting any existing non-regular target (e.g. directory or symlink).
    // - Refuse overwriting any existing file unless `overwrite == true`.
    validate_ssh_key_overwrite_target(&private_path, request.overwrite)?;
    validate_ssh_key_overwrite_target(&public_path, request.overwrite)?;

    // Locate `ssh-keygen` BEFORE creating or modifying any files in `~/.ssh`.
    let ssh_keygen = match ssh_keygen_override {
        Some(path) if path.is_file() => path.to_path_buf(),
        Some(_) => {
            return Err(AppError::new(
                ErrorCategory::Platform,
                "clone.ssh.keygen.not_found",
                "ssh-keygen Not Found",
                "Could not locate 'ssh-keygen' executable. Install OpenSSH Client and retry.",
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            ));
        }
        None => resolve_ssh_keygen_executable().ok_or_else(|| {
            AppError::new(
                ErrorCategory::Platform,
                "clone.ssh.keygen.not_found",
                "ssh-keygen Not Found",
                "Could not locate 'ssh-keygen' on PATH or in OpenSSH installation directories. Install OpenSSH Client and retry.",
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            )
        })?,
    };

    // Generate the replacement pair into an isolated `generated/` subdirectory inside `staging_dir`
    // so generated files can never collide with overwrite backups stored under `backup/`.
    let staging_dir = tempfile::Builder::new()
        .prefix(".gitquay-keygen-")
        .tempdir_in(ssh_dir)
        .map_err(|err| {
            AppError::io(
                "clone.ssh.keygen.staging",
                format!(
                    "Failed to create temporary SSH key staging directory in '{}': {err}",
                    ssh_dir.display()
                ),
                Some(ssh_dir.display().to_string()),
            )
        })?;
    let generated_dir = staging_dir.path().join("generated");
    create_private_dir(&generated_dir).map_err(|err| {
        AppError::io(
            "clone.ssh.keygen.staging",
            format!(
                "Failed to create SSH key generation directory '{}': {err}",
                generated_dir.display()
            ),
            Some(generated_dir.display().to_string()),
        )
    })?;
    let staged_private = generated_dir.join(key_name);
    let staged_public = PathBuf::from(format!("{}.pub", staged_private.display()));

    let mut cmd = Command::new(&ssh_keygen);
    cmd.args(["-t", "ed25519", "-a", "64", "-C", comment, "-N", "", "-f"])
        .arg(&staged_private)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_command(&mut cmd, true);

    let cmd_preview = format!(
        "{} -t ed25519 -a 64 -C {} -N \"\" -f {}",
        ssh_keygen.display(),
        comment,
        private_path.display()
    );

    let mut child = cmd.spawn().map_err(|err| {
        AppError::platform(
            "clone.ssh.keygen.spawn",
            format!("Failed to start ssh-keygen: {err}"),
        )
        .with_technical(TechnicalDetails::new().with_command(&cmd_preview))
    })?;

    let mut tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|reason| {
        AppError::platform(
            "clone.ssh.keygen.guard",
            format!("Failed to attach process guard to ssh-keygen: {reason}"),
        )
        .with_technical(TechnicalDetails::new().with_command(&cmd_preview))
    })?;

    let output = child.wait_with_output().await.map_err(|err| {
        tree_guard.terminate_descendants();
        AppError::platform(
            "clone.ssh.keygen.wait",
            format!("Failed waiting for ssh-keygen: {err}"),
        )
        .with_technical(TechnicalDetails::new().with_command(&cmd_preview))
    })?;
    tree_guard.disarm();

    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(AppError::new(
            ErrorCategory::Platform,
            "clone.ssh.keygen.failed",
            "SSH Key Generation Failed",
            format!("ssh-keygen exited with code {code}."),
            TechnicalDetails::new()
                .with_command(&cmd_preview)
                .with_exit_code(code)
                .with_stdout(stdout)
                .with_stderr(stderr),
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    set_ssh_key_permissions(&staged_private, &staged_public);

    let public_key_text = fs::read_to_string(&staged_public)
        .map_err(|err| {
            AppError::io(
                "clone.ssh.keygen.read_pub",
                format!(
                    "Generated keypair succeeded, but reading staged public key '{}' failed: {err}",
                    staged_public.display()
                ),
                Some(staged_public.display().to_string()),
            )
        })?
        .trim()
        .to_string();

    // Install staged keypair into `ssh_dir` with backup-and-restore so any filesystem failure
    // preserves the previously working keypair intact (retaining backup dir if rollback fails).
    install_staged_keypair(
        &staged_private,
        &staged_public,
        &private_path,
        &public_path,
        staging_dir,
        request.overwrite,
    )?;

    let (key_type, parsed_comment) =
        parse_public_key_metadata(key_name, Some(public_key_text.as_str()));

    let key = SshKeyInfo {
        name: key_name.to_string(),
        private_key_path: private_path.display().to_string(),
        public_key_path: Some(public_path.display().to_string()),
        key_type,
        public_key_text: Some(public_key_text),
        comment: parsed_comment.or_else(|| Some(comment.to_string())),
        has_public_key: true,
    };

    let (ssh_config_updated, ssh_config_path, host_entry_status) =
        if let Some(host) = request
            .configure_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let cfg_res = setup_ssh_config_host_in_dir(
                ssh_dir,
                &SetupSshConfigRequest {
                    host: host.to_string(),
                    identity_file: private_path.display().to_string(),
                    user: request.user.clone(),
                    port: request.port,
                    host_alias: None,
                    identities_only: true,
                    replace_existing_identity: false,
                },
            )?;
            let updated = cfg_res.status != SshConfigUpdateStatus::AlreadyConfigured;
            (updated, Some(cfg_res.config_path), Some(cfg_res.status))
        } else {
            (false, None, None)
        };

    Ok(GenerateSshKeyResult {
        key,
        ssh_config_updated,
        ssh_config_path,
        host_entry_status,
    })
}

fn validate_ssh_key_overwrite_target(path: &Path, overwrite: bool) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(AppError::invalid_input(
                    "clone.ssh.keygen.not_regular_file",
                    format!(
                        "Refusing to overwrite '{}': target exists and is not a regular file.",
                        path.display()
                    ),
                ));
            }
            if !overwrite {
                return Err(AppError::invalid_input(
                    "clone.ssh.keygen.exists",
                    format!(
                        "SSH key '{}' already exists. Choose a different key name or enable overwrite.",
                        path.display()
                    ),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(
            "clone.ssh.keygen.inspect",
            format!("Failed to inspect existing path '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )),
    }
}

pub(crate) fn install_staged_keypair(
    staged_private: &Path,
    staged_public: &Path,
    target_private: &Path,
    target_public: &Path,
    staging_dir: TempDir,
    overwrite: bool,
) -> Result<(), AppError> {
    let _guard = SSH_CONFIG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    validate_ssh_key_overwrite_target(target_private, overwrite)?;
    validate_ssh_key_overwrite_target(target_public, overwrite)?;

    let backup_dir = staging_dir.path().join("backup");
    if !backup_dir.exists() {
        create_private_dir(&backup_dir).map_err(|err| {
            AppError::io(
                "clone.ssh.keygen.install",
                format!(
                    "Failed to create SSH key backup directory '{}': {err}",
                    backup_dir.display()
                ),
                Some(backup_dir.display().to_string()),
            )
        })?;
    }
    let backup_private = backup_dir.join("backup.private");
    let backup_public = backup_dir.join("backup.public");
    if staged_private == backup_private
        || staged_private == backup_public
        || staged_public == backup_private
        || staged_public == backup_public
    {
        return Err(AppError::io(
            "clone.ssh.keygen.install",
            "Staged SSH key path collided with internal backup path; aborting overwrite to protect existing keys.",
            Some(backup_dir.display().to_string()),
        ));
    }
    let mut backed_up_private = false;
    let mut backed_up_public = false;

    if fs::symlink_metadata(target_private).is_ok() {
        fs::rename(target_private, &backup_private).map_err(|err| {
            AppError::io(
                "clone.ssh.keygen.install",
                format!(
                    "Failed to back up existing private key '{}' before overwrite: {err}",
                    target_private.display()
                ),
                Some(target_private.display().to_string()),
            )
        })?;
        backed_up_private = true;
    }

    if fs::symlink_metadata(target_public).is_ok() {
        if let Err(err) = fs::rename(target_public, &backup_public) {
            if backed_up_private {
                if let Err(rollback_err) = fs::rename(&backup_private, target_private) {
                    let retained_backup = staging_dir.keep().join("backup");
                    return Err(rollback_retained_backup_error(
                        &format!(
                            "Failed to back up existing public key '{}': {err}; restoring private key also failed: {rollback_err}",
                            target_public.display()
                        ),
                        &retained_backup,
                    ));
                }
            }
            return Err(AppError::io(
                "clone.ssh.keygen.install",
                format!(
                    "Failed to back up existing public key '{}' before overwrite: {err}",
                    target_public.display()
                ),
                Some(target_public.display().to_string()),
            ));
        }
        backed_up_public = true;
    }

    if let Err(err) = fs::rename(staged_private, target_private) {
        let mut rollback_failures = Vec::new();
        if backed_up_private {
            if let Err(rb) = fs::rename(&backup_private, target_private) {
                rollback_failures.push(format!("private key restore failed: {rb}"));
            }
        }
        if backed_up_public {
            if let Err(rb) = fs::rename(&backup_public, target_public) {
                rollback_failures.push(format!("public key restore failed: {rb}"));
            }
        }
        if !rollback_failures.is_empty() {
            let retained_backup = staging_dir.keep().join("backup");
            return Err(rollback_retained_backup_error(
                &format!(
                    "Failed to install new private key '{}': {err}; automatic rollback failed ({})",
                    target_private.display(),
                    rollback_failures.join("; ")
                ),
                &retained_backup,
            ));
        }
        return Err(AppError::io(
            "clone.ssh.keygen.install",
            format!(
                "Failed to install new private key '{}': {err}",
                target_private.display()
            ),
            Some(target_private.display().to_string()),
        ));
    }

    if let Err(err) = fs::rename(staged_public, target_public) {
        let mut rollback_failures = Vec::new();
        if let Err(rm_err) = fs::remove_file(target_private) {
            rollback_failures.push(format!("cleanup of newly installed private key failed: {rm_err}"));
        }
        if backed_up_private {
            if let Err(rb) = fs::rename(&backup_private, target_private) {
                rollback_failures.push(format!("private key restore failed: {rb}"));
            }
        }
        if backed_up_public {
            if let Err(rb) = fs::rename(&backup_public, target_public) {
                rollback_failures.push(format!("public key restore failed: {rb}"));
            }
        }
        if !rollback_failures.is_empty() {
            let retained_backup = staging_dir.keep().join("backup");
            return Err(rollback_retained_backup_error(
                &format!(
                    "Failed to install new public key '{}': {err}; automatic rollback failed ({})",
                    target_public.display(),
                    rollback_failures.join("; ")
                ),
                &retained_backup,
            ));
        }
        return Err(AppError::io(
            "clone.ssh.keygen.install",
            format!(
                "Failed to install new public key '{}': {err}",
                target_public.display()
            ),
            Some(target_public.display().to_string()),
        ));
    }

    set_ssh_key_permissions(target_private, target_public);
    Ok(())
}

fn rollback_retained_backup_error(reason: &str, retained_backup_dir: &Path) -> AppError {
    let dir_str = retained_backup_dir.display().to_string();
    AppError::new(
        ErrorCategory::Io,
        "clone.ssh.keygen.rollback_failed",
        "SSH Key Replacement Failed (Backup Preserved)",
        format!(
            "{reason}. Your previous SSH key backup was preserved in '{dir_str}' and was NOT deleted."
        ),
        TechnicalDetails::new().with_file_path(&dir_str),
        vec![RecoveryAction::CopyDiagnosticBundle],
        true,
    )
}

fn validate_ssh_key_name(name: &str) -> Result<(), AppError> {
    let trimmed_trailing = name.trim_end_matches(['.', ' ']);
    if name.is_empty()
        || name != trimmed_trailing
        || name.starts_with('.')
        || name.starts_with('-')
        || name.contains("..")
        || is_non_private_ssh_file(name)
        || is_non_private_ssh_file(trimmed_trailing)
        || name.eq_ignore_ascii_case("config.d")
        || is_windows_reserved_device_name(trimmed_trailing)
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(AppError::invalid_input(
            "clone.ssh.keygen.validate",
            format!(
                "Invalid SSH key filename '{name}'. Use ASCII letters, digits, '_', '-', or '.' (no trailing dots, reserved device names, or SSH metadata files such as 'config', 'config.d', 'authorized_keys', or 'known_hosts')."
            ),
        ));
    }
    Ok(())
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn resolve_ssh_keygen_executable() -> Option<PathBuf> {
    if let Some(found) = find_executable_on_path("ssh-keygen") {
        return Some(found);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(sys_root) = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()) {
            let candidate = PathBuf::from(sys_root)
                .join("System32")
                .join("OpenSSH")
                .join("ssh-keygen.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(git_exe) = find_executable_on_path("git") {
            if let Some(git_root) = git_exe.parent().and_then(Path::parent) {
                let candidate = git_root.join("usr").join("bin").join("ssh-keygen.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

fn ensure_ssh_dir_exists(ssh_dir: &Path, stage: &str) -> Result<(), AppError> {
    if !ssh_dir.exists() {
        fs::create_dir_all(ssh_dir).map_err(|err| {
            AppError::io(
                stage,
                format!("Failed to create SSH directory '{}': {err}", ssh_dir.display()),
                Some(ssh_dir.display().to_string()),
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(ssh_dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

fn set_ssh_key_permissions(private_path: &Path, public_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(private_path, fs::Permissions::from_mode(0o600));
        let _ = fs::set_permissions(public_path, fs::Permissions::from_mode(0o644));
    }
    #[cfg(not(unix))]
    {
        let _ = (private_path, public_path);
    }
}

/// Non-destructively creates or updates a `Host` block in `~/.ssh/config`, preserving all
/// existing entries, comments, and unrelated blocks.
pub fn setup_ssh_config_host(
    request: &SetupSshConfigRequest,
) -> Result<SetupSshConfigResult, AppError> {
    let ssh_dir = resolve_default_ssh_dir()?;
    setup_ssh_config_host_in_dir(&ssh_dir, request)
}

/// Testable implementation of [`setup_ssh_config_host`] operating on an explicit `ssh_dir`.
pub fn setup_ssh_config_host_in_dir(
    ssh_dir: &Path,
    request: &SetupSshConfigRequest,
) -> Result<SetupSshConfigResult, AppError> {
    let host = request.host.trim();
    validate_ssh_config_token(host, "host", "clone.ssh.config.validate")?;

    let host_alias = request
        .host_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(host);
    validate_ssh_config_token(host_alias, "host alias", "clone.ssh.config.validate")?;

    let user = request
        .user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("git");
    validate_ssh_config_token(user, "SSH user", "clone.ssh.config.validate")?;

    let raw_identity = request.identity_file.trim();
    if raw_identity.is_empty() || raw_identity.chars().any(char::is_control) {
        return Err(AppError::invalid_input(
            "clone.ssh.config.validate",
            "SSH identity file path must not be empty or contain control characters.",
        ));
    }

    ensure_ssh_dir_exists(ssh_dir, "clone.ssh.config.dir")?;
    let config_path = ssh_dir.join("config");
    let formatted_identity = format_ssh_identity_file(ssh_dir, raw_identity);

    // Serialize read-modify-write so concurrent setup calls never drop another host entry.
    let _guard = SSH_CONFIG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let existing_content = match fs::read_to_string(&config_path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(AppError::io(
                "clone.ssh.config.read",
                format!(
                    "Failed to read SSH config '{}': {err}",
                    config_path.display()
                ),
                Some(config_path.display().to_string()),
            ));
        }
    };

    let (updated_content, status) = upsert_ssh_config_host_block(
        existing_content.as_deref().unwrap_or(""),
        host_alias,
        host,
        user,
        request.port,
        &formatted_identity,
        request.identities_only,
        request.replace_existing_identity,
    );

    if status != SshConfigUpdateStatus::AlreadyConfigured {
        write_text_atomic_in_ssh_dir(&config_path, &updated_content)?;
    }

    Ok(SetupSshConfigResult {
        config_path: config_path.display().to_string(),
        host: host_alias.to_string(),
        identity_file: formatted_identity,
        status,
    })
}

fn validate_ssh_config_token(value: &str, label: &str, stage: &str) -> Result<(), AppError> {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '*' | '?' | '"' | '\''))
    {
        return Err(AppError::invalid_input(
            stage,
            format!("Invalid {label} '{value}' for ~/.ssh/config."),
        ));
    }
    Ok(())
}

fn format_ssh_identity_file(ssh_dir: &Path, raw_identity: &str) -> String {
    let id_path = Path::new(raw_identity);
    let formatted = if let Ok(rel) = id_path.strip_prefix(ssh_dir) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            format!("~/.ssh/{rel_str}")
        } else {
            raw_identity.replace('\\', "/")
        }
    } else {
        raw_identity.replace('\\', "/")
    };

    if formatted.contains(' ') {
        format!("\"{formatted}\"")
    } else {
        formatted
    }
}

/// Pure non-destructive `~/.ssh/config` host-block updater.
///
/// - Preserves all comments, blank lines, global preamble directives, and unrelated `Host`/`Match`
///   blocks untouched.
/// - If an exact single-host `Host <host_alias>` block already exists, updates only the managed
///   directives inside that block (or returns [`SshConfigUpdateStatus::AlreadyConfigured`] if already
///   matching).
/// - Otherwise inserts the new block right before the first catch-all `Host *` block (so OpenSSH
///   first-match precedence applies) or appends it at the end of the file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_ssh_config_host_block(
    existing: &str,
    host_alias: &str,
    hostname: &str,
    user: &str,
    port: Option<u16>,
    identity_file: &str,
    identities_only: bool,
    replace_existing_identity: bool,
) -> (String, SshConfigUpdateStatus) {
    let newline = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines: Vec<String> = if existing.is_empty() {
        Vec::new()
    } else {
        existing
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect()
    };

    // Strip a single trailing empty element produced by a trailing newline.
    let mut lines = lines;
    if existing.ends_with('\n') && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // Locate block header indices (`Host ...` or `Match ...`).
    let mut block_starts: Vec<(usize, bool, Vec<String>)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if let Some((directive, value)) = split_ssh_config_directive(line) {
            if directive.eq_ignore_ascii_case("host") {
                let patterns: Vec<String> = value
                    .split_whitespace()
                    .map(ToOwned::to_owned)
                    .collect();
                block_starts.push((idx, true, patterns));
            } else if directive.eq_ignore_ascii_case("match") {
                block_starts.push((idx, false, Vec::new()));
            }
        }
    }

    // Check for an existing exact single-host `Host <host_alias>` block.
    let mut exact_block_pos: Option<(usize, usize)> = None;
    let mut first_wildcard_pos: Option<usize> = None;

    for (b_idx, (start, is_host, patterns)) in block_starts.iter().enumerate() {
        let end = block_starts
            .get(b_idx + 1)
            .map_or(lines.len(), |(next_start, _, _)| *next_start);
        if *is_host {
            if patterns.len() == 1 && patterns[0].eq_ignore_ascii_case(host_alias) {
                exact_block_pos = Some((*start, end));
                break;
            }
            if first_wildcard_pos.is_none() && patterns.iter().any(|p| p == "*") {
                first_wildcard_pos = Some(*start);
            }
        }
    }

    if let Some((start, end)) = exact_block_pos {
        let mut block_lines = lines[start..end].to_vec();
        // Keep trailing blank lines outside the managed insertions so formatting stays clean.
        let mut trailing_blanks = Vec::new();
        while block_lines.last().is_some_and(|l| l.trim().is_empty()) {
            trailing_blanks.push(block_lines.pop().unwrap_or_default());
        }
        trailing_blanks.reverse();

        let mut changed = false;
        changed |= upsert_block_directive(&mut block_lines, "HostName", hostname, false);
        changed |= upsert_block_directive(&mut block_lines, "User", user, false);
        if let Some(p) = port {
            changed |= upsert_block_directive(
                &mut block_lines,
                "Port",
                &p.to_string(),
                replace_existing_identity,
            );
        }
        changed |= upsert_identity_file_directive(
            &mut block_lines,
            identity_file,
            replace_existing_identity,
        );
        if identities_only {
            changed |= upsert_block_directive(&mut block_lines, "IdentitiesOnly", "yes", false);
        }

        if !changed {
            return (existing.to_string(), SshConfigUpdateStatus::AlreadyConfigured);
        }

        block_lines.extend(trailing_blanks);
        let mut out_lines = Vec::with_capacity(lines.len() + 6);
        out_lines.extend_from_slice(&lines[..start]);
        out_lines.extend(block_lines);
        out_lines.extend_from_slice(&lines[end..]);

        let mut joined = out_lines.join(newline);
        joined.push_str(newline);
        return (joined, SshConfigUpdateStatus::Updated);
    }

    // Build a new Host block.
    let mut new_block = vec![
        "# Added by GitQuay".to_string(),
        format!("Host {host_alias}"),
        format!("    HostName {hostname}"),
        format!("    User {user}"),
    ];
    if let Some(p) = port {
        new_block.push(format!("    Port {p}"));
    }
    new_block.push(format!("    IdentityFile {identity_file}"));
    if identities_only {
        new_block.push("    IdentitiesOnly yes".to_string());
    }

    let mut out_lines = Vec::with_capacity(lines.len() + new_block.len() + 2);
    if let Some(wildcard_idx) = first_wildcard_pos {
        out_lines.extend_from_slice(&lines[..wildcard_idx]);
        if !out_lines.is_empty() && !out_lines.last().is_some_and(|l| l.trim().is_empty()) {
            out_lines.push(String::new());
        }
        out_lines.extend(new_block);
        out_lines.push(String::new());
        out_lines.extend_from_slice(&lines[wildcard_idx..]);
    } else {
        out_lines.extend_from_slice(&lines);
        if !out_lines.is_empty() && !out_lines.last().is_some_and(|l| l.trim().is_empty()) {
            out_lines.push(String::new());
        }
        out_lines.extend(new_block);
    }

    let mut joined = out_lines.join(newline);
    joined.push_str(newline);
    (joined, SshConfigUpdateStatus::Created)
}

fn upsert_identity_file_directive(
    block_lines: &mut Vec<String>,
    desired_identity: &str,
    replace_existing: bool,
) -> bool {
    let desired_norm = normalize_ssh_config_value(desired_identity);
    let mut existing_indices = Vec::new();
    let mut already_present = false;

    for (idx, line) in block_lines.iter().enumerate().skip(1) {
        if let Some((directive, value)) = split_ssh_config_directive(line) {
            if directive.eq_ignore_ascii_case("identityfile") {
                existing_indices.push(idx);
                if normalize_ssh_config_value(value) == desired_norm {
                    already_present = true;
                }
            }
        }
    }

    if !replace_existing {
        if already_present {
            return false;
        }
        block_lines.push(format!("    IdentityFile {desired_identity}"));
        return true;
    }

    // Explicit replacement mode: keep a single IdentityFile line set to `desired_identity`.
    if existing_indices.len() == 1 && already_present {
        return false;
    }

    if let Some(&first_idx) = existing_indices.first() {
        let indent: String = block_lines[first_idx]
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        let indent = if indent.is_empty() {
            "    ".to_string()
        } else {
            indent
        };
        block_lines[first_idx] = format!("{indent}IdentityFile {desired_identity}");
        // Remove any extra IdentityFile lines in reverse order so indices stay valid.
        for &extra_idx in existing_indices.iter().skip(1).rev() {
            block_lines.remove(extra_idx);
        }
        true
    } else {
        block_lines.push(format!("    IdentityFile {desired_identity}"));
        true
    }
}

fn upsert_block_directive(
    block_lines: &mut Vec<String>,
    key: &str,
    desired_value: &str,
    replace_if_different: bool,
) -> bool {
    for line in block_lines.iter_mut().skip(1) {
        if let Some((directive, value)) = split_ssh_config_directive(line) {
            if directive.eq_ignore_ascii_case(key) {
                if normalize_ssh_config_value(value) == normalize_ssh_config_value(desired_value) {
                    return false;
                }
                if replace_if_different {
                    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    let indent = if indent.is_empty() {
                        "    ".to_string()
                    } else {
                        indent
                    };
                    *line = format!("{indent}{key} {desired_value}");
                    return true;
                }
                return false;
            }
        }
    }

    block_lines.push(format!("    {key} {desired_value}"));
    true
}

fn normalize_ssh_config_value(val: &str) -> String {
    val.trim().trim_matches('"').replace('\\', "/")
}

fn split_ssh_config_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let split_pos = trimmed.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = &trimmed[..split_pos];
    let rest = trimmed[split_pos..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    if key.is_empty() || rest.is_empty() {
        return None;
    }
    Some((key, rest.trim()))
}

fn find_host_identity_file_in_ssh_config(content: &str, target_host: &str) -> Option<String> {
    let mut in_matching_host = false;
    for line in content.lines() {
        let Some((directive, value)) = split_ssh_config_directive(line) else {
            continue;
        };
        if directive.eq_ignore_ascii_case("host") {
            let patterns: Vec<&str> = value.split_whitespace().collect();
            in_matching_host = patterns
                .iter()
                .any(|p| p.eq_ignore_ascii_case(target_host));
        } else if directive.eq_ignore_ascii_case("match") {
            in_matching_host = false;
        } else if in_matching_host && directive.eq_ignore_ascii_case("identityfile") {
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

fn write_text_atomic_in_ssh_dir(path: &Path, content: &str) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::io(
            "clone.ssh.config.write",
            format!("SSH config path '{}' has no parent directory.", path.display()),
            Some(path.display().to_string()),
        )
    })?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|err| {
        AppError::io(
            "clone.ssh.config.write",
            format!("Failed to create temporary SSH config file: {err}"),
            Some(parent.display().to_string()),
        )
    })?;
    std::io::Write::write_all(&mut tmp, content.as_bytes()).map_err(|err| {
        AppError::io(
            "clone.ssh.config.write",
            format!("Failed to write temporary SSH config file: {err}"),
            Some(path.display().to_string()),
        )
    })?;
    tmp.as_file().sync_all().map_err(|err| {
        AppError::io(
            "clone.ssh.config.write",
            format!("Failed to sync temporary SSH config file: {err}"),
            Some(path.display().to_string()),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600));
    }
    tmp.persist(path).map_err(|err| {
        AppError::io(
            "clone.ssh.config.write",
            format!(
                "Failed to persist SSH config '{}': {}",
                path.display(),
                err.error
            ),
            Some(path.display().to_string()),
        )
    })?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Remote Branch Listing (`git ls-remote`) & Smart Project Root Detection
// ---------------------------------------------------------------------------

/// Lists remote branches for `request.url` via `git ls-remote --symref`, identifying the
/// remote's default `HEAD` branch when advertised.
pub async fn list_remote_branches(
    git: &GitRunner,
    request: &ListRemoteBranchesRequest,
    cancel: Option<CancellationToken>,
) -> Result<ListRemoteBranchesResponse, AppError> {
    let url = validate_clone_url_arg(&request.url, "clone.ls_remote.validate")?;
    let parsed_hint = parse_clone_url(&url).ok();
    let ssh_public_url = parsed_hint
        .as_ref()
        .and_then(|p| p.ssh_settings_url.clone());

    let mut cmd = GitCommand::new("ls-remote")
        .args(["--symref", "--", &url, "HEAD", "refs/heads/*"])
        .stage("clone.ls_remote")
        .ssh_public_url(ssh_public_url)
        .maybe_cancel_token(cancel);
    cmd = apply_optional_ssh_key_override(cmd, request.ssh_key_path.as_deref())?;

    let output = git.run(cmd).await?;
    let (default_branch, branches) = parse_ls_remote_branches(&output.stdout_str());

    Ok(ListRemoteBranchesResponse {
        url,
        default_branch,
        branches,
    })
}

/// Parses stdout from `git ls-remote --symref -- <url> HEAD refs/heads/*`.
pub(crate) fn parse_ls_remote_branches(stdout: &str) -> (Option<String>, Vec<RemoteBranchInfo>) {
    let mut default_branch: Option<String> = None;
    let mut raw_branches: Vec<(String, String, String)> = Vec::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Example: `ref: refs/heads/main\tHEAD`
        if let Some(after_ref) = trimmed.strip_prefix("ref:") {
            let mut parts = after_ref.split_whitespace();
            if let (Some(target_ref), Some("HEAD")) = (parts.next(), parts.next()) {
                if let Some(branch) = target_ref.strip_prefix("refs/heads/") {
                    default_branch = Some(branch.to_string());
                }
            }
            continue;
        }

        let mut parts = trimmed.split_whitespace();
        let (Some(oid), Some(refname)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            raw_branches.push((name.to_string(), refname.to_string(), oid.to_string()));
        }
    }

    let mut branches: Vec<RemoteBranchInfo> = raw_branches
        .into_iter()
        .map(|(name, refname, oid)| {
            let is_default = default_branch.as_deref() == Some(name.as_str());
            RemoteBranchInfo {
                name,
                refname,
                oid,
                is_default,
            }
        })
        .collect();

    // Put the default branch first, then sort remaining branches alphabetically.
    branches.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.cmp(&b.name))
    });

    (default_branch, branches)
}

/// Inspects a remote branch's file tree via shallow blobless `git fetch` + `git ls-tree -r -z`
/// and runs every registered [`EngineAdapter`] to discover candidate project roots (such as
/// Unreal `.uproject` files and the fallback repository root) before running the full clone.
pub async fn detect_clone_project_roots(
    git: &GitRunner,
    adapter_registry: &AdapterRegistry,
    request: &DetectProjectRootsRequest,
    cancel: Option<CancellationToken>,
) -> Result<DetectProjectRootsResponse, AppError> {
    let url = validate_clone_url_arg(&request.url, "clone.detect_roots.validate")?;
    let parsed_hint = parse_clone_url(&url).ok();
    let ssh_public_url = parsed_hint
        .as_ref()
        .and_then(|p| p.ssh_settings_url.clone());

    let repo_name = request
        .repo_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| parsed_hint.as_ref().map(|p| p.repo_name.clone()))
        .unwrap_or_else(|| "Repository".to_string());

    let target_branch = match request
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(br) => {
            if br.starts_with('-') || br.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(AppError::invalid_input(
                    "clone.detect_roots.branch",
                    format!("Invalid branch name '{br}'."),
                ));
            }
            Some(br.to_string())
        }
        None => {
            let remote = list_remote_branches(
                git,
                &ListRemoteBranchesRequest {
                    url: url.clone(),
                    ssh_key_path: request.ssh_key_path.clone(),
                },
                cancel.clone(),
            )
            .await?;
            remote
                .default_branch
                .or_else(|| remote.branches.first().map(|b| b.name.clone()))
        }
    };

    // Empty remote repository (no commits/branches yet): return the Generic repo-root candidate.
    let Some(branch_name) = target_branch else {
        let candidates = build_project_root_candidates(adapter_registry, &repo_name, &[]);
        return Ok(DetectProjectRootsResponse {
            url,
            branch: None,
            candidates,
            inspected_file_count: 0,
            used_blobless_filter: false,
        });
    };

    let temp_bare = TempDir::new().map_err(|err| {
        AppError::io(
            "clone.detect_roots.tempdir",
            format!("Failed to create temporary directory for tree inspection: {err}"),
            None,
        )
    })?;
    let bare_path = temp_bare.path();

    git.run(
        GitCommand::new("init")
            .cwd(bare_path)
            .arg("--bare")
            .stage("clone.detect_roots.init")
            .maybe_cancel_token(cancel.clone()),
    )
    .await?;

    let refspec = format!("refs/heads/{branch_name}");
    let mut blobless_cmd = GitCommand::new("fetch")
        .cwd(bare_path)
        .args(["--depth=1", "--filter=blob:none", "--no-tags", "--", &url, &refspec])
        .stage("clone.detect_roots.fetch")
        .ssh_public_url(ssh_public_url.clone())
        .maybe_cancel_token(cancel.clone());
    blobless_cmd = apply_optional_ssh_key_override(blobless_cmd, request.ssh_key_path.as_deref())?;

    let (filter_requested_ok, server_ignored_filter) = match git.run(blobless_cmd).await {
        Ok(out) => {
            let stderr_lower = out.error_stderr.to_ascii_lowercase();
            let ignored = stderr_lower.contains("filtering not recognized")
                || stderr_lower.contains("does not support")
                || stderr_lower.contains("ignoring --filter");
            (true, ignored)
        }
        Err(err)
            if err.category != ErrorCategory::Cancelled
                && err.category != ErrorCategory::GitAuthSsh
                && err.category != ErrorCategory::GitAuthHttps =>
        {
            // Fallback for remotes/servers that do not advertise `uploadpack.allowFilter`.
            let mut fallback_cmd = GitCommand::new("fetch")
                .cwd(bare_path)
                .args(["--depth=1", "--no-tags", "--", &url, &refspec])
                .stage("clone.detect_roots.fetch")
                .ssh_public_url(ssh_public_url)
                .maybe_cancel_token(cancel.clone());
            fallback_cmd =
                apply_optional_ssh_key_override(fallback_cmd, request.ssh_key_path.as_deref())?;
            git.run(fallback_cmd).await?;
            (false, false)
        }
        Err(err) => return Err(err),
    };

    let ls_tree = git
        .run(
            GitCommand::new("ls-tree")
                .cwd(bare_path)
                .args(["-r", "-z", "--name-only", "FETCH_HEAD"])
                .stage("clone.detect_roots.ls_tree")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;

    let tree_paths = parse_ls_tree_name_only_z(&ls_tree.stdout);
    let inspected_file_count = u32::try_from(tree_paths.len()).unwrap_or(u32::MAX);

    // Determine truthfully whether the remote actually honored `--filter=blob:none`:
    // when files exist in the tree, a genuinely blobless fetch leaves `?`-prefixed missing blobs.
    let used_blobless_filter = if !filter_requested_ok || server_ignored_filter {
        false
    } else if inspected_file_count == 0 {
        true
    } else {
        git.run(
            GitCommand::new("rev-list")
                .cwd(bare_path)
                .args(["--objects", "--missing=print", "FETCH_HEAD"])
                .stage("clone.detect_roots.verify_filter")
                .maybe_cancel_token(cancel),
        )
        .await
        .map(|out| out.stdout_str().lines().any(|line| line.starts_with('?')))
        .unwrap_or(false)
    };

    let candidates = build_project_root_candidates(adapter_registry, &repo_name, &tree_paths);

    Ok(DetectProjectRootsResponse {
        url,
        branch: Some(branch_name),
        candidates,
        inspected_file_count,
        used_blobless_filter,
    })
}

/// Parses raw stdout bytes from `git ls-tree -r -z --name-only <tree-ish>`.
pub(crate) fn parse_ls_tree_name_only_z(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|tok| !tok.is_empty())
        .map(|tok| String::from_utf8_lossy(tok).into_owned())
        .collect()
}

/// Runs registered adapters' tree-based detection and formats prioritized [`ProjectRootCandidate`]s.
pub fn build_project_root_candidates(
    adapter_registry: &AdapterRegistry,
    repo_name: &str,
    tree_paths: &[String],
) -> Vec<ProjectRootCandidate> {
    let detected = adapter_registry.detect_all_from_tree(repo_name, tree_paths);
    detected
        .into_iter()
        .enumerate()
        .map(|(idx, (adapter, proj))| ProjectRootCandidate {
            adapter_id: proj.adapter_id,
            adapter_display_name: adapter.display_name().to_string(),
            project_name: proj.project_name,
            project_root: proj.project_root,
            project_file: proj.project_file,
            is_recommended: idx == 0,
            metadata: proj.metadata,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 4. Cancellable Clone with Real-Time Progress Events
// ---------------------------------------------------------------------------

/// Executes a cancellable `git clone --progress` operation without post-clone registration.
///
/// See [`clone_repository_with_post_hook`] for running post-clone project registration inside
/// the same single-terminal-event lifecycle.
pub async fn clone_repository(
    git: &GitRunner,
    adapter_registry: &AdapterRegistry,
    clone_manager: &Arc<CloneManager>,
    request: &CloneRepositoryRequest,
    progress_sink: Option<CloneProgressSink>,
) -> Result<CloneRepositoryResult, AppError> {
    clone_repository_with_post_hook(
        git,
        adapter_registry,
        clone_manager,
        request,
        progress_sink,
        |_repo_path, _detected| async { Ok(None) },
    )
    .await
}

/// Executes a cancellable `git clone --progress` operation plus an optional post-publish hook
/// (such as project registration in `DesktopServices`) inside one unified lifecycle that guarantees
/// **exactly one** terminal [`CloneProgressEvent`] (`Completed`, `Cancelled`, or `Failed`).
///
/// Safety guarantees:
/// - Validates URL (rejecting embedded secrets), destination, branch, depth, identity (`user.name`
///   / `user.email`), SSH key override, `adapter_id`, and `project_file` BEFORE starting Git.
/// - Atomically reserves both `clone_id` and normalized `destination_dir` in [`CloneManager`].
/// - Clones into an exclusively owned staging directory and publishes to `destination_dir` only
///   after transfer, repo-local identity configuration, and project resolution succeed — so cancel
///   or failure cleanup can NEVER delete unrelated files or a concurrent winning clone.
/// - If `post_hook` fails AFTER the repository was published to `destination_dir`, preserves the
///   cloned directory and surfaces its path in the returned [`AppError`] for recovery without recloning.
pub async fn clone_repository_with_post_hook<F, Fut>(
    git: &GitRunner,
    adapter_registry: &AdapterRegistry,
    clone_manager: &Arc<CloneManager>,
    request: &CloneRepositoryRequest,
    progress_sink: Option<CloneProgressSink>,
    post_hook: F,
) -> Result<CloneRepositoryResult, AppError>
where
    F: FnOnce(PathBuf, Option<DetectedProject>) -> Fut,
    Fut: Future<Output = Result<Option<String>, AppError>>,
{
    // --- Upfront validation (before reserving destination or running Git) ---
    let url = validate_clone_url_arg(&request.url, "clone.validate.url")?;
    let parsed_hint = parse_clone_url(&url).ok();
    let ssh_public_url = parsed_hint
        .as_ref()
        .and_then(|p| p.ssh_settings_url.clone());

    let dest_raw = request.destination_dir.trim();
    if dest_raw.is_empty() || dest_raw.chars().any(char::is_control) {
        return Err(AppError::invalid_input(
            "clone.validate.destination",
            "Destination directory must not be empty or contain control characters.",
        ));
    }
    let raw_dest_path = PathBuf::from(dest_raw);
    let dest_path = std::path::absolute(&raw_dest_path).unwrap_or(raw_dest_path);

    let validated_branch = match request
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(branch) => {
            if branch.starts_with('-')
                || branch.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(AppError::invalid_input(
                    "clone.validate.branch",
                    format!("Invalid branch name '{branch}'."),
                ));
            }
            Some(branch.to_string())
        }
        None => None,
    };

    if let Some(depth) = request.depth {
        if depth == 0 {
            return Err(AppError::invalid_input(
                "clone.validate.depth",
                "Shallow clone depth must be at least 1.",
            ));
        }
    }

    let validated_user_name = match request
        .user_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => {
            if name.chars().any(char::is_control) {
                return Err(AppError::invalid_input(
                    "clone.validate.user_name",
                    "Git user.name must not contain control characters.",
                ));
            }
            Some(name.to_string())
        }
        None => None,
    };

    let validated_user_email = match request
        .user_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(email) => {
            if email.chars().any(char::is_control) {
                return Err(AppError::invalid_input(
                    "clone.validate.user_email",
                    "Git user.email must not contain control characters.",
                ));
            }
            Some(email.to_string())
        }
        None => None,
    };

    let validated_adapter_id = match request
        .adapter_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => {
            if adapter_registry.get(id).is_none() {
                return Err(AppError::invalid_input(
                    "clone.validate.adapter_id",
                    format!("Unknown engine adapter '{id}'."),
                ));
            }
            Some(id.to_string())
        }
        None => None,
    };

    let validated_project_file = match request
        .project_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(pf) => Some(validate_repo_relative_path(
            pf,
            "clone.validate.project_file",
        )?),
        None => None,
    };

    // Validate SSH key override syntax upfront before reserving or spawning Git.
    let _ = apply_optional_ssh_key_override(
        GitCommand::new("clone"),
        request.ssh_key_path.as_deref(),
    )?;

    // --- Atomically reserve BOTH clone_id and destination_dir ---
    let (clone_id, cancel_token, _reg_guard) =
        clone_manager.register(request.clone_id.as_deref(), &dest_path)?;

    emit_clone_event(
        &progress_sink,
        CloneProgressEvent {
            clone_id: clone_id.clone(),
            stage: CloneStage::Preparing,
            progress: None,
            message: Some(format!("Preparing to clone into '{}'", dest_path.display())),
        },
    );

    let outcome = execute_reserved_clone(
        git,
        adapter_registry,
        clone_manager,
        &clone_id,
        &url,
        ssh_public_url,
        &dest_path,
        validated_branch.as_deref(),
        request.depth,
        validated_user_name.as_deref(),
        validated_user_email.as_deref(),
        request.ssh_key_path.as_deref(),
        validated_adapter_id.as_deref(),
        validated_project_file.as_deref(),
        cancel_token,
        &progress_sink,
        post_hook,
    )
    .await;

    match outcome {
        Ok(result) => {
            emit_clone_event(
                &progress_sink,
                CloneProgressEvent {
                    clone_id: clone_id.clone(),
                    stage: CloneStage::Completed,
                    progress: None,
                    message: Some("Clone completed.".to_string()),
                },
            );
            Ok(result)
        }
        Err(err) => {
            let (stage, message) = if err.category == ErrorCategory::Cancelled {
                (CloneStage::Cancelled, "Clone was cancelled.".to_string())
            } else {
                (CloneStage::Failed, err.message.clone())
            };
            emit_clone_event(
                &progress_sink,
                CloneProgressEvent {
                    clone_id: clone_id.clone(),
                    stage,
                    progress: None,
                    message: Some(message),
                },
            );
            Err(err)
        }
    }
}

/// RAII guard owning an exclusive temporary clone staging directory.
///
/// Drops and recursively deletes ONLY this staging directory on cancellation or error,
/// never touching `destination_dir` or any files not owned by this clone attempt.
struct StagingDirGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingDirGuard {
    fn create_for(dest_path: &Path, dest_preexisted: bool, clone_id: &str) -> Result<Self, AppError> {
        let seq = CLONE_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_id: String = clone_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(32)
            .collect();
        let dir_name = format!(".gitquay-clone-{safe_id}-{seq}");

        // When `dest_path` already exists (an empty directory selected by the user), always stage
        // inside `dest_path` with restrictive permissions (`0700` on Unix; inherits `dest_path`'s
        // Windows ACLs). This keeps `dest_path` in place during both staging and publication so
        // its mode bits, explicit Windows ACLs, and directory identity are never dropped.
        if dest_preexisted {
            let inside = dest_path.join(&dir_name);
            create_private_dir(&inside).map_err(|err| {
                AppError::io(
                    "clone.staging.create",
                    format!(
                        "Failed to create temporary clone staging directory '{}': {err}",
                        inside.display()
                    ),
                    Some(inside.display().to_string()),
                )
            })?;
            return Ok(Self {
                path: inside,
                armed: true,
            });
        }

        if let Some(parent) = dest_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let candidate = parent.join(&dir_name);
            if create_private_dir(&candidate).is_ok() {
                return Ok(Self {
                    path: candidate,
                    armed: true,
                });
            }
        }

        Err(AppError::io(
            "clone.staging.create",
            format!(
                "Failed to create temporary clone staging directory near '{}'.",
                dest_path.display()
            ),
            Some(dest_path.display().to_string()),
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if self.armed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_reserved_clone<F, Fut>(
    git: &GitRunner,
    adapter_registry: &AdapterRegistry,
    clone_manager: &CloneManager,
    clone_id: &str,
    url: &str,
    ssh_public_url: Option<String>,
    dest_path: &Path,
    branch: Option<&str>,
    depth: Option<u32>,
    user_name: Option<&str>,
    user_email: Option<&str>,
    ssh_key_path: Option<&str>,
    explicit_adapter_id: Option<&str>,
    validated_project_file: Option<&str>,
    cancel_token: CancellationToken,
    progress_sink: &Option<CloneProgressSink>,
    post_hook: F,
) -> Result<CloneRepositoryResult, AppError>
where
    F: FnOnce(PathBuf, Option<DetectedProject>) -> Fut,
    Fut: Future<Output = Result<Option<String>, AppError>>,
{
    let dest_preexisted = dest_path.exists();
    if dest_preexisted {
        if !dest_path.is_dir() {
            return Err(AppError::invalid_input(
                "clone.validate.destination",
                format!(
                    "Destination '{}' already exists and is not a directory.",
                    dest_path.display()
                ),
            ));
        }
        let mut entries = fs::read_dir(dest_path).map_err(|err| {
            AppError::io(
                "clone.validate.destination",
                format!(
                    "Failed to inspect destination directory '{}': {err}",
                    dest_path.display()
                ),
                Some(dest_path.display().to_string()),
            )
        })?;
        if entries.next().is_some() {
            return Err(AppError::invalid_input(
                "clone.validate.destination_not_empty",
                format!(
                    "Destination directory '{}' is not empty. Choose a new or empty folder.",
                    dest_path.display()
                ),
            ));
        }
    } else if let Some(parent) = dest_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| {
            AppError::io(
                "clone.validate.parent_dir",
                format!(
                    "Failed to create parent directory '{}': {err}",
                    parent.display()
                ),
                Some(parent.display().to_string()),
            )
        })?;
    }

    let mut staging = StagingDirGuard::create_for(dest_path, dest_preexisted, clone_id)?;
    let staging_path = staging.path().to_path_buf();

    let progress_counter = Arc::new(AtomicU64::new(0));
    let on_progress: ProgressCallback = {
        let sink = progress_sink.clone();
        let cid = clone_id.to_string();
        let counter = Arc::clone(&progress_counter);
        Arc::new(move |gp: GitProgress| {
            counter.fetch_add(1, Ordering::Relaxed);
            emit_clone_event(
                &sink,
                CloneProgressEvent {
                    clone_id: cid.clone(),
                    stage: CloneStage::Cloning,
                    progress: Some(gp),
                    message: None,
                },
            );
        })
    };

    let mut cmd = GitCommand::new("clone")
        .arg("--progress")
        .stage("clone.execute")
        .ssh_public_url(ssh_public_url)
        .on_progress(on_progress)
        .cancel_token(cancel_token.clone());

    if let Some(br) = branch {
        cmd = cmd.args(["--branch", br]);
    }
    if let Some(d) = depth {
        cmd = cmd.args(["--depth", &d.to_string()]);
    }
    cmd = apply_optional_ssh_key_override(cmd, ssh_key_path)?;
    cmd = cmd.args(["--", url, &staging_path.to_string_lossy()]);

    emit_clone_event(
        progress_sink,
        CloneProgressEvent {
            clone_id: clone_id.to_string(),
            stage: CloneStage::Cloning,
            progress: None,
            message: Some("Cloning repository...".to_string()),
        },
    );

    git.run(cmd).await?;

    // Configure repo-local Git identity inside staging BEFORE publishing (NEVER ~/.gitconfig).
    emit_clone_event(
        progress_sink,
        CloneProgressEvent {
            clone_id: clone_id.to_string(),
            stage: CloneStage::Configuring,
            progress: None,
            message: Some("Configuring repository...".to_string()),
        },
    );

    if let Some(name) = user_name {
        git.run(
            GitCommand::new("config")
                .cwd(&staging_path)
                .args(["--local", "user.name", name])
                .stage("clone.config.user_name")
                .cancel_token(cancel_token.clone()),
        )
        .await?;
    }

    if let Some(email) = user_email {
        git.run(
            GitCommand::new("config")
                .cwd(&staging_path)
                .args(["--local", "user.email", email])
                .stage("clone.config.user_email")
                .cancel_token(cancel_token.clone()),
        )
        .await?;
    }

    emit_clone_event(
        progress_sink,
        CloneProgressEvent {
            clone_id: clone_id.to_string(),
            stage: CloneStage::DetectingProject,
            progress: None,
            message: Some("Detecting project configuration...".to_string()),
        },
    );

    let status = git.status(&staging_path, Some(cancel_token.clone())).await?;

    let detected_project = resolve_cloned_project(
        adapter_registry,
        &staging_path,
        dest_path,
        explicit_adapter_id,
        validated_project_file,
    )?;

    // Atomically lock out further cancellation requests before publishing and registering.
    // If `cancel_clone` already ran, this fails cleanly with Cancelled and drops `staging`.
    clone_manager.begin_non_cancellable_finalization(clone_id)?;

    // Publish staging directory -> destination directory with OS atomic no-clobber / rollback.
    // If publication rollback itself failed, disarm `staging` so the staged checkout is retained
    // on disk at the path surfaced in the error.
    if let Err(err) = publish_staged_clone(&staging_path, dest_path, dest_preexisted) {
        if err.stage == "clone.publish.rollback_failed" {
            staging.disarm();
        }
        return Err(err);
    }
    staging.disarm();

    let registered_project_id = post_hook(dest_path.to_path_buf(), detected_project.clone()).await?;

    let progress_events_count =
        u32::try_from(progress_counter.load(Ordering::Relaxed)).unwrap_or(u32::MAX);

    Ok(CloneRepositoryResult {
        clone_id: clone_id.to_string(),
        repo_path: dest_path.display().to_string(),
        branch: status.branch.head,
        head_oid: status.branch.oid,
        detected_project,
        registered_project_id,
        progress_events_count,
    })
}

fn resolve_cloned_project(
    adapter_registry: &AdapterRegistry,
    inspect_dir: &Path,
    final_repo_path: &Path,
    explicit_adapter_id: Option<&str>,
    validated_project_file: Option<&str>,
) -> Result<Option<DetectedProject>, AppError> {
    if let Some(rel_pf) = validated_project_file {
        let staged_pf = inspect_dir.join(rel_pf);
        let meta = fs::symlink_metadata(&staged_pf).map_err(|_| {
            AppError::invalid_input(
                "clone.project_file_missing",
                format!(
                    "Selected project descriptor '{rel_pf}' was not found after checkout in '{}'.",
                    final_repo_path.display()
                ),
            )
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(AppError::invalid_input(
                "clone.project_file_missing",
                format!("Selected project descriptor '{rel_pf}' is not a regular file."),
            ));
        }

        let is_uproject = Path::new(rel_pf)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("uproject"));
        let chosen_adapter_id = explicit_adapter_id
            .map(ToOwned::to_owned)
            .or_else(|| is_uproject.then(|| UNREAL_ADAPTER_ID.to_string()))
            .or_else(|| {
                adapter_registry
                    .detect(inspect_dir)
                    .map(|(_, d)| d.adapter_id)
            })
            .unwrap_or_else(|| "generic".to_string());

        let final_pf = final_repo_path.join(rel_pf);
        let project_name = final_pf
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Project")
            .to_string();
        let project_root = final_pf
            .parent()
            .unwrap_or(final_repo_path)
            .display()
            .to_string();

        let (engine_association, metadata) = if chosen_adapter_id == UNREAL_ADAPTER_ID {
            let desc = parse_uproject_file(&staged_pf)?;
            let mut meta_map = BTreeMap::new();
            if let Some(ver) = desc.file_version {
                meta_map.insert("fileVersion".to_string(), ver.to_string());
            }
            meta_map.insert("moduleCount".to_string(), desc.modules.len().to_string());
            meta_map.insert("pluginCount".to_string(), desc.plugins.len().to_string());
            (
                desc.normalized_engine_association().map(ToOwned::to_owned),
                meta_map,
            )
        } else {
            (None, BTreeMap::new())
        };

        return Ok(Some(DetectedProject {
            adapter_id: chosen_adapter_id,
            project_name,
            project_root,
            project_file: Some(final_pf.display().to_string()),
            engine_association,
            metadata,
        }));
    }

    if let Some(chosen_id) = explicit_adapter_id {
        let adapter = adapter_registry.get(chosen_id).ok_or_else(|| {
            AppError::invalid_input(
                "clone.validate.adapter_id",
                format!("Unknown engine adapter '{chosen_id}'."),
            )
        })?;
        let detected = adapter.detect(inspect_dir).ok_or_else(|| {
            AppError::invalid_input(
                "clone.adapter_mismatch",
                format!(
                    "Selected engine adapter '{}' did not recognize a project in '{}'.",
                    adapter.display_name(),
                    final_repo_path.display()
                ),
            )
        })?;
        return Ok(Some(rebase_detected_project(
            detected,
            inspect_dir,
            final_repo_path,
        )));
    }

    Ok(adapter_registry
        .detect(inspect_dir)
        .map(|(_, d)| rebase_detected_project(d, inspect_dir, final_repo_path)))
}

fn rebase_single_path(raw: &str, from_root: &Path, to_root: &Path) -> String {
    let p = Path::new(raw);
    if let Ok(rel) = p.strip_prefix(from_root) {
        if rel.as_os_str().is_empty() {
            to_root.display().to_string()
        } else {
            to_root.join(rel).display().to_string()
        }
    } else {
        raw.to_string()
    }
}

fn rebase_detected_project(
    mut detected: DetectedProject,
    from_root: &Path,
    to_root: &Path,
) -> DetectedProject {
    detected.project_root = rebase_single_path(&detected.project_root, from_root, to_root);
    detected.project_file = detected
        .project_file
        .as_deref()
        .map(|raw| rebase_single_path(raw, from_root, to_root));
    // When GenericGitAdapter derived project_name from the staging dir name, prefer destination folder name.
    if detected.project_file.is_none() {
        if let Some(dest_name) = to_root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
        {
            detected.project_name = dest_name.to_string();
        }
    }
    detected
}

fn clone_cancelled_error(stage: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        stage,
        "Clone Cancelled",
        "The clone operation was cancelled before publishing.",
        TechnicalDetails::default(),
        Vec::new(),
        true,
    )
}

pub(crate) fn publish_staged_clone(
    staging_path: &Path,
    dest_path: &Path,
    dest_preexisted: bool,
) -> Result<(), AppError> {
    if !dest_preexisted {
        // Atomically rename the restrictive staging directory into `dest_path`, failing if
        // another process created `dest_path` in the meantime.
        if let Err(err) = rename_no_replace(staging_path, dest_path) {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(AppError::invalid_input(
                    "clone.destination_modified",
                    format!(
                        "Destination '{}' was created by another process while cloning. Choose an empty folder.",
                        dest_path.display()
                    ),
                ));
            }
            return Err(AppError::io(
                "clone.publish",
                format!(
                    "Failed to move cloned repository into '{}': {err}",
                    dest_path.display()
                ),
                Some(dest_path.display().to_string()),
            ));
        }
        return Ok(());
    }

    // Never delete or replace a pre-existing empty destination directory (doing so drops Unix
    // mode bits such as `0700` and Windows explicit ACLs). Instead, publish staged entries into
    // `dest_path` in place using OS-level atomic no-clobber moves with full rollback reporting.
    publish_entries_with_rollback(staging_path, dest_path, None)
}

#[derive(Debug, Clone)]
struct RollbackEntryFailure {
    dest_entry: PathBuf,
    staging_entry: PathBuf,
    error: String,
}

/// Publishes entries from `staging_path` into a pre-existing empty `dest_path` using OS-level
/// atomic no-clobber moves and automatic rollback of any moved entries if a later move fails.
///
/// `fail_on_entry_index` is used exclusively by tests to simulate a mid-publication error.
pub(crate) fn publish_entries_with_rollback(
    staging_path: &Path,
    dest_path: &Path,
    fail_on_entry_index: Option<usize>,
) -> Result<(), AppError> {
    publish_entries_with_rollback_impl(
        staging_path,
        dest_path,
        fail_on_entry_index,
        None::<fn(usize, &Path, &Path)>,
    )
}

#[cfg(test)]
pub(crate) fn publish_entries_with_rollback_with_hook<F>(
    staging_path: &Path,
    dest_path: &Path,
    fail_on_entry_index: Option<usize>,
    after_move_hook: F,
) -> Result<(), AppError>
where
    F: FnMut(usize, &Path, &Path),
{
    publish_entries_with_rollback_impl(
        staging_path,
        dest_path,
        fail_on_entry_index,
        Some(after_move_hook),
    )
}

fn publish_entries_with_rollback_impl<F>(
    staging_path: &Path,
    dest_path: &Path,
    fail_on_entry_index: Option<usize>,
    mut after_move_hook: Option<F>,
) -> Result<(), AppError>
where
    F: FnMut(usize, &Path, &Path),
{
    let staging_inside_dest = staging_path.parent() == Some(dest_path);
    let staging_name = staging_path.file_name();
    let existing = fs::read_dir(dest_path).map_err(|err| {
        AppError::io(
            "clone.publish",
            format!(
                "Failed to inspect destination directory '{}': {err}",
                dest_path.display()
            ),
            Some(dest_path.display().to_string()),
        )
    })?;
    for entry in existing.flatten() {
        if staging_inside_dest && Some(entry.file_name().as_os_str()) == staging_name {
            continue;
        }
        return Err(AppError::invalid_input(
            "clone.destination_modified",
            format!(
                "Destination '{}' is no longer empty; refusing to overwrite unrelated files.",
                dest_path.display()
            ),
        ));
    }

    let mut staged_entries = Vec::new();
    let iter = fs::read_dir(staging_path).map_err(|err| {
        AppError::io(
            "clone.publish",
            format!(
                "Failed to read staged clone directory '{}': {err}",
                staging_path.display()
            ),
            Some(staging_path.display().to_string()),
        )
    })?;
    for entry in iter {
        let entry = entry.map_err(|err| {
            AppError::io(
                "clone.publish",
                format!("Failed to enumerate staged clone entry: {err}"),
                Some(staging_path.display().to_string()),
            )
        })?;
        staged_entries.push((entry.path(), dest_path.join(entry.file_name())));
    }
    staged_entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged_entries.len());
    for (idx, (src, dst)) in staged_entries.into_iter().enumerate() {
        if fail_on_entry_index == Some(idx) {
            let reason = format!(
                "Interrupted while publishing cloned entry '{}' into '{}'",
                src.display(),
                dst.display()
            );
            let rollback_failures = rollback_published_entries(&moved);
            if !rollback_failures.is_empty() {
                return Err(publish_rollback_failed_error(
                    &reason,
                    staging_path,
                    &rollback_failures,
                ));
            }
            return Err(AppError::io(
                "clone.publish",
                format!("{reason}; rolled back partial publication."),
                Some(dst.display().to_string()),
            ));
        }

        if let Err(err) = rename_no_replace(&src, &dst) {
            let is_collision = err.kind() == std::io::ErrorKind::AlreadyExists;
            let reason = if is_collision {
                format!(
                    "Destination entry '{}' already exists; refusing to overwrite unrelated files",
                    dst.display()
                )
            } else {
                format!(
                    "Failed to publish cloned entry '{}' into '{}': {err}",
                    src.display(),
                    dst.display()
                )
            };
            let rollback_failures = rollback_published_entries(&moved);
            if !rollback_failures.is_empty() {
                return Err(publish_rollback_failed_error(
                    &reason,
                    staging_path,
                    &rollback_failures,
                ));
            }
            if is_collision {
                return Err(AppError::invalid_input(
                    "clone.destination_modified",
                    format!("{reason}; rolled back partial publication without overwriting unrelated files."),
                ));
            }
            return Err(AppError::io(
                "clone.publish",
                format!("{reason}; rolled back partial publication."),
                Some(dst.display().to_string()),
            ));
        }

        moved.push((dst.clone(), src.clone()));
        if let Some(hook) = after_move_hook.as_mut() {
            hook(idx, &src, &dst);
        }
    }

    let _ = fs::remove_dir(staging_path);
    Ok(())
}

fn rollback_published_entries(moved: &[(PathBuf, PathBuf)]) -> Vec<RollbackEntryFailure> {
    let mut failures = Vec::new();
    for (dst, orig_src) in moved.iter().rev() {
        if let Err(err) = rename_no_replace(dst, orig_src) {
            failures.push(RollbackEntryFailure {
                dest_entry: dst.clone(),
                staging_entry: orig_src.clone(),
                error: err.to_string(),
            });
        }
    }
    failures
}

fn publish_rollback_failed_error(
    reason: &str,
    staging_path: &Path,
    rollback_failures: &[RollbackEntryFailure],
) -> AppError {
    let staging_str = staging_path.display().to_string();
    let unrestored_list: Vec<String> = rollback_failures
        .iter()
        .map(|f| f.dest_entry.display().to_string())
        .collect();
    let detail_lines: Vec<String> = rollback_failures
        .iter()
        .map(|f| {
            format!(
                "Failed to restore '{}' -> '{}': {}",
                f.dest_entry.display(),
                f.staging_entry.display(),
                f.error
            )
        })
        .collect();
    AppError::new(
        ErrorCategory::Io,
        "clone.publish.rollback_failed",
        "Clone Publication Rollback Failed (Staged Checkout Retained)",
        format!(
            "{reason}. Automatic rollback failed for {} destination entry(ies) [{}]. The staged checkout was retained at '{staging_str}' for manual recovery.",
            rollback_failures.len(),
            unrestored_list.join(", ")
        ),
        TechnicalDetails::new()
            .with_file_path(&staging_str)
            .with_stderr(detail_lines.join("\n")),
        vec![RecoveryAction::CopyDiagnosticBundle],
        true,
    )
}

/// Cancels an active clone operation by `clone_id`, terminating its Git process tree cleanly.
pub fn cancel_clone(clone_manager: &CloneManager, clone_id: &str) -> CancelCloneResult {
    let trimmed = clone_id.trim();
    let cancelled = clone_manager.cancel(trimmed);
    CancelCloneResult {
        clone_id: trimmed.to_string(),
        cancelled,
    }
}

fn emit_clone_event(sink: &Option<CloneProgressSink>, event: CloneProgressEvent) {
    if let Some(cb) = sink {
        cb(event);
    }
}

fn validate_clone_url_arg(raw: &str, stage: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Repository URL must not be empty.",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(AppError::invalid_input(
            stage,
            format!("Invalid repository URL '{trimmed}': URL must not start with '-'."),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(AppError::invalid_input(
            stage,
            "Repository URL must not contain control characters.",
        ));
    }
    reject_embedded_url_credentials(trimmed, stage)?;
    Ok(trimmed.to_string())
}

/// Enforces a strict credential-free URL policy so embedded passwords, opaque usernames/tokens,
/// and query/fragment secrets never cross IPC unredacted or persist into `remote.origin.url`.
///
/// Policy:
/// - `https://`, `http://`, and `git://` URLs must NOT contain ANY `userinfo@` component OR any
///   `?query` / `#fragment` component. Authentication uses Git Credential Manager.
/// - `ssh://` and SCP-style SSH URLs may specify a plain SSH username (e.g. `git@host`), but
///   must NOT embed a `:password`, token prefix, or `?query` / `#fragment`.
///
/// The returned error never echoes the raw URL or secret material.
fn reject_embedded_url_credentials(url: &str, stage: &str) -> Result<(), AppError> {
    if let Some((scheme, rest)) = url.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower == "file" {
            return Ok(());
        }

        if rest.contains('?') || rest.contains('#') {
            return Err(AppError::invalid_input(
                stage,
                "Repository URLs must not contain query parameters or URL fragments (such as access_token). Remove query/fragment parameters and authenticate via Git Credential Manager or SSH keys.",
            ));
        }

        let authority = rest.split('/').next().unwrap_or("");
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            if matches!(scheme_lower.as_str(), "https" | "http" | "git") {
                return Err(AppError::invalid_input(
                    stage,
                    "HTTPS/HTTP/Git URLs must not contain embedded usernames, passwords, or access tokens. Use a credential-free URL and authenticate via Git Credential Manager.",
                ));
            }
            // For `ssh://`, allow plain SSH user (e.g. `git`), reject `:password` or token prefixes.
            if userinfo.contains(':') || looks_like_embedded_token(userinfo) {
                return Err(AppError::invalid_input(
                    stage,
                    "SSH URLs must not contain embedded passwords or access tokens. Authenticate with SSH keys instead.",
                ));
            }
        }
        return Ok(());
    }

    if !is_local_filesystem_path(url) {
        if let Some((left, path_part)) = url.split_once(':') {
            if !left.contains('/') && !left.contains('\\') {
                if path_part.contains('?') || path_part.contains('#') {
                    return Err(AppError::invalid_input(
                        stage,
                        "SSH repository URLs must not contain query parameters or URL fragments.",
                    ));
                }
                if let Some((userinfo, _)) = left.rsplit_once('@') {
                    if userinfo.contains(':') || looks_like_embedded_token(userinfo) {
                        return Err(AppError::invalid_input(
                            stage,
                            "SSH repository URLs must not contain embedded passwords or access tokens. Authenticate with SSH keys instead.",
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

fn looks_like_embedded_token(userinfo: &str) -> bool {
    let lower = userinfo.to_ascii_lowercase();
    lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("ghu_")
        || lower.starts_with("ghs_")
        || lower.starts_with("ghr_")
        || lower.starts_with("github_pat_")
        || lower.starts_with("glpat-")
        || lower.starts_with("glcbt-")
        || lower.starts_with("atatt")
        || lower == "x-access-token"
}

fn apply_optional_ssh_key_override(
    cmd: GitCommand,
    ssh_key_path: Option<&str>,
) -> Result<GitCommand, AppError> {
    let Some(raw_key) = ssh_key_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(cmd);
    };
    if raw_key.chars().any(|c| c.is_control() || matches!(c, '"' | '\'' | ';' | '&' | '|' | '`' | '$')) {
        return Err(AppError::invalid_input(
            "clone.ssh.key_override",
            "SSH key path contains unsupported shell characters.",
        ));
    }
    let normalized = raw_key.replace('\\', "/");
    let ssh_cmd = format!("ssh -i \"{normalized}\" -o IdentitiesOnly=yes");
    Ok(cmd.config("core.sshCommand", ssh_cmd))
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn parses_ssh_https_and_git_clone_clipboard_urls() {
        let gh_ssh = parse_clone_url("git@github.com:Allexin/GitQuay.git").unwrap();
        assert_eq!(gh_ssh.protocol, CloneUrlProtocol::Ssh);
        assert_eq!(gh_ssh.host.as_deref(), Some("github.com"));
        assert_eq!(gh_ssh.user.as_deref(), Some("git"));
        assert_eq!(gh_ssh.owner.as_deref(), Some("Allexin"));
        assert_eq!(gh_ssh.repo_name, "GitQuay");
        assert_eq!(gh_ssh.provider, GitHostingProvider::GitHub);
        assert_eq!(
            gh_ssh.ssh_settings_url.as_deref(),
            Some("https://github.com/settings/ssh/new")
        );
        assert!(gh_ssh.requires_ssh_setup);

        let gl_https = parse_clone_url("https://gitlab.company.io/team/sub/my-game.git").unwrap();
        assert_eq!(gl_https.protocol, CloneUrlProtocol::Https);
        assert_eq!(gl_https.host.as_deref(), Some("gitlab.company.io"));
        assert_eq!(gl_https.owner.as_deref(), Some("team/sub"));
        assert_eq!(gl_https.repo_name, "my-game");
        assert_eq!(gl_https.provider, GitHostingProvider::GitLab);
        assert_eq!(
            gl_https.ssh_settings_url.as_deref(),
            Some("https://gitlab.company.io/-/user_settings/ssh_keys")
        );
        assert!(!gl_https.requires_ssh_setup);

        let ssh_scheme = parse_clone_url("ssh://git@bitbucket.org:2222/studio/game.git").unwrap();
        assert_eq!(ssh_scheme.protocol, CloneUrlProtocol::Ssh);
        assert_eq!(ssh_scheme.host.as_deref(), Some("bitbucket.org"));
        assert_eq!(ssh_scheme.port, Some(2222));
        assert_eq!(ssh_scheme.repo_name, "game");
        assert_eq!(ssh_scheme.provider, GitHostingProvider::Bitbucket);

        let clipboard = parse_clone_url("git clone --branch main git@github.com:Allexin/GitQuay.git").unwrap();
        assert_eq!(clipboard.normalized_url, "git@github.com:Allexin/GitQuay.git");
        assert_eq!(clipboard.repo_name, "GitQuay");

        // Unicode repository names with and without `.git` must never panic on UTF-8 boundaries.
        let unicode_bare = parse_clone_url("https://github.com/org/中文").unwrap();
        assert_eq!(unicode_bare.repo_name, "中文");
        assert_eq!(unicode_bare.owner.as_deref(), Some("org"));

        let unicode_git = parse_clone_url("https://github.com/org/中文.git").unwrap();
        assert_eq!(unicode_git.repo_name, "中文");

        let cyrillic = parse_clone_url("git@gitlab.com:team/проект.GIT").unwrap();
        assert_eq!(cyrillic.repo_name, "проект");

        // Embedded credentials (passwords, opaque HTTPS usernames, and query/fragment tokens)
        // must all be rejected with sanitized errors that never echo the secret.
        let secret_err = parse_clone_url("https://alice:s3cr3tPass@github.com/org/repo.git")
            .expect_err("embedded password must be rejected");
        assert_eq!(secret_err.category, ErrorCategory::InvalidInput);
        assert!(!secret_err.message.contains("s3cr3tPass"));

        let opaque_user_err =
            parse_clone_url("https://opaqueToken987654@git.example.com/team/repo.git")
                .expect_err("opaque token in HTTPS username must be rejected");
        assert_eq!(opaque_user_err.category, ErrorCategory::InvalidInput);
        assert!(!opaque_user_err.message.contains("opaqueToken987654"));

        let query_token_err =
            parse_clone_url("https://git.example.com/team/repo.git?access_token=SecretQueryVal42")
                .expect_err("query access_token must be rejected");
        assert_eq!(query_token_err.category, ErrorCategory::InvalidInput);
        assert!(!query_token_err.message.contains("SecretQueryVal42"));

        let frag_token_err =
            parse_clone_url("https://git.example.com/team/repo.git#token=SecretFrag99")
                .expect_err("fragment token must be rejected");
        assert_eq!(frag_token_err.category, ErrorCategory::InvalidInput);
        assert!(!frag_token_err.message.contains("SecretFrag99"));

        // Plain SSH usernames (without password) remain allowed.
        let ssh_user = parse_clone_url("ssh://git@github.com/org/repo.git").unwrap();
        assert_eq!(ssh_user.user.as_deref(), Some("git"));
        assert_eq!(ssh_user.host.as_deref(), Some("github.com"));

        // Option injection & empty strings are rejected.
        assert!(parse_clone_url("").is_err());
        assert!(parse_clone_url("--upload-pack=evil").is_err());
        assert!(parse_clone_url("not a url at all").is_err());
    }

    #[test]
    fn ssh_config_upsert_is_non_destructive_and_respects_wildcard_precedence() {
        let initial = "\
# Global comment
ServerAliveInterval 60

Host work.example.com
    HostName work.example.com
    User deploy
    IdentityFile ~/.ssh/id_work

Host *
    AddKeysToAgent yes
";

        let (after_create, status) = upsert_ssh_config_host_block(
            initial,
            "github.com",
            "github.com",
            "git",
            None,
            "~/.ssh/id_ed25519",
            true,
            false,
        );
        assert_eq!(status, SshConfigUpdateStatus::Created);
        assert!(after_create.contains("# Global comment"));
        assert!(after_create.contains("Host work.example.com"));
        assert!(after_create.contains("IdentityFile ~/.ssh/id_work"));
        // New host must appear BEFORE `Host *` so OpenSSH first-match wins.
        let gh_idx = after_create.find("Host github.com").unwrap();
        let wild_idx = after_create.find("Host *").unwrap();
        assert!(gh_idx < wild_idx);

        // Idempotent re-run reports AlreadyConfigured and keeps file byte-identical.
        let (after_noop, status2) = upsert_ssh_config_host_block(
            &after_create,
            "github.com",
            "github.com",
            "git",
            None,
            "~/.ssh/id_ed25519",
            true,
            false,
        );
        assert_eq!(status2, SshConfigUpdateStatus::AlreadyConfigured);
        assert_eq!(after_noop, after_create);

        // Default non-destructive mode preserves existing IdentityFile and appends the new one.
        let (after_append, status3) = upsert_ssh_config_host_block(
            &after_create,
            "github.com",
            "github.com",
            "git",
            Some(2222),
            "~/.ssh/id_ed25519_gh",
            true,
            false,
        );
        assert_eq!(status3, SshConfigUpdateStatus::Updated);
        assert!(after_append.contains("IdentityFile ~/.ssh/id_ed25519\n"));
        assert!(after_append.contains("IdentityFile ~/.ssh/id_ed25519_gh"));
        assert!(after_append.contains("Port 2222"));
        assert!(after_append.contains("IdentityFile ~/.ssh/id_work"));

        // Explicit replace_existing_identity = true replaces existing identities inside `Host github.com`.
        let (after_replace, status4) = upsert_ssh_config_host_block(
            &after_append,
            "github.com",
            "github.com",
            "git",
            Some(2222),
            "~/.ssh/id_only_new",
            true,
            true,
        );
        assert_eq!(status4, SshConfigUpdateStatus::Updated);
        assert!(after_replace.contains("IdentityFile ~/.ssh/id_only_new"));
        assert!(!after_replace.contains("IdentityFile ~/.ssh/id_ed25519_gh"));
        assert!(after_replace.contains("IdentityFile ~/.ssh/id_work"));
    }

    #[test]
    fn parses_ls_remote_symref_and_prioritizes_default_branch() {
        let out = "\
ref: refs/heads/main\tHEAD
1111111111111111111111111111111111111111\tHEAD
2222222222222222222222222222222222222222\trefs/heads/develop
1111111111111111111111111111111111111111\trefs/heads/main
3333333333333333333333333333333333333333\trefs/heads/alpha
";
        let (default_branch, branches) = parse_ls_remote_branches(out);
        assert_eq!(default_branch.as_deref(), Some("main"));
        assert_eq!(branches.len(), 3);
        assert_eq!(branches[0].name, "main");
        assert!(branches[0].is_default);
        assert_eq!(branches[1].name, "alpha");
        assert!(!branches[1].is_default);
        assert_eq!(branches[2].name, "develop");
    }
}
