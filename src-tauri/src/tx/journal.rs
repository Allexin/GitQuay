//! Atomic Zero-Stash transaction journal (`.git/gitquay/transaction.json`).
//!
//! Defines the strongly-typed transaction schema specified in `docs/SPECIFICATION.md`
//! Section 4.1–4.4 and provides crash-safe atomic persistence (`tmp -> fsync -> link/rename`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, TechnicalDetails};

/// Current on-disk schema version for `.git/gitquay/transaction.json`.
pub const TRANSACTION_JOURNAL_VERSION: u32 = 1;

/// Private Git ref namespace used to pin immutable transaction snapshots.
pub const TX_REF_PREFIX: &str = "refs/gitquay/tx";

/// Subdirectory inside the resolved Git directory storing GitQuay per-repo state.
pub const GITQUAY_DIR_NAME: &str = "gitquay";

/// Filename of the active transaction journal inside `.git/gitquay/`.
pub const TRANSACTION_JOURNAL_FILENAME: &str = "transaction.json";

/// Monotonic counter used to disambiguate transaction IDs and temporary files
/// created within the same process and wall-clock second.
static TX_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// High-level GitQuay operation guarded by a Zero-Stash transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TransactionOperation {
    Pull,
    Integrate,
    SwitchBranch,
}

/// Execution state of a Zero-Stash transaction (`docs/SPECIFICATION.md` §4.2 & §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionState {
    Preflight,
    SnapshotCreated,
    MergingRemote,
    MergeConflicts,
    ApplyingLocal,
    LocalConflicts,
    ReadyToReview,
    Finalizing,
    RollingBack,
    RecoveryRequired,
}

/// Records how a conflict path was resolved in a Zero-Stash transaction so `READY_TO_REVIEW`
/// preserves the user's resolution choice and reserves `AutoMerged` strictly for files Git
/// merged cleanly without user intervention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResolvedConflictChoice {
    KeepLocal,
    UseServer,
    ThreeWayMerge,
    Manual,
}

/// Integrity-checked metadata for a raw unfiltered worktree backup file stored under
/// `<git_dir>/gitquay/raw/<tx_id>/<file_key>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RawWorktreeBackup {
    /// Single safe filename inside `<git_dir>/gitquay/raw/<tx_id>/` (e.g. `"0.bin"`).
    pub file_key: String,
    /// Exact byte length of the raw backup file.
    pub byte_len: u64,
    /// Lowercase hex SHA-256 digest of the exact raw bytes.
    pub sha256: String,
}

/// Immutable Git object references captured before mutating the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionSnapshots {
    /// Tree OID captured from the pre-operation staging area (`git write-tree`).
    pub index_tree: String,
    /// Private Git ref pinning `index_tree` (`refs/gitquay/tx/<id>/index`) so Git GC
    /// cannot prune staged-only trees or blobs while the transaction is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_ref: Option<String>,
    /// Private Git ref pinning `worktree_commit` (`refs/gitquay/tx/<id>/worktree`),
    /// present when `has_local_changes` is `true`.
    pub worktree_ref: Option<String>,
    /// Commit OID capturing tracked modifications + colliding untracked/ignored files,
    /// present when `has_local_changes` is `true`.
    pub worktree_commit: Option<String>,
    /// Repository-relative paths of untracked or ignored files that collided with the
    /// target diff or `originalHead` and were included in `worktree_commit`.
    #[serde(default)]
    pub untracked_colliding: Vec<String>,
    /// Map of repository-relative path -> integrity-checked raw backup metadata under
    /// `<git_dir>/gitquay/raw/<tx_id>/` so rollback restores exact worktree bytes even
    /// under `text eol=crlf` or `core.autocrlf` checkout conversion.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub raw_worktree_files: BTreeMap<String, RawWorktreeBackup>,
}

/// Atomic on-disk journal describing an active Zero-Stash transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionJournal {
    pub version: u32,
    pub id: String,
    pub operation: TransactionOperation,
    pub state: TransactionState,
    /// UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub started_at: String,
    /// Active branch name before the operation, or `None` if `HEAD` was detached.
    pub original_branch: Option<String>,
    /// Full OID of `HEAD` before the operation.
    pub original_head: String,
    /// Target ref (e.g. `origin/feature/PROJ-42` or `main`).
    pub target_ref: String,
    /// Resolved commit OID of `target_ref`.
    pub target_commit: String,
    /// `true` when tracked modifications or colliding untracked/ignored files were captured.
    pub has_local_changes: bool,
    /// `true` once all Git working-tree/index mutations for a terminal `FINALIZING` or
    /// `ROLLING_BACK` state have finished and only unpinning `refs/gitquay/tx/*` and
    /// deleting `transaction.json` remains.
    #[serde(default)]
    pub cleanup_only: bool,
    /// Repository-relative paths that entered Phase 2 (`LOCAL_CONFLICTS`) and have not yet
    /// been resolved through GitQuay. Used to distinguish legitimate resolution from external
    /// `git reset --hard HEAD` discarding local edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_local_conflicts: Vec<String>,
    /// Repository-relative paths that entered Phase 1 (`MERGE_CONFLICTS`) or Phase 2
    /// (`LOCAL_CONFLICTS`) during this transaction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicted_paths: Vec<String>,
    /// Map of repository-relative path -> manual resolution recorded for conflicts in this
    /// transaction. Preserved into `READY_TO_REVIEW` so user-resolved files are never mislabeled
    /// as `AutoMerged`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved_conflicts: BTreeMap<String, ResolvedConflictChoice>,
    /// Expected `HEAD` commit OID for the current transaction phase (`original_head` before
    /// Phase 1 completes, or the post-merge / post-switch commit OID after Phase 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_head: Option<String>,
    /// Expected `git write-tree` OID captured when entering `READY_TO_REVIEW`, verified before
    /// finalizing so an external `git reset --hard HEAD` cannot finalize discarded Phase 2 edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_review_index_tree: Option<String>,
    /// `true` only while GitQuay still needs to clean up its own Phase 2 cherry-pick markers
    /// (`CHERRY_PICK_HEAD` / `MERGE_MSG`) after durably persisting `READY_TO_REVIEW`.
    #[serde(default)]
    pub pending_phase2_marker_cleanup: bool,
    /// Optional remote tracking ref (e.g., `refs/remotes/origin/feature/foo`) from which a
    /// `SwitchBranch` transaction creates the new local branch `target_ref` inside the
    /// transaction. On rollback or crash recovery, that newly created local branch and its
    /// upstream tracking config are deleted when its OID still matches `target_commit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_tracking_from_ref: Option<String>,
    pub snapshots: TransactionSnapshots,
}

impl TransactionJournal {
    /// Returns the private Git ref name pinning a transaction's `indexTree`.
    pub fn index_ref_for_id(tx_id: &str) -> String {
        format!("{TX_REF_PREFIX}/{tx_id}/index")
    }

    /// Returns the private Git ref name pinning a transaction's `worktreeCommit`.
    pub fn worktree_ref_for_id(tx_id: &str) -> String {
        format!("{TX_REF_PREFIX}/{tx_id}/worktree")
    }

    /// Returns all `(refname, expected_oid)` pairs recorded by this journal.
    pub fn pinned_ref_entries(&self) -> Vec<(&str, &str)> {
        let mut entries = Vec::with_capacity(2);
        if let Some(ref idx) = self.snapshots.index_ref {
            entries.push((idx.as_str(), self.snapshots.index_tree.as_str()));
        }
        if let (Some(ref wt_ref), Some(ref wt_commit)) = (
            &self.snapshots.worktree_ref,
            &self.snapshots.worktree_commit,
        ) {
            entries.push((wt_ref.as_str(), wt_commit.as_str()));
        }
        entries
    }

    /// Returns all private Git ref names recorded by this journal (`index_ref`, `worktree_ref`).
    pub fn pinned_refs(&self) -> Vec<&str> {
        self.pinned_ref_entries()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }
}

/// Error returned when initial journal publication fails, explicitly indicating whether
/// `transaction.json` may already be present on disk so callers know whether to preserve
/// or clean up pinned snapshot refs.
#[derive(Debug)]
pub struct JournalPublishError {
    pub error: AppError,
    /// `true` if `transaction.json` was already linked onto disk before a post-publish step
    /// (such as temp-link removal or directory fsync) failed.
    pub journal_may_be_published: bool,
}

/// Returns `<git_dir>/gitquay`.
pub fn gitquay_dir(git_dir: &Path) -> PathBuf {
    git_dir.join(GITQUAY_DIR_NAME)
}

/// Returns `<git_dir>/gitquay/transaction.json`.
pub fn journal_path(git_dir: &Path) -> PathBuf {
    gitquay_dir(git_dir).join(TRANSACTION_JOURNAL_FILENAME)
}

/// Validates that `value` is a single safe filesystem path component (no separators,
/// no `..`/`.` traversal, no NUL bytes, no Windows drive/stream `:` characters).
pub fn validate_safe_path_component(value: &str, label: &str, stage: &str) -> Result<(), AppError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('\0')
        || value.contains(':')
    {
        return Err(AppError::transaction_failed(
            stage,
            format!("Invalid {label} '{value}': must be a single safe path component."),
            TechnicalDetails::default(),
        ));
    }
    let mut comps = Path::new(value).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(AppError::transaction_failed(
            stage,
            format!("Invalid {label} '{value}': must be a single safe path component."),
            TechnicalDetails::default(),
        )),
    }
}

/// Returns `<git_dir>/gitquay/raw/<tx_id>` after validating that `tx_id` is a single safe
/// path component so a malformed journal can never direct reads or deletion outside `raw/`.
pub fn raw_worktree_dir(git_dir: &Path, tx_id: &str) -> Result<PathBuf, AppError> {
    validate_safe_path_component(tx_id, "transaction ID", "tx.journal.invalid_id")?;
    Ok(gitquay_dir(git_dir).join("raw").join(tx_id))
}

/// Deletes `<git_dir>/gitquay/raw/<tx_id>` if it exists, validating `tx_id` first.
pub fn delete_raw_worktree_dir(git_dir: &Path, tx_id: &str) -> Result<(), AppError> {
    let dir = raw_worktree_dir(git_dir, tx_id)?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(
            "tx.journal.delete_raw",
            format!(
                "Failed to remove raw worktree snapshot directory '{}': {err}",
                dir.display()
            ),
            Some(dir.display().to_string()),
        )),
    }
}

/// Computes the lowercase hex SHA-256 digest of `data` (FIPS 180-4, zero external crates).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

/// Returns a monotonic process-local sequence number for unique temp filenames.
pub(crate) fn next_sequence() -> u64 {
    TX_SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

/// Generates a unique, ref-safe transaction identifier in the format `YYYYMMDD-HHMMSS-<6hex>`.
pub fn generate_tx_id() -> String {
    let now = SystemTime::now();
    let (year, month, day, hour, minute, second, nanos) = utc_components(now);
    let seq = next_sequence();
    let pid = u64::from(std::process::id());
    // Mix wall-clock subsecond nanos, PID, and monotonic sequence into a 24-bit suffix.
    let mixed = u64::from(nanos).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ pid.wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ seq.wrapping_mul(0x94D0_49BB_1331_11EB);
    let suffix = (mixed ^ (mixed >> 24)) & 0xFF_FFFF;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{suffix:06x}")
}

/// Formats the current UTC wall-clock time as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn utc_rfc3339_now() -> String {
    let (year, month, day, hour, minute, second, _) = utc_components(SystemTime::now());
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Atomically creates a brand-new `<git_dir>/gitquay/transaction.json` via
/// `write temp file -> sync_all (fsync) -> atomic non-overwriting link -> remove temp -> sync dirs`.
///
/// Rejects publication with `tx.preflight.active_transaction` if `transaction.json` already
/// exists, preventing concurrent transaction starts from overwriting each other.
/// Never opens or writes directly to `transaction.json` before its full contents are synced,
/// so concurrent readers never observe empty or partial JSON.
pub fn create_journal_atomic(
    git_dir: &Path,
    journal: &TransactionJournal,
) -> Result<PathBuf, JournalPublishError> {
    create_journal_atomic_with_hooks(git_dir, journal, |src, dst| fs::hard_link(src, dst), sync_dir)
}

pub(crate) fn create_journal_atomic_with_hooks<L, S>(
    git_dir: &Path,
    journal: &TransactionJournal,
    link_no_replace: L,
    sync_dir_fn: S,
) -> Result<PathBuf, JournalPublishError>
where
    L: FnOnce(&Path, &Path) -> io::Result<()>,
    S: Fn(&Path) -> Result<(), AppError>,
{
    let (dir, _dir_created, target, tmp_path) =
        write_and_sync_temp_journal(git_dir, journal, &sync_dir_fn).map_err(|error| {
            JournalPublishError {
                error,
                journal_may_be_published: false,
            }
        })?;

    // Publish atomically without overwriting an existing journal via `hard_link`.
    match link_no_replace(&tmp_path, &target) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(&tmp_path) {
                return Err(JournalPublishError {
                    error: AppError::io(
                        "tx.journal.cleanup_tmp",
                        format!(
                            "Transaction journal '{}' was published, but removing temporary file '{}' failed: {err}",
                            target.display(),
                            tmp_path.display()
                        ),
                        Some(tmp_path.display().to_string()),
                    ),
                    journal_may_be_published: true,
                });
            }
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            return Err(JournalPublishError {
                error: AppError::transaction_failed(
                    "tx.preflight.active_transaction",
                    format!(
                        "Cannot publish transaction journal '{}': another transaction journal already exists.",
                        target.display()
                    ),
                    TechnicalDetails::new().with_file_path(target.display().to_string()),
                ),
                journal_may_be_published: false,
            });
        }
        Err(err) if err.kind() == ErrorKind::Unsupported => {
            let _ = fs::remove_file(&tmp_path);
            return Err(JournalPublishError {
                error: AppError::platform(
                    "tx.journal.publish",
                    format!(
                        "Filesystem containing '{}' does not support atomic non-overwriting links required for crash-safe transaction journal publication: {err}",
                        target.display()
                    ),
                )
                .with_technical(TechnicalDetails::new().with_file_path(target.display().to_string())),
                journal_may_be_published: false,
            });
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(JournalPublishError {
                error: AppError::io(
                    "tx.journal.publish",
                    format!(
                        "Failed to atomically publish transaction journal '{}': {err}",
                        target.display()
                    ),
                    Some(target.display().to_string()),
                ),
                journal_may_be_published: false,
            });
        }
    }

    // Persist the published journal entry in `.git/gitquay` AND its parent `.git` directory
    // (the parent sync is unconditional because `.git/gitquay` may have been created earlier
    // during snapshot capture before journal publication).
    sync_dir_fn(&dir).map_err(|error| JournalPublishError {
        error,
        journal_may_be_published: true,
    })?;
    sync_dir_fn(git_dir).map_err(|error| JournalPublishError {
        error,
        journal_may_be_published: true,
    })?;

    Ok(target)
}

/// Atomically persists (creating or replacing) `journal` at `<git_dir>/gitquay/transaction.json`
/// via `write temp file -> sync_all (fsync) -> rename -> sync dirs`.
///
/// Use [`create_journal_atomic`] for initial transaction publication so concurrent starts
/// cannot overwrite an existing journal. Use [`write_journal_atomic`] for state transitions
/// within an already-owned transaction.
pub fn write_journal_atomic(
    git_dir: &Path,
    journal: &TransactionJournal,
) -> Result<PathBuf, AppError> {
    let (dir, _dir_created, target, tmp_path) =
        write_and_sync_temp_journal(git_dir, journal, &sync_dir)?;

    // File handle is dropped inside `write_and_sync_temp_journal` before rename (required on Windows).
    if let Err(err) = rename_replacing(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::io(
            "tx.journal.rename",
            format!(
                "Failed to atomically commit transaction journal '{}': {err}",
                target.display()
            ),
            Some(target.display().to_string()),
        ));
    }

    #[cfg(test)]
    if journal.cleanup_only {
        record_synced_dir(&git_dir.join("__CLEANUP_ONLY_CHECKPOINT__"));
    }

    sync_dir(&dir)?;
    sync_dir(git_dir)?;

    Ok(target)
}

/// Atomically replaces `target` with `tmp_path`. On Windows, briefly retries transient
/// `ERROR_ACCESS_DENIED` / `ERROR_SHARING_VIOLATION` caused by AV/indexer scanners holding
/// a short read handle on `transaction.json`.
fn rename_replacing(tmp_path: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        const MAX_ATTEMPTS: usize = 12;
        let mut last_err = None;
        for attempt in 0..MAX_ATTEMPTS {
            match fs::rename(tmp_path, target) {
                Ok(()) => return Ok(()),
                Err(err)
                    if err.kind() == ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32)) =>
                {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::new(ErrorKind::PermissionDenied, "rename failed")))
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, target)
    }
}

fn write_and_sync_temp_journal<S>(
    git_dir: &Path,
    journal: &TransactionJournal,
    sync_dir_fn: &S,
) -> Result<(PathBuf, bool, PathBuf, PathBuf), AppError>
where
    S: Fn(&Path) -> Result<(), AppError>,
{
    let dir = gitquay_dir(git_dir);
    let dir_existed = dir.exists();
    fs::create_dir_all(&dir).map_err(|err| {
        AppError::io(
            "tx.journal.write",
            format!(
                "Failed to create transaction directory '{}': {err}",
                dir.display()
            ),
            Some(dir.display().to_string()),
        )
    })?;
    let dir_created = !dir_existed;
    if dir_created {
        sync_dir_fn(git_dir)?;
    }

    let payload = serde_json::to_vec_pretty(journal).map_err(|err| {
        AppError::internal(
            "tx.journal.serialize",
            format!("Failed to serialize transaction journal: {err}"),
        )
    })?;

    let target = journal_path(git_dir);
    let seq = next_sequence();
    let tmp_name = format!(
        ".{TRANSACTION_JOURNAL_FILENAME}.{}.{seq}.tmp",
        std::process::id()
    );
    let tmp_path = dir.join(tmp_name);

    let write_result: Result<(), io::Error> = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(&payload)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::io(
            "tx.journal.write",
            format!(
                "Failed to write and fsync temporary transaction journal '{}': {err}",
                tmp_path.display()
            ),
            Some(tmp_path.display().to_string()),
        ));
    }

    Ok((dir, dir_created, target, tmp_path))
}

#[cfg(test)]
static SYNCED_DIRS_LOG: std::sync::LazyLock<std::sync::Mutex<Option<Vec<PathBuf>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

#[cfg(test)]
pub(crate) fn start_recording_synced_dirs() {
    *SYNCED_DIRS_LOG.lock().unwrap_or_else(|p| p.into_inner()) = Some(Vec::new());
}

#[cfg(test)]
pub(crate) fn take_recorded_synced_dirs() -> Vec<PathBuf> {
    SYNCED_DIRS_LOG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
        .unwrap_or_default()
}

#[cfg(test)]
fn record_synced_dir(dir: &Path) {
    if let Some(ref mut log) = *SYNCED_DIRS_LOG.lock().unwrap_or_else(|p| p.into_inner()) {
        log.push(dir.to_path_buf());
    }
}

#[cfg(unix)]
pub(crate) fn sync_dir(dir: &Path) -> Result<(), AppError> {
    #[cfg(test)]
    record_synced_dir(dir);

    let dir_handle = fs::File::open(dir).map_err(|err| {
        AppError::io(
            "tx.journal.sync_dir",
            format!(
                "Failed to open directory '{}' for fsync: {err}",
                dir.display()
            ),
            Some(dir.display().to_string()),
        )
    })?;
    dir_handle.sync_all().map_err(|err| {
        AppError::io(
            "tx.journal.sync_dir",
            format!("Failed to fsync directory '{}': {err}", dir.display()),
            Some(dir.display().to_string()),
        )
    })?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn sync_dir(dir: &Path) -> Result<(), AppError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    #[cfg(test)]
    record_synced_dir(dir);

    // `FlushFileBuffers` (`sync_all`) requires `GENERIC_WRITE` along with
    // `FILE_FLAG_BACKUP_SEMANTICS` for directory handles on Windows.
    let open_res = OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir);

    let dir_handle = match open_res {
        Ok(handle) => handle,
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                || matches!(err.raw_os_error(), Some(1 | 5 | 50)) =>
        {
            return Ok(());
        }
        Err(err) => {
            return Err(AppError::io(
                "tx.journal.sync_dir",
                format!(
                    "Failed to open directory '{}' for flush: {err}",
                    dir.display()
                ),
                Some(dir.display().to_string()),
            ));
        }
    };

    match dir_handle.sync_all() {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                || matches!(err.raw_os_error(), Some(1 | 5 | 50)) =>
        {
            // Some Windows filesystems or non-elevated accounts reject FlushFileBuffers
            // even on a write-opened directory handle; fall back gracefully when rejected.
            Ok(())
        }
        Err(err) => Err(AppError::io(
            "tx.journal.sync_dir",
            format!("Failed to flush directory '{}': {err}", dir.display()),
            Some(dir.display().to_string()),
        )),
    }
}

#[cfg(all(not(unix), not(windows)))]
pub(crate) fn sync_dir(dir: &Path) -> Result<(), AppError> {
    #[cfg(test)]
    record_synced_dir(dir);
    let _ = dir;
    Ok(())
}

/// Reads `<git_dir>/gitquay/transaction.json` if it exists.
///
/// Returns `Ok(None)` when no active journal is present, and a structured [`AppError`]
/// if the file cannot be read, cannot be parsed, or has an unsupported schema version.
pub fn read_journal(git_dir: &Path) -> Result<Option<TransactionJournal>, AppError> {
    let path = journal_path(git_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(AppError::io(
                "tx.journal.read",
                format!(
                    "Failed to read transaction journal '{}': {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            ));
        }
    };

    let journal: TransactionJournal = serde_json::from_str(&raw).map_err(|err| {
        AppError::transaction_failed(
            "tx.journal.parse",
            format!(
                "Transaction journal '{}' is corrupted and could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
        )
    })?;

    if journal.version != TRANSACTION_JOURNAL_VERSION {
        return Err(AppError::transaction_failed(
            "tx.journal.version",
            format!(
                "Unsupported transaction journal version {} in '{}' (expected {}).",
                journal.version,
                path.display(),
                TRANSACTION_JOURNAL_VERSION
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
        ));
    }

    validate_safe_path_component(&journal.id, "transaction ID", "tx.journal.invalid_id")?;
    for backup in journal.snapshots.raw_worktree_files.values() {
        validate_safe_path_component(
            &backup.file_key,
            "raw backup file key",
            "tx.journal.invalid_backup_key",
        )?;
    }

    Ok(Some(journal))
}

#[cfg(test)]
static DELETE_JOURNAL_FAULTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, AppError>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) fn arm_before_delete_journal_fault(git_dir: &Path, err: AppError) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    DELETE_JOURNAL_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, err);
}

#[cfg(test)]
fn take_before_delete_journal_fault(git_dir: &Path) -> Option<AppError> {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    DELETE_JOURNAL_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key)
}

/// Deletes `<git_dir>/gitquay/transaction.json` if it exists.
pub fn delete_journal(git_dir: &Path) -> Result<(), AppError> {
    #[cfg(test)]
    if let Some(err) = take_before_delete_journal_fault(git_dir) {
        return Err(err);
    }

    let path = journal_path(git_dir);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(
            "tx.journal.delete",
            format!(
                "Failed to delete transaction journal '{}': {err}",
                path.display()
            ),
            Some(path.display().to_string()),
        )),
    }
}

/// Converts a `SystemTime` into UTC `(year, month, day, hour, minute, second, subsec_nanos)`.
fn utc_components(time: SystemTime) -> (i32, u32, u32, u32, u32, u32, u32) {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let nanos = dur.subsec_nanos();

    let days = (total_secs / 86_400) as i64;
    let secs_of_day = (total_secs % 86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let (year, month, day) = civil_from_days(days);
    (year, month, day, hour, minute, second, nanos)
}

/// Howard Hinnant's civil-from-days algorithm: converts days since 1970-01-01 to `(year, month, day)`.
fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);
    (year as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCategory;
    use std::cell::RefCell;

    fn sample_journal() -> TransactionJournal {
        TransactionJournal {
            version: TRANSACTION_JOURNAL_VERSION,
            id: "20261208-120000-8f3a1c".to_string(),
            operation: TransactionOperation::Pull,
            state: TransactionState::SnapshotCreated,
            started_at: "2026-12-08T12:00:00Z".to_string(),
            original_branch: Some("feature/PROJ-42".to_string()),
            original_head: "95cc36763c49bd05229c0f0db0451fbbddacf167".to_string(),
            target_ref: "origin/feature/PROJ-42".to_string(),
            target_commit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67".to_string(),
            has_local_changes: true,
            cleanup_only: false,
            pending_local_conflicts: Vec::new(),
            conflicted_paths: Vec::new(),
            resolved_conflicts: BTreeMap::new(),
            expected_head: Some("95cc36763c49bd05229c0f0db0451fbbddacf167".to_string()),
            expected_review_index_tree: None,
            pending_phase2_marker_cleanup: false,
            create_tracking_from_ref: None,
            snapshots: TransactionSnapshots {
                index_tree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string(),
                index_ref: Some("refs/gitquay/tx/20261208-120000-8f3a1c/index".to_string()),
                worktree_ref: Some("refs/gitquay/tx/20261208-120000-8f3a1c/worktree".to_string()),
                worktree_commit: Some("a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".to_string()),
                untracked_colliding: vec!["Content/NewAsset.uasset".to_string()],
                raw_worktree_files: BTreeMap::new(),
            },
        }
    }

    #[test]
    fn journal_matches_spec_json_schema_and_round_trips() {
        let journal = sample_journal();
        let json = serde_json::to_string_pretty(&journal).expect("journal should serialize");
        let value: serde_json::Value =
            serde_json::from_str(&json).expect("serialized journal should be valid JSON");

        assert_eq!(value["version"], 1);
        assert_eq!(value["id"], "20261208-120000-8f3a1c");
        assert_eq!(value["operation"], "pull");
        assert_eq!(value["state"], "SNAPSHOT_CREATED");
        assert_eq!(value["startedAt"], "2026-12-08T12:00:00Z");
        assert_eq!(value["originalBranch"], "feature/PROJ-42");
        assert_eq!(
            value["originalHead"],
            "95cc36763c49bd05229c0f0db0451fbbddacf167"
        );
        assert_eq!(value["targetRef"], "origin/feature/PROJ-42");
        assert_eq!(
            value["targetCommit"],
            "49484ca4a141e8d4ba778ea6c86c3caab78eac67"
        );
        assert_eq!(value["hasLocalChanges"], true);
        assert_eq!(
            value["snapshots"]["indexTree"],
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        assert_eq!(
            value["snapshots"]["indexRef"],
            "refs/gitquay/tx/20261208-120000-8f3a1c/index"
        );
        assert_eq!(
            value["snapshots"]["worktreeRef"],
            "refs/gitquay/tx/20261208-120000-8f3a1c/worktree"
        );
        assert_eq!(
            value["snapshots"]["untrackedColliding"][0],
            "Content/NewAsset.uasset"
        );

        let decoded: TransactionJournal =
            serde_json::from_str(&json).expect("journal should deserialize");
        assert_eq!(decoded, journal);
    }

    #[test]
    fn operation_variants_serialize_as_snake_case() {
        assert_eq!(
            serde_json::to_string(&TransactionOperation::Pull).unwrap(),
            "\"pull\""
        );
        assert_eq!(
            serde_json::to_string(&TransactionOperation::Integrate).unwrap(),
            "\"integrate\""
        );
        assert_eq!(
            serde_json::to_string(&TransactionOperation::SwitchBranch).unwrap(),
            "\"switch_branch\""
        );
    }

    #[test]
    fn create_journal_atomic_rejects_existing_and_update_overwrites() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("fake .git dir should be created");

        assert!(read_journal(&git_dir)
            .expect("missing journal should return Ok(None)")
            .is_none());

        let mut journal = sample_journal();
        let written_path =
            create_journal_atomic(&git_dir, &journal).expect("initial create should succeed");
        assert_eq!(written_path, journal_path(&git_dir));
        assert!(written_path.exists());

        // Second initial creation must fail without overwriting the first journal.
        let mut conflicting = sample_journal();
        conflicting.id = "20261208-120001-deadbe".to_string();
        let publish_err = create_journal_atomic(&git_dir, &conflicting)
            .expect_err("second create_journal_atomic must reject existing journal");
        assert!(!publish_err.journal_may_be_published);
        assert_eq!(publish_err.error.category, ErrorCategory::TransactionFailed);
        assert_eq!(publish_err.error.stage, "tx.preflight.active_transaction");

        let read_back = read_journal(&git_dir)
            .expect("read should succeed")
            .expect("journal should exist");
        assert_eq!(read_back.id, journal.id, "original journal must be intact");

        // No leftover temp files in .git/gitquay/.
        let leftover_tmps: Vec<_> = fs::read_dir(gitquay_dir(&git_dir))
            .expect("gitquay dir should be readable")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "temp files must not remain");

        // Overwrite existing journal atomically for state transitions.
        journal.state = TransactionState::MergingRemote;
        write_journal_atomic(&git_dir, &journal).expect("atomic overwrite should succeed");
        let updated = read_journal(&git_dir)
            .expect("read after overwrite should succeed")
            .expect("updated journal should exist");
        assert_eq!(updated.state, TransactionState::MergingRemote);

        delete_journal(&git_dir).expect("delete should succeed");
        assert!(read_journal(&git_dir)
            .expect("read after delete should return Ok(None)")
            .is_none());
        // Deleting a non-existent journal is idempotent.
        delete_journal(&git_dir).expect("second delete should be a no-op");
    }

    #[test]
    fn unsupported_hard_link_fails_cleanly_without_creating_partial_journal() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("fake .git dir should be created");

        let journal = sample_journal();
        let err = create_journal_atomic_with_hooks(
            &git_dir,
            &journal,
            |_src, _dst| Err(io::Error::new(ErrorKind::Unsupported, "hard links unsupported")),
            |_| Ok(()),
        )
        .expect_err("unsupported hard link must fail cleanly");

        assert!(!err.journal_may_be_published);
        assert_eq!(err.error.category, ErrorCategory::Platform);
        assert_eq!(err.error.stage, "tx.journal.publish");
        assert!(
            !journal_path(&git_dir).exists(),
            "transaction.json must not exist when atomic link is unsupported"
        );
        let leftover_tmps: Vec<_> = fs::read_dir(gitquay_dir(&git_dir))
            .expect("gitquay dir should be readable")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "temp file must be cleaned up");
    }

    #[test]
    fn first_use_syncs_git_dir_and_post_publish_sync_failure_marks_may_be_published() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        fs::create_dir_all(&git_dir).expect("fake .git dir should be created");

        let synced_dirs: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
        let journal = sample_journal();
        create_journal_atomic_with_hooks(
            &git_dir,
            &journal,
            |src, dst| fs::hard_link(src, dst),
            |p| {
                synced_dirs.borrow_mut().push(p.to_path_buf());
                Ok(())
            },
        )
        .expect("initial create should succeed");

        let synced = synced_dirs.into_inner();
        assert!(
            synced.contains(&git_dir),
            "first-use creation must sync parent .git directory, synced: {synced:?}"
        );
        assert!(
            synced.contains(&gitquay_dir(&git_dir)),
            "publication must sync .git/gitquay directory, synced: {synced:?}"
        );

        // Simulate post-publish sync failure when `.git/gitquay` ALREADY existed (as in
        // `begin_transaction`, where snapshot capture creates `.git/gitquay` before publication).
        // Both `.git/gitquay` and parent `.git` must still be synced, and failing parent `.git`
        // sync must mark `journal_may_be_published = true` so snapshot refs are preserved.
        delete_journal(&git_dir).expect("delete journal");
        assert!(gitquay_dir(&git_dir).exists());
        let pre_existing_synced: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
        let err = create_journal_atomic_with_hooks(
            &git_dir,
            &journal,
            |src, dst| fs::hard_link(src, dst),
            |p| {
                pre_existing_synced.borrow_mut().push(p.to_path_buf());
                if p == git_dir {
                    Err(AppError::io("tx.journal.sync_dir", "simulated parent .git sync failure", None))
                } else {
                    Ok(())
                }
            },
        )
        .expect_err("post-publish parent .git sync failure must return error");
        assert!(
            err.journal_may_be_published,
            "post-publish sync failure must preserve snapshot refs by marking journal_may_be_published"
        );
        let synced_after_existing = pre_existing_synced.into_inner();
        assert!(
            synced_after_existing.contains(&gitquay_dir(&git_dir)),
            "must sync .git/gitquay even when pre-existing"
        );
        assert!(
            synced_after_existing.contains(&git_dir),
            "must sync parent .git even when .git/gitquay was pre-created by snapshot capture"
        );
    }

    #[test]
    fn rejects_corrupt_and_unsupported_version_journals() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let git_dir = dir.path().join(".git");
        let gq_dir = gitquay_dir(&git_dir);
        fs::create_dir_all(&gq_dir).expect("gitquay dir should be created");

        fs::write(journal_path(&git_dir), "{not valid json").expect("write should succeed");
        let err = read_journal(&git_dir).expect_err("corrupt JSON must fail");
        assert_eq!(err.category, ErrorCategory::TransactionFailed);
        assert_eq!(err.stage, "tx.journal.parse");

        let mut future_journal = sample_journal();
        future_journal.version = 99;
        write_journal_atomic(&git_dir, &future_journal).expect("write should succeed");
        let err = read_journal(&git_dir).expect_err("unsupported version must fail");
        assert_eq!(err.category, ErrorCategory::TransactionFailed);
        assert_eq!(err.stage, "tx.journal.version");
    }

    #[test]
    fn civil_date_and_id_generation_are_valid_and_unique() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_795), (2026, 12, 8));

        let id1 = generate_tx_id();
        let id2 = generate_tx_id();
        assert_ne!(id1, id2);
        assert_eq!(id1.len(), 22); // YYYYMMDD-HHMMSS-xxxxxx
        assert!(id1.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));

        let ts = utc_rfc3339_now();
        assert!(ts.ends_with('Z'));
        assert_eq!(ts.len(), 20);
    }
}
