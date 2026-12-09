//! Debounced Git metadata filesystem watcher for a single project repository.
//!
//! Watches only lightweight `.git` metadata directories — per-worktree `git_dir` (`HEAD`,
//! `index`, `packed-refs`, `MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`, `FETCH_HEAD`,
//! `refs/**`, `gitquay/*`) and, for linked worktrees, shared `git_common_dir` — and never
//! registers OS watches on the repository working tree.
//!
//! Platform watch strategies exclude `.git/objects/`, `.git/logs/`, `.git/lfs/`, and
//! `.git/gitquay/raw/` at the OS level:
//! - **Windows:** `ReadDirectoryChangesW` (`NonRecursive` on `git_dir` and `git_dir/gitquay`,
//!   `Recursive` on `git_dir/refs`, plus dynamic attachment when `refs/` or `gitquay/` appear).
//! - **Linux:** `inotify` (`NonRecursive` per directory on `collect_selective_watch_dirs`, plus
//!   dynamic attachment for `refs/**` and `gitquay/`).
//! - **macOS:** Delegates to [`crate::platform::fs_watcher::MacOsGitMetadataWatcher`] (hybrid
//!   `kqueue` for `git_dir` / `gitquay` + independent per-`refs/` `FSEvents` streams).
//!
//! Debounces bursts into consolidated [`ProjectEvent::FsChanged`] events, defers refresh
//! notifications while the Exclusive Mutation Lane is active, and surfaces backend errors or
//! rescan-required signals.

use std::collections::BTreeSet;
#[cfg(not(target_os = "macos"))]
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(not(target_os = "macos"))]
use notify::event::ModifyKind;
#[cfg(not(target_os = "macos"))]
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::AppError;
#[cfg(target_os = "macos")]
use crate::platform::fs_watcher::{MacOsGitMetadataWatcher, PlatformFsEvent};
use crate::project::actor::ProjectActorCore;
use crate::project::events::ProjectEvent;

/// Default debounce window for coalescing bursts of filesystem events.
pub const DEFAULT_FS_DEBOUNCE: Duration = Duration::from_millis(300);

/// Watched root-level Git metadata files directly inside `git_dir` / `git_common_dir`.
const WATCHED_GIT_ROOT_FILES: &[&str] = &[
    "HEAD",
    "index",
    "packed-refs",
    "MERGE_HEAD",
    "REBASE_HEAD",
    "CHERRY_PICK_HEAD",
    "FETCH_HEAD",
];

/// Watched persistent GitQuay metadata files directly inside `.git/gitquay/`.
const WATCHED_GITQUAY_FILES: &[&str] = &[
    "transaction.json",
    "state.json",
    "ignore",
    "config.cached.json",
];

/// Configuration for a project's debounced filesystem watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsWatcherConfig {
    /// Whether the filesystem watcher is enabled for this project.
    pub enabled: bool,
    /// Debounce duration used to coalesce rapid filesystem events.
    pub debounce: Duration,
}

impl Default for FsWatcherConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            debounce: DEFAULT_FS_DEBOUNCE,
        }
    }
}

/// Classification of a relevant filesystem event path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchedPathKind {
    /// Relevant Git metadata (`.git/HEAD`, `.git/index`, `.git/refs/...`, `.git/gitquay/...`).
    GitMetadata(String),
}

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DynamicWatchTarget {
    /// `<git_root>/refs` (watched `Recursive` on Windows; `NonRecursive` + subdirs on Linux).
    RefsRoot,
    /// `<git_root>/refs/<nested...>` (Linux inotify watches each directory non-recursively).
    #[cfg(target_os = "linux")]
    RefsSubdir,
    /// `<git_root>/gitquay` (watched `NonRecursive`; never descends into `raw/`).
    GitQuayDir,
}

enum WatcherMessage {
    Path(WatchedPathKind),
    Rescan(String),
    Error(AppError),
    #[cfg(not(target_os = "macos"))]
    EnsureDir {
        path: PathBuf,
        target: DynamicWatchTarget,
        force_rewatch: bool,
    },
    #[cfg(not(target_os = "macos"))]
    RemoveDir(PathBuf),
}

/// Classifies `event_path` relative to `git_dir` (per-worktree) and `git_common_dir`
/// (shared refs/packed-refs in linked worktrees), returning `None` for any working-tree
/// path outside `.git` and for irrelevant `.git` internals (such as `.git/objects`,
/// `.git/logs`, `.git/lfs`, lock files, or `.git/gitquay/raw` / temp files).
pub fn classify_watched_path(
    _repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
    event_path: &Path,
) -> Option<WatchedPathKind> {
    if let Some(rel_git) = strip_path_prefix(event_path, git_dir) {
        return classify_git_dir_relative(&rel_git);
    }

    if git_common_dir != git_dir {
        if let Some(rel_common) = strip_path_prefix(event_path, git_common_dir) {
            return classify_git_dir_relative(&rel_common);
        }
    }

    None
}

/// Collects the Git metadata directories to watch selectively on per-directory watch backends
/// (such as Linux `inotify`). Never walks `repo_root` and excludes `.git/objects`,
/// `.git/logs`, `.git/lfs`, and `.git/gitquay/raw`.
pub fn collect_selective_watch_dirs(
    _repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Vec<PathBuf> {
    let mut dirs = BTreeSet::new();

    collect_git_metadata_dirs(git_dir, &mut dirs);
    if git_common_dir != git_dir {
        collect_git_metadata_dirs(git_common_dir, &mut dirs);
    }

    dirs.into_iter().collect()
}

/// Returns `true` if `path` is a real (non-symlink) directory.
pub fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| !meta.file_type().is_symlink() && meta.is_dir())
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| !meta.file_type().is_symlink() && meta.is_file())
        .unwrap_or(false)
}

fn collect_git_metadata_dirs(git_root: &Path, out: &mut BTreeSet<PathBuf>) {
    if !is_real_dir(git_root) {
        return;
    }
    out.insert(git_root.to_path_buf());

    let refs_dir = git_root.join("refs");
    if is_real_dir(&refs_dir) {
        collect_all_subdirs(&refs_dir, out);
    }

    let gitquay_dir = git_root.join("gitquay");
    if is_real_dir(&gitquay_dir) {
        // Non-recursive: never descend into `.git/gitquay/raw`.
        out.insert(gitquay_dir);
    }
}

fn collect_all_subdirs(dir: &Path, out: &mut BTreeSet<PathBuf>) {
    if !is_real_dir(dir) {
        return;
    }
    out.insert(dir.to_path_buf());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_real_dir(&path) {
            collect_all_subdirs(&path, out);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn classify_dynamic_watch_dir(
    git_dir: &Path,
    git_common_dir: &Path,
    path: &Path,
) -> Option<DynamicWatchTarget> {
    let rel = strip_path_prefix(path, git_dir).or_else(|| {
        if git_common_dir != git_dir {
            strip_path_prefix(path, git_common_dir)
        } else {
            None
        }
    })?;
    let posix = to_posix_rel_path(&rel);
    match posix.as_str() {
        "refs" => Some(DynamicWatchTarget::RefsRoot),
        "gitquay" => Some(DynamicWatchTarget::GitQuayDir),
        #[cfg(target_os = "linux")]
        s if s.starts_with("refs/") => Some(DynamicWatchTarget::RefsSubdir),
        _ => None,
    }
}

fn classify_git_dir_relative(rel_git: &Path) -> Option<WatchedPathKind> {
    let posix = to_posix_rel_path(rel_git);
    if posix.is_empty() || posix.ends_with(".lock") {
        return None;
    }

    // Explicitly watched Git state files and ref trees.
    if WATCHED_GIT_ROOT_FILES.contains(&posix.as_str())
        || posix == "refs"
        || posix.starts_with("refs/")
    {
        return Some(WatchedPathKind::GitMetadata(format!(".git/{posix}")));
    }

    // Inside `.git/gitquay/`, watch persistent state/config files and ignore temp files & raw backups.
    if let Some(rest) = posix.strip_prefix("gitquay/") {
        if rest.starts_with("tmp_")
            || rest.starts_with('.')
            || rest.ends_with(".tmp")
            || rest == "raw"
            || rest.starts_with("raw/")
        {
            return None;
        }
        if WATCHED_GITQUAY_FILES.contains(&rest) {
            return Some(WatchedPathKind::GitMetadata(format!(".git/gitquay/{rest}")));
        }
        return None;
    }

    // Ignore `.git/objects`, `.git/logs`, `.git/lfs`, lock files, etc.
    None
}

#[cfg(not(target_os = "macos"))]
fn scan_refs_files_into<F>(
    dir: &Path,
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
    emit: &mut F,
) where
    F: FnMut(WatchedPathKind),
{
    if !is_real_dir(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_real_dir(&path) {
            scan_refs_files_into(&path, repo_root, git_dir, git_common_dir, emit);
        } else if is_real_file(&path) {
            if let Some(kind) = classify_watched_path(repo_root, git_dir, git_common_dir, &path) {
                emit(kind);
            }
        }
    }
}

fn strip_path_prefix(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let norm_path = strip_windows_verbatim_prefix(path);
    let norm_base = strip_windows_verbatim_prefix(base);
    norm_path.strip_prefix(&norm_base).ok().map(Path::to_path_buf)
}

#[cfg(not(target_os = "macos"))]
fn normalize_watch_key(path: &Path) -> PathBuf {
    strip_windows_verbatim_prefix(path)
}

fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn to_posix_rel_path(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Active debounced filesystem watcher handle. Stopping the actor drops the OS watcher cleanly.
pub struct ProjectFsWatcher {
    task: JoinHandle<()>,
}

impl ProjectFsWatcher {
    /// Spawns a debounced watcher bound to `core` covering only Git metadata directories.
    ///
    /// Returns a structured [`AppError`] instead of panicking if called without an entered
    /// Tokio runtime.
    pub fn spawn(core: Arc<ProjectActorCore>, config: FsWatcherConfig) -> Result<Self, AppError> {
        let rt = tokio::runtime::Handle::try_current().map_err(|_| {
            AppError::platform(
                "project.runtime.missing",
                "Cannot start project filesystem watcher without an active Tokio runtime.",
            )
        })?;

        let repo_root = std::fs::canonicalize(core.repo_path())
            .unwrap_or_else(|_| core.repo_path().to_path_buf());
        let git_dir = std::fs::canonicalize(core.git_dir())
            .unwrap_or_else(|_| core.git_dir().to_path_buf());
        let git_common_dir = std::fs::canonicalize(core.git_common_dir())
            .unwrap_or_else(|_| core.git_common_dir().to_path_buf());

        let debounce = config.debounce.max(Duration::from_millis(10));
        let shutdown = core.shutdown_token();

        #[cfg(target_os = "macos")]
        {
            let (tx, mut rx) = mpsc::unbounded_channel::<WatcherMessage>();
            let mut git_roots = vec![git_dir.clone()];
            if git_common_dir != git_dir && is_real_dir(&git_common_dir) {
                git_roots.push(git_common_dir.clone());
            }

            let cb_repo = repo_root;
            let cb_git = git_dir;
            let cb_common = git_common_dir;
            let macos_watcher = MacOsGitMetadataWatcher::spawn(
                git_roots,
                WATCHED_GIT_ROOT_FILES,
                WATCHED_GITQUAY_FILES,
                move |event| match event {
                    PlatformFsEvent::Path(path) => {
                        if let Some(kind) =
                            classify_watched_path(&cb_repo, &cb_git, &cb_common, &path)
                        {
                            let _ = tx.send(WatcherMessage::Path(kind));
                        }
                    }
                    PlatformFsEvent::Rescan(reason) => {
                        let _ = tx.send(WatcherMessage::Rescan(reason));
                    }
                    PlatformFsEvent::Error(err) => {
                        let _ = tx.send(WatcherMessage::Error(err));
                    }
                },
            )?;

            let task = rt.spawn(async move {
                // Keep `macos_watcher` alive inside this task until shutdown so closing/dropping
                // the actor stops the kqueue thread and dedicated FSEvents refs watchers cleanly.
                let _watcher_guard = macos_watcher;
                let mut pending_paths = BTreeSet::new();
                let mut pending_git_metadata = false;
                let mut has_pending = false;

                loop {
                    if has_pending {
                        let sleep = tokio::time::sleep(debounce);
                        tokio::pin!(sleep);

                        tokio::select! {
                            biased;
                            _ = shutdown.cancelled() => break,
                            maybe_msg = rx.recv() => {
                                match maybe_msg {
                                    Some(msg) => handle_macos_watcher_message(
                                        msg,
                                        &core,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    ),
                                    None => break,
                                }
                            }
                            _ = &mut sleep => {
                                let paths: Vec<String> =
                                    std::mem::take(&mut pending_paths).into_iter().collect();
                                let git_meta = pending_git_metadata;
                                pending_git_metadata = false;
                                has_pending = false;
                                core.notify_fs_changes(paths, git_meta);
                            }
                        }
                    } else {
                        tokio::select! {
                            biased;
                            _ = shutdown.cancelled() => break,
                            maybe_msg = rx.recv() => {
                                match maybe_msg {
                                    Some(msg) => handle_macos_watcher_message(
                                        msg,
                                        &core,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    ),
                                    None => break,
                                }
                            }
                        }
                    }
                }
            });

            Ok(Self { task })
        }

        #[cfg(not(target_os = "macos"))]
        {
            let (tx, mut rx) = mpsc::unbounded_channel::<WatcherMessage>();

            let cb_repo = repo_root.clone();
            let cb_git = git_dir.clone();
            let cb_common = git_common_dir.clone();
            let mut watcher = RecommendedWatcher::new(
                move |res: notify::Result<Event>| match res {
                    Err(err) => {
                        let _ = tx.send(WatcherMessage::Error(AppError::platform(
                            "project.watcher.event",
                            format!("Filesystem watcher error: {err}"),
                        )));
                    }
                    Ok(event) => {
                        if event.need_rescan() {
                            let _ = tx.send(WatcherMessage::Rescan(
                                "OS filesystem watcher indicated events may have been dropped."
                                    .to_string(),
                            ));
                        }
                        if matches!(event.kind, EventKind::Access(_)) {
                            return;
                        }
                        for path in event.paths {
                            if let Some(target) =
                                classify_dynamic_watch_dir(&cb_git, &cb_common, &path)
                            {
                                if matches!(
                                    event.kind,
                                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                                ) && !is_real_dir(&path)
                                {
                                    let _ = tx.send(WatcherMessage::RemoveDir(path.clone()));
                                } else if is_real_dir(&path) {
                                    let force_rewatch = matches!(
                                        event.kind,
                                        EventKind::Create(_)
                                            | EventKind::Modify(ModifyKind::Name(_))
                                    );
                                    let _ = tx.send(WatcherMessage::EnsureDir {
                                        path: path.clone(),
                                        target,
                                        force_rewatch,
                                    });
                                }
                            }

                            if let Some(kind) =
                                classify_watched_path(&cb_repo, &cb_git, &cb_common, &path)
                            {
                                let _ = tx.send(WatcherMessage::Path(kind));
                            }
                        }
                    }
                },
                NotifyConfig::default(),
            )
            .map_err(|err| {
                AppError::platform(
                    "project.watcher.init",
                    format!(
                        "Failed to initialize filesystem watcher for '{}': {err}",
                        repo_root.display()
                    ),
                )
            })?;

            let registered_dirs =
                register_initial_watches(&mut watcher, &repo_root, &git_dir, &git_common_dir)?;

            let task = rt.spawn(async move {
                // Keep `watcher` alive inside `state` until shutdown so closing/dropping the actor
                // drops the OS watcher cleanly.
                let mut state = WatcherLoopState {
                    core,
                    watcher,
                    registered_dirs,
                    repo_root,
                    git_dir,
                    git_common_dir,
                    pending_paths: BTreeSet::new(),
                    pending_git_metadata: false,
                    has_pending: false,
                };

                loop {
                    if state.has_pending {
                        let sleep = tokio::time::sleep(debounce);
                        tokio::pin!(sleep);

                        tokio::select! {
                            biased;
                            _ = shutdown.cancelled() => break,
                            maybe_msg = rx.recv() => {
                                match maybe_msg {
                                    Some(msg) => state.handle_message(msg),
                                    None => break,
                                }
                            }
                            _ = &mut sleep => {
                                state.flush_pending();
                            }
                        }
                    } else {
                        tokio::select! {
                            biased;
                            _ = shutdown.cancelled() => break,
                            maybe_msg = rx.recv() => {
                                match maybe_msg {
                                    Some(msg) => state.handle_message(msg),
                                    None => break,
                                }
                            }
                        }
                    }
                }
            });

            Ok(Self { task })
        }
    }

    /// Waits for the watcher background task to exit after shutdown has been signaled.
    pub async fn join(self) {
        let _ = self.task.await;
    }
}

#[cfg(target_os = "macos")]
fn handle_macos_watcher_message(
    msg: WatcherMessage,
    core: &Arc<ProjectActorCore>,
    pending_paths: &mut BTreeSet<String>,
    pending_git_metadata: &mut bool,
    has_pending: &mut bool,
) {
    match msg {
        WatcherMessage::Path(WatchedPathKind::GitMetadata(p)) => {
            *pending_git_metadata = true;
            pending_paths.insert(p);
            *has_pending = true;
        }
        WatcherMessage::Rescan(reason) => {
            core.notify_fs_rescan_required(reason);
        }
        WatcherMessage::Error(error) => {
            let reason = format!(
                "Filesystem watcher error occurred; full refresh recommended: {}",
                error.message
            );
            core.emit(ProjectEvent::FsWatcherError {
                project_id: core.project_id().to_string(),
                error,
            });
            core.notify_fs_rescan_required(reason);
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct WatcherLoopState {
    core: Arc<ProjectActorCore>,
    watcher: RecommendedWatcher,
    /// Maps normalized watch keys to the exact path passed to `watcher.watch(...)`.
    registered_dirs: HashMap<PathBuf, PathBuf>,
    repo_root: PathBuf,
    git_dir: PathBuf,
    git_common_dir: PathBuf,
    pending_paths: BTreeSet<String>,
    pending_git_metadata: bool,
    has_pending: bool,
}

#[cfg(not(target_os = "macos"))]
impl WatcherLoopState {
    fn handle_message(&mut self, msg: WatcherMessage) {
        match msg {
            WatcherMessage::Path(item) => {
                self.record_item(item);
            }
            WatcherMessage::Rescan(reason) => {
                self.rescan_watches();
                self.core.notify_fs_rescan_required(reason);
            }
            WatcherMessage::Error(error) => {
                let reason = format!(
                    "Filesystem watcher error occurred; full refresh recommended: {}",
                    error.message
                );
                self.core.emit(ProjectEvent::FsWatcherError {
                    project_id: self.core.project_id().to_string(),
                    error,
                });
                self.core.notify_fs_rescan_required(reason);
            }
            WatcherMessage::RemoveDir(removed_path) => {
                self.remove_dir_watches(&removed_path);
            }
            WatcherMessage::EnsureDir {
                path,
                target,
                force_rewatch,
            } => {
                self.ensure_dir_watch(path, target, force_rewatch);
            }
        }
    }

    fn record_item(&mut self, item: WatchedPathKind) {
        let WatchedPathKind::GitMetadata(p) = item;
        self.pending_git_metadata = true;
        self.pending_paths.insert(p);
        self.has_pending = true;
    }

    fn flush_pending(&mut self) {
        let paths: Vec<String> = std::mem::take(&mut self.pending_paths).into_iter().collect();
        let git_meta = self.pending_git_metadata;
        self.pending_git_metadata = false;
        self.has_pending = false;
        self.core.notify_fs_changes(paths, git_meta);
    }

    fn remove_dir_watches(&mut self, removed_path: &Path) {
        let removed_key = normalize_watch_key(removed_path);
        let to_remove: Vec<PathBuf> = self
            .registered_dirs
            .keys()
            .filter(|k| *k == &removed_key || k.starts_with(&removed_key))
            .cloned()
            .collect();
        for key in to_remove {
            if let Some(watched) = self.registered_dirs.remove(&key) {
                let _ = self.watcher.unwatch(&watched);
            }
        }
    }

    fn ensure_dir_watch(
        &mut self,
        dir_path: PathBuf,
        target: DynamicWatchTarget,
        force_rewatch: bool,
    ) {
        // Reject symlink roots before registering watches so a symlink pointing outside `.git`
        // can never attach watches outside Git metadata.
        if !is_real_dir(&dir_path) {
            return;
        }
        let canonical = std::fs::canonicalize(&dir_path).unwrap_or(dir_path);
        let key = normalize_watch_key(&canonical);

        if !force_rewatch && self.registered_dirs.contains_key(&key) {
            return;
        }

        if self.attach_dynamic_watch(&canonical, target) {
            self.scan_newly_watched_metadata_dir(&canonical, target);
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn attach_dynamic_watch(&mut self, canonical: &Path, target: DynamicWatchTarget) -> bool {
        let mode = match target {
            DynamicWatchTarget::RefsRoot => RecursiveMode::Recursive,
            DynamicWatchTarget::GitQuayDir => RecursiveMode::NonRecursive,
        };
        let key = normalize_watch_key(canonical);
        if let Some(prev) = self.registered_dirs.remove(&key) {
            let _ = self.watcher.unwatch(&prev);
        }
        match self.watcher.watch(canonical, mode) {
            Ok(()) => {
                self.registered_dirs.insert(key, canonical.to_path_buf());
                true
            }
            Err(err) => {
                self.emit_dynamic_watch_error(canonical, &err);
                false
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn attach_dynamic_watch(&mut self, canonical: &Path, target: DynamicWatchTarget) -> bool {
        let mut dirs = BTreeSet::new();
        match target {
            DynamicWatchTarget::RefsRoot | DynamicWatchTarget::RefsSubdir => {
                collect_all_subdirs(canonical, &mut dirs);
            }
            DynamicWatchTarget::GitQuayDir => {
                // Non-recursive: never descend into `.git/gitquay/raw`.
                dirs.insert(canonical.to_path_buf());
            }
        }
        let mut any_attached = false;
        for sub in dirs {
            let key = normalize_watch_key(&sub);
            if let Some(prev) = self.registered_dirs.remove(&key) {
                let _ = self.watcher.unwatch(&prev);
            }
            match self.watcher.watch(&sub, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.registered_dirs.insert(key, sub);
                    any_attached = true;
                }
                Err(err) => {
                    self.emit_dynamic_watch_error(&sub, &err);
                }
            }
        }
        any_attached
    }

    fn emit_dynamic_watch_error(&self, path: &Path, err: &notify::Error) {
        self.core.emit(ProjectEvent::FsWatcherError {
            project_id: self.core.project_id().to_string(),
            error: AppError::platform(
                "project.watcher.dynamic_watch",
                format!(
                    "Failed to watch newly created/moved Git metadata directory '{}': {err}",
                    path.display()
                ),
            ),
        });
        self.core.notify_fs_rescan_required(format!(
            "Failed to watch new Git metadata directory '{}'; full refresh recommended.",
            path.display()
        ));
    }

    /// Scans newly attached Git metadata directories once after attaching the OS watch so
    /// files written immediately after directory creation (before `watcher.watch` completes)
    /// are never missed.
    fn scan_newly_watched_metadata_dir(&mut self, dir: &Path, target: DynamicWatchTarget) {
        match target {
            DynamicWatchTarget::GitQuayDir => {
                // Non-recursive scan of `.git/gitquay` immediate files only (never `raw/`).
                let Ok(entries) = std::fs::read_dir(dir) else {
                    return;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if is_real_file(&path) {
                        if let Some(kind) = classify_watched_path(
                            &self.repo_root,
                            &self.git_dir,
                            &self.git_common_dir,
                            &path,
                        ) {
                            self.record_item(kind);
                        }
                    }
                }
            }
            #[cfg(target_os = "linux")]
            DynamicWatchTarget::RefsRoot | DynamicWatchTarget::RefsSubdir => {
                let mut found = Vec::new();
                scan_refs_files_into(
                    dir,
                    &self.repo_root,
                    &self.git_dir,
                    &self.git_common_dir,
                    &mut |kind| found.push(kind),
                );
                for kind in found {
                    self.record_item(kind);
                }
            }
            #[cfg(not(target_os = "linux"))]
            DynamicWatchTarget::RefsRoot => {
                let mut found = Vec::new();
                scan_refs_files_into(
                    dir,
                    &self.repo_root,
                    &self.git_dir,
                    &self.git_common_dir,
                    &mut |kind| found.push(kind),
                );
                for kind in found {
                    self.record_item(kind);
                }
            }
        }
    }

    fn rescan_watches(&mut self) {
        // Prune stale registrations whose directories were deleted/replaced.
        let stale: Vec<PathBuf> = self
            .registered_dirs
            .iter()
            .filter(|(_, watched)| !is_real_dir(watched))
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            if let Some(watched) = self.registered_dirs.remove(&key) {
                let _ = self.watcher.unwatch(&watched);
            }
        }

        // Re-ensure all live Git metadata directories are watched.
        #[cfg(target_os = "linux")]
        {
            for dir in
                collect_selective_watch_dirs(&self.repo_root, &self.git_dir, &self.git_common_dir)
            {
                let key = normalize_watch_key(&dir);
                if !self.registered_dirs.contains_key(&key)
                    && self.watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok()
                {
                    self.registered_dirs.insert(key, dir);
                }
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut roots = vec![self.git_dir.clone()];
            if self.git_common_dir != self.git_dir {
                roots.push(self.git_common_dir.clone());
            }
            for root in roots {
                if !is_real_dir(&root) {
                    continue;
                }
                let root_key = normalize_watch_key(&root);
                if !self.registered_dirs.contains_key(&root_key)
                    && self
                        .watcher
                        .watch(&root, RecursiveMode::NonRecursive)
                        .is_ok()
                {
                    self.registered_dirs.insert(root_key, root.clone());
                }
                let refs_dir = root.join("refs");
                if is_real_dir(&refs_dir) {
                    let refs_key = normalize_watch_key(&refs_dir);
                    if !self.registered_dirs.contains_key(&refs_key)
                        && self
                            .watcher
                            .watch(&refs_dir, RecursiveMode::Recursive)
                            .is_ok()
                    {
                        self.registered_dirs.insert(refs_key, refs_dir);
                    }
                }
                let gitquay_dir = root.join("gitquay");
                if is_real_dir(&gitquay_dir) {
                    let gq_key = normalize_watch_key(&gitquay_dir);
                    if !self.registered_dirs.contains_key(&gq_key)
                        && self
                            .watcher
                            .watch(&gitquay_dir, RecursiveMode::NonRecursive)
                            .is_ok()
                    {
                        self.registered_dirs.insert(gq_key, gitquay_dir);
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn register_initial_watches(
    watcher: &mut RecommendedWatcher,
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Result<HashMap<PathBuf, PathBuf>, AppError> {
    // Linux inotify uses one watch descriptor per directory; watch only Git metadata
    // directories so large working trees and `.git/objects`/`.git/logs`/`.git/lfs`
    // never consume inotify watch capacity.
    let dirs = collect_selective_watch_dirs(repo_root, git_dir, git_common_dir);
    let mut registered = HashMap::with_capacity(dirs.len());
    for dir in dirs {
        watcher
            .watch(&dir, RecursiveMode::NonRecursive)
            .map_err(|err| {
                AppError::io(
                    "project.watcher.watch",
                    format!("Failed to watch directory '{}': {err}", dir.display()),
                    Some(dir.display().to_string()),
                )
            })?;
        registered.insert(normalize_watch_key(&dir), dir);
    }
    Ok(registered)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn register_initial_watches(
    watcher: &mut RecommendedWatcher,
    _repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Result<HashMap<PathBuf, PathBuf>, AppError> {
    let mut registered = HashMap::new();

    watch_git_metadata_root(
        watcher,
        git_dir,
        &mut registered,
        "project.watcher.watch_git_dir",
    )?;

    if git_common_dir != git_dir && is_real_dir(git_common_dir) {
        watch_git_metadata_root(
            watcher,
            git_common_dir,
            &mut registered,
            "project.watcher.watch_common_dir",
        )?;
    }

    Ok(registered)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn watch_git_metadata_root(
    watcher: &mut RecommendedWatcher,
    git_root: &Path,
    registered: &mut HashMap<PathBuf, PathBuf>,
    stage: &'static str,
) -> Result<(), AppError> {
    // Watch `git_root` non-recursively so HEAD, index, packed-refs, MERGE_HEAD, REBASE_HEAD,
    // CHERRY_PICK_HEAD, FETCH_HEAD, and newly created `refs/` or `gitquay/` dirs are observed
    // without receiving `.git/objects/`, `.git/logs/`, or `.git/lfs/` churn.
    watcher
        .watch(git_root, RecursiveMode::NonRecursive)
        .map_err(|err| {
            AppError::io(
                stage,
                format!(
                    "Failed to watch Git metadata directory '{}': {err}",
                    git_root.display()
                ),
                Some(git_root.display().to_string()),
            )
        })?;
    registered.insert(normalize_watch_key(git_root), git_root.to_path_buf());

    let refs_dir = git_root.join("refs");
    if is_real_dir(&refs_dir) {
        watcher
            .watch(&refs_dir, RecursiveMode::Recursive)
            .map_err(|err| {
                AppError::io(
                    "project.watcher.watch_refs",
                    format!(
                        "Failed to watch Git refs directory '{}': {err}",
                        refs_dir.display()
                    ),
                    Some(refs_dir.display().to_string()),
                )
            })?;
        registered.insert(normalize_watch_key(&refs_dir), refs_dir);
    }

    let gitquay_dir = git_root.join("gitquay");
    if is_real_dir(&gitquay_dir) {
        // Non-recursive: never subscribe to `.git/gitquay/raw/`.
        watcher
            .watch(&gitquay_dir, RecursiveMode::NonRecursive)
            .map_err(|err| {
                AppError::io(
                    "project.watcher.watch_gitquay",
                    format!(
                        "Failed to watch GitQuay metadata directory '{}': {err}",
                        gitquay_dir.display()
                    ),
                    Some(gitquay_dir.display().to_string()),
                )
            })?;
        registered.insert(normalize_watch_key(&gitquay_dir), gitquay_dir);
    }

    Ok(())
}
