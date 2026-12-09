//! Project actor lifecycle and multi-project [`ProjectManager`].
//!
//! Holds no global mutable state: each [`ProjectManager`] owns an isolated map of opened
//! [`ProjectActor`] instances keyed by both project ID and resolved worktree `git_dir`.
//! Lifecycle transitions (`open_project`, `close_project`, `shutdown_all`) are cancellation-safe:
//! - Aborting an `open_project` future cleans up its reservation automatically.
//! - Aborting a `close_project` future still completes lane draining and releases the reservation.
//! - Dropping a [`ProjectActor`] or [`ProjectManager`] immediately signals shutdown.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::{broadcast, RwLock};

use crate::config::projects::normalize_project_path_key;
use crate::config::AppSettings;
use crate::error::AppError;
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::project::actor::{MutationContentionPolicy, ProjectActorCore};
use crate::project::events::{BackgroundOperation, MutationOperation, ProjectEvent};
use crate::project::poller::{
    validate_remote_name, ProjectRemotePoller, RemotePollConfig, DEFAULT_REMOTE_NAME,
};
use crate::project::watcher::{FsWatcherConfig, ProjectFsWatcher};
use crate::tx::preflight::{resolve_git_dirs, GitDirs};

/// Configuration used to open an isolated [`ProjectActor`].
#[derive(Debug, Clone)]
pub struct ProjectActorConfig {
    pub project_id: String,
    pub repo_path: PathBuf,
    /// Optional pre-resolved [`GitDirs`]; if `None`, resolved asynchronously via
    /// [`crate::tx::preflight::resolve_git_dirs`] (supporting standard repos and linked worktrees).
    pub git_dirs: Option<GitDirs>,
    /// Git runner used for directory resolution and background remote polling.
    pub git_runner: GitRunner,
    pub watcher: FsWatcherConfig,
    pub poller: RemotePollConfig,
}

impl ProjectActorConfig {
    /// Constructs a [`ProjectActorConfig`] applying persisted [`AppSettings`] (including
    /// `remote_poll_interval_secs`, where `0` disables background remote polling).
    pub fn from_settings(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        git_runner: GitRunner,
        settings: &AppSettings,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            repo_path: repo_path.into(),
            git_dirs: None,
            git_runner,
            watcher: FsWatcherConfig::default(),
            poller: RemotePollConfig::from_app_settings(settings, DEFAULT_REMOTE_NAME),
        }
    }
}

/// Cloneable handle to an open project's isolated state actor.
#[derive(Clone)]
pub struct ProjectHandle {
    core: Arc<ProjectActorCore>,
    git_runner: GitRunner,
    watcher_active: bool,
    poller_active: bool,
}

impl std::fmt::Debug for ProjectHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHandle")
            .field("project_id", &self.core.project_id())
            .field("repo_path", &self.core.repo_path())
            .field("watcher_active", &self.watcher_active)
            .field("poller_active", &self.poller_active)
            .finish()
    }
}

impl ProjectHandle {
    /// Returns the project's unique identifier.
    pub fn project_id(&self) -> &str {
        self.core.project_id()
    }

    /// Returns the repository working-tree root path.
    pub fn repo_path(&self) -> &Path {
        self.core.repo_path()
    }

    /// Returns the resolved per-worktree `.git` directory path.
    pub fn git_dir(&self) -> &Path {
        self.core.git_dir()
    }

    /// Returns the resolved shared Git common directory path.
    pub fn git_common_dir(&self) -> &Path {
        self.core.git_common_dir()
    }

    /// Returns `true` if a filesystem watcher task was started for this project.
    pub fn has_watcher(&self) -> bool {
        self.watcher_active
    }

    /// Returns `true` if a remote polling task was started for this project.
    pub fn has_poller(&self) -> bool {
        self.poller_active
    }

    /// Returns a reference to the underlying [`ProjectActorCore`].
    pub fn core(&self) -> &Arc<ProjectActorCore> {
        &self.core
    }

    /// Returns the [`GitRunner`] associated with this project.
    pub fn git_runner(&self) -> &GitRunner {
        &self.git_runner
    }

    /// Subscribes to live [`ProjectEvent`]s emitted by this project.
    pub fn subscribe(&self) -> broadcast::Receiver<ProjectEvent> {
        self.core.subscribe()
    }

    /// Returns `true` if an exclusive mutation is currently active.
    pub fn is_mutation_active(&self) -> bool {
        self.core.is_mutation_active()
    }

    /// Returns the currently active mutation operation, if any.
    pub fn active_mutation(&self) -> Option<MutationOperation> {
        self.core.active_mutation()
    }

    /// Returns the number of currently active background read-only operations.
    pub fn active_background_count(&self) -> usize {
        self.core.active_background_count()
    }

    /// Returns the last known remote connectivity state (`None` if not yet polled).
    pub fn last_online(&self) -> Option<bool> {
        self.core.last_online()
    }

    /// Cancels all currently running background read-only operations.
    pub fn cancel_all_background(&self) {
        self.core.cancel_all_background();
    }

    /// Executes an exclusive mutation on the Mutation Lane (max 1 active).
    pub async fn run_mutation<F, Fut, T>(
        &self,
        operation: MutationOperation,
        policy: MutationContentionPolicy,
        f: F,
    ) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        self.core.run_mutation(operation, policy, f).await
    }

    /// Executes a cancellable read-only operation on the Background Lane.
    pub async fn run_background<F, Fut, T>(
        &self,
        operation: BackgroundOperation,
        f: F,
    ) -> Result<T, AppError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        self.core.run_background(operation, f).await
    }

    /// Serializes per-project `.git/gitquay/ignore` read-modify-write updates.
    pub async fn with_local_ignore_lock<F, Fut, T>(&self, f: F) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        self.core.with_local_ignore_lock(f).await
    }

    /// Serializes per-project `.git/gitquay/state.json` read-modify-write updates.
    pub async fn with_repo_state_lock<F, Fut, T>(&self, f: F) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, AppError>>,
    {
        self.core.with_repo_state_lock(f).await
    }
}

/// Owned per-project actor supervising its dual-lane core, FS watcher, and remote poller.
///
/// Dropping a [`ProjectActor`] immediately signals shutdown to cancel background operations,
/// stop the FS watcher, and stop the remote poller. Call [`ProjectActor::shutdown`] for an
/// awaited graceful drain.
pub struct ProjectActor {
    handle: ProjectHandle,
    watcher: Option<ProjectFsWatcher>,
    poller: Option<ProjectRemotePoller>,
}

impl std::fmt::Debug for ProjectActor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectActor")
            .field("handle", &self.handle)
            .finish()
    }
}

impl Drop for ProjectActor {
    fn drop(&mut self) {
        self.handle.core.signal_shutdown();
    }
}

impl ProjectActor {
    /// Starts a new isolated [`ProjectActor`] asynchronously.
    ///
    /// - Verifies an entered Tokio runtime BEFORE running Git resolution or spawning tasks.
    /// - Validates poller configuration before starting tasks, and tears down any already-started
    ///   task if a later startup step fails so no background task or OS watcher is leaked.
    pub async fn start(config: ProjectActorConfig) -> Result<Self, AppError> {
        Self::start_with_pause_counter(config, Arc::new(AtomicUsize::new(0))).await
    }

    pub(crate) async fn start_with_pause_counter(
        config: ProjectActorConfig,
        mutations_paused: Arc<AtomicUsize>,
    ) -> Result<Self, AppError> {
        // Check for an active Tokio runtime BEFORE invoking Git subprocesses or spawning tasks.
        let _rt = tokio::runtime::Handle::try_current().map_err(|_| {
            AppError::platform(
                "project.runtime.missing",
                "Cannot start project actor without an active Tokio runtime.",
            )
        })?;

        // Validate remote name upfront if polling is active so invalid config fails cleanly
        // before creating any OS watcher subscriptions.
        if config.poller.is_active() {
            let remote = if config.poller.remote.trim().is_empty() {
                DEFAULT_REMOTE_NAME
            } else {
                config.poller.remote.as_str()
            };
            validate_remote_name(remote, "project.poll.remote")?;
        }

        // Always resolve the true Git top-level working-tree root, even when callers supply
        // pre-resolved `Some(git_dirs)`, so a subdirectory path never anchors the watcher below
        // the checkout root.
        let repo_path = resolve_git_toplevel(&config.git_runner, &config.repo_path).await?;
        let git_dirs = match config.git_dirs {
            Some(dirs) => dirs,
            None => resolve_git_dirs(&config.git_runner, &repo_path, None).await?,
        };

        let core = ProjectActorCore::with_mutations_paused(
            config.project_id,
            repo_path,
            git_dirs,
            mutations_paused,
        );

        let watcher = if config.watcher.enabled {
            Some(ProjectFsWatcher::spawn(Arc::clone(&core), config.watcher)?)
        } else {
            None
        };

        let poller = if config.poller.is_active() {
            match ProjectRemotePoller::spawn(
                Arc::clone(&core),
                config.git_runner.clone(),
                config.poller,
            ) {
                Ok(p) => Some(p),
                Err(err) => {
                    // Tear down any already-started watcher so no task/subscription leaks.
                    core.signal_shutdown();
                    if let Some(w) = watcher {
                        w.join().await;
                    }
                    return Err(err);
                }
            }
        } else {
            None
        };

        let handle = ProjectHandle {
            core,
            git_runner: config.git_runner,
            watcher_active: watcher.is_some(),
            poller_active: poller.is_some(),
        };

        Ok(Self {
            handle,
            watcher,
            poller,
        })
    }

    /// Returns a cloneable [`ProjectHandle`] for interacting with this actor.
    pub fn handle(&self) -> ProjectHandle {
        self.handle.clone()
    }

    /// Closes admission, cancels background operations, stops the FS watcher and remote poller,
    /// drains both the Exclusive Mutation Lane and Background Lane completely, and emits
    /// [`ProjectEvent::ProjectClosed`].
    pub async fn shutdown(mut self) {
        self.handle.core.signal_shutdown();

        if let Some(watcher) = self.watcher.take() {
            watcher.join().await;
        }
        if let Some(poller) = self.poller.take() {
            poller.join().await;
        }

        // Wait for any in-flight mutation or background operation to finish before completing close.
        self.handle.core.drain_lanes().await;

        self.handle.core.emit(ProjectEvent::ProjectClosed {
            project_id: self.handle.core.project_id().to_string(),
        });
    }
}

enum ProjectSlot {
    Opening {
        worktree_key: String,
        /// Sticky completion signal: resolves immediately even if awaited after signalling.
        done: CancellationToken,
    },
    Open {
        actor: ProjectActor,
        worktree_key: String,
    },
    Closing {
        worktree_key: String,
        /// Retained so exit-guard checks still see in-flight mutations draining during close.
        handle: ProjectHandle,
        /// Sticky completion signal: resolves immediately even if awaited after signalling.
        done: CancellationToken,
    },
}

impl ProjectSlot {
    fn worktree_key(&self) -> &str {
        match self {
            Self::Opening { worktree_key, .. }
            | Self::Open { worktree_key, .. }
            | Self::Closing { worktree_key, .. } => worktree_key,
        }
    }
}

/// Cancellation-safe RAII guard that removes an `Opening` reservation if `open_project` is
/// dropped/cancelled or fails before committing `ProjectSlot::Open`.
struct OpenReservationGuard {
    slots: Arc<RwLock<HashMap<String, ProjectSlot>>>,
    project_id: String,
    done: CancellationToken,
    committed: bool,
}

impl Drop for OpenReservationGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Ok(mut guard) = self.slots.try_write() {
            if matches!(guard.get(&self.project_id), Some(ProjectSlot::Opening { .. })) {
                guard.remove(&self.project_id);
            }
            self.done.cancel();
        } else if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let slots = Arc::clone(&self.slots);
            let project_id = self.project_id.clone();
            let done = self.done.clone();
            rt.spawn(async move {
                let mut guard = slots.write().await;
                if matches!(guard.get(&project_id), Some(ProjectSlot::Opening { .. })) {
                    guard.remove(&project_id);
                }
                done.cancel();
            });
        } else {
            self.done.cancel();
        }
    }
}

/// Resolves the canonical Git top-level working-tree root (`git rev-parse --show-toplevel`)
/// so opening a subdirectory always anchors the actor and watcher at the true checkout root.
async fn resolve_git_toplevel(git: &GitRunner, path: &Path) -> Result<PathBuf, AppError> {
    let output = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(path)
                .arg("--show-toplevel")
                .stage("project.resolve_toplevel"),
        )
        .await?;
    let raw = output.stdout_str();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "project.resolve_toplevel",
            format!("'{}' is not inside a Git working tree.", path.display()),
        ));
    }
    Ok(PathBuf::from(trimmed))
}

fn canonical_path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    normalize_project_path_key(&resolved.to_string_lossy())
}

/// Snapshot of an open project currently executing an exclusive mutation on its Mutation Lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveProjectMutation {
    pub project_id: String,
    pub operation: MutationOperation,
}

/// RAII guard that pauses admission of new exclusive mutations across all projects managed
/// by a [`ProjectManager`] until dropped.
pub struct MutationAdmissionGuard {
    mutations_paused: Arc<AtomicUsize>,
}

impl Drop for MutationAdmissionGuard {
    fn drop(&mut self) {
        self.mutations_paused.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Manages all currently opened isolated project actors without global mutable state.
///
/// Dropping a [`ProjectManager`] drops all owned [`ProjectActor`]s, immediately signalling
/// shutdown to every watcher, poller, and background operation.
#[derive(Default)]
pub struct ProjectManager {
    slots: Arc<RwLock<HashMap<String, ProjectSlot>>>,
    mutations_paused: Arc<AtomicUsize>,
}

impl ProjectManager {
    /// Creates an empty [`ProjectManager`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Pauses admission of any new exclusive mutations across all open projects until the
    /// returned RAII guard is dropped (used during signed update install & app restart).
    pub fn pause_mutation_admission(&self) -> MutationAdmissionGuard {
        self.mutations_paused.fetch_add(1, Ordering::SeqCst);
        MutationAdmissionGuard {
            mutations_paused: Arc::clone(&self.mutations_paused),
        }
    }

    /// Returns `true` if new mutation admission is currently paused for application maintenance.
    pub fn is_mutation_admission_paused(&self) -> bool {
        self.mutations_paused.load(Ordering::SeqCst) > 0
    }

    /// Opens a project actor and registers it under `config.project_id`.
    ///
    /// - Keys worktree exclusivity by the resolved per-worktree `git_dir` so opening a
    ///   repository root and a subdirectory under different IDs cannot create two mutation lanes
    ///   for the same Git index and working tree (while distinct linked worktrees remain allowed).
    /// - Cancellation-safe: aborting this future releases the `Opening` reservation cleanly.
    pub async fn open_project(
        &self,
        mut config: ProjectActorConfig,
    ) -> Result<ProjectHandle, AppError> {
        let project_id = config.project_id.clone();
        if project_id.trim().is_empty() {
            return Err(AppError::invalid_input(
                "project.manager.open",
                "Project id must not be empty.",
            ));
        }

        // Verify runtime before running Git resolution.
        let _rt = tokio::runtime::Handle::try_current().map_err(|_| {
            AppError::platform(
                "project.runtime.missing",
                "Cannot open project without an active Tokio runtime.",
            )
        })?;

        // Always resolve the actual top-level working tree (even when callers supply pre-resolved
        // `Some(git_dirs)`) so opening a subdirectory never anchors the watcher below the root,
        // and key exclusivity by canonical per-worktree `git_dir`.
        let toplevel = resolve_git_toplevel(&config.git_runner, &config.repo_path).await?;
        config.repo_path = toplevel.clone();
        let git_dirs = match config.git_dirs.take() {
            Some(dirs) => dirs,
            None => resolve_git_dirs(&config.git_runner, &toplevel, None).await?,
        };
        let worktree_key = canonical_path_key(&git_dirs.git_dir);
        config.git_dirs = Some(git_dirs);

        let open_done = CancellationToken::new();

        // Reserve the slot before starting the actor so concurrent opens cannot race.
        {
            let mut slots = self.slots.write().await;
            if let Some(existing) = slots.get(&project_id) {
                let msg = match existing {
                    ProjectSlot::Open { .. } => {
                        format!("Project '{project_id}' is already open.")
                    }
                    ProjectSlot::Opening { .. } => {
                        format!("Project '{project_id}' is already opening.")
                    }
                    ProjectSlot::Closing { .. } => {
                        format!("Project '{project_id}' is currently closing; retry shortly.")
                    }
                };
                return Err(AppError::invalid_input("project.manager.open", msg));
            }
            if slots.values().any(|s| s.worktree_key() == worktree_key) {
                return Err(AppError::invalid_input(
                    "project.manager.open",
                    format!(
                        "Worktree for '{}' is already open, opening, or closing under another project.",
                        config.repo_path.display()
                    ),
                ));
            }
            slots.insert(
                project_id.clone(),
                ProjectSlot::Opening {
                    worktree_key: worktree_key.clone(),
                    done: open_done.clone(),
                },
            );
        }

        let mut reservation_guard = OpenReservationGuard {
            slots: Arc::clone(&self.slots),
            project_id: project_id.clone(),
            done: open_done.clone(),
            committed: false,
        };

        let actor =
            ProjectActor::start_with_pause_counter(config, Arc::clone(&self.mutations_paused))
                .await?;
        let handle = actor.handle();

        {
            let mut slots = self.slots.write().await;
            slots.insert(
                project_id,
                ProjectSlot::Open {
                    actor,
                    worktree_key,
                },
            );
        }
        reservation_guard.committed = true;
        open_done.cancel();

        Ok(handle)
    }

    /// Opens a project using persisted [`AppSettings`] (honoring `remote_poll_interval_secs`,
    /// including `0` to disable polling).
    pub async fn open_project_with_settings(
        &self,
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        git_runner: GitRunner,
        settings: &AppSettings,
    ) -> Result<ProjectHandle, AppError> {
        let config = ProjectActorConfig::from_settings(project_id, repo_path, git_runner, settings);
        self.open_project(config).await
    }

    /// Returns a [`ProjectHandle`] for an already-open project, if present.
    pub async fn get_project(&self, project_id: &str) -> Option<ProjectHandle> {
        let slots = self.slots.read().await;
        match slots.get(project_id) {
            Some(ProjectSlot::Open { actor, .. }) => Some(actor.handle()),
            _ => None,
        }
    }

    /// Returns the sorted list of currently open project IDs (excluding projects mid-open/close).
    pub async fn list_open_projects(&self) -> Vec<String> {
        let slots = self.slots.read().await;
        let mut ids: Vec<String> = slots
            .iter()
            .filter(|(_, slot)| matches!(slot, ProjectSlot::Open { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Returns a sorted snapshot of all open projects currently running an exclusive mutation.
    pub async fn active_mutations(&self) -> Vec<ActiveProjectMutation> {
        let slots = self.slots.read().await;
        Self::collect_active_mutations(&slots)
    }

    /// Best-effort non-blocking snapshot of open projects currently running an exclusive mutation.
    ///
    /// Returns `None` only if the slot map is momentarily write-locked during open/close.
    pub fn try_active_mutations(&self) -> Option<Vec<ActiveProjectMutation>> {
        let slots = self.slots.try_read().ok()?;
        Some(Self::collect_active_mutations(&slots))
    }

    fn collect_active_mutations(
        slots: &HashMap<String, ProjectSlot>,
    ) -> Vec<ActiveProjectMutation> {
        let mut active = Vec::new();
        for (id, slot) in slots {
            let handle = match slot {
                ProjectSlot::Open { actor, .. } => Some(actor.handle()),
                ProjectSlot::Closing { handle, .. } => Some(handle.clone()),
                ProjectSlot::Opening { .. } => None,
            };
            if let Some(handle) = handle {
                if handle.is_mutation_active() {
                    let operation = handle
                        .active_mutation()
                        .unwrap_or(MutationOperation::Transaction);
                    active.push(ActiveProjectMutation {
                        project_id: id.clone(),
                        operation,
                    });
                }
            }
        }
        active.sort_by(|a, b| a.project_id.cmp(&b.project_id));
        active
    }

    /// Closes an open project, keeping its slot reserved while both lanes, watcher, and poller
    /// drain completely so no concurrent reopen can race with an in-flight mutation.
    ///
    /// Cancellation-safe: teardown runs on a spawned task so even if the caller's `close_project`
    /// future is aborted mid-await, the actor still drains and releases the slot.
    pub async fn close_project(&self, project_id: &str) -> bool {
        let (actor, done) = {
            let mut slots = self.slots.write().await;
            let Some(slot) = slots.get_mut(project_id) else {
                return false;
            };
            match slot {
                ProjectSlot::Closing { done, .. } => {
                    let wait_done = done.clone();
                    drop(slots);
                    // Sticky signal: resolves immediately even if teardown finished in the gap.
                    wait_done.cancelled().await;
                    return true;
                }
                ProjectSlot::Opening { .. } => return false,
                ProjectSlot::Open {
                    actor,
                    worktree_key,
                } => {
                    let worktree_key = worktree_key.clone();
                    let closing_handle = actor.handle();
                    let done = CancellationToken::new();
                    let prev = std::mem::replace(
                        slot,
                        ProjectSlot::Closing {
                            worktree_key,
                            handle: closing_handle,
                            done: done.clone(),
                        },
                    );
                    match prev {
                        ProjectSlot::Open { actor, .. } => (actor, done),
                        _ => unreachable!(),
                    }
                }
            }
        };

        // Run teardown in a spawned task so aborting the caller's future never leaks a
        // permanent `Closing` reservation.
        let slots = Arc::clone(&self.slots);
        let id = project_id.to_string();
        let done_for_task = done.clone();
        let join = tokio::spawn(async move {
            actor.shutdown().await;
            let mut guard = slots.write().await;
            if matches!(guard.get(&id), Some(ProjectSlot::Closing { .. })) {
                guard.remove(&id);
            }
            done_for_task.cancel();
        });

        let _ = join.await;
        true
    }

    /// Shuts down all projects (including waiting for any in-flight `Opening` or `Closing`
    /// transitions to settle and then closing them) until no slots remain.
    pub async fn shutdown_all(&self) {
        loop {
            let (open_ids, pending_dones): (Vec<String>, Vec<CancellationToken>) = {
                let slots = self.slots.read().await;
                if slots.is_empty() {
                    return;
                }
                let mut open = Vec::new();
                let mut pending = Vec::new();
                for (id, slot) in slots.iter() {
                    match slot {
                        ProjectSlot::Open { .. } => open.push(id.clone()),
                        ProjectSlot::Opening { done, .. } | ProjectSlot::Closing { done, .. } => {
                            pending.push(done.clone());
                        }
                    }
                }
                (open, pending)
            };

            for id in open_ids {
                self.close_project(&id).await;
            }
            // Sticky completion tokens never miss a signal even if another close finished earlier.
            for done in pending_dones {
                done.cancelled().await;
            }
        }
    }
}
