//! Debounced filesystem watcher (`notify`) for a single project repository.
//!
//! Watches the working tree, per-worktree `.git` metadata (`HEAD`, `index`, `gitquay/*`),
//! and shared Git common directory refs (`refs/**`, `packed-refs`) for linked worktrees.
//! Filters noisy build/temp/internal directories (excluding them at registration time on
//! per-directory watch backends like Linux inotify), debounces bursts into consolidated
//! [`ProjectEvent::FsChanged`] events, defers refresh notifications while the Exclusive
//! Mutation Lane is active, and surfaces backend errors or rescan-required signals.

use std::collections::BTreeSet;
#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "linux")]
use notify::event::ModifyKind;
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::AppError;
use crate::project::actor::ProjectActorCore;
use crate::project::events::ProjectEvent;

/// Default debounce window for coalescing bursts of filesystem events.
pub const DEFAULT_FS_DEBOUNCE: Duration = Duration::from_millis(300);

/// Directory names excluded from working-tree watch registration and notifications.
const IGNORED_WORKTREE_DIRS: &[&str] = &[
    "Intermediate",
    "Saved",
    "Binaries",
    "DerivedDataCache",
    "node_modules",
    "target",
    ".vs",
    ".idea",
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
    /// A file or directory inside the repository working tree (repo-relative POSIX path).
    WorkingTree(String),
    /// Relevant Git metadata (`.git/HEAD`, `.git/index`, `.git/refs/...`, `.git/gitquay/...`).
    GitMetadata(String),
}

enum WatcherMessage {
    Path(WatchedPathKind),
    Rescan(String),
    Error(String),
    #[cfg(target_os = "linux")]
    NewDir(PathBuf),
    #[cfg(target_os = "linux")]
    RemoveDir(PathBuf),
}

/// Returns `true` if `dir_name` is a noisy build/cache directory that should be ignored.
pub fn is_ignored_worktree_dir_name(dir_name: &str) -> bool {
    IGNORED_WORKTREE_DIRS
        .iter()
        .any(|ignored| ignored.eq_ignore_ascii_case(dir_name))
}

/// Classifies `event_path` relative to `repo_root`, `git_dir` (per-worktree), and
/// `git_common_dir` (shared refs/packed-refs in linked worktrees), returning `None` for
/// ignored build/cache/temp paths and irrelevant `.git` internals (such as `.git/objects`
/// or `.git/gitquay/tmp_*`).
pub fn classify_watched_path(
    repo_root: &Path,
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

    if let Some(rel_worktree) = strip_path_prefix(event_path, repo_root) {
        let mut components = rel_worktree.components();
        let first = components.next()?;
        if let Component::Normal(name) = first {
            if name == ".git" {
                let rest: PathBuf = components.collect();
                return classify_git_dir_relative(&rest);
            }
        }

        // Ignore noisy build/temp/cache directories anywhere in the path.
        for comp in rel_worktree.components() {
            if let Component::Normal(seg) = comp {
                if let Some(s) = seg.to_str() {
                    if is_ignored_worktree_dir_name(s) {
                        return None;
                    }
                }
            }
        }

        let posix = to_posix_rel_path(&rel_worktree);
        if posix.is_empty() {
            return None;
        }
        return Some(WatchedPathKind::WorkingTree(posix));
    }

    None
}

/// Collects the non-ignored directories to watch selectively on per-directory watch backends
/// (such as Linux `inotify`), excluding noisy worktree trees (`node_modules`, `target`,
/// `Intermediate`, etc.) and `.git/objects`, `.git/logs`, `.git/gitquay/raw`.
pub fn collect_selective_watch_dirs(
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Vec<PathBuf> {
    let mut dirs = BTreeSet::new();

    // Walk working tree, pruning `.git` and noisy build/cache directories before descending.
    collect_worktree_dirs_recursive(repo_root, &mut dirs);

    // Explicitly add watched Git metadata directories (never `.git/objects` or `.git/logs`).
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

fn collect_worktree_dirs_recursive(dir: &Path, out: &mut BTreeSet<PathBuf>) {
    // Reject symlink roots before descending so a symlink to an external directory can never
    // register watches outside the checkout.
    if !is_real_dir(dir) {
        return;
    }
    out.insert(dir.to_path_buf());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_real_dir(&path) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name == ".git" || is_ignored_worktree_dir_name(&name) {
            continue;
        }
        collect_worktree_dirs_recursive(&path, out);
    }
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

fn classify_git_dir_relative(rel_git: &Path) -> Option<WatchedPathKind> {
    let posix = to_posix_rel_path(rel_git);
    if posix.is_empty() {
        return None;
    }

    // Explicitly watched Git state files and ref trees.
    if matches!(
        posix.as_str(),
        "HEAD"
            | "index"
            | "packed-refs"
            | "MERGE_HEAD"
            | "REBASE_HEAD"
            | "CHERRY_PICK_HEAD"
            | "FETCH_HEAD"
    ) || posix == "refs"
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
        if matches!(
            rest,
            "transaction.json" | "state.json" | "ignore" | "config.cached.json"
        ) {
            return Some(WatchedPathKind::GitMetadata(format!(".git/gitquay/{rest}")));
        }
        return None;
    }

    // Ignore `.git/objects`, `.git/logs`, lock files, etc.
    None
}

fn strip_path_prefix(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let norm_path = strip_windows_verbatim_prefix(path);
    let norm_base = strip_windows_verbatim_prefix(base);
    norm_path.strip_prefix(&norm_base).ok().map(Path::to_path_buf)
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
    /// Spawns a debounced `notify` watcher bound to `core`.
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

        let (tx, mut rx) = mpsc::unbounded_channel::<WatcherMessage>();

        let cb_repo = repo_root.clone();
        let cb_git = git_dir.clone();
        let cb_common = git_common_dir.clone();
        let mut watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| match res {
                Err(err) => {
                    let _ = tx.send(WatcherMessage::Error(err.to_string()));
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
                        #[cfg(target_os = "linux")]
                        if matches!(
                            event.kind,
                            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                        ) && !is_real_dir(&path)
                        {
                            let _ = tx.send(WatcherMessage::RemoveDir(path.clone()));
                        }

                        #[cfg(target_os = "linux")]
                        if matches!(
                            event.kind,
                            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
                        ) && is_real_dir(&path)
                        {
                            if classify_watched_path(&cb_repo, &cb_git, &cb_common, &path).is_some()
                            {
                                let _ = tx.send(WatcherMessage::NewDir(path.clone()));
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

        #[cfg(target_os = "linux")]
        let mut registered_dirs =
            register_initial_watches(&mut watcher, &repo_root, &git_dir, &git_common_dir)?;
        #[cfg(not(target_os = "linux"))]
        register_initial_watches(&mut watcher, &repo_root, &git_dir, &git_common_dir)?;

        let debounce = config.debounce.max(Duration::from_millis(10));
        let shutdown = core.shutdown_token();

        let task = rt.spawn(async move {
            // Keep `watcher` alive inside this task until shutdown so closing/dropping the actor
            // drops the OS watcher cleanly.
            #[cfg(target_os = "linux")]
            let mut watcher_guard = watcher;
            #[cfg(not(target_os = "linux"))]
            let _watcher_guard = watcher;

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
                                Some(msg) => {
                                    #[cfg(target_os = "linux")]
                                    handle_watcher_message(
                                        msg,
                                        &core,
                                        &mut watcher_guard,
                                        &mut registered_dirs,
                                        &repo_root,
                                        &git_dir,
                                        &git_common_dir,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    );
                                    #[cfg(not(target_os = "linux"))]
                                    handle_watcher_message(
                                        msg,
                                        &core,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    );
                                }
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
                                Some(msg) => {
                                    #[cfg(target_os = "linux")]
                                    handle_watcher_message(
                                        msg,
                                        &core,
                                        &mut watcher_guard,
                                        &mut registered_dirs,
                                        &repo_root,
                                        &git_dir,
                                        &git_common_dir,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    );
                                    #[cfg(not(target_os = "linux"))]
                                    handle_watcher_message(
                                        msg,
                                        &core,
                                        &mut pending_paths,
                                        &mut pending_git_metadata,
                                        &mut has_pending,
                                    );
                                }
                                None => break,
                            }
                        }
                    }
                }
            }
        });

        Ok(Self { task })
    }

    /// Waits for the watcher background task to exit after shutdown has been signaled.
    pub async fn join(self) {
        let _ = self.task.await;
    }
}

#[cfg(target_os = "linux")]
fn register_initial_watches(
    watcher: &mut RecommendedWatcher,
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Result<HashSet<PathBuf>, AppError> {
    // Linux inotify uses one watch descriptor per directory; exclude noisy subtrees at
    // registration time so `node_modules`, `target`, `Intermediate`, and `.git/objects`
    // cannot exhaust inotify watch capacity.
    let dirs = collect_selective_watch_dirs(repo_root, git_dir, git_common_dir);
    let mut registered = HashSet::with_capacity(dirs.len());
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
        registered.insert(dir);
    }
    Ok(registered)
}

#[cfg(not(target_os = "linux"))]
fn register_initial_watches(
    watcher: &mut RecommendedWatcher,
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Result<(), AppError> {
    watcher
        .watch(repo_root, RecursiveMode::Recursive)
        .map_err(|err| {
            AppError::io(
                "project.watcher.watch",
                format!(
                    "Failed to watch repository directory '{}': {err}",
                    repo_root.display()
                ),
                Some(repo_root.display().to_string()),
            )
        })?;

    // Watch per-worktree `git_dir` when it lives outside `repo_root` (linked worktree / submodule).
    if strip_path_prefix(git_dir, repo_root).is_none() && git_dir.is_dir() {
        watcher
            .watch(git_dir, RecursiveMode::Recursive)
            .map_err(|err| {
                AppError::io(
                    "project.watcher.watch_git_dir",
                    format!(
                        "Failed to watch external Git directory '{}': {err}",
                        git_dir.display()
                    ),
                    Some(git_dir.display().to_string()),
                )
            })?;
    }

    // Watch shared `git_common_dir` (where shared `refs/` and `packed-refs` live in linked worktrees).
    if git_common_dir != git_dir
        && strip_path_prefix(git_common_dir, repo_root).is_none()
        && git_common_dir.is_dir()
    {
        watcher
            .watch(git_common_dir, RecursiveMode::NonRecursive)
            .map_err(|err| {
                AppError::io(
                    "project.watcher.watch_common_dir",
                    format!(
                        "Failed to watch shared Git common directory '{}': {err}",
                        git_common_dir.display()
                    ),
                    Some(git_common_dir.display().to_string()),
                )
            })?;
        let common_refs = git_common_dir.join("refs");
        if common_refs.is_dir() {
            watcher
                .watch(&common_refs, RecursiveMode::Recursive)
                .map_err(|err| {
                    AppError::io(
                        "project.watcher.watch_common_refs",
                        format!(
                            "Failed to watch shared Git refs directory '{}': {err}",
                            common_refs.display()
                        ),
                        Some(common_refs.display().to_string()),
                    )
                })?;
        }
    }

    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn handle_watcher_message(
    msg: WatcherMessage,
    core: &Arc<ProjectActorCore>,
    watcher: &mut RecommendedWatcher,
    registered_dirs: &mut HashSet<PathBuf>,
    repo_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
    pending_paths: &mut BTreeSet<String>,
    pending_git_metadata: &mut bool,
    has_pending: &mut bool,
) {
    match msg {
        WatcherMessage::Path(item) => {
            record_item(item, pending_paths, pending_git_metadata);
            *has_pending = true;
        }
        WatcherMessage::Rescan(reason) => {
            // Prune stale registrations whose directories were deleted/replaced, and re-watch
            // all live non-ignored directories so recreated paths are never missed.
            let stale: Vec<PathBuf> = registered_dirs
                .iter()
                .filter(|p| !is_real_dir(p))
                .cloned()
                .collect();
            for p in stale {
                let _ = watcher.unwatch(&p);
                registered_dirs.remove(&p);
            }
            for dir in collect_selective_watch_dirs(repo_root, git_dir, git_common_dir) {
                if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                    registered_dirs.insert(dir);
                }
            }
            core.notify_fs_rescan_required(reason);
        }
        WatcherMessage::Error(err_msg) => {
            core.emit(ProjectEvent::FsWatcherError {
                project_id: core.project_id().to_string(),
                error: AppError::platform(
                    "project.watcher.event",
                    format!("Filesystem watcher error: {err_msg}"),
                ),
            });
            core.notify_fs_rescan_required(format!(
                "Filesystem watcher error occurred; full refresh recommended: {err_msg}"
            ));
        }
        WatcherMessage::RemoveDir(removed_path) => {
            let to_remove: Vec<PathBuf> = registered_dirs
                .iter()
                .filter(|p| *p == &removed_path || p.starts_with(&removed_path))
                .cloned()
                .collect();
            for p in to_remove {
                let _ = watcher.unwatch(&p);
                registered_dirs.remove(&p);
            }
        }
        WatcherMessage::NewDir(dir_path) => {
            // Reject symlink roots before traversing or registering watches so a symlink
            // pointing outside the checkout can never attach watches outside the repo.
            if !is_real_dir(&dir_path) {
                return;
            }
            // Always re-register (even if a stale path entry existed before RemoveDir arrived)
            // so delete-and-recreate at the same path always gets a fresh inotify watch.
            let mut subdirs = BTreeSet::new();
            collect_worktree_dirs_recursive(&dir_path, &mut subdirs);
            for sub in subdirs {
                let _ = watcher.unwatch(&sub);
                match watcher.watch(&sub, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        registered_dirs.insert(sub);
                    }
                    Err(err) => {
                        registered_dirs.remove(&sub);
                        core.emit(ProjectEvent::FsWatcherError {
                            project_id: core.project_id().to_string(),
                            error: AppError::platform(
                                "project.watcher.dynamic_watch",
                                format!(
                                    "Failed to watch newly created/moved directory '{}': {err}",
                                    sub.display()
                                ),
                            ),
                        });
                        core.notify_fs_rescan_required(format!(
                            "Failed to watch new directory '{}'; full refresh recommended.",
                            sub.display()
                        ));
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn handle_watcher_message(
    msg: WatcherMessage,
    core: &Arc<ProjectActorCore>,
    pending_paths: &mut BTreeSet<String>,
    pending_git_metadata: &mut bool,
    has_pending: &mut bool,
) {
    match msg {
        WatcherMessage::Path(item) => {
            record_item(item, pending_paths, pending_git_metadata);
            *has_pending = true;
        }
        WatcherMessage::Rescan(reason) => {
            core.notify_fs_rescan_required(reason);
        }
        WatcherMessage::Error(err_msg) => {
            core.emit(ProjectEvent::FsWatcherError {
                project_id: core.project_id().to_string(),
                error: AppError::platform(
                    "project.watcher.event",
                    format!("Filesystem watcher error: {err_msg}"),
                ),
            });
            core.notify_fs_rescan_required(format!(
                "Filesystem watcher error occurred; full refresh recommended: {err_msg}"
            ));
        }
    }
}

fn record_item(
    item: WatchedPathKind,
    pending_paths: &mut BTreeSet<String>,
    pending_git_metadata: &mut bool,
) {
    match item {
        WatchedPathKind::WorkingTree(p) => {
            pending_paths.insert(p);
        }
        WatchedPathKind::GitMetadata(p) => {
            *pending_git_metadata = true;
            pending_paths.insert(p);
        }
    }
}
