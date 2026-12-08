//! Atomic Zero-Stash transaction journal (`.git/gitquay/transaction.json`).
//!
//! Defines the strongly-typed transaction schema specified in `docs/SPECIFICATION.md`
//! Section 4.1–4.4 and provides crash-safe atomic persistence (`tmp -> fsync -> link/rename`).

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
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
    if let Err(err) = fs::rename(&tmp_path, &target) {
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

    sync_dir(&dir)?;
    sync_dir(git_dir)?;

    Ok(target)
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

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), AppError> {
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

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<(), AppError> {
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

    Ok(Some(journal))
}

/// Deletes `<git_dir>/gitquay/transaction.json` if it exists.
pub fn delete_journal(git_dir: &Path) -> Result<(), AppError> {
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
            snapshots: TransactionSnapshots {
                index_tree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string(),
                index_ref: Some("refs/gitquay/tx/20261208-120000-8f3a1c/index".to_string()),
                worktree_ref: Some("refs/gitquay/tx/20261208-120000-8f3a1c/worktree".to_string()),
                worktree_commit: Some("a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".to_string()),
                untracked_colliding: vec!["Content/NewAsset.uasset".to_string()],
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
