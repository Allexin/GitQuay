//! Cross-platform Git executable resolution, version + LFS verification, and install guidance.
//!
//! Follows `docs/SPECIFICATION.md` Section 5:
//! - Minimum supported Git version is **2.30.0** and `git-lfs` availability is verified.
//! - **Windows:** (1) user-configured Git path override -> (2) managed portable MinGit in
//!   `%AppData%/GitQuay/tools/git/` -> (3) system `git` on `PATH` (>= 2.30 + `git-lfs`).
//! - **Linux:** (1) user-configured Git path override -> (2) system `git` on `PATH` (>= 2.30 +
//!   `git-lfs`); never downloads MinGit; returns distro-specific install command parsed from
//!   `/etc/os-release`.
//! - **macOS:** (1) user-configured Git path override -> (2) system/Homebrew `git` on `PATH`
//!   (>= 2.30 + `git-lfs`); never downloads MinGit; returns `xcode-select --install` /
//!   `brew install git git-lfs`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::runner::{build_git_argv, build_git_process_command};

/// Minimum required Git version (`2.30.0`).
pub const MIN_GIT_VERSION: GitVersion = GitVersion {
    major: 2,
    minor: 30,
    patch: 0,
};

/// Semantic Git version parsed from `git --version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Returns `true` if this version satisfies [`MIN_GIT_VERSION`] (`>= 2.30.0`).
    pub fn meets_minimum(self) -> bool {
        self >= MIN_GIT_VERSION
    }
}

impl fmt::Display for GitVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parses a `git --version` output string into a [`GitVersion`].
///
/// Examples:
/// - `git version 2.47.1.windows.1` -> `2.47.1`
/// - `git version 2.39.3 (Apple Git-146)` -> `2.39.3`
/// - `git version 2.43.0` -> `2.43.0`
pub fn parse_git_version(output: &str) -> Option<GitVersion> {
    static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(\d+)\.(\d+)(?:\.(\d+))?").expect("git version regex must compile")
    });

    let caps = VERSION_RE.captures(output)?;
    let major = caps.get(1)?.as_str().parse().ok()?;
    let minor = caps.get(2)?.as_str().parse().ok()?;
    let patch = caps
        .get(3)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0);

    Some(GitVersion::new(major, minor, patch))
}

/// Target operating system used during Git resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum TargetPlatform {
    Windows,
    Linux,
    MacOs,
}

impl TargetPlatform {
    /// Returns the compile-time host platform.
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::MacOs => "macos",
        }
    }
}

/// Where the resolved Git binary came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GitSource {
    /// Explicitly configured by the user in settings.
    UserOverride,
    /// Managed portable MinGit cached in `%AppData%/GitQuay/tools/git/` (Windows only).
    ManagedPortable,
    /// System `git` discovered on `PATH`.
    SystemPath,
}

/// Successfully resolved and verified Git installation (Git >= 2.30 with `git-lfs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGit {
    pub executable: PathBuf,
    pub version: GitVersion,
    pub source: GitSource,
    /// Output of `git lfs version` when `git-lfs` is available.
    pub lfs_version: Option<String>,
}

/// Reason why Git resolution failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GitResolutionIssue {
    /// No `git` binary was found in any search location.
    NotFound,
    /// A `git` binary was found, but its version is older than 2.30.0.
    #[serde(rename_all = "camelCase")]
    VersionTooOld {
        found: GitVersion,
        minimum: GitVersion,
        executable: String,
    },
    /// A compatible Git (>= 2.30.0) was found, but `git-lfs` is not available.
    #[serde(rename_all = "camelCase")]
    LfsMissing {
        version: GitVersion,
        executable: String,
    },
    /// The user-configured override path could not be executed or failed verification.
    #[serde(rename_all = "camelCase")]
    InvalidOverride { path: String, reason: String },
}

/// Structured platform-specific installation guidance returned when Git or `git-lfs` is missing or too old.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GitInstallGuidance {
    pub platform: TargetPlatform,
    pub distro_id: Option<String>,
    pub distro_name: Option<String>,
    /// `true` only on Windows (where GitQuay can download portable MinGit); always `false` on Linux/macOS.
    pub can_auto_provision_portable: bool,
    pub summary: String,
    pub commands: Vec<String>,
    pub issue: GitResolutionIssue,
}

/// Structured failure returned when no suitable Git + Git LFS installation is found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitResolutionError {
    pub guidance: Box<GitInstallGuidance>,
    pub technical: Box<TechnicalDetails>,
}

impl GitResolutionError {
    /// Creates a new [`GitResolutionError`] with boxed payloads to keep `Result` error sizes compact.
    pub fn new(guidance: GitInstallGuidance, technical: TechnicalDetails) -> Self {
        Self {
            guidance: Box::new(guidance),
            technical: Box::new(technical),
        }
    }

    /// Converts this resolution error into a user-facing [`AppError`] with recovery actions.
    pub fn into_app_error(self) -> AppError {
        let mut msg = self.guidance.summary.clone();
        if !self.guidance.commands.is_empty() {
            msg.push_str("\n\nRecommended command(s):\n");
            for cmd in &self.guidance.commands {
                msg.push_str("  ");
                msg.push_str(cmd);
                msg.push('\n');
            }
        }

        let mut technical = *self.technical;
        if technical.file_path.is_none() {
            match &self.guidance.issue {
                GitResolutionIssue::InvalidOverride { path, .. } => {
                    technical = technical.with_file_path(path.clone());
                }
                GitResolutionIssue::VersionTooOld { executable, .. }
                | GitResolutionIssue::LfsMissing { executable, .. } => {
                    technical = technical.with_file_path(executable.clone());
                }
                GitResolutionIssue::NotFound => {}
            }
        }

        let title = match self.guidance.issue {
            GitResolutionIssue::LfsMissing { .. } => "Git LFS Required",
            _ => "Compatible Git Installation Required",
        };

        AppError::new(
            ErrorCategory::Platform,
            "git.resolve",
            title,
            msg.trim_end(),
            technical,
            vec![
                RecoveryAction::OpenSettings {
                    section: Some("git".to_string()),
                },
                RecoveryAction::Retry,
            ],
            true,
        )
    }
}

impl From<GitResolutionError> for AppError {
    fn from(value: GitResolutionError) -> Self {
        value.into_app_error()
    }
}

/// Parsed fields from Linux `/etc/os-release`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsReleaseInfo {
    pub id: Option<String>,
    pub id_like: Vec<String>,
    pub pretty_name: Option<String>,
}

/// Parses the contents of `/etc/os-release` into an [`OsReleaseInfo`].
pub fn parse_os_release(contents: &str) -> OsReleaseInfo {
    let mut map = HashMap::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, raw_val)) = trimmed.split_once('=') {
            let val = raw_val
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            map.insert(key.trim().to_ascii_uppercase(), val);
        }
    }

    let id = map.get("ID").map(|s| s.to_ascii_lowercase());
    let id_like = map
        .get("ID_LIKE")
        .map(|s| {
            s.split_whitespace()
                .map(|part| part.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let pretty_name = map
        .get("PRETTY_NAME")
        .or_else(|| map.get("NAME"))
        .cloned();

    OsReleaseInfo {
        id,
        id_like,
        pretty_name,
    }
}

/// Builds structured Linux install guidance from the contents of `/etc/os-release`.
pub fn linux_install_guidance_from_os_release(
    os_release_contents: Option<&str>,
    issue: GitResolutionIssue,
) -> GitInstallGuidance {
    let info = os_release_contents
        .map(parse_os_release)
        .unwrap_or_default();

    let matches_family = |names: &[&str]| -> bool {
        if let Some(ref id) = info.id {
            if names.iter().any(|n| id == n) {
                return true;
            }
        }
        info.id_like
            .iter()
            .any(|like| names.iter().any(|n| like == n))
    };

    let (commands, family_hint) = if matches_family(&["debian", "ubuntu", "pop", "linuxmint", "kali"])
    {
        (
            vec!["sudo apt update && sudo apt install -y git git-lfs".to_string()],
            "APT (Debian/Ubuntu)",
        )
    } else if matches_family(&["fedora", "rhel", "centos", "rocky", "almalinux"]) {
        (
            vec!["sudo dnf install -y git git-lfs".to_string()],
            "DNF (Fedora/RHEL)",
        )
    } else if matches_family(&["arch", "manjaro", "endeavouros"]) {
        (
            vec!["sudo pacman -S --needed git git-lfs".to_string()],
            "pacman (Arch Linux)",
        )
    } else if matches_family(&["opensuse", "opensuse-tumbleweed", "opensuse-leap", "suse", "sles"]) {
        (
            vec!["sudo zypper install -y git git-lfs".to_string()],
            "zypper (openSUSE/SUSE)",
        )
    } else if matches_family(&["alpine"]) {
        (
            vec!["sudo apk add git git-lfs".to_string()],
            "apk (Alpine Linux)",
        )
    } else {
        (
            vec![
                "Install 'git' (>= 2.30) and 'git-lfs' using your distribution's package manager"
                    .to_string(),
            ],
            "your distribution's package manager",
        )
    };

    let summary = match &issue {
        GitResolutionIssue::NotFound => format!(
            "Git (>= {MIN_GIT_VERSION}) was not found on PATH. Install Git and Git LFS using {family_hint}, then recheck or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::VersionTooOld { found, minimum, .. } => format!(
            "Detected Git {found}, which is older than the required {minimum}. Upgrade Git using {family_hint}, then recheck or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::LfsMissing { version, .. } => format!(
            "Detected Git {version}, but Git LFS ('git-lfs') is missing. Install Git LFS using {family_hint}, then recheck or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::InvalidOverride { path, .. } => format!(
            "Configured Git path '{path}' could not be verified. Check the path in Settings or install Git and Git LFS using {family_hint}."
        ),
    };

    GitInstallGuidance {
        platform: TargetPlatform::Linux,
        distro_id: info.id,
        distro_name: info.pretty_name,
        can_auto_provision_portable: false,
        summary,
        commands,
        issue,
    }
}

/// Builds structured macOS install guidance (`xcode-select` and Homebrew).
pub fn macos_install_guidance(issue: GitResolutionIssue) -> GitInstallGuidance {
    let summary = match &issue {
        GitResolutionIssue::NotFound => format!(
            "Git (>= {MIN_GIT_VERSION}) was not found on PATH. Install Xcode Command Line Tools or Homebrew Git, then recheck or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::VersionTooOld { found, minimum, .. } => format!(
            "Detected Git {found}, which is older than the required {minimum}. Upgrade Git via Xcode Command Line Tools or Homebrew, then recheck."
        ),
        GitResolutionIssue::LfsMissing { version, .. } => format!(
            "Detected Git {version}, but Git LFS ('git-lfs') is missing. Install Git LFS via Homebrew, then recheck."
        ),
        GitResolutionIssue::InvalidOverride { path, .. } => format!(
            "Configured Git path '{path}' could not be verified. Check the path in Settings or install Git via Xcode Command Line Tools / Homebrew."
        ),
    };

    GitInstallGuidance {
        platform: TargetPlatform::MacOs,
        distro_id: None,
        distro_name: None,
        can_auto_provision_portable: false,
        summary,
        commands: vec![
            "xcode-select --install".to_string(),
            "brew install git git-lfs".to_string(),
        ],
        issue,
    }
}

/// Builds structured Windows install guidance.
pub fn windows_install_guidance(issue: GitResolutionIssue) -> GitInstallGuidance {
    let summary = match &issue {
        GitResolutionIssue::NotFound => format!(
            "Git (>= {MIN_GIT_VERSION}) was not found. Install Git for Windows (with Git LFS), place portable MinGit in %AppData%/GitQuay/tools/git, or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::VersionTooOld { found, minimum, .. } => format!(
            "Detected Git {found}, which is older than the required {minimum}. Upgrade Git for Windows, update portable MinGit in %AppData%/GitQuay/tools/git, or configure a custom Git path in Settings."
        ),
        GitResolutionIssue::LfsMissing { version, .. } => format!(
            "Detected Git {version}, but Git LFS ('git-lfs') is missing. Install Git for Windows with Git LFS or configure a Git installation with Git LFS in Settings."
        ),
        GitResolutionIssue::InvalidOverride { path, .. } => format!(
            "Configured Git path '{path}' could not be verified. Update the path in Settings or install Git for Windows (with Git LFS)."
        ),
    };

    GitInstallGuidance {
        platform: TargetPlatform::Windows,
        distro_id: None,
        distro_name: None,
        can_auto_provision_portable: false,
        summary,
        commands: vec!["winget install --id Git.Git -e".to_string()],
        issue,
    }
}

/// Returns the managed portable MinGit root directory on Windows (`%AppData%/GitQuay/tools/git`).
pub fn managed_portable_git_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("GitQuay").join("tools").join("git")
}

/// Candidate executable locations inside a managed portable MinGit installation.
pub fn managed_portable_git_candidates(app_data_dir: &Path) -> Vec<PathBuf> {
    let root = managed_portable_git_dir(app_data_dir);
    vec![
        root.join("cmd").join("git.exe"),
        root.join("mingw64").join("bin").join("git.exe"),
        root.join("bin").join("git.exe"),
        root.join("git.exe"),
    ]
}

/// Configuration for [`resolve_git_with_options`], enabling deterministic cross-platform tests.
#[derive(Debug, Clone)]
pub struct ResolveOptions {
    pub platform: TargetPlatform,
    pub user_override: Option<PathBuf>,
    pub app_data_dir: Option<PathBuf>,
    pub path_env: Option<OsString>,
    /// Optional pre-loaded `/etc/os-release` contents (when `None` on Linux, `/etc/os-release` is read).
    pub os_release_contents: Option<String>,
}

impl Default for ResolveOptions {
    fn default() -> Self {
        let app_data_dir = std::env::var_os("APPDATA").map(PathBuf::from);
        let path_env = std::env::var_os("PATH");
        Self {
            platform: TargetPlatform::current(),
            user_override: None,
            app_data_dir,
            path_env,
            os_release_contents: None,
        }
    }
}

/// Result of probing a candidate Git executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProbeResult {
    pub version: GitVersion,
    pub lfs_version: Option<String>,
}

/// Structured failure from probing a candidate Git executable.
///
/// Keeps raw stderr separate from the stable user-facing reason so multiline diagnostics
/// are routed exclusively into bounded, secret-redacted [`TechnicalDetails`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProbeError {
    pub reason: String,
    pub exit_code: Option<i32>,
    pub stderr: Option<String>,
}

impl GitProbeError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            exit_code: None,
            stderr: None,
        }
    }

    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    pub fn with_stderr(mut self, stderr: impl Into<String>) -> Self {
        let s = stderr.into();
        if !s.trim().is_empty() {
            self.stderr = Some(s);
        }
        self
    }
}

/// Resolves a compatible Git + Git LFS installation using host defaults and an optional user override.
pub async fn resolve_git(user_override: Option<PathBuf>) -> Result<ResolvedGit, GitResolutionError> {
    let options = ResolveOptions {
        user_override,
        ..ResolveOptions::default()
    };
    resolve_git_with_options(&options, |path| Box::pin(probe_git_executable(path))).await
}

/// Resolves a compatible Git + Git LFS installation using explicit [`ResolveOptions`] and a custom prober.
pub async fn resolve_git_with_options<F>(
    options: &ResolveOptions,
    mut probe: F,
) -> Result<ResolvedGit, GitResolutionError>
where
    F: FnMut(
        PathBuf,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<GitProbeResult, GitProbeError>> + Send>,
    >,
{
    let mut missing_lfs_candidate: Option<(PathBuf, GitVersion)> = None;
    let mut too_old_candidate: Option<(PathBuf, GitVersion)> = None;

    // 1. User-configured Git path override (all platforms).
    if let Some(ref override_path) = options.user_override {
        match probe(override_path.clone()).await {
            Ok(info) if info.version.meets_minimum() && info.lfs_version.is_some() => {
                return Ok(ResolvedGit {
                    executable: override_path.clone(),
                    version: info.version,
                    source: GitSource::UserOverride,
                    lfs_version: info.lfs_version,
                });
            }
            Ok(info) if info.version.meets_minimum() => {
                let issue = GitResolutionIssue::LfsMissing {
                    version: info.version,
                    executable: override_path.display().to_string(),
                };
                return Err(GitResolutionError::new(
                    build_guidance(options, issue),
                    TechnicalDetails::new().with_file_path(override_path.display().to_string()),
                ));
            }
            Ok(info) => {
                let issue = GitResolutionIssue::VersionTooOld {
                    found: info.version,
                    minimum: MIN_GIT_VERSION,
                    executable: override_path.display().to_string(),
                };
                return Err(GitResolutionError::new(
                    build_guidance(options, issue),
                    TechnicalDetails::new().with_file_path(override_path.display().to_string()),
                ));
            }
            Err(probe_err) => {
                let mut technical = TechnicalDetails::new()
                    .with_file_path(override_path.display().to_string());
                if let Some(code) = probe_err.exit_code {
                    technical = technical.with_exit_code(code);
                }
                if let Some(stderr) = probe_err.stderr {
                    technical = technical.with_stderr(stderr);
                }
                let issue = GitResolutionIssue::InvalidOverride {
                    path: override_path.display().to_string(),
                    reason: probe_err.reason,
                };
                return Err(GitResolutionError::new(
                    build_guidance(options, issue),
                    technical,
                ));
            }
        }
    }

    // 2. Windows only: managed portable MinGit in %AppData%/GitQuay/tools/git/.
    if options.platform == TargetPlatform::Windows {
        if let Some(ref app_data) = options.app_data_dir {
            for candidate in managed_portable_git_candidates(app_data) {
                if !candidate.is_file() {
                    continue;
                }
                if let Ok(info) = probe(candidate.clone()).await {
                    if info.version.meets_minimum() && info.lfs_version.is_some() {
                        return Ok(ResolvedGit {
                            executable: candidate,
                            version: info.version,
                            source: GitSource::ManagedPortable,
                            lfs_version: info.lfs_version,
                        });
                    }
                    if info.version.meets_minimum() {
                        if missing_lfs_candidate.is_none() {
                            missing_lfs_candidate = Some((candidate, info.version));
                        }
                    } else if too_old_candidate.is_none() {
                        too_old_candidate = Some((candidate, info.version));
                    }
                }
            }
        }
    }

    // 3. System git on PATH (all platforms).
    for candidate in find_git_candidates_on_path(options.platform, options.path_env.as_deref()) {
        if let Ok(info) = probe(candidate.clone()).await {
            if info.version.meets_minimum() && info.lfs_version.is_some() {
                return Ok(ResolvedGit {
                    executable: candidate,
                    version: info.version,
                    source: GitSource::SystemPath,
                    lfs_version: info.lfs_version,
                });
            }
            if info.version.meets_minimum() {
                if missing_lfs_candidate.is_none() {
                    missing_lfs_candidate = Some((candidate, info.version));
                }
            } else if too_old_candidate.is_none() {
                too_old_candidate = Some((candidate, info.version));
            }
        }
    }

    let issue = if let Some((exe, version)) = missing_lfs_candidate {
        GitResolutionIssue::LfsMissing {
            version,
            executable: exe.display().to_string(),
        }
    } else if let Some((exe, found)) = too_old_candidate {
        GitResolutionIssue::VersionTooOld {
            found,
            minimum: MIN_GIT_VERSION,
            executable: exe.display().to_string(),
        }
    } else {
        GitResolutionIssue::NotFound
    };

    Err(GitResolutionError::new(
        build_guidance(options, issue),
        TechnicalDetails::default(),
    ))
}

fn build_guidance(options: &ResolveOptions, issue: GitResolutionIssue) -> GitInstallGuidance {
    match options.platform {
        TargetPlatform::Windows => windows_install_guidance(issue),
        TargetPlatform::MacOs => macos_install_guidance(issue),
        TargetPlatform::Linux => {
            let os_release = options
                .os_release_contents
                .clone()
                .or_else(read_host_os_release);
            linux_install_guidance_from_os_release(os_release.as_deref(), issue)
        }
    }
}

fn read_host_os_release() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/etc/os-release").ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn find_git_candidates_on_path(
    platform: TargetPlatform,
    path_env: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let Some(path_env) = path_env else {
        return Vec::new();
    };

    let exe_names: &[&str] = match platform {
        TargetPlatform::Windows => &["git.exe", "git.cmd"],
        TargetPlatform::Linux | TargetPlatform::MacOs => &["git"],
    };

    let mut found = Vec::new();
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in exe_names {
            let candidate = dir.join(name);
            if candidate.is_file() && !found.contains(&candidate) {
                found.push(candidate);
            }
        }
    }
    found
}

/// Probes an actual Git executable for its version (`git --version`) and Git LFS
/// availability (`git lfs version`), using the shared mandatory `-c` flags and env vars.
pub async fn probe_git_executable(executable: PathBuf) -> Result<GitProbeResult, GitProbeError> {
    let argv = build_git_argv(&[], false, "--version", &[]);
    let mut cmd = build_git_process_command(&executable, &argv, None, &[], false, false);

    let output = cmd.output().await.map_err(|err| {
        GitProbeError::new("Executable could not be started").with_stderr(err.to_string())
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let mut probe_err =
            GitProbeError::new("Version check exited with non-zero status").with_stderr(stderr);
        if let Some(code) = output.status.code() {
            probe_err = probe_err.with_exit_code(code);
        }
        return Err(probe_err);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = parse_git_version(&stdout).ok_or_else(|| {
        GitProbeError::new("Unrecognized Git version output").with_stderr(stdout.into_owned())
    })?;

    let lfs_version = probe_git_lfs(&executable).await;

    Ok(GitProbeResult {
        version,
        lfs_version,
    })
}

async fn probe_git_lfs(executable: &Path) -> Option<String> {
    let argv = build_git_argv(&[], false, "lfs", &["version".to_string()]);
    let mut cmd = build_git_process_command(executable, &argv, None, &[], false, false);

    let output = cmd.output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!version.is_empty()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_versions_across_platforms() {
        assert_eq!(
            parse_git_version("git version 2.47.1.windows.1"),
            Some(GitVersion::new(2, 47, 1))
        );
        assert_eq!(
            parse_git_version("git version 2.39.3 (Apple Git-146)"),
            Some(GitVersion::new(2, 39, 3))
        );
        assert_eq!(
            parse_git_version("git version 2.30.0"),
            Some(GitVersion::new(2, 30, 0))
        );
        assert!(GitVersion::new(2, 30, 0).meets_minimum());
        assert!(!GitVersion::new(2, 29, 9).meets_minimum());
    }

    #[test]
    fn parses_os_release_for_major_linux_distros() {
        let ubuntu = r#"
NAME="Ubuntu"
VERSION_ID="24.04"
ID=ubuntu
ID_LIKE=debian
PRETTY_NAME="Ubuntu 24.04 LTS"
"#;
        let g = linux_install_guidance_from_os_release(Some(ubuntu), GitResolutionIssue::NotFound);
        assert!(!g.can_auto_provision_portable);
        assert_eq!(g.distro_id.as_deref(), Some("ubuntu"));
        assert!(g.commands[0].contains("apt install -y git git-lfs"));

        let fedora = "ID=fedora\nPRETTY_NAME=\"Fedora Linux 41\"\n";
        let g = linux_install_guidance_from_os_release(Some(fedora), GitResolutionIssue::NotFound);
        assert!(g.commands[0].contains("dnf install -y git git-lfs"));

        let arch = "ID=endeavouros\nID_LIKE=arch\nPRETTY_NAME=\"EndeavourOS\"\n";
        let g = linux_install_guidance_from_os_release(Some(arch), GitResolutionIssue::NotFound);
        assert!(g.commands[0].contains("pacman -S --needed git git-lfs"));

        let suse = "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n";
        let g = linux_install_guidance_from_os_release(Some(suse), GitResolutionIssue::NotFound);
        assert!(g.commands[0].contains("zypper install -y git git-lfs"));

        let unknown = "ID=customdistro\n";
        let g = linux_install_guidance_from_os_release(Some(unknown), GitResolutionIssue::NotFound);
        assert!(!g.commands.is_empty());
        assert!(g.commands[0].contains("package manager"));
    }

    #[test]
    fn macos_guidance_recommends_xcode_select_and_brew() {
        let g = macos_install_guidance(GitResolutionIssue::NotFound);
        assert!(!g.can_auto_provision_portable);
        assert!(g.commands.iter().any(|c| c.contains("xcode-select --install")));
        assert!(g.commands.iter().any(|c| c.contains("brew install git git-lfs")));
    }

    #[tokio::test]
    async fn windows_resolution_prefers_override_then_portable_then_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let app_data = tmp.path().join("AppData");
        let portable_git = app_data.join("GitQuay/tools/git/cmd/git.exe");
        std::fs::create_dir_all(portable_git.parent().unwrap()).unwrap();
        std::fs::write(&portable_git, b"").unwrap();

        let path_dir = tmp.path().join("SystemBin");
        let system_git = path_dir.join("git.exe");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::write(&system_git, b"").unwrap();

        let override_git = tmp.path().join("Custom/git.exe");
        std::fs::create_dir_all(override_git.parent().unwrap()).unwrap();
        std::fs::write(&override_git, b"").unwrap();

        let mock_probe = |p: PathBuf| {
            let p_str = p.to_string_lossy().into_owned();
            Box::pin(async move {
                Ok(GitProbeResult {
                    version: if p_str.contains("Custom") {
                        GitVersion::new(2, 47, 0)
                    } else if p_str.contains("tools") {
                        GitVersion::new(2, 46, 0)
                    } else {
                        GitVersion::new(2, 45, 0)
                    },
                    lfs_version: Some("git-lfs/3.5.1".to_string()),
                })
            }) as std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<GitProbeResult, GitProbeError>> + Send,
                >,
            >
        };

        // 1. User override wins
        let opts = ResolveOptions {
            platform: TargetPlatform::Windows,
            user_override: Some(override_git.clone()),
            app_data_dir: Some(app_data.clone()),
            path_env: Some(path_dir.as_os_str().to_os_string()),
            os_release_contents: None,
        };
        let resolved = resolve_git_with_options(&opts, mock_probe).await.unwrap();
        assert_eq!(resolved.source, GitSource::UserOverride);
        assert_eq!(resolved.executable, override_git);

        // 2. Managed portable MinGit wins over PATH when no override is set
        let opts_portable = ResolveOptions {
            user_override: None,
            ..opts.clone()
        };
        let resolved = resolve_git_with_options(&opts_portable, mock_probe)
            .await
            .unwrap();
        assert_eq!(resolved.source, GitSource::ManagedPortable);
        assert_eq!(resolved.executable, portable_git);

        // 3. System PATH used when portable MinGit does not exist
        let opts_system = ResolveOptions {
            user_override: None,
            app_data_dir: Some(tmp.path().join("EmptyAppData")),
            ..opts
        };
        let resolved = resolve_git_with_options(&opts_system, mock_probe)
            .await
            .unwrap();
        assert_eq!(resolved.source, GitSource::SystemPath);
        assert_eq!(resolved.executable, system_git);
    }

    #[tokio::test]
    async fn managed_mingit_without_lfs_falls_back_to_system_path_with_lfs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let app_data = tmp.path().join("AppData");
        let portable_git = app_data.join("GitQuay/tools/git/cmd/git.exe");
        std::fs::create_dir_all(portable_git.parent().unwrap()).unwrap();
        std::fs::write(&portable_git, b"").unwrap();

        let path_dir = tmp.path().join("SystemBin");
        let system_git = path_dir.join("git.exe");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::write(&system_git, b"").unwrap();

        let opts = ResolveOptions {
            platform: TargetPlatform::Windows,
            user_override: None,
            app_data_dir: Some(app_data),
            path_env: Some(path_dir.as_os_str().to_os_string()),
            os_release_contents: None,
        };

        let resolved = resolve_git_with_options(&opts, |p| {
            let is_portable = p.to_string_lossy().contains("tools");
            Box::pin(async move {
                Ok(GitProbeResult {
                    version: GitVersion::new(2, 47, 0),
                    lfs_version: if is_portable {
                        None
                    } else {
                        Some("git-lfs/3.5.1".to_string())
                    },
                })
            })
        })
        .await
        .expect("should fall back to PATH git that has git-lfs");

        assert_eq!(resolved.source, GitSource::SystemPath);
        assert_eq!(resolved.executable, system_git);
        assert_eq!(resolved.lfs_version.as_deref(), Some("git-lfs/3.5.1"));
    }

    #[tokio::test]
    async fn returns_missing_lfs_outcome_with_platform_guidance_when_no_candidate_has_lfs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&path_dir).unwrap();
        let fake_git = path_dir.join("git");
        std::fs::write(&fake_git, b"").unwrap();

        let opts = ResolveOptions {
            platform: TargetPlatform::Linux,
            user_override: None,
            app_data_dir: None,
            path_env: Some(path_dir.as_os_str().to_os_string()),
            os_release_contents: Some("ID=ubuntu\nID_LIKE=debian\n".to_string()),
        };

        let err = resolve_git_with_options(&opts, |_| {
            Box::pin(async {
                Ok(GitProbeResult {
                    version: GitVersion::new(2, 45, 0),
                    lfs_version: None,
                })
            })
        })
        .await
        .expect_err("missing git-lfs must return structured guidance");

        assert!(matches!(
            err.guidance.issue,
            GitResolutionIssue::LfsMissing {
                version: GitVersion {
                    major: 2,
                    minor: 45,
                    patch: 0
                },
                ..
            }
        ));
        assert!(!err.guidance.can_auto_provision_portable);
        assert!(err.guidance.commands[0].contains("apt install -y git git-lfs"));

        let app_err: AppError = err.into();
        assert_eq!(app_err.title, "Git LFS Required");
    }

    #[tokio::test]
    async fn linux_never_uses_portable_mingit_and_returns_distro_guidance() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let app_data = tmp.path().join("AppData");
        let portable_git = app_data.join("GitQuay/tools/git/cmd/git.exe");
        std::fs::create_dir_all(portable_git.parent().unwrap()).unwrap();
        std::fs::write(&portable_git, b"").unwrap();

        let opts = ResolveOptions {
            platform: TargetPlatform::Linux,
            user_override: None,
            app_data_dir: Some(app_data),
            path_env: Some(OsString::new()),
            os_release_contents: Some("ID=fedora\nPRETTY_NAME=\"Fedora 41\"\n".to_string()),
        };

        let err = resolve_git_with_options(&opts, |_| {
            Box::pin(async {
                Ok(GitProbeResult {
                    version: GitVersion::new(2, 47, 0),
                    lfs_version: Some("git-lfs/3.5.1".to_string()),
                })
            })
        })
        .await
        .expect_err("Linux should not fall back to Windows portable MinGit");

        assert_eq!(err.guidance.platform, TargetPlatform::Linux);
        assert!(!err.guidance.can_auto_provision_portable);
        assert!(err.guidance.commands[0].contains("dnf install -y git git-lfs"));
    }

    #[tokio::test]
    async fn rejects_git_version_below_2_30_with_structured_guidance() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&path_dir).unwrap();
        let fake_git = path_dir.join("git");
        std::fs::write(&fake_git, b"").unwrap();

        let opts = ResolveOptions {
            platform: TargetPlatform::MacOs,
            user_override: None,
            app_data_dir: None,
            path_env: Some(path_dir.as_os_str().to_os_string()),
            os_release_contents: None,
        };

        let err = resolve_git_with_options(&opts, |_| {
            Box::pin(async {
                Ok(GitProbeResult {
                    version: GitVersion::new(2, 24, 1),
                    lfs_version: Some("git-lfs/3.5.1".to_string()),
                })
            })
        })
        .await
        .expect_err("Git 2.24.1 must be rejected");

        assert!(matches!(
            err.guidance.issue,
            GitResolutionIssue::VersionTooOld {
                found: GitVersion {
                    major: 2,
                    minor: 24,
                    patch: 1
                },
                ..
            }
        ));
        assert!(err
            .guidance
            .commands
            .iter()
            .any(|c| c.contains("brew install git git-lfs")));
    }

    #[tokio::test]
    async fn failing_override_keeps_multiline_stderr_out_of_user_message_and_in_technical_details() {
        let opts = ResolveOptions {
            platform: TargetPlatform::Linux,
            user_override: Some(PathBuf::from("/opt/broken/git")),
            app_data_dir: None,
            path_env: None,
            os_release_contents: Some("ID=ubuntu\nID_LIKE=debian\n".to_string()),
        };

        let multiline_stderr = "line 1: loader error\nline 2: token=https://user:secretpass@host/repo\nline 3: stack trace";
        let err = resolve_git_with_options(&opts, |_| {
            let stderr = multiline_stderr.to_string();
            Box::pin(async move {
                Err(GitProbeError::new("Version check exited with non-zero status")
                    .with_exit_code(127)
                    .with_stderr(stderr))
            })
        })
        .await
        .expect_err("broken override must fail");

        let app_err: AppError = err.into();
        assert!(!app_err.message.contains("loader error"));
        assert!(!app_err.message.contains("stack trace"));
        assert!(!app_err.message.contains("secretpass"));

        assert_eq!(app_err.technical.exit_code, Some(127));
        let stderr_tail = app_err
            .technical
            .stderr_tail
            .as_deref()
            .expect("stderr_tail should be populated");
        assert!(stderr_tail.contains("loader error"));
        assert!(stderr_tail.contains("stack trace"));
        assert!(!stderr_tail.contains("secretpass"));
    }

    #[test]
    fn resolution_error_stays_compact_for_result_large_err() {
        assert!(
            std::mem::size_of::<GitResolutionError>() <= 128,
            "GitResolutionError size ({} bytes) exceeds clippy::result_large_err threshold",
            std::mem::size_of::<GitResolutionError>()
        );
    }
}
