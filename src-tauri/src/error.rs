//! Structured error types returned by all Tauri IPC commands.
//!
//! Follows the specification in `docs/SPECIFICATION.md` Section 6: every backend command
//! returns `Result<T, AppError>` with a typed category, execution stage, user-facing
//! title/message, sanitized technical details, and concrete recovery actions.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize, Serializer};
use specta::Type;

/// Replacement marker inserted wherever secret material is stripped from diagnostics.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Maximum number of lines retained in `stdout_tail` / `stderr_tail`.
const MAX_TAIL_LINES: usize = 50;

/// Maximum byte length retained in `stdout_tail` / `stderr_tail`.
const MAX_TAIL_BYTES: usize = 4096;

/// High-level error classification for UI presentation and recovery routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCategory {
    GitRepoOwnership,
    GitAuthSsh,
    GitAuthHttps,
    GitPushRejected,
    GitCommandFailed,
    FsFileLocked,
    EditorRunning,
    TransactionFailed,
    Network,
    Io,
    Keyring,
    Platform,
    Cancelled,
    InvalidInput,
    Internal,
}

/// Classification of an OS process holding a lock on a file.
///
/// On Windows this maps directly from Win32 Restart Manager `RM_APP_TYPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LockingAppType {
    #[default]
    Unknown,
    MainWindow,
    OtherWindow,
    Service,
    Explorer,
    Console,
    Critical,
}

/// Details about a single OS process holding a lock on a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LockingProcessInfo {
    pub pid: u32,
    pub name: String,
    pub app_type: LockingAppType,
    pub service_short_name: Option<String>,
}

impl fmt::Display for LockingProcessInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (PID {})", self.name, self.pid)
    }
}

/// Sanitized technical diagnostics attached to an [`AppError`].
///
/// Custom [`Serialize`] enforces secret redaction and tail truncation at the IPC boundary
/// even when fields are populated or mutated directly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TechnicalDetails {
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub stdout_tail: Option<String>,
    pub stderr_tail: Option<String>,
    pub file_path: Option<String>,
    pub locking_process: Option<String>,
    #[serde(default)]
    pub locking_processes: Vec<LockingProcessInfo>,
    /// Full OID of a local commit that already succeeded before a subsequent push failed
    /// (e.g., partial success during `commit_and_push`), allowing UI recovery to retry only the push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_hash: Option<String>,
    /// Branch name where `committed_hash` was created so push-only retry never publishes a
    /// different branch if the user switched branches before retrying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_branch: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TechnicalDetailsWire {
    command: Option<String>,
    exit_code: Option<i32>,
    stdout_tail: Option<String>,
    stderr_tail: Option<String>,
    file_path: Option<String>,
    locking_process: Option<String>,
    locking_processes: Vec<LockingProcessInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    committed_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    committed_branch: Option<String>,
}

impl Serialize for TechnicalDetails {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let sanitized = self.clone().sanitize();
        let wire = TechnicalDetailsWire {
            command: sanitized.command,
            exit_code: sanitized.exit_code,
            stdout_tail: sanitized.stdout_tail,
            stderr_tail: sanitized.stderr_tail,
            file_path: sanitized.file_path,
            locking_process: sanitized.locking_process,
            locking_processes: sanitized.locking_processes,
            committed_hash: sanitized.committed_hash,
            committed_branch: sanitized.committed_branch,
        };
        wire.serialize(serializer)
    }
}

impl TechnicalDetails {
    /// Creates an empty [`TechnicalDetails`] record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the executed command (redacted immediately).
    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(redact_secrets(&command.into()));
        self
    }

    /// Sets the process exit code.
    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    /// Sets and sanitizes the stdout tail.
    pub fn with_stdout(mut self, stdout: impl AsRef<str>) -> Self {
        let trimmed = truncate_tail(&redact_secrets(stdout.as_ref()));
        self.stdout_tail = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    /// Sets and sanitizes the stderr tail.
    pub fn with_stderr(mut self, stderr: impl AsRef<str>) -> Self {
        let trimmed = truncate_tail(&redact_secrets(stderr.as_ref()));
        self.stderr_tail = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    /// Sets the associated file path (redacted for defense-in-depth).
    pub fn with_file_path(mut self, file_path: impl Into<String>) -> Self {
        self.file_path = Some(redact_secrets(&file_path.into()));
        self
    }

    /// Records the full commit OID already stored locally before a follow-up push failed.
    pub fn with_committed_hash(mut self, commit_hash: impl Into<String>) -> Self {
        self.committed_hash = Some(redact_secrets(&commit_hash.into()));
        self
    }

    /// Records the branch name on which `committed_hash` was created.
    pub fn with_committed_branch(mut self, branch: impl Into<String>) -> Self {
        self.committed_branch = Some(redact_secrets(&branch.into()));
        self
    }

    /// Attaches structured locking process information and populates the summary string.
    pub fn with_locking_processes(mut self, processes: Vec<LockingProcessInfo>) -> Self {
        let sanitized: Vec<LockingProcessInfo> = processes
            .into_iter()
            .map(|mut p| {
                p.name = redact_secrets(&p.name);
                p.service_short_name = p.service_short_name.map(|s| redact_secrets(&s));
                p
            })
            .collect();

        if !sanitized.is_empty() {
            self.locking_process = Some(
                sanitized
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        self.locking_processes = sanitized;
        self
    }

    /// Redacts secrets across every string field and truncates stdout/stderr tails.
    pub fn sanitize(mut self) -> Self {
        self.command = self.command.map(|s| redact_secrets(&s));
        self.stdout_tail = self.stdout_tail.and_then(|s| {
            let cleaned = truncate_tail(&redact_secrets(&s));
            (!cleaned.is_empty()).then_some(cleaned)
        });
        self.stderr_tail = self.stderr_tail.and_then(|s| {
            let cleaned = truncate_tail(&redact_secrets(&s));
            (!cleaned.is_empty()).then_some(cleaned)
        });
        self.file_path = self.file_path.map(|s| redact_secrets(&s));
        self.locking_process = self.locking_process.map(|s| redact_secrets(&s));
        self.committed_hash = self.committed_hash.map(|s| redact_secrets(&s));
        self.committed_branch = self.committed_branch.map(|s| redact_secrets(&s));
        for proc_info in &mut self.locking_processes {
            proc_info.name = redact_secrets(&proc_info.name);
            proc_info.service_short_name = proc_info
                .service_short_name
                .as_deref()
                .map(redact_secrets);
        }
        if self.locking_process.is_none() && !self.locking_processes.is_empty() {
            self.locking_process = Some(
                self.locking_processes
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        self
    }
}

/// Structured, actionable recovery option presented by the UI for an [`AppError`].
///
/// Variants mirror the built-in recovery flows in `docs/SPECIFICATION.md` Section 6.
/// Custom [`Serialize`] ensures string payloads (such as URLs or paths) are always redacted
/// before leaving the backend.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecoveryAction {
    /// Retry the failed operation.
    Retry,
    /// Trust the repository by adding it to Git's `safe.directory`.
    #[serde(rename_all = "camelCase")]
    TrustRepository { repo_path: String },
    /// Open the SSH key manager dialog.
    OpenSshKeyManager,
    /// Copy the user's SSH public key to the clipboard.
    CopySshPublicKey,
    /// Open an external URL (e.g., provider SSH settings or documentation).
    #[serde(rename_all = "camelCase")]
    OpenUrl { label: String, url: String },
    /// Run "Update from Server" (Pull) before retrying a rejected push.
    UpdateFromServer,
    /// Focus the running editor window.
    #[serde(rename_all = "camelCase")]
    FocusEditor {
        pid: Option<u32>,
        process_name: String,
    },
    /// Safely roll back an active or interrupted Zero-Stash transaction.
    RollbackTransaction,
    /// Copy a secret-redacted diagnostic bundle to the clipboard.
    CopyDiagnosticBundle,
    /// Open GitQuay settings at an optional section.
    #[serde(rename_all = "camelCase")]
    OpenSettings { section: Option<String> },
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
enum RecoveryActionWire {
    Retry,
    #[serde(rename_all = "camelCase")]
    TrustRepository { repo_path: String },
    OpenSshKeyManager,
    CopySshPublicKey,
    #[serde(rename_all = "camelCase")]
    OpenUrl { label: String, url: String },
    UpdateFromServer,
    #[serde(rename_all = "camelCase")]
    FocusEditor {
        pid: Option<u32>,
        process_name: String,
    },
    RollbackTransaction,
    CopyDiagnosticBundle,
    #[serde(rename_all = "camelCase")]
    OpenSettings { section: Option<String> },
}

impl RecoveryAction {
    /// Redacts secret material in free-text/URL recovery action fields for IPC transport while
    /// preserving exact local filesystem action arguments (such as `TrustRepository::repo_path`).
    pub fn sanitize(self) -> Self {
        match self {
            Self::Retry => Self::Retry,
            Self::TrustRepository { repo_path } => Self::TrustRepository { repo_path },
            Self::OpenSshKeyManager => Self::OpenSshKeyManager,
            Self::CopySshPublicKey => Self::CopySshPublicKey,
            Self::OpenUrl { label, url } => Self::OpenUrl {
                label: redact_secrets(&label),
                url: redact_secrets(&url),
            },
            Self::UpdateFromServer => Self::UpdateFromServer,
            Self::FocusEditor { pid, process_name } => Self::FocusEditor {
                pid,
                process_name: redact_secrets(&process_name),
            },
            Self::RollbackTransaction => Self::RollbackTransaction,
            Self::CopyDiagnosticBundle => Self::CopyDiagnosticBundle,
            Self::OpenSettings { section } => Self::OpenSettings {
                section: section.map(|s| redact_secrets(&s)),
            },
        }
    }

    /// Redacts every field — including local repository paths — for exported diagnostic bundles.
    pub fn sanitize_for_diagnostics(self) -> Self {
        match self.sanitize() {
            Self::TrustRepository { repo_path } => Self::TrustRepository {
                repo_path: redact_secrets(&repo_path),
            },
            other => other,
        }
    }

    fn into_wire(self) -> RecoveryActionWire {
        match self {
            Self::Retry => RecoveryActionWire::Retry,
            Self::TrustRepository { repo_path } => {
                RecoveryActionWire::TrustRepository { repo_path }
            }
            Self::OpenSshKeyManager => RecoveryActionWire::OpenSshKeyManager,
            Self::CopySshPublicKey => RecoveryActionWire::CopySshPublicKey,
            Self::OpenUrl { label, url } => RecoveryActionWire::OpenUrl { label, url },
            Self::UpdateFromServer => RecoveryActionWire::UpdateFromServer,
            Self::FocusEditor { pid, process_name } => {
                RecoveryActionWire::FocusEditor { pid, process_name }
            }
            Self::RollbackTransaction => RecoveryActionWire::RollbackTransaction,
            Self::CopyDiagnosticBundle => RecoveryActionWire::CopyDiagnosticBundle,
            Self::OpenSettings { section } => RecoveryActionWire::OpenSettings { section },
        }
    }
}

impl Serialize for RecoveryAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.clone().sanitize().into_wire().serialize(serializer)
    }
}

/// Structured error returned by all GitQuay Tauri commands.
///
/// Custom [`Serialize`] guarantees that every field (`title`, `message`, `technical`,
/// `recovery_actions`) is sanitized before crossing the IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub category: ErrorCategory,
    pub stage: String,
    pub title: String,
    pub message: String,
    pub technical: Box<TechnicalDetails>,
    pub recovery_actions: Vec<RecoveryAction>,
    pub recoverable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppErrorWire {
    category: ErrorCategory,
    stage: String,
    title: String,
    message: String,
    technical: TechnicalDetails,
    recovery_actions: Vec<RecoveryAction>,
    recoverable: bool,
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let sanitized = self.clone().sanitize();
        let wire = AppErrorWire {
            category: sanitized.category,
            stage: sanitized.stage,
            title: sanitized.title,
            message: sanitized.message,
            technical: *sanitized.technical,
            recovery_actions: sanitized.recovery_actions,
            recoverable: sanitized.recoverable,
        };
        wire.serialize(serializer)
    }
}

impl AppError {
    /// Creates a structured [`AppError`] with automatically sanitized fields.
    pub fn new(
        category: ErrorCategory,
        stage: impl Into<String>,
        title: impl Into<String>,
        message: impl Into<String>,
        technical: TechnicalDetails,
        recovery_actions: Vec<RecoveryAction>,
        recoverable: bool,
    ) -> Self {
        Self {
            category,
            stage: stage.into(),
            title: title.into(),
            message: message.into(),
            technical: Box::new(technical),
            recovery_actions,
            recoverable,
        }
        .sanitize()
    }

    /// Sanitizes every diagnostic and recovery field in-place before storage or serialization.
    pub fn sanitize(mut self) -> Self {
        self.title = redact_secrets(&self.title);
        self.message = redact_secrets(&self.message);
        self.technical = Box::new((*self.technical).sanitize());
        self.recovery_actions = self
            .recovery_actions
            .into_iter()
            .map(RecoveryAction::sanitize)
            .collect();
        self
    }

    /// Creates an internal error for unexpected backend failures.
    pub fn internal(stage: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            ErrorCategory::Internal,
            stage,
            "Unexpected Error",
            message,
            TechnicalDetails::default(),
            vec![RecoveryAction::CopyDiagnosticBundle],
            false,
        )
    }

    /// Creates a validation / invalid-input error.
    pub fn invalid_input(stage: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            ErrorCategory::InvalidInput,
            stage,
            "Invalid Input",
            message,
            TechnicalDetails::default(),
            Vec::new(),
            true,
        )
    }

    /// Creates a filesystem I/O error.
    pub fn io(
        stage: impl Into<String>,
        message: impl Into<String>,
        file_path: Option<String>,
    ) -> Self {
        let mut technical = TechnicalDetails::default();
        if let Some(path) = file_path {
            technical = technical.with_file_path(path);
        }
        Self::new(
            ErrorCategory::Io,
            stage,
            "Filesystem Error",
            message,
            technical,
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        )
    }

    /// Creates an OS keyring / credential store error.
    pub fn keyring(stage: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            ErrorCategory::Keyring,
            stage,
            "Credential Store Error",
            message,
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        )
    }

    /// Creates an OS / platform API error.
    pub fn platform(stage: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            ErrorCategory::Platform,
            stage,
            "Platform Error",
            message,
            TechnicalDetails::default(),
            vec![RecoveryAction::CopyDiagnosticBundle],
            false,
        )
    }

    /// Creates a `GIT_REPO_OWNERSHIP` error with a one-click *Trust Repository* action.
    pub fn git_repo_ownership(
        stage: impl Into<String>,
        repo_path: impl Into<String>,
        technical: TechnicalDetails,
    ) -> Self {
        let repo_path = repo_path.into();
        Self::new(
            ErrorCategory::GitRepoOwnership,
            stage,
            "Repository Ownership Verification Required",
            format!(
                "Git refused to access '{repo_path}' because its owner differs from the current user."
            ),
            technical.with_file_path(repo_path.clone()),
            vec![RecoveryAction::TrustRepository { repo_path }],
            true,
        )
    }

    /// Builds the Section 6 authentication recovery actions (SSH key manager, public-key copy,
    /// and optional provider SSH settings URL).
    fn ssh_auth_recovery_actions(ssh_public_url: Option<String>) -> Vec<RecoveryAction> {
        let mut actions = vec![
            RecoveryAction::OpenSshKeyManager,
            RecoveryAction::CopySshPublicKey,
        ];
        if let Some(url) = ssh_public_url {
            if !url.trim().is_empty() {
                actions.push(RecoveryAction::OpenUrl {
                    label: "Open Provider SSH Settings".to_string(),
                    url,
                });
            }
        }
        actions
    }

    /// Creates a `GIT_AUTH_SSH` error with SSH key management and optional provider URL actions.
    pub fn git_auth_ssh(
        stage: impl Into<String>,
        ssh_public_url: Option<String>,
        technical: TechnicalDetails,
    ) -> Self {
        let mut actions = Self::ssh_auth_recovery_actions(ssh_public_url);
        actions.push(RecoveryAction::Retry);

        Self::new(
            ErrorCategory::GitAuthSsh,
            stage,
            "SSH Authentication Failed",
            "Could not authenticate with the remote Git server using SSH. Check your SSH key configuration.",
            technical,
            actions,
            true,
        )
    }

    /// Creates a `GIT_AUTH_HTTPS` error with Section 6 SSH/provider recovery actions,
    /// credential settings access, and retry.
    pub fn git_auth_https(
        stage: impl Into<String>,
        ssh_public_url: Option<String>,
        technical: TechnicalDetails,
    ) -> Self {
        let mut actions = Self::ssh_auth_recovery_actions(ssh_public_url);
        actions.push(RecoveryAction::OpenSettings {
            section: Some("credentials".to_string()),
        });
        actions.push(RecoveryAction::Retry);

        Self::new(
            ErrorCategory::GitAuthHttps,
            stage,
            "HTTPS Authentication Failed",
            "Could not authenticate with the remote Git server over HTTPS. Verify your credentials or switch to SSH.",
            technical,
            actions,
            true,
        )
    }

    /// Creates a `GIT_PUSH_REJECTED` error with one-click *Update from Server (Pull)*.
    pub fn git_push_rejected(
        stage: impl Into<String>,
        commit_saved_locally: bool,
        technical: TechnicalDetails,
    ) -> Self {
        let message = if commit_saved_locally {
            "Your commit is safely stored locally, but the remote branch has newer commits. Update from Server first, then push again."
        } else {
            "Push was rejected because the remote branch has newer commits. Update from Server first, then push again."
        };

        Self::new(
            ErrorCategory::GitPushRejected,
            stage,
            "Push Rejected by Remote",
            message,
            technical,
            vec![RecoveryAction::UpdateFromServer],
            true,
        )
    }

    /// Creates an `FS_FILE_LOCKED` error with Restart Manager locking process info and *Retry*.
    pub fn fs_file_locked(
        stage: impl Into<String>,
        file_path: impl Into<String>,
        locking_processes: Vec<LockingProcessInfo>,
        technical: TechnicalDetails,
    ) -> Self {
        let file_path = file_path.into();
        let details = technical
            .with_file_path(file_path.clone())
            .with_locking_processes(locking_processes);

        let message = match &details.locking_process {
            Some(proc_summary) => format!(
                "Cannot modify '{file_path}' because it is locked by {proc_summary}. Close the locking application and retry."
            ),
            None => format!(
                "Cannot modify '{file_path}' because it is currently locked by another process. Close the locking application and retry."
            ),
        };

        Self::new(
            ErrorCategory::FsFileLocked,
            stage,
            "File Locked by Another Process",
            message,
            details,
            vec![RecoveryAction::Retry],
            true,
        )
    }

    /// Creates an `EDITOR_RUNNING` error with *Focus Editor* and *Retry* actions.
    pub fn editor_running(
        stage: impl Into<String>,
        process_name: impl Into<String>,
        pid: Option<u32>,
    ) -> Self {
        let process_name = process_name.into();
        let proc_label = match pid {
            Some(p) => format!("{process_name} (PID {p})"),
            None => process_name.clone(),
        };
        let mut technical = TechnicalDetails::default();
        if let Some(p) = pid {
            technical = technical.with_locking_processes(vec![LockingProcessInfo {
                pid: p,
                name: process_name.clone(),
                app_type: LockingAppType::MainWindow,
                service_short_name: None,
            }]);
        } else {
            technical.locking_process = Some(process_name.clone());
        }

        Self::new(
            ErrorCategory::EditorRunning,
            stage,
            "Editor Is Currently Running",
            format!(
                "Close {proc_label} before continuing so open assets and project files are not corrupted."
            ),
            technical,
            vec![
                RecoveryAction::FocusEditor { pid, process_name },
                RecoveryAction::Retry,
            ],
            true,
        )
    }

    /// Creates a `TRANSACTION_FAILED` error with *Rollback Safely* and *Copy Diagnostic Bundle*.
    pub fn transaction_failed(
        stage: impl Into<String>,
        message: impl Into<String>,
        technical: TechnicalDetails,
    ) -> Self {
        Self::new(
            ErrorCategory::TransactionFailed,
            stage,
            "Transactional Operation Failed",
            message,
            technical,
            vec![
                RecoveryAction::RollbackTransaction,
                RecoveryAction::CopyDiagnosticBundle,
            ],
            true,
        )
    }

    /// Attaches sanitized [`TechnicalDetails`] to this error.
    pub fn with_technical(mut self, technical: TechnicalDetails) -> Self {
        self.technical = Box::new(technical.sanitize());
        self
    }

    /// Appends a sanitized [`RecoveryAction`] to this error.
    pub fn with_recovery_action(mut self, action: RecoveryAction) -> Self {
        self.recovery_actions.push(action.sanitize());
        self
    }

    /// Formats a secret-redacted, valid JSON diagnostic bundle suitable for bug reports or
    /// clipboard copy. All fields (including local paths inside recovery actions) are sanitized
    /// prior to serialization so JSON syntax is never corrupted by post-hoc regex replacement.
    pub fn to_diagnostic_bundle(&self) -> String {
        let mut sanitized = self.clone().sanitize();
        sanitized.recovery_actions = sanitized
            .recovery_actions
            .into_iter()
            .map(RecoveryAction::sanitize_for_diagnostics)
            .collect();
        serde_json::to_string_pretty(&sanitized)
            .unwrap_or_else(|_| format!("{sanitized:?}"))
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.stage, self.title, self.message)
    }
}

impl std::error::Error for AppError {}

/// Redacts secrets (tokens, passwords, basic-auth URLs, bearer/API headers, PEM keys)
/// from arbitrary diagnostic strings before storing or exporting them.
pub fn redact_secrets(input: &str) -> String {
    static PEM_PRIVATE_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        )
        .expect("PEM regex must compile")
    });

    // Redact any userinfo in HTTP/HTTPS/FTP/SOCKS URLs (handles both user:pass@ and token@).
    // Allows RFC 3986 §3.2.1 userinfo characters (including `,` and `'`) while excluding
    // JSON/structural delimiters (`"`, `\`, `{`, `}`, `[`, `]`, `<`, `>`, `/`, `@`, whitespace)
    // so matching never crosses out of a URL into an adjacent field.
    static URL_CREDS_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(https?|ftp|socks4a?|socks5h?)://([^\s/@"<>\\{}\[\]]+?)@"#)
            .expect("URL credentials regex must compile")
    });

    // For ssh:// URLs, redact password in ssh://user:pass@host while preserving ssh://git@host.
    static SSH_URL_PASS_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(ssh)://([^\s/:@"<>\\{}\[\]]+):([^\s/@"<>\\{}\[\]]+)@"#)
            .expect("SSH URL password regex must compile")
    });

    // Redact Git `-c "http.extraHeader=..."` or `-c 'http.extraHeader=...'` where the whole
    // config assignment is quoted, including escaped inner quotes (e.g. Digest auth headers).
    static GIT_EXTRA_HEADER_FULL_DOUBLE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)("http\.extraheader\s*=\s*)(?:\\.|[^"\\])*""#)
            .expect("git double-quoted extraHeader regex must compile")
    });
    static GIT_EXTRA_HEADER_FULL_SINGLE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)('http\.extraheader\s*=\s*)(?:\\.|[^'\\])*'")
            .expect("git single-quoted extraHeader regex must compile")
    });

    // Redact Git `-c http.extraHeader="..."` (handling escaped quotes) or unquoted `-c http.extraHeader=...`.
    static GIT_EXTRA_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(http\.extraheader\s*=\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s]+)"#,
        )
        .expect("git extraHeader regex must compile")
    });

    // Redact JSON/quoted Authorization, Proxy-Authorization, X-Api-Key, Private-Token headers
    // while preserving quotes so JSON payloads stay valid.
    static AUTH_HEADER_DOUBLE_QUOTED_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(["']?\b(?:authorization|proxy-authorization|x-api-key|private-token)\b["']?\s*:\s*)"(?:\\.|[^"\\])*""#,
        )
        .expect("double-quoted auth header regex must compile")
    });
    static AUTH_HEADER_SINGLE_QUOTED_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(['\x22]?\b(?:authorization|proxy-authorization|x-api-key|private-token)\b['\x22]?\s*:\s*)'(?:\\.|[^'\\])*'",
        )
        .expect("single-quoted auth header regex must compile")
    });

    // Redact plain unquoted Authorization, Proxy-Authorization, X-Api-Key, Private-Token headers
    // through the end of the line (covering multi-parameter Digest headers with quoted fields).
    static AUTH_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\b(authorization|proxy-authorization|x-api-key|private-token)\s*:\s*[^"'\r\n][^\r\n]*"#,
        )
        .expect("auth header regex must compile")
    });

    // Redact standalone Bearer tokens.
    static BEARER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(bearer)\s+[A-Za-z0-9\-._~+/]+=*")
            .expect("bearer regex must compile")
    });

    // Redact well-known provider token formats (GitHub, GitLab, Atlassian/Jira, AWS).
    static PROVIDER_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_\-]{16,}|glrt-[A-Za-z0-9_\-]{16,}|ATATT3x[A-Za-z0-9_\-=]{20,}|AKIA[0-9A-Z]{16})\b",
        )
        .expect("provider token regex must compile")
    });

    // Redact CLI flag secrets: `--password=...`, `--token ...`, `--api-key=...`, etc.
    static CLI_SECRET_FLAG_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(--?(?:password|passwd|token|api[-_]?key|access[-_]?token|refresh[-_]?token|private[-_]?token|client[-_]?secret|secret)(?:=|\s+))(?:"[^"]*"|'[^']*'|[^\s&;,]+)"#,
        )
        .expect("CLI secret flag regex must compile")
    });

    // Redact line-oriented Git credential records (e.g. `password=pass word 42\r\n` or
    // `password="quoted secret`) whose values may contain spaces, start with literal quotes,
    // and terminate with either LF or CRLF.
    static GIT_CREDENTIAL_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)^(\s*(?:password|passwd)=)[^\r\n]+(\r?)$")
            .expect("git credential line regex must compile")
    });

    // Redact key=value or "key":"value" secrets in JSON, logs, and query strings.
    // Preserves double/single quotes when the original value was quoted so JSON stays valid.
    static KV_SECRET_DOUBLE_QUOTED_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(["']?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b["']?\s*[=:]\s*)"(?:\\.|[^"\\])*""#,
        )
        .expect("double-quoted key-value secret regex must compile")
    });
    static KV_SECRET_SINGLE_QUOTED_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(['\x22]?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b['\x22]?\s*[=:]\s*)'(?:\\.|[^'\\])*'",
        )
        .expect("single-quoted key-value secret regex must compile")
    });
    static KV_SECRET_UNQUOTED_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(["']?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b["']?\s*[=:]\s*)(?:\[REDACTED\]|[^\s&;,}\]"']+)"#,
        )
        .expect("unquoted key-value secret regex must compile")
    });

    let result = PEM_PRIVATE_KEY_RE.replace_all(input, "[REDACTED PRIVATE KEY]");
    let result = URL_CREDS_RE.replace_all(&result, format!("$1://{REDACTED_MARKER}@"));
    let result = SSH_URL_PASS_RE.replace_all(&result, format!("$1://$2:{REDACTED_MARKER}@"));
    let result =
        GIT_EXTRA_HEADER_FULL_DOUBLE_RE.replace_all(&result, format!("$1{REDACTED_MARKER}\""));
    let result =
        GIT_EXTRA_HEADER_FULL_SINGLE_RE.replace_all(&result, format!("$1{REDACTED_MARKER}'"));
    let result = GIT_EXTRA_HEADER_RE.replace_all(&result, format!("$1{REDACTED_MARKER}"));
    let result =
        AUTH_HEADER_DOUBLE_QUOTED_RE.replace_all(&result, format!("$1\"{REDACTED_MARKER}\""));
    let result =
        AUTH_HEADER_SINGLE_QUOTED_RE.replace_all(&result, format!("$1'{REDACTED_MARKER}'"));
    let result = AUTH_HEADER_RE.replace_all(&result, format!("$1: {REDACTED_MARKER}"));
    let result = BEARER_RE.replace_all(&result, format!("$1 {REDACTED_MARKER}"));
    let result = PROVIDER_TOKEN_RE.replace_all(&result, REDACTED_MARKER);
    let result = CLI_SECRET_FLAG_RE.replace_all(&result, format!("$1{REDACTED_MARKER}"));
    let result = GIT_CREDENTIAL_LINE_RE.replace_all(&result, format!("$1{REDACTED_MARKER}$2"));
    let result =
        KV_SECRET_DOUBLE_QUOTED_RE.replace_all(&result, format!("$1\"{REDACTED_MARKER}\""));
    let result = KV_SECRET_SINGLE_QUOTED_RE.replace_all(&result, format!("$1'{REDACTED_MARKER}'"));
    let result = KV_SECRET_UNQUOTED_RE.replace_all(&result, format!("$1{REDACTED_MARKER}"));
    result.into_owned()
}

/// Retains at most [`MAX_TAIL_LINES`] trailing lines and [`MAX_TAIL_BYTES`] trailing bytes,
/// always slicing on a valid UTF-8 character boundary.
fn truncate_tail(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    let tail_lines = if lines.len() > MAX_TAIL_LINES {
        lines[lines.len() - MAX_TAIL_LINES..].join("\n")
    } else {
        trimmed.to_string()
    };

    if tail_lines.len() <= MAX_TAIL_BYTES {
        return tail_lines;
    }

    let mut start = tail_lines.len() - MAX_TAIL_BYTES;
    while !tail_lines.is_char_boundary(start) {
        start += 1;
    }
    tail_lines[start..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_error_formats_and_serializes() {
        let err = AppError::internal("app.init", "something went wrong");
        assert_eq!(err.category, ErrorCategory::Internal);
        assert!(!err.recoverable);
        assert_eq!(
            err.to_string(),
            "[app.init] Unexpected Error: something went wrong"
        );

        let json = serde_json::to_value(&err).expect("AppError should serialize");
        assert_eq!(json["category"], "INTERNAL");
        assert_eq!(json["stage"], "app.init");
        assert_eq!(json["recoveryActions"][0]["kind"], "COPY_DIAGNOSTIC_BUNDLE");
    }

    #[test]
    fn key_category_constructors_match_spec_recovery_actions() {
        let ownership = AppError::git_repo_ownership(
            "git.status",
            "E:/Projects/Demo",
            TechnicalDetails::new().with_exit_code(128),
        );
        assert_eq!(ownership.category, ErrorCategory::GitRepoOwnership);
        assert!(ownership.recoverable);
        assert_eq!(
            ownership.recovery_actions,
            vec![RecoveryAction::TrustRepository {
                repo_path: "E:/Projects/Demo".to_string()
            }]
        );

        let ssh = AppError::git_auth_ssh(
            "clone.ssh",
            Some("https://github.com/settings/keys".to_string()),
            TechnicalDetails::new(),
        );
        assert_eq!(ssh.category, ErrorCategory::GitAuthSsh);
        assert!(ssh
            .recovery_actions
            .contains(&RecoveryAction::OpenSshKeyManager));
        assert!(ssh
            .recovery_actions
            .contains(&RecoveryAction::CopySshPublicKey));
        assert!(ssh.recovery_actions.contains(&RecoveryAction::OpenUrl {
            label: "Open Provider SSH Settings".to_string(),
            url: "https://github.com/settings/keys".to_string(),
        }));

        // Section 6 requires both GIT_AUTH_SSH and GIT_AUTH_HTTPS to offer SSH key manager,
        // public-key copy, and provider SSH URL when configured.
        let https = AppError::git_auth_https(
            "clone.https",
            Some("https://github.com/settings/keys".to_string()),
            TechnicalDetails::new(),
        );
        assert_eq!(https.category, ErrorCategory::GitAuthHttps);
        assert!(https
            .recovery_actions
            .contains(&RecoveryAction::OpenSshKeyManager));
        assert!(https
            .recovery_actions
            .contains(&RecoveryAction::CopySshPublicKey));
        assert!(https.recovery_actions.contains(&RecoveryAction::OpenUrl {
            label: "Open Provider SSH Settings".to_string(),
            url: "https://github.com/settings/keys".to_string(),
        }));
        assert!(https
            .recovery_actions
            .contains(&RecoveryAction::OpenSettings {
                section: Some("credentials".to_string()),
            }));
        assert!(https.recovery_actions.contains(&RecoveryAction::Retry));

        let https_no_url = AppError::git_auth_https("clone.https", None, TechnicalDetails::new());
        assert!(!https_no_url
            .recovery_actions
            .iter()
            .any(|a| matches!(a, RecoveryAction::OpenUrl { .. })));

        let push = AppError::git_push_rejected("push.send", true, TechnicalDetails::new());
        assert_eq!(push.category, ErrorCategory::GitPushRejected);
        assert!(push.message.contains("safely stored locally"));
        assert_eq!(push.recovery_actions, vec![RecoveryAction::UpdateFromServer]);

        let locked = AppError::fs_file_locked(
            "pull.apply",
            "Content/Map.umap",
            vec![LockingProcessInfo {
                pid: 14220,
                name: "UnrealEditor.exe".to_string(),
                app_type: LockingAppType::MainWindow,
                service_short_name: None,
            }],
            TechnicalDetails::new(),
        );
        assert_eq!(locked.category, ErrorCategory::FsFileLocked);
        assert_eq!(
            locked.technical.locking_process.as_deref(),
            Some("UnrealEditor.exe (PID 14220)")
        );
        assert_eq!(locked.technical.locking_processes.len(), 1);
        assert!(locked.message.contains("UnrealEditor.exe (PID 14220)"));
        assert_eq!(locked.recovery_actions, vec![RecoveryAction::Retry]);

        let editor = AppError::editor_running("pull.preflight", "UnrealEditor.exe", Some(4242));
        assert_eq!(editor.category, ErrorCategory::EditorRunning);
        assert!(editor
            .recovery_actions
            .contains(&RecoveryAction::FocusEditor {
                pid: Some(4242),
                process_name: "UnrealEditor.exe".to_string(),
            }));

        let tx = AppError::transaction_failed(
            "pull.merge",
            "Failed to apply snapshot",
            TechnicalDetails::new(),
        );
        assert_eq!(tx.category, ErrorCategory::TransactionFailed);
        assert_eq!(
            tx.recovery_actions,
            vec![
                RecoveryAction::RollbackTransaction,
                RecoveryAction::CopyDiagnosticBundle,
            ]
        );
    }

    #[test]
    fn redacts_basic_auth_and_token_urls_while_preserving_ssh_user() {
        let input = "git clone https://alice:s3cr3tPass@github.com/org/repo.git and https://ghp_1234567890abcdefghij1234567890@github.com/org/repo.git and socks5://proxyuser:proxypass@10.0.0.1:1080";
        let redacted = redact_secrets(input);
        assert!(!redacted.contains("s3cr3tPass"));
        assert!(!redacted.contains("ghp_1234567890"));
        assert!(!redacted.contains("proxypass"));
        assert!(redacted.contains("https://[REDACTED]@github.com/org/repo.git"));
        assert!(redacted.contains("socks5://[REDACTED]@10.0.0.1:1080"));

        // Standard SSH clone URL without password must stay readable.
        let ssh_normal = "git clone ssh://git@github.com/Allexin/GitQuay.git";
        assert_eq!(redact_secrets(ssh_normal), ssh_normal);

        // SSH URL with embedded password must redact the password.
        let ssh_pass = "ssh://git:my-ssh-pass@example.com/repo.git";
        assert_eq!(
            redact_secrets(ssh_pass),
            "ssh://git:[REDACTED]@example.com/repo.git"
        );
    }

    #[test]
    fn redacts_json_quoted_passwords_and_quoted_git_extra_header_in_technical_details() {
        let details = TechnicalDetails::new()
            .with_command(r#"git -c "http.extraHeader=X-Api-Key: demo-credential" fetch"#)
            .with_stderr(r#"{"error":"auth failed","password":"demo-credential","token":"tok-999"}"#);

        let cmd = details.command.as_deref().unwrap_or_default();
        let stderr = details.stderr_tail.as_deref().unwrap_or_default();

        assert!(
            !cmd.contains("demo-credential"),
            "quoted extraHeader credential leaked: {cmd}"
        );
        assert!(
            !stderr.contains("demo-credential"),
            "JSON quoted password leaked: {stderr}"
        );
        assert!(
            !stderr.contains("tok-999"),
            "JSON quoted token leaked: {stderr}"
        );

        // Redacted JSON payload should remain parseable JSON.
        let parsed: serde_json::Value =
            serde_json::from_str(stderr).expect("redacted JSON stderr should stay valid JSON");
        assert_eq!(parsed["password"], REDACTED_MARKER);
        assert_eq!(parsed["token"], REDACTED_MARKER);
    }

    #[test]
    fn redacts_json_headers_and_escaped_quotes_in_extra_header_across_storage_ipc_and_bundle() {
        let cmd_raw = r#"git -c "http.extraHeader=Authorization: Digest username=\"alice\", response=\"secret-digest-hash\"" fetch"#;
        let stderr_raw =
            r#"{"Authorization":"Basic ZGVtbzpwYXNz","X-Api-Key":"demo-credential"}"#;

        let details = TechnicalDetails::new()
            .with_command(cmd_raw)
            .with_stderr(stderr_raw);

        // 1. Stored TechnicalDetails must not contain any credential values.
        let stored_cmd = details.command.as_deref().unwrap_or_default();
        let stored_stderr = details.stderr_tail.as_deref().unwrap_or_default();
        assert!(!stored_cmd.contains("secret-digest-hash"), "leaked in stored cmd: {stored_cmd}");
        assert!(!stored_stderr.contains("ZGVtbzpwYXNz"), "leaked in stored stderr: {stored_stderr}");
        assert!(!stored_stderr.contains("demo-credential"), "leaked in stored stderr: {stored_stderr}");

        let parsed_stderr: serde_json::Value =
            serde_json::from_str(stored_stderr).expect("redacted JSON headers must stay valid JSON");
        assert_eq!(parsed_stderr["Authorization"], REDACTED_MARKER);
        assert_eq!(parsed_stderr["X-Api-Key"], REDACTED_MARKER);

        // 2. Even if raw strings are placed directly on AppError, IPC JSON and diagnostic bundle redact them.
        let raw_err = AppError {
            category: ErrorCategory::GitAuthHttps,
            stage: "fetch.http".to_string(),
            title: "Auth Failed".to_string(),
            message: "HTTP request failed".to_string(),
            technical: Box::new(TechnicalDetails {
                command: Some(cmd_raw.to_string()),
                exit_code: Some(128),
                stdout_tail: None,
                stderr_tail: Some(stderr_raw.to_string()),
                file_path: None,
                locking_process: None,
                locking_processes: Vec::new(),
                committed_hash: None,
                committed_branch: None,
            }),
            recovery_actions: Vec::new(),
            recoverable: true,
        };

        let ipc_json = serde_json::to_string(&raw_err).expect("IPC JSON should serialize");
        let bundle = raw_err.to_diagnostic_bundle();
        for payload in [&ipc_json, &bundle] {
            for secret in ["secret-digest-hash", "ZGVtbzpwYXNz", "demo-credential"] {
                assert!(
                    !payload.contains(secret),
                    "secret '{secret}' leaked in payload: {payload}"
                );
            }
            let _: serde_json::Value =
                serde_json::from_str(payload).expect("payload must be valid parseable JSON");
        }
    }

    #[test]
    fn redacts_git_credential_spaces_plain_digest_header_and_json_url_password_boundaries() {
        let cred_record = "protocol=https\nhost=example.test\nusername=alice\npassword=pass word 42";
        let digest_header =
            r#"Authorization: Digest username="alice", realm="git", nonce="n1", response="digest-secret-99""#;
        let json_url_and_pass = r#"{"url":"https://example.test","password":"my@super-secret"}"#;

        let details = TechnicalDetails::new()
            .with_stdout(cred_record)
            .with_stderr(format!("{digest_header}\n{json_url_and_pass}"));

        let stored_stdout = details.stdout_tail.as_deref().unwrap_or_default();
        let stored_stderr = details.stderr_tail.as_deref().unwrap_or_default();

        // 1. Git credential record with spaces in password must be fully redacted.
        assert!(
            !stored_stdout.contains("pass word") && !stored_stdout.contains("word 42"),
            "Git credential password leaked in stored stdout: {stored_stdout}"
        );
        assert!(stored_stdout.contains("password=[REDACTED]"));

        // 2. Plain Digest header must not retain quoted response hash.
        assert!(
            !stored_stderr.contains("digest-secret-99"),
            "Digest response leaked in stored stderr: {stored_stderr}"
        );

        // 3. URL rule must not cross JSON field boundary, and JSON password must be redacted cleanly.
        assert!(
            !stored_stderr.contains("super-secret"),
            "JSON password with '@' leaked in stored stderr: {stored_stderr}"
        );
        let json_line = stored_stderr
            .lines()
            .last()
            .expect("expected JSON line in stderr");
        let parsed_json: serde_json::Value =
            serde_json::from_str(json_line).expect("JSON line must stay valid parseable JSON");
        assert_eq!(parsed_json["url"], "https://example.test");
        assert_eq!(parsed_json["password"], REDACTED_MARKER);

        // 4. Verify exported diagnostic bundle and IPC JSON also redact all three cases cleanly.
        let err = AppError {
            category: ErrorCategory::GitAuthHttps,
            stage: "fetch.http".to_string(),
            title: "Auth Failed".to_string(),
            message: "Credential rejected".to_string(),
            technical: Box::new(TechnicalDetails {
                command: None,
                exit_code: Some(128),
                stdout_tail: Some(cred_record.to_string()),
                stderr_tail: Some(format!("{digest_header}\n{json_url_and_pass}")),
                file_path: None,
                locking_process: None,
                locking_processes: Vec::new(),
                committed_hash: None,
                committed_branch: None,
            }),
            recovery_actions: Vec::new(),
            recoverable: true,
        };

        for payload in [
            serde_json::to_string(&err).expect("IPC JSON should serialize"),
            err.to_diagnostic_bundle(),
        ] {
            for leaked in ["word 42", "digest-secret-99", "super-secret"] {
                assert!(
                    !payload.contains(leaked),
                    "secret '{leaked}' leaked in payload: {payload}"
                );
            }
            let _: serde_json::Value =
                serde_json::from_str(&payload).expect("payload must be valid parseable JSON");
        }
    }

    #[test]
    fn redacts_rfc3986_comma_apostrophe_userinfo_and_crlf_or_quoted_git_credential_lines() {
        // 1. Valid RFC 3986 §3.2.1 userinfo with commas and apostrophes must be redacted,
        //    while adjacent JSON fields remain untouched.
        let comma_url = "https://alice:demo,credential@example.test/repo.git";
        let apostrophe_url = "https://alice:o'brien@example.test/repo.git";
        let adjacent_json =
            r#"{"url":"https://example.test/repo.git","email":"alice@example.test"}"#;

        let url_details = TechnicalDetails::new()
            .with_command(format!("git clone {comma_url} && git clone {apostrophe_url}"))
            .with_stderr(adjacent_json);

        let stored_cmd = url_details.command.as_deref().unwrap_or_default();
        assert!(!stored_cmd.contains("demo,credential"), "comma password leaked: {stored_cmd}");
        assert!(!stored_cmd.contains("o'brien"), "apostrophe password leaked: {stored_cmd}");
        assert!(stored_cmd.contains("https://[REDACTED]@example.test/repo.git"));

        let stored_json = url_details.stderr_tail.as_deref().unwrap_or_default();
        let parsed: serde_json::Value =
            serde_json::from_str(stored_json).expect("adjacent JSON must remain valid");
        assert_eq!(parsed["url"], "https://example.test/repo.git");
        assert_eq!(parsed["email"], "alice@example.test");

        // 2. Git credential lines with CRLF endings and quote-prefixed values must be fully
        //    redacted in both stored TechnicalDetails and exported diagnostic bundles.
        let crlf_and_quoted = concat!(
            "protocol=https\r\n",
            "host=example.test\r\n",
            "username=alice\r\n",
            "password=pass word 42\r\n",
            "passwd=\"quoted secret\" trailing\r\n",
            "password='single-quote secret\n",
        );

        let cred_details = TechnicalDetails::new().with_stdout(crlf_and_quoted);
        let stored_stdout = cred_details.stdout_tail.as_deref().unwrap_or_default();
        for leaked in ["word 42", "quoted secret", "trailing", "single-quote secret"] {
            assert!(
                !stored_stdout.contains(leaked),
                "credential fragment '{leaked}' leaked in stored stdout: {stored_stdout}"
            );
        }

        let err = AppError {
            category: ErrorCategory::GitAuthHttps,
            stage: "credential.fill".to_string(),
            title: "Auth Failed".to_string(),
            message: format!("Failed for {comma_url} and {apostrophe_url}"),
            technical: Box::new(TechnicalDetails {
                command: Some(format!("git fetch {comma_url}")),
                exit_code: Some(128),
                stdout_tail: Some(crlf_and_quoted.to_string()),
                stderr_tail: Some(adjacent_json.to_string()),
                file_path: None,
                locking_process: None,
                locking_processes: Vec::new(),
                committed_hash: None,
                committed_branch: None,
            }),
            recovery_actions: Vec::new(),
            recoverable: true,
        };

        for payload in [
            serde_json::to_string(&err).expect("IPC JSON should serialize"),
            err.to_diagnostic_bundle(),
        ] {
            for leaked in [
                "demo,credential",
                "o'brien",
                "word 42",
                "quoted secret",
                "trailing",
                "single-quote secret",
            ] {
                assert!(
                    !payload.contains(leaked),
                    "secret '{leaked}' leaked in payload: {payload}"
                );
            }
            let parsed_payload: serde_json::Value =
                serde_json::from_str(&payload).expect("payload must be valid parseable JSON");
            assert_eq!(parsed_payload["technical"]["stderrTail"], adjacent_json);
        }
    }

    #[test]
    fn trust_repository_preserves_exact_path_for_ipc_and_redacts_diagnostic_bundle() {
        let exact_path = r"C:\work\token=demo\repo";
        let err = AppError::git_repo_ownership("git.status", exact_path, TechnicalDetails::new());

        // IPC payload must preserve the exact repository path so the one-click action targets
        // the real directory rather than a mangled redacted string.
        let ipc_json = serde_json::to_string(&err).expect("IPC JSON should serialize");
        let parsed_ipc: serde_json::Value =
            serde_json::from_str(&ipc_json).expect("IPC JSON must be valid");
        assert_eq!(parsed_ipc["recoveryActions"][0]["kind"], "TRUST_REPOSITORY");
        assert_eq!(parsed_ipc["recoveryActions"][0]["repoPath"], exact_path);

        // Exported diagnostic bundle must redact sensitive-looking path segments.
        let bundle = err.to_diagnostic_bundle();
        assert!(
            !bundle.contains("token=demo"),
            "diagnostic bundle should redact repoPath: {bundle}"
        );
        let parsed_bundle: serde_json::Value =
            serde_json::from_str(&bundle).expect("diagnostic bundle must be valid JSON");
        assert_eq!(
            parsed_bundle["recoveryActions"][0]["repoPath"],
            r"C:\work\token=[REDACTED]"
        );
    }

    #[test]
    fn redacts_headers_bearer_provider_tokens_cli_flags_and_pem_keys() {
        let raw = concat!(
            "git -c http.extraHeader=\"Authorization: Basic dXNlcjpwYXNz\" fetch\n",
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig\n",
            "X-Api-Key: super-secret-api-key\n",
            "glpat-abcdef1234567890xyz\n",
            "ATATT3xFfGF0123456789abcdefghijk\n",
            "AKIAIOSFODNN7EXAMPLE\n",
            "--password=hunter2 --token my_secret_token\n",
            "api_key=\"topsecret\" refresh_token=rt_999\n",
            "-----BEGIN OPENSSH PRIVATE KEY-----\n",
            "b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=\n",
            "-----END OPENSSH PRIVATE KEY-----",
        );

        let redacted = redact_secrets(raw);
        for leaked in [
            "dXNlcjpwYXNz",
            "eyJhbGciOiJIUzI1NiJ9",
            "super-secret-api-key",
            "glpat-abcdef1234567890xyz",
            "ATATT3xFfGF0123456789abcdefghijk",
            "AKIAIOSFODNN7EXAMPLE",
            "hunter2",
            "my_secret_token",
            "topsecret",
            "rt_999",
            "b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=",
        ] {
            assert!(
                !redacted.contains(leaked),
                "expected '{leaked}' to be redacted, got:\n{redacted}"
            );
        }
        // Redaction must be idempotent across repeated passes.
        assert_eq!(redact_secrets(&redacted), redacted);
        assert!(redacted.contains("[REDACTED PRIVATE KEY]"));
    }

    #[test]
    fn ipc_serialization_and_diagnostic_bundle_enforce_redaction_and_valid_json() {
        // Construct an AppError directly with unredacted secrets in public fields AND in RecoveryAction::OpenUrl.
        let err = AppError {
            category: ErrorCategory::GitAuthHttps,
            stage: "push.send".to_string(),
            title: "Auth Failed".to_string(),
            message: "Bearer raw-message-token".to_string(),
            technical: Box::new(TechnicalDetails {
                command: Some(r#"git -c "http.extraHeader=X-Api-Key: raw-cmd-secret" push"#.to_string()),
                exit_code: Some(128),
                stdout_tail: None,
                stderr_tail: Some(r#"{"password":"raw-stderr-secret"}"#.to_string()),
                file_path: None,
                locking_process: None,
                locking_processes: Vec::new(),
                committed_hash: None,
                committed_branch: None,
            }),
            recovery_actions: vec![RecoveryAction::OpenUrl {
                label: "Provider Settings".to_string(),
                url: "https://git.example.com/settings?token=demo-credential".to_string(),
            }],
            recoverable: true,
        };

        // 1. IPC boundary serialization (`serde_json::to_string`) must redact everything and produce valid JSON.
        let ipc_json = serde_json::to_string(&err).expect("IPC serialization should succeed");
        for secret in [
            "raw-message-token",
            "raw-cmd-secret",
            "raw-stderr-secret",
            "demo-credential",
        ] {
            assert!(
                !ipc_json.contains(secret),
                "IPC JSON leaked '{secret}': {ipc_json}"
            );
        }
        let parsed_ipc: serde_json::Value =
            serde_json::from_str(&ipc_json).expect("IPC JSON must be valid JSON");
        assert_eq!(
            parsed_ipc["recoveryActions"][0]["url"],
            "https://git.example.com/settings?token=[REDACTED]"
        );

        // 2. Diagnostic bundle must also be valid, parseable JSON with all secrets redacted.
        let bundle = err.to_diagnostic_bundle();
        for secret in [
            "raw-message-token",
            "raw-cmd-secret",
            "raw-stderr-secret",
            "demo-credential",
        ] {
            assert!(
                !bundle.contains(secret),
                "diagnostic bundle leaked '{secret}': {bundle}"
            );
        }
        let parsed_bundle: serde_json::Value =
            serde_json::from_str(&bundle).expect("diagnostic bundle must be valid parseable JSON");
        assert_eq!(
            parsed_bundle["recoveryActions"][0]["url"],
            "https://git.example.com/settings?token=[REDACTED]"
        );
    }

    #[test]
    fn truncate_tail_keeps_last_lines_and_respects_utf8_boundaries() {
        let many_lines = (1..=80)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = truncate_tail(&many_lines);
        assert!(tail.contains("line-80"));
        assert!(!tail.contains("line-1\n"));
        assert_eq!(tail.lines().count(), MAX_TAIL_LINES);

        // Multi-byte UTF-8 characters must not panic when truncated by byte limit.
        let unicode = "Привет-".repeat(1000);
        let truncated = truncate_tail(&unicode);
        assert!(truncated.len() <= MAX_TAIL_BYTES);
        assert!(truncated.ends_with("Привет-"));
    }
}
