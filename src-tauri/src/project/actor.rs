//! Per-project dual-lane concurrency actor (`docs/SPECIFICATION.md` §3.2).
//!
//! Enforces strict per-project isolation with zero global mutable state:
//! - **Exclusive Mutation Lane (max 1 active):** Pull, Integrate, Commit, Push, Switch Branch,
//!   Reset, Revert, Build, Script.
//! - **Background / Read-Only Lane (cancellable; automatically cancelled & paused while
//!   Mutation Lane is active):** `ls-remote`, `fetch`, `status`, `log`, diff preview,
//!   LFS lock listing, editor plugin queries.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{
    broadcast, Mutex as AsyncMutex, Notify, OwnedRwLockReadGuard, RwLock, Semaphore,
};

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::CancellationToken;
use crate::project::events::{BackgroundOperation, MutationOperation, ProjectEvent};
use crate::tx::preflight::GitDirs;

/// Default capacity of the per-project broadcast event channel.
pub const PROJECT_EVENT_CHANNEL_CAPACITY: usize = 256;

/// Behavior when a second mutation is requested while the Exclusive Mutation Lane is busy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MutationContentionPolicy {
    /// Reject the concurrent mutation immediately with a structured busy error.
    #[default]
    Reject,
    /// Queue and wait until the active mutation finishes.
    Serialize,
}

/// Synchronized state tying mutation-lane transitions to FS refresh buffering and event emission,
/// preventing lost refreshes or `FsChanged` emissions during an active mutation.
#[derive(Default)]
struct FsLaneSyncState {
    mutation_active: bool,
    deferred_paths: BTreeSet<String>,
    deferred_git_metadata: bool,
    deferred_pending: bool,
    deferred_rescan: Option<String>,
}

/// Core shared state of a single isolated project actor.
///
/// All state is instance-scoped inside this struct (never stored in global statics).
pub struct ProjectActorCore {
    project_id: String,
    repo_path: PathBuf,
    git_dirs: GitDirs,
    /// Serializes or rejects concurrent exclusive mutations.
    mutation_gate: AsyncMutex<()>,
    /// Serializes per-project `.git/gitquay/ignore` read-modify-write updates.
    local_ignore_lock: AsyncMutex<()>,
    /// Serializes per-project `.git/gitquay/state.json` read-modify-write updates.
    repo_state_lock: AsyncMutex<()>,
    /// Write lock = Exclusive Mutation Lane; Read lock = Background Read-Only Lane.
    lane_lock: Arc<RwLock<()>>,
    /// Bounds concurrent `BackgroundOperation::Status` work per project to at most 1 active
    /// execution at a time so overlapping refresh bursts cannot spawn a storm of `git status`
    /// processes.
    status_semaphore: Arc<Semaphore>,
    /// Fast lock-free check indicating whether a mutation is active or waiting to acquire the lane.
    mutation_active: AtomicBool,
    /// Currently active mutation operation (for diagnostics/busy messages).
    active_mutation: Mutex<Option<MutationOperation>>,
    /// Notified whenever the Exclusive Mutation Lane becomes idle (or on shutdown).
    mutation_idle_notify: Notify,
    /// Monotonic token ID generator for active background operations.
    next_bg_id: AtomicU64,
    /// Active background operation cancellation tokens, cancelled immediately when a mutation
    /// starts or the project closes.
    background_tokens: Mutex<HashMap<u64, CancellationToken>>,
    /// Synchronizes mutation-active state transitions with FS event buffering & publication.
    fs_sync: Mutex<FsLaneSyncState>,
    /// Signals full actor shutdown (closes admission, cancels background ops, stops watcher/poller).
    shutdown_token: CancellationToken,
    /// Shared app-level maintenance pause counter (e.g. during signed update install/restart).
    /// When > 0, new exclusive mutations are rejected before acquiring the Mutation Lane.
    mutations_paused: Arc<AtomicUsize>,
    /// Last known remote connectivity state reported by background remote polling.
    last_online: Mutex<Option<bool>>,
    /// Broadcast channel for project status and lifecycle events.
    events_tx: broadcast::Sender<ProjectEvent>,
}

impl ProjectActorCore {
    /// Creates a new isolated [`ProjectActorCore`] for a standard or linked-worktree repository.
    pub fn new(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        git_dirs: GitDirs,
    ) -> Arc<Self> {
        Self::with_mutations_paused(project_id, repo_path, git_dirs, Arc::new(AtomicUsize::new(0)))
    }

    /// Creates a new isolated [`ProjectActorCore`] sharing a manager-scoped maintenance pause counter.
    pub fn with_mutations_paused(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        git_dirs: GitDirs,
        mutations_paused: Arc<AtomicUsize>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(PROJECT_EVENT_CHANNEL_CAPACITY);
        Arc::new(Self {
            project_id: project_id.into(),
            repo_path: repo_path.into(),
            git_dirs,
            mutation_gate: AsyncMutex::new(()),
            local_ignore_lock: AsyncMutex::new(()),
            repo_state_lock: AsyncMutex::new(()),
            lane_lock: Arc::new(RwLock::new(())),
            status_semaphore: Arc::new(Semaphore::new(1)),
            mutation_active: AtomicBool::new(false),
            active_mutation: Mutex::new(None),
            mutation_idle_notify: Notify::new(),
            next_bg_id: AtomicU64::new(1),
            background_tokens: Mutex::new(HashMap::new()),
            fs_sync: Mutex::new(FsLaneSyncState::default()),
            shutdown_token: CancellationToken::new(),
            mutations_paused,
            last_online: Mutex::new(None),
            events_tx,
        })
    }

    /// Returns the project's unique identifier.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// Returns the repository working-tree root path.
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// Returns the resolved per-worktree `.git` directory path.
    pub fn git_dir(&self) -> &Path {
        &self.git_dirs.git_dir
    }

    /// Returns the resolved shared Git common directory path (differs from [`Self::git_dir`]
    /// in linked worktrees).
    pub fn git_common_dir(&self) -> &Path {
        &self.git_dirs.git_common_dir
    }

    /// Returns both resolved Git directories.
    pub fn git_dirs(&self) -> &GitDirs {
        &self.git_dirs
    }

    /// Returns a clone of the actor's shutdown [`CancellationToken`].
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown_token.clone()
    }

    /// Subscribes to live [`ProjectEvent`] notifications for this project.
    pub fn subscribe(&self) -> broadcast::Receiver<ProjectEvent> {
        self.events_tx.subscribe()
    }

    /// Emits a [`ProjectEvent`] to all current subscribers.
    pub fn emit(&self, event: ProjectEvent) {
        match &event {
            ProjectEvent::RemotePolled { online, .. } => {
                *self.last_online.lock().unwrap_or_else(|p| p.into_inner()) = Some(*online);
            }
            ProjectEvent::RemoteUpdated { .. } => {
                *self.last_online.lock().unwrap_or_else(|p| p.into_inner()) = Some(true);
            }
            ProjectEvent::RemotePollError { .. } => {
                *self.last_online.lock().unwrap_or_else(|p| p.into_inner()) = Some(false);
            }
            _ => {}
        }
        let _ = self.events_tx.send(event);
    }

    /// Returns the last known remote connectivity state (`None` if not yet polled).
    pub fn last_online(&self) -> Option<bool> {
        *self.last_online.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Returns `true` if the Exclusive Mutation Lane is currently active.
    pub fn is_mutation_active(&self) -> bool {
        self.mutation_active.load(Ordering::SeqCst)
    }

    /// Returns the currently active [`MutationOperation`], if any.
    pub fn active_mutation(&self) -> Option<MutationOperation> {
        *self
            .active_mutation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Returns the number of currently active background read-only operations.
    pub fn active_background_count(&self) -> usize {
        self.background_tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Cancels all currently running background read-only operations.
    pub fn cancel_all_background(&self) {
        let tokens: Vec<CancellationToken> = {
            let guard = self
                .background_tokens
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard.values().cloned().collect()
        };
        for token in tokens {
            token.cancel();
        }
    }

    /// Waits until the Exclusive Mutation Lane is idle or the project shuts down.
    pub async fn wait_for_mutation_idle(&self) {
        loop {
            if !self.is_mutation_active() || self.shutdown_token.is_cancelled() {
                return;
            }
            let notified = self.mutation_idle_notify.notified();
            if !self.is_mutation_active() || self.shutdown_token.is_cancelled() {
                return;
            }
            tokio::select! {
                _ = notified => {}
                _ = self.shutdown_token.cancelled() => return,
            }
        }
    }

    /// Records filesystem changes from the debounced watcher.
    ///
    /// Synchronized with mutation-lane transitions under a single mutex so events are never
    /// emitted while a mutation is active and never lost across a mutation's final flush.
    pub fn notify_fs_changes(&self, changed_paths: Vec<String>, git_metadata_changed: bool) {
        if self.shutdown_token.is_cancelled() {
            return;
        }
        if changed_paths.is_empty() && !git_metadata_changed {
            return;
        }

        let mut sync = self.fs_sync.lock().unwrap_or_else(|p| p.into_inner());
        if self.shutdown_token.is_cancelled() {
            return;
        }
        if sync.mutation_active {
            sync.deferred_pending = true;
            sync.deferred_git_metadata |= git_metadata_changed;
            for path in changed_paths {
                sync.deferred_paths.insert(path);
            }
        } else {
            self.emit(ProjectEvent::FsChanged {
                project_id: self.project_id.clone(),
                changed_paths,
                git_metadata_changed,
            });
        }
    }

    /// Records a watcher rescan-required signal, deferring it until any active mutation finishes.
    pub fn notify_fs_rescan_required(&self, reason: impl Into<String>) {
        if self.shutdown_token.is_cancelled() {
            return;
        }
        let reason = reason.into();
        let mut sync = self.fs_sync.lock().unwrap_or_else(|p| p.into_inner());
        if self.shutdown_token.is_cancelled() {
            return;
        }
        if sync.mutation_active {
            sync.deferred_rescan = Some(reason);
        } else {
            self.emit(ProjectEvent::FsRescanRequired {
                project_id: self.project_id.clone(),
                reason,
            });
        }
    }

    /// Executes an exclusive mutation on the Mutation Lane (max 1 active).
    ///
    /// Automatically cancels all running background operations and pauses the Background Lane
    /// until the mutation completes (including on error or future drop).
    /// Rechecks shutdown after acquiring both the gate and the exclusive lane write lock so a
    /// waiting mutation can never start after shutdown begins.
    pub async fn run_mutation<F, Fut, T>(
        self: &Arc<Self>,
        operation: MutationOperation,
        policy: MutationContentionPolicy,
        f: F,
    ) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        if self.shutdown_token.is_cancelled() {
            return Err(self.closed_mutation_error(operation));
        }
        if self.mutations_paused.load(Ordering::SeqCst) > 0 {
            return Err(self.updating_mutation_error(operation));
        }

        let _gate_guard = match policy {
            MutationContentionPolicy::Reject => match self.mutation_gate.try_lock() {
                Ok(guard) => guard,
                Err(_) => {
                    let current = self.active_mutation();
                    let detail = match current {
                        Some(active) => format!(
                            "Cannot start {operation:?} while {active:?} is already running on project '{}'.",
                            self.project_id
                        ),
                        None => format!(
                            "Cannot start {operation:?} because another exclusive operation is already running on project '{}'.",
                            self.project_id
                        ),
                    };
                    return Err(AppError::new(
                        ErrorCategory::InvalidInput,
                        "project.mutation.busy",
                        "Operation Already In Progress",
                        detail,
                        TechnicalDetails::default(),
                        vec![RecoveryAction::Retry],
                        true,
                    ));
                }
            },
            MutationContentionPolicy::Serialize => self.mutation_gate.lock().await,
        };

        if self.shutdown_token.is_cancelled() {
            return Err(self.closed_mutation_error(operation));
        }
        if self.mutations_paused.load(Ordering::SeqCst) > 0 {
            return Err(self.updating_mutation_error(operation));
        }

        // Mark mutation active and cancel all running background operations immediately.
        self.mutation_active.store(true, Ordering::SeqCst);
        {
            *self
                .active_mutation
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(operation);
        }
        self.cancel_all_background();

        // Ensure cleanup runs even if waiting for `lane_lock.write()` is cancelled/dropped.
        let mut release_guard = MutationLaneReleaseGuard {
            core: Arc::clone(self),
            operation,
            started_emitted: false,
            succeeded: false,
        };

        // Wait for all cancelled background operations to unwind and release their read locks.
        let _write_guard = self.lane_lock.write().await;

        // Recheck shutdown and maintenance pause AFTER acquiring the write lock so a waiting
        // mutation can never start once project shutdown or an update install has begun.
        if self.shutdown_token.is_cancelled() {
            drop(_write_guard);
            drop(release_guard);
            drop(_gate_guard);
            return Err(self.closed_mutation_error(operation));
        }
        if self.mutations_paused.load(Ordering::SeqCst) > 0 {
            drop(_write_guard);
            drop(release_guard);
            drop(_gate_guard);
            return Err(self.updating_mutation_error(operation));
        }

        // Transition FS sync state and emit MutationStarted atomically under `fs_sync`.
        {
            let mut sync = self.fs_sync.lock().unwrap_or_else(|p| p.into_inner());
            sync.mutation_active = true;
            self.emit(ProjectEvent::MutationStarted {
                project_id: self.project_id.clone(),
                operation,
            });
            release_guard.started_emitted = true;
        }

        let result = f().await;
        release_guard.succeeded = result.is_ok();

        // Drop write lock before release_guard flushes deferred FS events and notifies waiters.
        drop(_write_guard);
        drop(release_guard);
        drop(_gate_guard);

        result
    }

    fn closed_mutation_error(&self, operation: MutationOperation) -> AppError {
        AppError::new(
            ErrorCategory::Cancelled,
            "project.mutation.closed",
            "Project Closed",
            format!(
                "Cannot start {operation:?} because project '{}' is closing.",
                self.project_id
            ),
            TechnicalDetails::default(),
            Vec::new(),
            false,
        )
    }

    fn updating_mutation_error(&self, operation: MutationOperation) -> AppError {
        AppError::new(
            ErrorCategory::InvalidInput,
            "project.mutation.updating",
            "Application Update In Progress",
            format!(
                "Cannot start {operation:?} on project '{}' while GitQuay is installing an update or restarting.",
                self.project_id
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::Retry],
            true,
        )
    }

    /// Executes a cancellable read-only operation on the Background Lane.
    ///
    /// Returns `Err(AppError)` with [`ErrorCategory::Cancelled`] immediately if a mutation is
    /// currently active (Background Lane is paused) or if the project is shutting down.
    /// The provided [`CancellationToken`] is automatically cancelled if a mutation starts or
    /// the project closes while the operation is running.
    pub async fn run_background<F, Fut, T>(
        self: &Arc<Self>,
        operation: BackgroundOperation,
        f: F,
    ) -> Result<T, AppError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        if self.shutdown_token.is_cancelled() {
            return Err(background_cancelled_error(
                operation,
                "Project is shutting down.",
            ));
        }

        if self.is_mutation_active() {
            return Err(background_cancelled_error(
                operation,
                "Background lane is paused while an exclusive mutation is active.",
            ));
        }

        // Non-blocking read lock: immediately yields if a mutation holds or is waiting for write.
        let read_guard = match Arc::clone(&self.lane_lock).try_read_owned() {
            Ok(guard) => guard,
            Err(_) => {
                return Err(background_cancelled_error(
                    operation,
                    "Background lane is paused while an exclusive mutation is active.",
                ));
            }
        };

        // Double-check after acquiring read lock to close the race with mutation startup.
        if self.is_mutation_active() || self.shutdown_token.is_cancelled() {
            drop(read_guard);
            return Err(background_cancelled_error(
                operation,
                "Background lane paused for exclusive mutation or shutdown.",
            ));
        }

        let op_id = self.next_bg_id.fetch_add(1, Ordering::Relaxed);
        let op_token = CancellationToken::new();
        {
            let mut map = self
                .background_tokens
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            map.insert(op_id, op_token.clone());
        }

        let _bg_guard = BackgroundOpGuard {
            core: Arc::clone(self),
            op_id,
            _read_guard: read_guard,
        };

        // Re-check after registering token so a concurrent cancel_all_background() cannot miss it.
        if self.is_mutation_active() || self.shutdown_token.is_cancelled() {
            op_token.cancel();
            return Err(background_cancelled_error(
                operation,
                "Background operation cancelled by exclusive mutation or shutdown.",
            ));
        }

        // Bound `BackgroundOperation::Status` concurrency to at most 1 active execution per
        // project. Because `op_token` is already registered in `background_tokens`, waiting for
        // the permit wakes immediately on shutdown or mutation preemption without ever blocking
        // `lane_lock.write()`.
        let _status_permit = if matches!(operation, BackgroundOperation::Status) {
            let permit = tokio::select! {
                biased;
                _ = self.shutdown_token.cancelled() => {
                    op_token.cancel();
                    return Err(background_cancelled_error(
                        operation,
                        "Project is shutting down.",
                    ));
                }
                _ = op_token.cancelled() => {
                    return Err(background_cancelled_error(
                        operation,
                        "Background operation cancelled by exclusive mutation or shutdown.",
                    ));
                }
                permit_res = Arc::clone(&self.status_semaphore).acquire_owned() => {
                    match permit_res {
                        Ok(permit) => permit,
                        Err(_) => {
                            return Err(background_cancelled_error(
                                operation,
                                "Background status lane is closed.",
                            ));
                        }
                    }
                }
            };
            if op_token.is_cancelled()
                || self.is_mutation_active()
                || self.shutdown_token.is_cancelled()
            {
                op_token.cancel();
                return Err(background_cancelled_error(
                    operation,
                    "Background operation cancelled by exclusive mutation or shutdown.",
                ));
            }
            Some(permit)
        } else {
            None
        };

        f(op_token).await
    }

    /// Serializes per-project `.git/gitquay/ignore` read-modify-write updates so overlapping
    /// requests never overwrite each other's edits.
    pub async fn with_local_ignore_lock<F, Fut, T>(&self, f: F) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        if self.shutdown_token.is_cancelled() {
            return Err(AppError::new(
                ErrorCategory::Cancelled,
                "project.local_ignore.closed",
                "Project Closed",
                format!(
                    "Cannot update Local Ignore because project '{}' is closing.",
                    self.project_id
                ),
                TechnicalDetails::default(),
                Vec::new(),
                false,
            ));
        }
        let _guard = self.local_ignore_lock.lock().await;
        if self.shutdown_token.is_cancelled() {
            return Err(AppError::new(
                ErrorCategory::Cancelled,
                "project.local_ignore.closed",
                "Project Closed",
                format!(
                    "Cannot update Local Ignore because project '{}' is closing.",
                    self.project_id
                ),
                TechnicalDetails::default(),
                Vec::new(),
                false,
            ));
        }
        f().await
    }

    /// Serializes per-project `.git/gitquay/state.json` read-modify-write updates so overlapping
    /// requests (such as concurrent favorite branch toggles) never overwrite each other's edits.
    pub async fn with_repo_state_lock<F, Fut, T>(&self, f: F) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        if self.shutdown_token.is_cancelled() {
            return Err(AppError::new(
                ErrorCategory::Cancelled,
                "project.repo_state.closed",
                "Project Closed",
                format!(
                    "Cannot update repository state because project '{}' is closing.",
                    self.project_id
                ),
                TechnicalDetails::default(),
                Vec::new(),
                false,
            ));
        }
        let _guard = self.repo_state_lock.lock().await;
        if self.shutdown_token.is_cancelled() {
            return Err(AppError::new(
                ErrorCategory::Cancelled,
                "project.repo_state.closed",
                "Project Closed",
                format!(
                    "Cannot update repository state because project '{}' is closing.",
                    self.project_id
                ),
                TechnicalDetails::default(),
                Vec::new(),
                false,
            ));
        }
        f().await
    }

    /// Signals actor shutdown (closing admission for both lanes), cancels all background
    /// operations, and wakes any waiters.
    pub fn signal_shutdown(&self) {
        self.shutdown_token.cancel();
        self.cancel_all_background();
        self.mutation_idle_notify.notify_waiters();
    }

    /// Atomically signals actor shutdown only if the Exclusive Mutation Lane is currently idle.
    ///
    /// Acquires `mutation_gate` with `try_lock()` and signals shutdown before releasing it so no
    /// new mutation can slip in between the idle check and shutdown. Returns `Err(active_mutation)`
    /// without cancelling shutdown if an exclusive mutation is already running.
    pub fn try_signal_shutdown_if_idle(&self) -> Result<(), Option<MutationOperation>> {
        let _gate = self
            .mutation_gate
            .try_lock()
            .map_err(|_| self.active_mutation())?;
        self.signal_shutdown();
        Ok(())
    }

    /// Waits until all in-flight mutations and background operations have completely drained.
    ///
    /// Must be called after [`Self::signal_shutdown`] so no new operations can enter either lane.
    pub async fn drain_lanes(&self) {
        let _gate = self.mutation_gate.lock().await;
        let _lane = self.lane_lock.write().await;
    }
}

struct MutationLaneReleaseGuard {
    core: Arc<ProjectActorCore>,
    operation: MutationOperation,
    started_emitted: bool,
    succeeded: bool,
}

impl Drop for MutationLaneReleaseGuard {
    fn drop(&mut self) {
        {
            *self
                .core
                .active_mutation
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
        }
        self.core.mutation_active.store(false, Ordering::SeqCst);

        // Atomically transition FS sync state back to idle, emit MutationFinished, and flush
        // any deferred FS refreshes under the same lock so no refresh can be lost or reordered.
        {
            let mut sync = self
                .core
                .fs_sync
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            sync.mutation_active = false;

            if self.started_emitted {
                self.core.emit(ProjectEvent::MutationFinished {
                    project_id: self.core.project_id.clone(),
                    operation: self.operation,
                    succeeded: self.succeeded,
                });
            }

            if !self.core.shutdown_token.is_cancelled() {
                if sync.deferred_pending {
                    let paths: Vec<String> =
                        std::mem::take(&mut sync.deferred_paths).into_iter().collect();
                    let git_metadata_changed = sync.deferred_git_metadata;
                    sync.deferred_git_metadata = false;
                    sync.deferred_pending = false;
                    self.core.emit(ProjectEvent::FsChanged {
                        project_id: self.core.project_id.clone(),
                        changed_paths: paths,
                        git_metadata_changed,
                    });
                }
                if let Some(reason) = sync.deferred_rescan.take() {
                    self.core.emit(ProjectEvent::FsRescanRequired {
                        project_id: self.core.project_id.clone(),
                        reason,
                    });
                }
            }
        }

        self.core.mutation_idle_notify.notify_waiters();
    }
}

struct BackgroundOpGuard {
    core: Arc<ProjectActorCore>,
    op_id: u64,
    _read_guard: OwnedRwLockReadGuard<()>,
}

impl Drop for BackgroundOpGuard {
    fn drop(&mut self) {
        let mut map = self
            .core
            .background_tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        map.remove(&self.op_id);
    }
}

fn background_cancelled_error(operation: BackgroundOperation, reason: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        format!("project.background.{operation:?}").to_ascii_lowercase(),
        "Background Operation Paused",
        reason,
        TechnicalDetails::default(),
        Vec::new(),
        true,
    )
}
