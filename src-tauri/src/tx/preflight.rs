//! Pre-flight validation for Zero-Stash transactional operations (`docs/SPECIFICATION.md` §4.1).
//!
//! Verifies before any snapshot or mutation that:
//! 1. No incompatible editor process is running (optional hook wired to `EngineAdapter` in Phase 3).
//! 2. `.git/index.lock` is not present (attaching OS Restart Manager / `lsof` diagnostics if present).
//! 3. No active GitQuay transaction journal is already open in this worktree.
//! 4. No external interrupted Git operation (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`,
//!    `rebase-merge`, `rebase-apply`) is in progress.

use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::platform::file_lock::find_locking_processes;
use crate::tx::journal::{journal_path, read_journal};

/// Resolved Git metadata directories for a repository or linked worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDirs {
    /// Per-worktree Git directory (`git rev-parse --git-dir`), where `HEAD`, `index`,
    /// `index.lock`, `MERGE_HEAD`, and `gitquay/transaction.json` reside.
    pub git_dir: PathBuf,
    /// Shared Git common directory (`git rev-parse --git-common-dir`), where `objects/`
    /// and shared refs reside. Identical to `git_dir` in standard repositories.
    pub git_common_dir: PathBuf,
}

/// Kind of external in-progress Git state detected in a repository's Git directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExternalGitStateKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
    Sequencer,
}

impl ExternalGitStateKind {
    /// Human-readable operation label for error messages.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Bisect => "bisect",
            Self::Sequencer => "sequencer operation",
        }
    }
}

/// Structured result describing an external in-progress Git operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExternalGitState {
    pub kind: ExternalGitStateKind,
    /// Path to the Git marker file or directory (e.g. `.git/MERGE_HEAD`).
    pub marker_path: String,
}

/// Minimal editor process descriptor returned by an [`EditorGuard`] during pre-flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EditorProcessInfo {
    pub process_name: String,
    pub pid: Option<u32>,
}

/// Boxed future returned by [`EditorGuard::is_editor_running`].
pub type EditorCheckFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<EditorProcessInfo>, AppError>> + Send + 'a>>;

/// Optional pre-flight hook for detecting a running engine editor (e.g. Unreal Editor).
///
/// Phase 3 will wire this directly to `EngineAdapter::is_editor_running()`.
pub trait EditorGuard: Send + Sync {
    fn is_editor_running<'a>(&'a self, repo_path: &'a Path) -> EditorCheckFuture<'a>;
}

/// Options controlling [`run_preflight`].
#[derive(Default)]
pub struct PreflightOptions<'a> {
    /// Optional editor-running guard (wired to `EngineAdapter` in Phase 3).
    pub editor_guard: Option<&'a dyn EditorGuard>,
    /// Optional cancellation token forwarded to Git metadata probes.
    pub cancel: Option<CancellationToken>,
}

/// Result returned when all pre-flight checks succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightReport {
    pub git_dirs: GitDirs,
}

/// Resolves absolute `--git-dir` and `--git-common-dir` paths for `repo_path`,
/// supporting standard repositories, linked worktrees, submodules, and relative
/// `repo_path` arguments on Git >= 2.30.
pub async fn resolve_git_dirs(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<GitDirs, AppError> {
    let abs_repo_path = std::path::absolute(repo_path).map_err(|err| {
        AppError::io(
            "tx.preflight.git_dirs",
            format!(
                "Failed to resolve absolute repository path for '{}': {err}",
                repo_path.display()
            ),
            Some(repo_path.display().to_string()),
        )
    })?;

    let output = runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(&abs_repo_path)
                .args(["--git-dir", "--git-common-dir"])
                .stage("tx.preflight.git_dirs")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let stdout = output.stdout_str();
    let lines: Vec<&str> = stdout
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .collect();

    if lines.len() != 2 {
        return Err(AppError::transaction_failed(
            "tx.preflight.git_dirs",
            format!(
                "Expected 2 lines from 'git rev-parse --git-dir --git-common-dir', got {}.",
                lines.len()
            ),
            TechnicalDetails::new().with_stdout(&stdout),
        ));
    }

    let resolve_abs = |raw: &str| -> Result<PathBuf, AppError> {
        let p = PathBuf::from(raw);
        let joined = if p.is_absolute() {
            p
        } else {
            abs_repo_path.join(p)
        };
        std::path::absolute(&joined).map_err(|err| {
            AppError::io(
                "tx.preflight.git_dirs",
                format!(
                    "Failed to normalize Git metadata directory '{}': {err}",
                    joined.display()
                ),
                Some(joined.display().to_string()),
            )
        })
    };

    Ok(GitDirs {
        git_dir: resolve_abs(lines[0])?,
        git_common_dir: resolve_abs(lines[1])?,
    })
}

#[derive(Debug, Clone, Copy)]
struct GitStateMarkerSpec {
    marker: &'static str,
    kind: ExternalGitStateKind,
    /// Whether GitQuay itself can initiate this Git state during a transaction
    /// (`MERGE_HEAD`, `CHERRY_PICK_HEAD`). Rollback still verifies ownership against
    /// the expected commit rather than assuming an active journal owns the marker.
    gitquay_can_initiate: bool,
}

/// Canonical ordered list of external in-progress Git state markers.
///
/// Order is load-bearing: rebase markers must precede `CHERRY_PICK_HEAD` because a
/// conflicted `exec git cherry-pick` inside an interactive rebase can leave both
/// `rebase-merge` and `CHERRY_PICK_HEAD`, and recovery must abort the rebase rather
/// than only the inner cherry-pick.
///
/// Both [`detect_external_git_state`] and [`detect_non_gitquay_git_state`] derive
/// from this single table so the full external-state list and the foreign-state
/// guard list cannot drift.
const EXTERNAL_GIT_STATE_MARKERS: [GitStateMarkerSpec; 8] = [
    GitStateMarkerSpec {
        marker: "MERGE_HEAD",
        kind: ExternalGitStateKind::Merge,
        gitquay_can_initiate: true,
    },
    GitStateMarkerSpec {
        marker: "REBASE_HEAD",
        kind: ExternalGitStateKind::Rebase,
        gitquay_can_initiate: false,
    },
    GitStateMarkerSpec {
        marker: "rebase-merge",
        kind: ExternalGitStateKind::Rebase,
        gitquay_can_initiate: false,
    },
    GitStateMarkerSpec {
        marker: "rebase-apply",
        kind: ExternalGitStateKind::Rebase,
        gitquay_can_initiate: false,
    },
    GitStateMarkerSpec {
        marker: "CHERRY_PICK_HEAD",
        kind: ExternalGitStateKind::CherryPick,
        gitquay_can_initiate: true,
    },
    GitStateMarkerSpec {
        marker: "REVERT_HEAD",
        kind: ExternalGitStateKind::Revert,
        gitquay_can_initiate: false,
    },
    GitStateMarkerSpec {
        marker: "BISECT_LOG",
        kind: ExternalGitStateKind::Bisect,
        gitquay_can_initiate: false,
    },
    GitStateMarkerSpec {
        marker: "sequencer",
        kind: ExternalGitStateKind::Sequencer,
        gitquay_can_initiate: false,
    },
];

/// Inspects `git_dir` for any Git state marker that GitQuay never initiates itself
/// (`REBASE_HEAD`, `rebase-merge`, `rebase-apply`, `REVERT_HEAD`, `BISECT_LOG`, `sequencer`).
pub(crate) fn detect_non_gitquay_git_state(
    git_dir: &Path,
) -> Result<Option<ExternalGitState>, AppError> {
    detect_markers(
        git_dir,
        EXTERNAL_GIT_STATE_MARKERS
            .iter()
            .copied()
            .filter(|spec| !spec.gitquay_can_initiate),
    )
}

/// Inspects `git_dir` for external in-progress Git state markers in precedence order:
/// `MERGE_HEAD`, `REBASE_HEAD` (`rebase-merge`, `rebase-apply`), `CHERRY_PICK_HEAD`,
/// `REVERT_HEAD`, `BISECT_LOG`, and `sequencer`.
pub fn detect_external_git_state(git_dir: &Path) -> Result<Option<ExternalGitState>, AppError> {
    detect_markers(git_dir, EXTERNAL_GIT_STATE_MARKERS.iter().copied())
}

fn detect_markers(
    git_dir: &Path,
    markers: impl IntoIterator<Item = GitStateMarkerSpec>,
) -> Result<Option<ExternalGitState>, AppError> {
    for spec in markers {
        let candidate = git_dir.join(spec.marker);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                return Ok(Some(ExternalGitState {
                    kind: spec.kind,
                    marker_path: candidate.display().to_string(),
                }));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(AppError::io(
                    "tx.preflight.external_state",
                    format!(
                        "Failed to inspect Git state marker '{}': {err}",
                        candidate.display()
                    ),
                    Some(candidate.display().to_string()),
                ));
            }
        }
    }

    Ok(None)
}

/// Checks whether `<git_dir>/index.lock` exists.
///
/// If present, queries OS file-lock diagnostics (Win32 Restart Manager on Windows,
/// `lsof` on Unix) and returns a structured [`ErrorCategory::FsFileLocked`] error.
pub async fn check_index_lock(git_dir: &Path) -> Result<(), AppError> {
    let lock_path = git_dir.join("index.lock");
    match tokio::fs::symlink_metadata(&lock_path).await {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(AppError::io(
                "tx.preflight.index_lock",
                format!(
                    "Failed to inspect Git index lock '{}': {err}",
                    lock_path.display()
                ),
                Some(lock_path.display().to_string()),
            ));
        }
        Ok(_) => {}
    }

    let path_for_probe = lock_path.clone();
    let probe_result =
        tokio::task::spawn_blocking(move || find_locking_processes(&path_for_probe))
            .await
            .map_err(|err| {
                AppError::internal(
                    "tx.preflight.index_lock",
                    format!("File-lock inspection task failed unexpectedly: {err}"),
                )
            })?;

    let mut technical = TechnicalDetails::new();
    let lockers = match probe_result {
        Ok(list) => {
            if list.is_empty() {
                technical = technical.with_stderr(
                    "No active process was reported holding index.lock; it may be a stale lock left by a crashed Git process.",
                );
            }
            list
        }
        Err(probe_err) => {
            technical = technical.with_stderr(format!(
                "Lock-holder inspection encountered an error: {probe_err}"
            ));
            Vec::new()
        }
    };

    Err(AppError::fs_file_locked(
        "tx.preflight.index_lock",
        lock_path.display().to_string(),
        lockers,
        technical,
    ))
}

/// Runs the complete pre-flight validation pipeline before starting a Zero-Stash transaction.
pub async fn run_preflight(
    runner: &GitRunner,
    repo_path: &Path,
    options: PreflightOptions<'_>,
) -> Result<PreflightReport, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, options.cancel.clone()).await?;
    validate_preflight_for_dirs(repo_path, &git_dirs, options.editor_guard).await?;
    Ok(PreflightReport { git_dirs })
}

/// Runs pre-flight checks against already-resolved [`GitDirs`].
///
/// Used by `begin_transaction` inside its per-worktree serialization lock so the
/// active-journal check, lock check, snapshot capture, and initial journal publication
/// execute atomically with respect to concurrent starts in the same worktree.
pub(crate) async fn validate_preflight_for_dirs(
    repo_path: &Path,
    git_dirs: &GitDirs,
    editor_guard: Option<&dyn EditorGuard>,
) -> Result<(), AppError> {
    // 1. Optional editor-running guard (wired to EngineAdapter::is_editor_running in Phase 3).
    if let Some(guard) = editor_guard {
        if let Some(editor) = guard.is_editor_running(repo_path).await? {
            return Err(AppError::editor_running(
                "tx.preflight.editor",
                editor.process_name,
                editor.pid,
            ));
        }
    }

    // 2. Detect `.git/index.lock` with Restart Manager / OS lock diagnostics.
    check_index_lock(&git_dirs.git_dir).await?;

    // 3. Refuse to overwrite an existing active GitQuay transaction journal.
    if let Some(existing) = read_journal(&git_dirs.git_dir)? {
        let jpath = journal_path(&git_dirs.git_dir);
        return Err(AppError::transaction_failed(
            "tx.preflight.active_transaction",
            format!(
                "An unfinished GitQuay transaction ('{}', state {:?}) is already active in this repository. Recover or roll it back before starting a new operation.",
                existing.id, existing.state
            ),
            TechnicalDetails::new().with_file_path(jpath.display().to_string()),
        ));
    }

    // 4. Detect external in-progress Git state (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`).
    if let Some(ext) = detect_external_git_state(&git_dirs.git_dir)? {
        return Err(AppError::new(
            ErrorCategory::TransactionFailed,
            "tx.preflight.external_state",
            "External Git Operation In Progress",
            format!(
                "An external Git {} is already in progress ({}). Finish or abort it before running a GitQuay transactional operation.",
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn external_and_non_gitquay_marker_lists_are_derived_and_consistent() {
        let unique_names: HashSet<&str> = EXTERNAL_GIT_STATE_MARKERS
            .iter()
            .map(|spec| spec.marker)
            .collect();
        assert_eq!(
            unique_names.len(),
            EXTERNAL_GIT_STATE_MARKERS.len(),
            "duplicate entry in EXTERNAL_GIT_STATE_MARKERS"
        );

        let dir = TempDir::new().expect("create temp git dir");

        for spec in EXTERNAL_GIT_STATE_MARKERS {
            let path = dir.path().join(spec.marker);
            std::fs::write(&path, "marker\n").expect("write git state marker");

            let ext = detect_external_git_state(dir.path())
                .expect("detect_external_git_state should succeed")
                .expect("marker should be detected as external state");
            assert_eq!(ext.kind, spec.kind);

            let non_gq = detect_non_gitquay_git_state(dir.path())
                .expect("detect_non_gitquay_git_state should succeed");
            if spec.gitquay_can_initiate {
                assert!(
                    non_gq.is_none(),
                    "GitQuay-initiable marker {} must not be reported as non-GitQuay state",
                    spec.marker
                );
            } else {
                let detected = non_gq.expect("non-GitQuay marker should be detected");
                assert_eq!(detected.kind, spec.kind);
            }

            std::fs::remove_file(&path).expect("remove git state marker");
        }
    }

    #[test]
    fn rebase_markers_take_precedence_over_cherry_pick_head() {
        let dir = TempDir::new().expect("create temp git dir");

        // Simulate a conflicted `exec git cherry-pick` during an interactive rebase,
        // which leaves both `rebase-merge` and `CHERRY_PICK_HEAD` in `.git/`.
        std::fs::create_dir(dir.path().join("rebase-merge")).expect("create rebase-merge");
        std::fs::write(dir.path().join("CHERRY_PICK_HEAD"), "deadbeef\n")
            .expect("write CHERRY_PICK_HEAD");

        let detected = detect_external_git_state(dir.path())
            .expect("detect_external_git_state should succeed")
            .expect("coexisting rebase-merge and CHERRY_PICK_HEAD should be detected");
        assert_eq!(detected.kind, ExternalGitStateKind::Rebase);
        assert!(
            detected.marker_path.ends_with("rebase-merge"),
            "expected rebase-merge marker, got {}",
            detected.marker_path
        );
    }
}
