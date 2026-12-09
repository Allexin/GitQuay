//! Zero-Stash Transactional Engine (`docs/SPECIFICATION.md` Section 4).
//!
//! Provides pre-flight validation, immutable private-ref snapshots (`refs/gitquay/tx/*`),
//! crash-safe atomic transaction journal persistence (`.git/gitquay/transaction.json`),
//! Pull / Integrate / Switch Branch execution state machine, explicit Phase 1 / Phase 2
//! conflict resolution & 3-Way Merge Tool verification, and unified rollback & recovery.

pub mod conflict;
pub mod engine;
pub mod journal;
pub mod preflight;
pub mod recovery;
pub mod snapshot;

#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod tests;

pub use conflict::{
    has_conflict_markers, has_conflict_markers_with_size, invoke_merge_tool, list_conflicts,
    resolve_conflict, resolve_conflicts_bulk, ConflictEntry, ConflictKind, ConflictPhase,
    ConflictResolution, MergeToolConfig, MergeToolResult, MergeToolVerificationStatus,
    DEFAULT_CONFLICT_MARKER_SIZE,
};
pub use engine::{
    cancel_transaction, continue_after_local_conflicts, continue_after_merge_conflicts,
    execute_transaction, execute_transaction_with_tracking, finalize_transaction,
    resume_transaction, AfterUpdateFuture, AfterUpdateHook, FinalizedTransaction,
    TransactionStepResult,
};
pub use journal::{
    create_journal_atomic, delete_journal, generate_tx_id, gitquay_dir, journal_path, read_journal,
    utc_rfc3339_now, write_journal_atomic, JournalPublishError, ResolvedConflictChoice,
    TransactionJournal, TransactionOperation, TransactionSnapshots, TransactionState,
    GITQUAY_DIR_NAME, TRANSACTION_JOURNAL_FILENAME, TRANSACTION_JOURNAL_VERSION, TX_REF_PREFIX,
};
pub use preflight::{
    check_index_lock, detect_external_git_state, resolve_git_dirs, run_preflight,
    EditorCheckFuture, EditorGuard, EditorProcessInfo, ExternalGitState, ExternalGitStateKind,
    GitDirs, PreflightOptions, PreflightReport,
};
pub use recovery::{
    abort_external_git_state, inspect_recovery_state, mark_transaction_manually_resolved,
    rollback_active_transaction, RecoveryState,
};
pub use snapshot::{
    begin_transaction, cleanup_tx_refs, create_snapshot, delete_tx_ref, delete_tx_ref_if_matches,
    find_colliding_untracked, find_colliding_untracked_with_head, list_tx_refs, SnapshotRequest,
    StartedTransaction,
};
