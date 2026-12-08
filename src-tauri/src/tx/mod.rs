//! Zero-Stash Transactional Engine building blocks (`docs/SPECIFICATION.md` Section 4).
//!
//! Provides pre-flight validation, immutable private-ref snapshots (`refs/gitquay/tx/*`),
//! and crash-safe atomic transaction journal persistence (`.git/gitquay/transaction.json`).

pub mod journal;
pub mod preflight;
pub mod snapshot;

#[cfg(test)]
mod tests;

pub use journal::{
    create_journal_atomic, delete_journal, generate_tx_id, gitquay_dir, journal_path, read_journal,
    utc_rfc3339_now, write_journal_atomic, JournalPublishError, TransactionJournal,
    TransactionOperation, TransactionSnapshots, TransactionState, GITQUAY_DIR_NAME,
    TRANSACTION_JOURNAL_FILENAME, TRANSACTION_JOURNAL_VERSION, TX_REF_PREFIX,
};
pub use preflight::{
    check_index_lock, detect_external_git_state, resolve_git_dirs, run_preflight,
    EditorCheckFuture, EditorGuard, EditorProcessInfo, ExternalGitState, ExternalGitStateKind,
    GitDirs, PreflightOptions, PreflightReport,
};
pub use snapshot::{
    begin_transaction, cleanup_tx_refs, create_snapshot, delete_tx_ref, delete_tx_ref_if_matches,
    find_colliding_untracked, find_colliding_untracked_with_head, list_tx_refs, SnapshotRequest,
    StartedTransaction,
};
