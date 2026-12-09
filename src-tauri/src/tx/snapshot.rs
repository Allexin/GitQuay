//! Zero-Stash immutable snapshot manager (`refs/gitquay/tx/*`).
//!
//! Implements `docs/SPECIFICATION.md` Section 4.1 without ever executing `git stash`
//! or mutating the working tree or live `.git/index`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};

use tokio::sync::Mutex as AsyncMutex;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::parse_status_porcelain_v2_z;
use crate::git::{
    CancellationToken, DiffEntry, DiffStatus, GitCommand, GitRef, GitRunner, GitStatus, StatusKind,
};
use crate::tx::journal::{
    create_journal_atomic, delete_raw_worktree_dir, generate_tx_id, gitquay_dir, next_sequence,
    raw_worktree_dir, sha256_hex, sync_dir, utc_rfc3339_now, RawWorktreeBackup, TransactionJournal,
    TransactionOperation, TransactionSnapshots, TransactionState, TRANSACTION_JOURNAL_VERSION,
    TX_REF_PREFIX,
};
use crate::tx::preflight::{
    check_index_lock, detect_external_git_state, resolve_git_dirs, validate_preflight_for_dirs,
    GitDirs, PreflightOptions,
};

/// Commit message used for internal ephemeral worktree snapshot commits.
pub(crate) const SNAPSHOT_COMMIT_MESSAGE: &str = "gitquay:tx-snapshot";

/// Process-local per-worktree serialization locks ensuring overlapping `begin_transaction`
/// calls for the same resolved Git directory cannot race on pre-flight checks, temp indices,
/// or initial journal publication.
static WORKTREE_LOCKS: LazyLock<StdMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub(crate) fn worktree_lock(git_dir: &Path) -> Arc<AsyncMutex<()>> {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    let mut map = WORKTREE_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(
        map.entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
    )
}

#[cfg(test)]
type FinalVerifyHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static FINAL_VERIFY_HOOKS: LazyLock<StdMutex<HashMap<PathBuf, FinalVerifyHook>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn set_final_verify_hook(git_dir: &Path, hook: impl FnOnce() + Send + 'static) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    FINAL_VERIFY_HOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, Box::new(hook));
}

#[cfg(test)]
fn run_final_verify_hook(git_dir: &Path) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    let hook = FINAL_VERIFY_HOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&key);
    if let Some(cb) = hook {
        cb();
    }
}

/// Parameters describing the transactional operation to snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub operation: TransactionOperation,
    /// Human-readable target ref (e.g. `origin/main` or `feature/foo`).
    pub target_ref: String,
    /// Target commit-ish or OID to diff against `HEAD` for untracked-file collision detection.
    pub target_commit: String,
}

/// Result of starting a transaction (pre-flight + immutable snapshot + atomic journal write).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedTransaction {
    pub journal: TransactionJournal,
    pub git_dirs: GitDirs,
}

/// Consistency fingerprint captured at the start of a snapshot and re-verified right before
/// pinning refs and publishing `transaction.json` to detect concurrent external Git mutations.
#[derive(Debug)]
pub(crate) struct RepoFingerprint {
    head: String,
    branch: Option<String>,
    live_index_bytes: Option<Vec<u8>>,
}

/// RAII guard owning a unique temporary index file under `.git/gitquay/`.
///
/// Call [`Self::remove`] on BOTH normal and error completion paths so removal failures are
/// reported explicitly; `Drop` acts only as a panic safety net.
struct TmpIndexGuard {
    path: PathBuf,
    removed: bool,
}

impl TmpIndexGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            removed: false,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// Explicitly removes both the temporary index file and any `.lock` sibling without
    /// short-circuiting on the first failure. Only marks itself removed if both succeed.
    fn remove(mut self) -> Result<(), AppError> {
        let lock_path = lock_path_for(&self.path);
        let first = remove_file_if_exists(&self.path);
        let second = remove_file_if_exists(&lock_path);

        match (first, second) {
            (Ok(()), Ok(())) => {
                self.removed = true;
                Ok(())
            }
            (Err(e1), Ok(())) => Err(AppError::io(
                "tx.snapshot.cleanup_tmp_index",
                format!(
                    "Failed to remove temporary snapshot index '{}': {e1}",
                    self.path.display()
                ),
                Some(self.path.display().to_string()),
            )),
            (Ok(()), Err(e2)) => Err(AppError::io(
                "tx.snapshot.cleanup_tmp_index",
                format!(
                    "Failed to remove temporary snapshot index lock '{}': {e2}",
                    lock_path.display()
                ),
                Some(lock_path.display().to_string()),
            )),
            (Err(e1), Err(e2)) => Err(AppError::io(
                "tx.snapshot.cleanup_tmp_index",
                format!(
                    "Failed to remove temporary snapshot index '{}' ({e1}) and lock '{}' ({e2})",
                    self.path.display(),
                    lock_path.display()
                ),
                Some(self.path.display().to_string()),
            )),
        }
    }
}

impl Drop for TmpIndexGuard {
    fn drop(&mut self) {
        if !self.removed {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(lock_path_for(&self.path));
        }
    }
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn validate_tx_ref_name(refname: &str, stage: &str) -> Result<(), AppError> {
    let required_prefix = format!("{TX_REF_PREFIX}/");
    if !refname.starts_with(&required_prefix) || refname.len() == required_prefix.len() {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Ref '{refname}' is outside the private GitQuay transaction namespace '{TX_REF_PREFIX}/*'."
            ),
        ));
    }
    Ok(())
}

/// Serializes per-worktree pre-flight validation, immutable Zero-Stash snapshot capture,
/// concurrent-mutation re-verification, and non-overwriting atomic journal publication.
///
/// If initial journal publication fails before `transaction.json` is created, all newly
/// pinned `refs/gitquay/tx/*` refs whose OIDs match this snapshot are cleaned up and any
/// cleanup errors are surfaced. If publication fails *after* `transaction.json` may already
/// exist on disk (e.g. parent-directory fsync failure), pinned refs are preserved for recovery.
pub async fn begin_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    request: &SnapshotRequest,
    preflight_options: PreflightOptions<'_>,
) -> Result<StartedTransaction, AppError> {
    let cancel = preflight_options.cancel.clone();
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel).await?;

    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    begin_transaction_locked(runner, repo_path, git_dirs, request, None, preflight_options).await
}

/// Internal entry point for [`begin_transaction`] when the caller already holds
/// `worktree_lock(&git_dirs.git_dir)`.
pub(crate) async fn begin_transaction_locked(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: GitDirs,
    request: &SnapshotRequest,
    create_tracking_from_ref: Option<&str>,
    preflight_options: PreflightOptions<'_>,
) -> Result<StartedTransaction, AppError> {
    let cancel = preflight_options.cancel.clone();

    validate_preflight_for_dirs(repo_path, &git_dirs, preflight_options.editor_guard).await?;

    let (mut journal, fingerprint) = create_snapshot_internal(
        runner,
        repo_path,
        &git_dirs,
        request,
        generate_tx_id(),
        cancel.clone(),
    )
    .await?;
    journal.create_tracking_from_ref = create_tracking_from_ref.map(ToOwned::to_owned);

    // If cancellation was requested before journal publication, clean up all confirmed refs.
    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        let _ = delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id);
        let cleanup_errors =
            cleanup_unpublished_ref_entries(runner, repo_path, &journal.pinned_ref_entries()).await;
        return Err(attach_cleanup_errors(
            tx_cancelled_error("tx.journal.publish"),
            cleanup_errors,
        ));
    }

    // Re-verify HEAD, branch, live index, and pre-flight markers right before publishing
    // `transaction.json` so an external mutation during capture cannot publish an inconsistent journal.
    if let Err(consistency_err) =
        verify_repo_consistency(runner, repo_path, &git_dirs.git_dir, &fingerprint).await
    {
        let _ = delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id);
        let cleanup_errors =
            cleanup_unpublished_ref_entries(runner, repo_path, &journal.pinned_ref_entries()).await;
        return Err(attach_cleanup_errors(consistency_err, cleanup_errors));
    }

    #[cfg(test)]
    run_final_verify_hook(&git_dirs.git_dir);

    // Recheck cancellation immediately after final verification and before publishing the journal
    // so a cancellation arriving during `verify_repo_consistency` never publishes `transaction.json`.
    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        let _ = delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id);
        let cleanup_errors =
            cleanup_unpublished_ref_entries(runner, repo_path, &journal.pinned_ref_entries()).await;
        return Err(attach_cleanup_errors(
            tx_cancelled_error("tx.journal.publish"),
            cleanup_errors,
        ));
    }

    if let Err(publish_err) = create_journal_atomic(&git_dirs.git_dir, &journal) {
        if publish_err.journal_may_be_published {
            return Err(append_stderr_note(
                publish_err.error,
                format!(
                    "Pinned snapshot refs ({}) were preserved because transaction.json may already be on disk for recovery.",
                    journal.pinned_refs().join(", ")
                ),
            ));
        }

        let _ = delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id);
        let cleanup_errors =
            cleanup_unpublished_ref_entries(runner, repo_path, &journal.pinned_ref_entries()).await;
        return Err(attach_cleanup_errors(publish_err.error, cleanup_errors));
    }

    Ok(StartedTransaction { journal, git_dirs })
}

/// Captures an immutable Zero-Stash snapshot of the current staging area (`indexTree`),
/// tracked working-tree modifications, and any untracked or ignored files colliding with
/// `originalHead..<targetCommit>` or `originalHead` without mutating the working tree or
/// live `.git/index`.
pub async fn create_snapshot(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    request: &SnapshotRequest,
    cancel: Option<CancellationToken>,
) -> Result<TransactionJournal, AppError> {
    let (journal, _fingerprint) =
        create_snapshot_internal(runner, repo_path, git_dirs, request, generate_tx_id(), cancel)
            .await?;
    Ok(journal)
}

/// Internal snapshot entry point accepting an explicit `tx_id` (used by tests to verify
/// create-only ref collision safety) and returning the captured consistency fingerprint.
pub(crate) async fn create_snapshot_internal(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    request: &SnapshotRequest,
    tx_id: String,
    cancel: Option<CancellationToken>,
) -> Result<(TransactionJournal, RepoFingerprint), AppError> {
    let abs_git_dir = std::path::absolute(&git_dirs.git_dir).map_err(|err| {
        AppError::io(
            "tx.snapshot.git_dir",
            format!(
                "Failed to resolve absolute Git directory '{}': {err}",
                git_dirs.git_dir.display()
            ),
            Some(git_dirs.git_dir.display().to_string()),
        )
    })?;

    // 1. Capture `originalHead`, `originalBranch`, and exact live `.git/index` bytes up front.
    let original_head =
        rev_parse_commit(runner, repo_path, "HEAD", "tx.snapshot.head", cancel.clone()).await?;
    let original_branch = read_original_branch(runner, repo_path, cancel.clone()).await?;
    let real_index = abs_git_dir.join("index");
    let pre_index_bytes = read_optional_file_bytes(&real_index, "tx.snapshot.tmp_index")?;
    let fingerprint = RepoFingerprint {
        head: original_head.clone(),
        branch: original_branch.clone(),
        live_index_bytes: pre_index_bytes.clone(),
    };

    let started_at = utc_rfc3339_now();

    // 2. Write the captured index bytes to a unique owned temporary index BEFORE running
    //    `write-tree` or `status` so Git never mutates the live index's cache-tree or stat cache.
    let gq_dir = gitquay_dir(&abs_git_dir);
    fs::create_dir_all(&gq_dir).map_err(|err| {
        AppError::io(
            "tx.snapshot.tmp_index",
            format!(
                "Failed to create GitQuay metadata directory '{}': {err}",
                gq_dir.display()
            ),
            Some(gq_dir.display().to_string()),
        )
    })?;

    let tmp_index_path = gq_dir.join(format!(
        "tmp_index.{tx_id}.{}.{}",
        std::process::id(),
        next_sequence()
    ));
    let tmp_index_guard = TmpIndexGuard::new(tmp_index_path);

    // 3. Write the captured index bytes and execute all capture steps using the owned temp index,
    //    then ALWAYS run checked cleanup on BOTH success and error paths (including partial-write
    //    failures) so cleanup failures are never discarded in `Drop`.
    let capture_res = async {
        if let Some(ref bytes) = pre_index_bytes {
            fs::write(tmp_index_guard.path(), bytes).map_err(|err| {
                AppError::io(
                    "tx.snapshot.tmp_index",
                    format!(
                        "Failed to write temporary snapshot index '{}': {err}",
                        tmp_index_guard.path().display()
                    ),
                    Some(tmp_index_guard.path().display().to_string()),
                )
            })?;
        }
        capture_with_tmp_index(
            runner,
            repo_path,
            &abs_git_dir,
            tmp_index_guard.path(),
            request,
            tx_id,
            started_at,
            &fingerprint,
            cancel,
        )
        .await
    }
    .await;

    finalize_tmp_index_capture(
        runner,
        repo_path,
        &abs_git_dir,
        tmp_index_guard,
        capture_res,
        fingerprint,
    )
    .await
}

async fn finalize_tmp_index_capture(
    runner: &GitRunner,
    repo_path: &Path,
    abs_git_dir: &Path,
    tmp_index_guard: TmpIndexGuard,
    capture_res: Result<TransactionJournal, AppError>,
    fingerprint: RepoFingerprint,
) -> Result<(TransactionJournal, RepoFingerprint), AppError> {
    let tmp_cleanup_res = tmp_index_guard.remove();

    match (capture_res, tmp_cleanup_res) {
        (Ok(journal), Ok(())) => Ok((journal, fingerprint)),
        (Ok(journal), Err(rm_err)) => {
            let _ = delete_raw_worktree_dir(abs_git_dir, &journal.id);
            let cleanup_errors =
                cleanup_unpublished_ref_entries(runner, repo_path, &journal.pinned_ref_entries())
                    .await;
            Err(attach_cleanup_errors(rm_err, cleanup_errors))
        }
        (Err(err), Ok(())) => Err(err),
        (Err(err), Err(rm_err)) => Err(append_stderr_note(
            err,
            format!("Additionally failed to remove temporary snapshot index: {rm_err}"),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn capture_with_tmp_index(
    runner: &GitRunner,
    repo_path: &Path,
    abs_git_dir: &Path,
    tmp_index_path: &Path,
    request: &SnapshotRequest,
    tx_id: String,
    started_at: String,
    fingerprint: &RepoFingerprint,
    cancel: Option<CancellationToken>,
) -> Result<TransactionJournal, AppError> {
    let tmp_index_str = tmp_index_path
        .to_str()
        .ok_or_else(|| {
            AppError::invalid_input(
                "tx.snapshot.tmp_index",
                "Temporary snapshot index path contains non-UTF-8 characters.",
            )
        })?
        .to_string();

    // Resolve targetCommit to a full commit OID.
    let target_commit = rev_parse_commit(
        runner,
        repo_path,
        &request.target_commit,
        "tx.snapshot.target",
        cancel.clone(),
    )
    .await?;

    // Capture exact pre-operation staging area from the copied temp index via `git write-tree`.
    let index_tree_output = runner
        .run(
            GitCommand::new("write-tree")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", &tmp_index_str)
                .stage("tx.snapshot.index_tree")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;
    let index_tree = index_tree_output.stdout_str().trim().to_string();

    // Inspect dirty state (including `--ignored=matching`) against the copied temp index
    // with `GIT_OPTIONAL_LOCKS=0` so the live `.git/index` is never locked or rewritten.
    let status = read_status_with_ignored(runner, repo_path, Some(&tmp_index_str), cancel.clone()).await?;
    let has_tracked_changes = status
        .entries
        .iter()
        .any(|e| !matches!(e.kind, StatusKind::Untracked | StatusKind::Ignored));

    // Compute incoming diff once for both untracked collision detection and clean-file EOL
    // raw-byte backup detection.
    let incoming_diff = runner
        .diff_name_status(repo_path, &fingerprint.head, &target_commit, cancel.clone())
        .await?;

    // Identify untracked AND ignored files colliding with `originalHead..<targetCommit>`
    // or paths tracked in `originalHead` (using the captured `originalHead` OID, never live HEAD).
    let untracked_colliding = detect_colliding_untracked_and_ignored(
        runner,
        repo_path,
        &status,
        &fingerprint.head,
        &incoming_diff,
        Some(&tmp_index_str),
        cancel.clone(),
    )
    .await?;

    let has_local_changes = has_tracked_changes || !untracked_colliding.is_empty();

    // Collect all regular files needing durable raw-byte backups:
    // 1. Every dirty tracked file and colliding untracked/ignored file.
    // 2. Any Git-clean tracked file touched by `incoming_diff` whose raw bytes may be altered
    //    by checkout/EOL conversion (e.g. LF file under `text eol=crlf` or `core.autocrlf`).
    let mut raw_backup_paths: BTreeSet<String> = status
        .entries
        .iter()
        .filter(|e| !matches!(e.kind, StatusKind::Untracked | StatusKind::Ignored))
        .map(|e| e.path.clone())
        .chain(untracked_colliding.iter().cloned())
        .collect();

    let mut incoming_tracked_candidates_set: BTreeSet<String> = BTreeSet::new();
    for entry in &incoming_diff {
        if entry.status != DiffStatus::Added && !raw_backup_paths.contains(&entry.path) {
            incoming_tracked_candidates_set.insert(entry.path.clone());
        }
        if let Some(ref old_path) = entry.old_path {
            if !raw_backup_paths.contains(old_path) {
                incoming_tracked_candidates_set.insert(old_path.clone());
            }
        }
    }
    let incoming_tracked_candidates: Vec<String> =
        incoming_tracked_candidates_set.into_iter().collect();
    if !incoming_tracked_candidates.is_empty() {
        let convertible = find_eol_or_filter_affected_paths(
            runner,
            repo_path,
            &tmp_index_str,
            &incoming_tracked_candidates,
            cancel.clone(),
        )
        .await?;
        raw_backup_paths.extend(convertible);
    }

    // Verify repository consistency before creating any refs or raw backups so external mutations
    // during capture do not produce mixed-state snapshot commits or refs.
    verify_repo_consistency(runner, repo_path, abs_git_dir, fingerprint).await?;

    // RAII guard is initially disarmed and is ONLY armed after `fs::create_dir` creates
    // `<git_dir>/gitquay/raw/<tx_id>` exclusively, ensuring a colliding transaction ID can
    // never delete an existing capture's backup directory.
    let mut raw_guard = RawBackupDirGuard::new_disarmed(abs_git_dir.to_path_buf(), tx_id.clone());
    let raw_worktree_files = capture_durable_raw_backups(
        repo_path,
        abs_git_dir,
        &tx_id,
        &raw_backup_paths,
        &mut raw_guard,
    )?;

    // If any tracked modifications or colliding untracked/ignored files exist, capture WT_TREE,
    // WT_COMMIT, and atomically create BOTH `refs/gitquay/tx/<id>/index` and
    // `refs/gitquay/tx/<id>/worktree` in a single create-only Git ref transaction.
    let (index_ref, worktree_ref, worktree_commit) = if has_local_changes {
        let pinned = capture_and_pin_snapshots(
            runner,
            repo_path,
            &tmp_index_str,
            &tx_id,
            &fingerprint.head,
            &index_tree,
            &untracked_colliding,
            cancel,
        )
        .await?;
        (
            Some(pinned.index_ref),
            Some(pinned.worktree_ref),
            Some(pinned.worktree_commit),
        )
    } else {
        (None, None, None)
    };

    // Snapshot capture succeeded; hand ownership of `<git_dir>/gitquay/raw/<tx_id>` to caller.
    raw_guard.disarm();

    Ok(TransactionJournal {
        version: TRANSACTION_JOURNAL_VERSION,
        id: tx_id,
        operation: request.operation,
        state: TransactionState::SnapshotCreated,
        started_at,
        original_branch: fingerprint.branch.clone(),
        original_head: fingerprint.head.clone(),
        target_ref: request.target_ref.clone(),
        target_commit,
        has_local_changes,
        cleanup_only: false,
        pending_local_conflicts: Vec::new(),
        conflicted_paths: Vec::new(),
        resolved_conflicts: BTreeMap::new(),
        expected_head: Some(fingerprint.head.clone()),
        expected_review_index_tree: None,
        pending_phase2_marker_cleanup: false,
        create_tracking_from_ref: None,
        snapshots: TransactionSnapshots {
            index_tree,
            index_ref,
            worktree_ref,
            worktree_commit,
            untracked_colliding,
            raw_worktree_files,
        },
    })
}

/// Deletes a validated private transaction ref (`refs/gitquay/tx/*`) without dereferencing
/// symbolic refs (`--no-deref`) so a private symref can never delete a target branch.
pub async fn delete_tx_ref(
    runner: &GitRunner,
    repo_path: &Path,
    refname: &str,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    validate_tx_ref_name(refname, "tx.snapshot.delete_ref")?;
    runner
        .run(
            GitCommand::new("update-ref")
                .cwd(repo_path)
                .args(["--no-deref", "-d", refname])
                .stage("tx.snapshot.delete_ref")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(())
}

/// Deletes a validated private transaction ref (`refs/gitquay/tx/*`) ONLY if its current
/// target OID equals `expected_oid`, using `--no-deref` so a private symbolic ref can never
/// delete a target branch. If the ref does not exist or points to a different OID
/// (e.g., owned by another transaction), it is left untouched.
pub async fn delete_tx_ref_if_matches(
    runner: &GitRunner,
    repo_path: &Path,
    refname: &str,
    expected_oid: &str,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    validate_tx_ref_name(refname, "tx.snapshot.delete_ref")?;

    let current_oid = match runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "--quiet", refname])
                .stage("tx.snapshot.delete_ref")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
    {
        Ok(out) => out.stdout_str().trim().to_string(),
        // Exit code 1 means the ref does not exist.
        Err(err) if err.technical.exit_code == Some(1) => return Ok(()),
        Err(err) => return Err(err),
    };

    if current_oid != expected_oid {
        return Ok(());
    }

    runner
        .run(
            GitCommand::new("update-ref")
                .cwd(repo_path)
                .args(["--no-deref", "-d", refname, expected_oid])
                .stage("tx.snapshot.delete_ref")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(())
}

/// Deletes all private Git refs recorded in `journal` (`index_ref` and `worktree_ref`),
/// verifying each ref's OID matches the journal's snapshot OIDs before deletion.
pub async fn cleanup_tx_refs(
    runner: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    for (refname, expected_oid) in journal.pinned_ref_entries() {
        delete_tx_ref_if_matches(runner, repo_path, refname, expected_oid, cancel.clone()).await?;
    }
    Ok(())
}

/// Lists all active private transaction refs under `refs/gitquay/tx`.
pub async fn list_tx_refs(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Vec<GitRef>, AppError> {
    runner
        .for_each_ref(repo_path, &[TX_REF_PREFIX], cancel)
        .await
}

/// Identifies untracked repository-relative paths that collide with incoming diff entries.
///
/// Detects both exact path collisions and directory/file (D/F) prefix collisions while
/// preserving literal filename characters (including backslashes on Unix).
pub fn find_colliding_untracked(
    untracked_paths: &[String],
    incoming_diff: &[DiffEntry],
    case_insensitive: bool,
) -> Vec<String> {
    find_colliding_untracked_with_head(untracked_paths, incoming_diff, &[], case_insensitive)
}

/// Identifies untracked or ignored repository-relative paths that collide with either
/// incoming diff entries (`originalHead..<targetCommit>`) or paths tracked in `originalHead`
/// (which cleaning the working tree to `originalHead` in §4.2 would overwrite).
///
/// Uses a prefix-indexed lookup (`O((U + T) * path_depth)`) to stay fast on large asset trees.
pub fn find_colliding_untracked_with_head(
    untracked_paths: &[String],
    incoming_diff: &[DiffEntry],
    head_tracked_paths: &[String],
    case_insensitive: bool,
) -> Vec<String> {
    let mut target_exact: HashSet<String> = HashSet::new();
    let mut target_ancestors: HashSet<String> = HashSet::new();

    let mut register_target = |raw: &str| {
        let norm = normalize_repo_path(raw, case_insensitive);
        if norm.is_empty() {
            return;
        }
        // Register every strict directory ancestor of `norm` so checking whether a candidate
        // path `u` is a directory prefix of any target is O(1).
        for (idx, _) in norm.match_indices('/') {
            target_ancestors.insert(norm[..idx].to_string());
        }
        target_exact.insert(norm);
    };

    for entry in incoming_diff {
        if entry.status != DiffStatus::Deleted {
            register_target(&entry.path);
        }
    }
    for path in head_tracked_paths {
        register_target(path);
    }

    if target_exact.is_empty() {
        return Vec::new();
    }

    let mut colliding = BTreeSet::new();
    for untracked in untracked_paths {
        let norm = normalize_repo_path(untracked, case_insensitive);
        if norm.is_empty() {
            continue;
        }
        let is_exact_or_dir_of_target =
            target_exact.contains(&norm) || target_ancestors.contains(&norm);
        let has_target_as_dir_prefix = !is_exact_or_dir_of_target
            && norm
                .match_indices('/')
                .any(|(idx, _)| target_exact.contains(&norm[..idx]));

        if is_exact_or_dir_of_target || has_target_as_dir_prefix {
            colliding.insert(untracked.clone());
        }
    }

    colliding.into_iter().collect()
}

/// Normalizes a Git porcelain path (which always uses `/` as directory separator on all
/// platforms) without rewriting literal filename characters such as `\` on Unix.
fn normalize_repo_path(path: &str, case_insensitive: bool) -> String {
    let trimmed = path.trim_matches('/');
    if case_insensitive {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn read_optional_file_bytes(path: &Path, stage: &str) -> Result<Option<Vec<u8>>, AppError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AppError::io(
            stage,
            format!("Failed to read '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )),
    }
}

pub(crate) async fn verify_repo_consistency(
    runner: &GitRunner,
    repo_path: &Path,
    abs_git_dir: &Path,
    fingerprint: &RepoFingerprint,
) -> Result<(), AppError> {
    // Re-check pre-flight markers (`index.lock`, external MERGE/REBASE/CHERRY_PICK state).
    check_index_lock(abs_git_dir).await?;
    if let Some(ext) = detect_external_git_state(abs_git_dir)? {
        return Err(AppError::transaction_failed(
            "tx.snapshot.concurrent_mutation",
            format!(
                "An external Git {} ({}) started during snapshot capture; aborting transaction.",
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
        ));
    }

    // Re-check HEAD OID and active branch.
    let current_head =
        rev_parse_commit(runner, repo_path, "HEAD", "tx.snapshot.concurrent_mutation", None).await?;
    if current_head != fingerprint.head {
        return Err(AppError::transaction_failed(
            "tx.snapshot.concurrent_mutation",
            format!(
                "Repository HEAD changed externally during snapshot capture (expected {}, observed {}). Retry the operation.",
                fingerprint.head, current_head
            ),
            TechnicalDetails::default(),
        ));
    }

    let current_branch = read_original_branch(runner, repo_path, None).await?;
    if current_branch != fingerprint.branch {
        return Err(AppError::transaction_failed(
            "tx.snapshot.concurrent_mutation",
            format!(
                "Repository branch changed externally during snapshot capture (expected {:?}, observed {:?}). Retry the operation.",
                fingerprint.branch, current_branch
            ),
            TechnicalDetails::default(),
        ));
    }

    // Re-check live `.git/index` bytes.
    let real_index = abs_git_dir.join("index");
    let current_index_bytes =
        read_optional_file_bytes(&real_index, "tx.snapshot.concurrent_mutation")?;
    if current_index_bytes != fingerprint.live_index_bytes {
        return Err(AppError::transaction_failed(
            "tx.snapshot.concurrent_mutation",
            "Repository staging index changed externally during snapshot capture. Retry the operation.",
            TechnicalDetails::new().with_file_path(real_index.display().to_string()),
        ));
    }

    Ok(())
}

/// Runs `git status --porcelain=v2 -z --branch --untracked-files=all --ignored=matching`
/// with `GIT_OPTIONAL_LOCKS=0` (and an optional `GIT_INDEX_FILE` override) so read-only
/// inspection never locks or rewrites the live `.git/index`.
pub(crate) async fn read_status_with_ignored(
    runner: &GitRunner,
    repo_path: &Path,
    index_file_override: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<GitStatus, AppError> {
    let mut cmd = GitCommand::new("status")
        .cwd(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--ignored=matching",
        ])
        .stage("tx.snapshot.status")
        .maybe_cancel_token(cancel);
    if let Some(index_file) = index_file_override {
        cmd = cmd.env("GIT_INDEX_FILE", index_file);
    }
    let output = runner.run(cmd).await?;
    parse_status_porcelain_v2_z(&output.stdout)
}

/// Identifies all untracked AND ignored files colliding with `incoming_diff` or paths tracked
/// in `head_oid`, expanding colliding ignored directories via `git ls-files --others --ignored`.
///
/// Shared between snapshot capture and Switch Branch pre-flight so pre-flight reports the exact
/// same colliding paths (including ignored files and ignored directories) as the transaction engine.
pub(crate) async fn detect_colliding_untracked_and_ignored(
    runner: &GitRunner,
    repo_path: &Path,
    status: &GitStatus,
    head_oid: &str,
    incoming_diff: &[DiffEntry],
    index_file_override: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let untracked_paths: Vec<String> = status
        .entries
        .iter()
        .filter(|e| e.kind == StatusKind::Untracked)
        .map(|e| e.path.clone())
        .collect();
    let ignored_paths: Vec<String> = status
        .entries
        .iter()
        .filter(|e| e.kind == StatusKind::Ignored)
        .map(|e| e.path.clone())
        .collect();

    if untracked_paths.is_empty() && ignored_paths.is_empty() {
        return Ok(Vec::new());
    }

    let case_insensitive = read_repo_ignorecase(runner, repo_path, cancel.clone()).await?;
    let head_paths = list_tree_paths(runner, repo_path, head_oid, cancel.clone()).await?;

    let mut colliding_set: BTreeSet<String> = find_colliding_untracked_with_head(
        &untracked_paths,
        incoming_diff,
        &head_paths,
        case_insensitive,
    )
    .into_iter()
    .collect();

    if !ignored_paths.is_empty() {
        let colliding_ignored = find_colliding_untracked_with_head(
            &ignored_paths,
            incoming_diff,
            &head_paths,
            case_insensitive,
        );
        if !colliding_ignored.is_empty() {
            let mut has_colliding_ignored_dir = false;
            for path in colliding_ignored {
                if path.ends_with('/') {
                    has_colliding_ignored_dir = true;
                } else {
                    colliding_set.insert(path);
                }
            }
            if has_colliding_ignored_dir {
                let expanded = list_all_ignored_files(
                    runner,
                    repo_path,
                    index_file_override,
                    cancel.clone(),
                )
                .await?;
                for file in find_colliding_untracked_with_head(
                    &expanded,
                    incoming_diff,
                    &head_paths,
                    case_insensitive,
                ) {
                    colliding_set.insert(file);
                }
            }
        }
    }

    Ok(colliding_set.into_iter().collect())
}

/// Enumerates ignored files via NUL-delimited `git ls-files --others --ignored --exclude-standard -z`
/// without passing any path list on the command line (avoiding Windows command-line length limits).
/// Only invoked when `git status --ignored=matching` already detected a colliding ignored directory.
async fn list_all_ignored_files(
    runner: &GitRunner,
    repo_path: &Path,
    index_file_override: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let mut cmd = GitCommand::new("ls-files")
        .cwd(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["--others", "--ignored", "--exclude-standard", "-z"])
        .stage("tx.snapshot.ignored_paths")
        .maybe_cancel_token(cancel);
    if let Some(index_file) = index_file_override {
        cmd = cmd.env("GIT_INDEX_FILE", index_file);
    }
    let output = runner.run(cmd).await?;
    decode_nul_paths(&output.stdout, "tx.snapshot.ignored_paths", "ignored path")
}

async fn read_repo_ignorecase(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    match runner
        .run(
            GitCommand::new("config")
                .cwd(repo_path)
                .args(["--bool", "--get", "core.ignorecase"])
                .stage("tx.snapshot.ignorecase")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(output) => Ok(output.stdout_str().trim().eq_ignore_ascii_case("true")),
        // Exit code 1 means `core.ignorecase` is unset in config.
        Err(err) if err.technical.exit_code == Some(1) => Ok(cfg!(target_os = "windows")),
        Err(err) => Err(err),
    }
}

async fn list_tree_paths(
    runner: &GitRunner,
    repo_path: &Path,
    commit_oid: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let output = runner
        .run(
            GitCommand::new("ls-tree")
                .cwd(repo_path)
                .args(["-r", "-z", "--name-only", commit_oid])
                .stage("tx.snapshot.head_tree")
                .maybe_cancel_token(cancel),
        )
        .await?;

    decode_nul_paths(&output.stdout, "tx.snapshot.head_tree", "HEAD tree path")
}

fn decode_nul_paths(bytes: &[u8], stage: &str, label: &str) -> Result<Vec<String>, AppError> {
    let mut paths = Vec::new();
    for raw in bytes.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let path = std::str::from_utf8(raw).map_err(|err| {
            AppError::new(
                ErrorCategory::InvalidInput,
                stage,
                "Unsupported Non-UTF-8 Path",
                format!(
                    "Git reported a {label} containing non-UTF-8 bytes (invalid byte at offset {}).",
                    err.valid_up_to()
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::CopyDiagnosticBundle],
                false,
            )
        })?;
        paths.push(path.to_string());
    }
    Ok(paths)
}

async fn rev_parse_commit(
    runner: &GitRunner,
    repo_path: &Path,
    rev: &str,
    stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let spec = format!("{rev}^{{commit}}");
    let output = runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", &spec])
                .stage(stage)
                .maybe_cancel_token(cancel),
        )
        .await?;
    let oid = output.stdout_str().trim().to_string();
    if oid.is_empty() {
        return Err(AppError::transaction_failed(
            stage,
            format!("Git returned an empty commit OID while resolving '{rev}'."),
            TechnicalDetails::default(),
        ));
    }
    Ok(oid)
}

async fn read_original_branch(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match runner
        .run(
            GitCommand::new("symbolic-ref")
                .cwd(repo_path)
                .args(["--quiet", "--short", "HEAD"])
                .stage("tx.snapshot.branch")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(output) => {
            let name = output.stdout_str().trim().to_string();
            Ok((!name.is_empty()).then_some(name))
        }
        Err(err) if err.technical.exit_code == Some(1) => {
            // `git symbolic-ref --quiet` exits with status 1 when HEAD is detached.
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

struct RawBackupDirGuard {
    git_dir: PathBuf,
    tx_id: String,
    armed: bool,
}

impl RawBackupDirGuard {
    fn new_disarmed(git_dir: PathBuf, tx_id: String) -> Self {
        Self {
            git_dir,
            tx_id,
            armed: false,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RawBackupDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = delete_raw_worktree_dir(&self.git_dir, &self.tx_id);
        }
    }
}

/// Identifies Git-clean tracked paths in `candidates` that may be rewritten with different
/// raw bytes on checkout/rollback due to EOL conversion (`text eol=crlf`, `core.autocrlf`)
/// or clean/smudge filters, using a single `git ls-files --eol -z` query. Binary (`w/-text`)
/// files without conversion are skipped so large binary assets are never copied unnecessarily.
async fn find_eol_or_filter_affected_paths(
    runner: &GitRunner,
    repo_path: &Path,
    tmp_index_str: &str,
    candidates: &[String],
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let candidate_set: HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let eol_out = runner
        .run(
            GitCommand::new("ls-files")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", tmp_index_str)
                .args(["--eol", "-z"])
                .stage("tx.snapshot.eol_probe")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;

    let autocrlf_enabled = match runner
        .run(
            GitCommand::new("config")
                .cwd(repo_path)
                .args(["--get", "core.autocrlf"])
                .stage("tx.snapshot.eol_probe")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let v = out.stdout_str().trim().to_ascii_lowercase();
            v == "true" || v == "input"
        }
        Err(err) if err.technical.exit_code == Some(1) => false,
        Err(err) => return Err(err),
    };

    let mut affected = Vec::new();
    for record in eol_out.stdout.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&record[..tab_pos]);
        let path = String::from_utf8_lossy(&record[tab_pos + 1..]).into_owned();
        if !candidate_set.contains(path.as_str()) {
            continue;
        }
        // Skip binary files (`w/-text`) unless an explicit filter is configured.
        if meta.contains("w/-text") && !meta.contains("filter=") {
            continue;
        }
        let has_eol_attr = meta.contains("attr/text")
            || meta.contains("eol=crlf")
            || meta.contains("eol=lf")
            || meta.contains("filter=")
            || meta.contains("ident");
        if has_eol_attr || autocrlf_enabled {
            affected.push(path);
        }
    }
    Ok(affected)
}

/// Writes exact raw unfiltered bytes for every regular file in `paths` into
/// `<git_dir>/gitquay/raw/<tx_id>/`, fsyncing every file AND parent directories before
/// returning integrity-checked [`RawWorktreeBackup`] metadata.
fn capture_durable_raw_backups(
    repo_path: &Path,
    abs_git_dir: &Path,
    tx_id: &str,
    paths: &BTreeSet<String>,
    raw_guard: &mut RawBackupDirGuard,
) -> Result<BTreeMap<String, RawWorktreeBackup>, AppError> {
    let mut raw_worktree_files = BTreeMap::new();
    if paths.is_empty() {
        return Ok(raw_worktree_files);
    }

    let raw_dir = raw_worktree_dir(abs_git_dir, tx_id)?;
    let mut dir_created = false;

    for (idx, rel_path) in paths.iter().enumerate() {
        let full_path = repo_path.join(rel_path);
        match fs::symlink_metadata(&full_path) {
            Ok(meta) if meta.file_type().is_file() => {
                if !dir_created {
                    if let Some(parent_raw) = raw_dir.parent() {
                        fs::create_dir_all(parent_raw).map_err(|err| {
                            AppError::io(
                                "tx.snapshot.raw_worktree",
                                format!(
                                    "Failed to create raw backup root '{}': {err}",
                                    parent_raw.display()
                                ),
                                Some(parent_raw.display().to_string()),
                            )
                        })?;
                    }
                    // Create per-transaction backup directory EXCLUSIVELY so a colliding tx_id
                    // fails cleanly without overwriting or deleting an existing capture's backups.
                    match fs::create_dir(&raw_dir) {
                        Ok(()) => {
                            raw_guard.arm();
                            dir_created = true;
                        }
                        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                            return Err(AppError::transaction_failed(
                                "tx.snapshot.raw_worktree_exists",
                                format!(
                                    "Raw worktree backup directory '{}' already exists for transaction ID '{tx_id}'.",
                                    raw_dir.display()
                                ),
                                TechnicalDetails::new().with_file_path(raw_dir.display().to_string()),
                            ));
                        }
                        Err(err) => {
                            return Err(AppError::io(
                                "tx.snapshot.raw_worktree",
                                format!(
                                    "Failed to create raw worktree snapshot directory '{}': {err}",
                                    raw_dir.display()
                                ),
                                Some(raw_dir.display().to_string()),
                            ));
                        }
                    }
                }
                let raw_bytes = fs::read(&full_path).map_err(|err| {
                    AppError::io(
                        "tx.snapshot.raw_worktree",
                        format!(
                            "Failed to read file '{}' for raw byte snapshot: {err}",
                            full_path.display()
                        ),
                        Some(full_path.display().to_string()),
                    )
                })?;
                let file_key = format!("{idx}.bin");
                let dest = raw_dir.join(&file_key);
                let write_res: std::io::Result<()> = (|| {
                    let mut f = OpenOptions::new().create_new(true).write(true).open(&dest)?;
                    f.write_all(&raw_bytes)?;
                    f.sync_all()?;
                    Ok(())
                })();
                if let Err(err) = write_res {
                    return Err(AppError::io(
                        "tx.snapshot.raw_worktree",
                        format!(
                            "Failed to write and fsync raw byte snapshot '{}': {err}",
                            dest.display()
                        ),
                        Some(dest.display().to_string()),
                    ));
                }

                let backup = RawWorktreeBackup {
                    file_key,
                    byte_len: raw_bytes.len() as u64,
                    sha256: sha256_hex(&raw_bytes),
                };
                raw_worktree_files.insert(rel_path.clone(), backup);
            }
            _ => {}
        }
    }

    if dir_created {
        sync_dir(&raw_dir)?;
        if let Some(parent_raw) = raw_dir.parent() {
            sync_dir(parent_raw)?;
        }
    }

    Ok(raw_worktree_files)
}

struct PinnedSnapshotResult {
    index_ref: String,
    worktree_ref: String,
    worktree_commit: String,
}

#[allow(clippy::too_many_arguments)]
async fn capture_and_pin_snapshots(
    runner: &GitRunner,
    repo_path: &Path,
    tmp_index_str: &str,
    tx_id: &str,
    original_head: &str,
    index_tree: &str,
    untracked_colliding: &[String],
    cancel: Option<CancellationToken>,
) -> Result<PinnedSnapshotResult, AppError> {
    // Stage all tracked modifications/deletions into the temporary index only.
    runner
        .run(
            GitCommand::new("add")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", tmp_index_str)
                .arg("-u")
                .stage("tx.snapshot.add_tracked")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;

    // Stage colliding untracked AND ignored paths (`-f` permits staging ignored collisions)
    // via literal NUL-delimited stdin pathspecs into the temporary index only.
    if !untracked_colliding.is_empty() {
        runner
            .run(
                GitCommand::new("add")
                    .cwd(repo_path)
                    .env("GIT_INDEX_FILE", tmp_index_str)
                    .arg("-f")
                    .pathspecs_nul(untracked_colliding.iter().map(String::as_str))
                    .stage("tx.snapshot.add_untracked")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;
    }

    // Write tree object from the temporary index.
    let wt_tree_out = runner
        .run(
            GitCommand::new("write-tree")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", tmp_index_str)
                .stage("tx.snapshot.wt_tree")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;
    let wt_tree = wt_tree_out.stdout_str().trim().to_string();

    // Create detached snapshot commit parented at `originalHead`.
    // Per-invocation `-c` identity guarantees `commit-tree` succeeds even on hosts
    // without global `user.name`/`user.email`, without mutating `~/.gitconfig`.
    let wt_commit_out = runner
        .run(
            GitCommand::new("commit-tree")
                .cwd(repo_path)
                .config("user.name", "GitQuay")
                .config("user.email", "gitquay@local")
                .args([&wt_tree, "-p", original_head, "-m", SNAPSHOT_COMMIT_MESSAGE])
                .stage("tx.snapshot.commit_tree")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;
    let wt_commit = wt_commit_out.stdout_str().trim().to_string();

    // Atomically create BOTH `refs/gitquay/tx/<id>/index` and `refs/gitquay/tx/<id>/worktree`
    // using a create-only Git ref transaction (`git update-ref --stdin -z`).
    // Check cancellation before starting, then let `git update-ref` complete deterministically
    // without the cancellation token so we always know with certainty whether THIS invocation
    // created the refs: if Git rejects a colliding ref, we never touch pre-existing refs; if
    // Git commits and cancellation was requested, we cleanly delete both confirmed refs.
    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Err(tx_cancelled_error("tx.snapshot.update_ref"));
    }

    let index_ref = TransactionJournal::index_ref_for_id(tx_id);
    let worktree_ref = TransactionJournal::worktree_ref_for_id(tx_id);
    let mut ref_tx_stdin = Vec::new();
    append_create_ref_cmd(&mut ref_tx_stdin, &index_ref, index_tree);
    append_create_ref_cmd(&mut ref_tx_stdin, &worktree_ref, &wt_commit);

    runner
        .run(
            GitCommand::new("update-ref")
                .cwd(repo_path)
                .args(["--stdin", "-z"])
                .stdin_bytes(ref_tx_stdin)
                .stage("tx.snapshot.update_ref"),
        )
        .await?;

    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        let cleanup_errors = cleanup_unpublished_ref_entries(
            runner,
            repo_path,
            &[
                (index_ref.as_str(), index_tree),
                (worktree_ref.as_str(), wt_commit.as_str()),
            ],
        )
        .await;
        return Err(attach_cleanup_errors(
            tx_cancelled_error("tx.snapshot.update_ref"),
            cleanup_errors,
        ));
    }

    Ok(PinnedSnapshotResult {
        index_ref,
        worktree_ref,
        worktree_commit: wt_commit,
    })
}

fn tx_cancelled_error(stage: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        stage,
        "Operation Cancelled",
        "Transaction snapshot was cancelled before publication.",
        TechnicalDetails::default(),
        Vec::new(),
        true,
    )
}

fn append_create_ref_cmd(buf: &mut Vec<u8>, refname: &str, new_oid: &str) {
    buf.extend_from_slice(b"create ");
    buf.extend_from_slice(refname.as_bytes());
    buf.push(0);
    buf.extend_from_slice(new_oid.as_bytes());
    buf.push(0);
}

/// Attempts OID-checked deletion of each unpublished private ref without a cancellation token,
/// returning any deletion errors for explicit reporting.
async fn cleanup_unpublished_ref_entries(
    runner: &GitRunner,
    repo_path: &Path,
    entries: &[(&str, &str)],
) -> Vec<String> {
    let mut errors = Vec::new();
    for &(refname, expected_oid) in entries {
        if let Err(err) = delete_tx_ref_if_matches(runner, repo_path, refname, expected_oid, None).await
        {
            errors.push(format!("{refname}: {err}"));
        }
    }
    errors
}

fn attach_cleanup_errors(err: AppError, cleanup_errors: Vec<String>) -> AppError {
    if cleanup_errors.is_empty() {
        return err;
    }
    append_stderr_note(
        err,
        format!(
            "Additional cleanup failures while deleting unpublished snapshot refs: {}",
            cleanup_errors.join("; ")
        ),
    )
}

fn append_stderr_note(mut err: AppError, note: String) -> AppError {
    let combined = match err.technical.stderr_tail.take() {
        Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
        _ => note,
    };
    let technical = (*err.technical).clone().with_stderr(combined);
    err.with_technical(technical)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff_entry(status: DiffStatus, path: &str) -> DiffEntry {
        DiffEntry {
            status,
            score: None,
            path: path.to_string(),
            old_path: None,
        }
    }

    #[test]
    fn detects_exact_and_directory_file_collisions() {
        let untracked = vec![
            "Content/NewAsset.uasset".to_string(),
            "Content/SafeLocal.uasset".to_string(),
            "docs/nested/note.txt".to_string(),
            "conflict_file".to_string(),
            "similar_prefix_extra.txt".to_string(),
        ];

        let incoming = vec![
            diff_entry(DiffStatus::Added, "Content/NewAsset.uasset"),
            // Incoming file `docs` collides with untracked `docs/nested/note.txt`.
            diff_entry(DiffStatus::Added, "docs"),
            // Incoming `conflict_file/child.txt` collides with untracked file `conflict_file`.
            diff_entry(DiffStatus::Added, "conflict_file/child.txt"),
            // `similar_prefix` must NOT match `similar_prefix_extra.txt`.
            diff_entry(DiffStatus::Added, "similar_prefix"),
            // Deleted tracked paths should not trigger collisions.
            diff_entry(DiffStatus::Deleted, "Content/SafeLocal.uasset"),
        ];

        let colliding = find_colliding_untracked(&untracked, &incoming, false);
        assert_eq!(
            colliding,
            vec![
                "Content/NewAsset.uasset".to_string(),
                "conflict_file".to_string(),
                "docs/nested/note.txt".to_string(),
            ]
        );
    }

    #[test]
    fn case_insensitive_collision_matching_handles_case_insensitive_repos() {
        let untracked = vec![
            "content/newasset.uasset".to_string(),
            "Content/Other.uasset".to_string(),
        ];
        let incoming = vec![diff_entry(DiffStatus::Added, "Content/NewAsset.uasset")];

        assert!(find_colliding_untracked(&untracked, &incoming, false).is_empty());
        assert_eq!(
            find_colliding_untracked(&untracked, &incoming, true),
            vec!["content/newasset.uasset".to_string()]
        );
    }

    #[test]
    fn preserves_literal_backslashes_as_filename_chars_not_directory_separators() {
        let untracked = vec![r"dir\file.txt".to_string(), "dir/file.txt".to_string()];
        let incoming = vec![diff_entry(DiffStatus::Added, "dir/file.txt")];

        assert_eq!(
            find_colliding_untracked(&untracked, &incoming, false),
            vec!["dir/file.txt".to_string()]
        );
    }

    #[test]
    fn detects_collisions_against_head_tracked_paths() {
        let untracked = vec![
            "recreated.txt".to_string(),
            "independent.txt".to_string(),
        ];
        let head_paths = vec!["recreated.txt".to_string(), "other.txt".to_string()];

        assert_eq!(
            find_colliding_untracked_with_head(&untracked, &[], &head_paths, false),
            vec!["recreated.txt".to_string()]
        );
    }

    #[test]
    fn validate_tx_ref_name_rejects_refs_outside_tx_namespace() {
        assert!(validate_tx_ref_name("refs/gitquay/tx/abc/worktree", "test").is_ok());
        assert!(validate_tx_ref_name("refs/heads/main", "test").is_err());
        assert!(validate_tx_ref_name("refs/gitquay/tx/", "test").is_err());
    }

    #[tokio::test]
    async fn partial_tmp_index_write_failure_runs_checked_cleanup() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let tmp_path = dir.path().join("tmp_index.partial");
        let lock_path = lock_path_for(&tmp_path);

        // Simulate a partial temp index + lock file created before a write failure occurs.
        fs::write(&tmp_path, b"partial").expect("create partial tmp_index");
        fs::write(&lock_path, b"lock").expect("create tmp_index.lock");

        let guard = TmpIndexGuard::new(tmp_path.clone());
        let runner = GitRunner::new("git");
        let fp = RepoFingerprint {
            head: String::new(),
            branch: None,
            live_index_bytes: None,
        };
        let write_err = AppError::io(
            "tx.snapshot.tmp_index",
            "simulated disk-full write failure",
            Some(tmp_path.display().to_string()),
        );

        let err = finalize_tmp_index_capture(
            &runner,
            dir.path(),
            dir.path(),
            guard,
            Err(write_err),
            fp,
        )
        .await
        .expect_err("write failure must propagate");
        assert_eq!(err.stage, "tx.snapshot.tmp_index");
        assert!(
            !tmp_path.exists(),
            "checked cleanup must remove partially written tmp_index"
        );
        assert!(
            !lock_path.exists(),
            "checked cleanup must remove sibling tmp_index.lock"
        );
    }
}
