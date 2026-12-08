//! Async Git plumbing runner, machine-readable output parsers, progress parsing,
//! cooperative cancellation, and cross-platform Git resolution.
//!
//! Implements `docs/SPECIFICATION.md` Section 5.

pub mod cancellation;
pub mod parsers;
pub mod progress;
pub mod resolve;
pub mod runner;

pub use cancellation::CancellationToken;
pub use parsers::{
    AheadBehind, BranchHeader, CommitInfo, DiffEntry, DiffStatus, GitRef, GitStatus, LfsLock,
    LfsLockOwner, PushFlag, PushRefUpdate, PushResult, RefKind, StatusEntry, StatusKind,
};
pub use progress::{parse_progress_line, GitProgress, ProgressStreamSplitter};
pub use resolve::{
    linux_install_guidance_from_os_release, macos_install_guidance, managed_portable_git_dir,
    parse_git_version, parse_os_release, resolve_git, resolve_git_with_options,
    windows_install_guidance, GitInstallGuidance, GitProbeError, GitProbeResult,
    GitResolutionError, GitResolutionIssue, GitSource, GitVersion, OsReleaseInfo, ResolveOptions,
    ResolvedGit, TargetPlatform, MIN_GIT_VERSION,
};
pub use runner::{
    classify_git_error, encode_nul_pathspecs, GitCommand, GitOutput, GitRunner, ProgressCallback,
    MANDATORY_GIT_CONFIG, MANDATORY_GIT_ENV,
};
