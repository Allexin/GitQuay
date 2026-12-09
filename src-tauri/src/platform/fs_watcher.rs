//! Native platform filesystem watcher backends isolated from cross-platform project logic.
//!
//! Currently provides the macOS hybrid Git metadata watcher:
//! - Kernel `kqueue` (`EVFILT_VNODE` with `O_EVTONLY | O_CLOEXEC | O_NOFOLLOW` and
//!   directory-descriptor-relative `fstatat`/`openat`) for each Git root directory, its known
//!   root metadata files, and its `gitquay/` directory + persistent state files. Descendants
//!   such as `.git/objects/`, `.git/logs/`, `.git/lfs/`, and `.git/gitquay/raw/` are excluded
//!   at the OS level, symlinks cannot escape into external directories, and dynamic attachment
//!   never restarts existing watches.
//! - Dedicated per-`refs/` `notify::RecommendedWatcher` (`FSEvents`) streams scoped strictly to
//!   each `refs/` subtree so arbitrary numbers of loose refs consume zero file descriptors while
//!   never subscribing to `.git/objects/` or `.git/lfs/` and never disturbing existing watches
//!   when `refs/` is created or recreated.

#[cfg(target_os = "macos")]
pub use macos::{MacOsGitMetadataWatcher, PlatformFsEvent};

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::{HashMap, HashSet};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::JoinHandle;

    use notify::{
        Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    };

    use crate::error::AppError;

    /// Raw filesystem events delivered by the macOS Git metadata watcher backend.
    pub enum PlatformFsEvent {
        /// A relevant metadata file path changed, appeared, or was removed.
        Path(PathBuf),
        /// The OS watcher indicated events may have been dropped and a rescan is recommended.
        Rescan(String),
        /// An unexpected OS watcher or watch-registration error occurred.
        Error(AppError),
    }

    type EventCallback = Arc<dyn Fn(PlatformFsEvent) + Send + Sync>;

    const WAKE_IDENT: libc::uintptr_t = 1;

    const DIR_VNODE_FFLAGS: u32 = libc::NOTE_WRITE
        | libc::NOTE_DELETE
        | libc::NOTE_RENAME
        | libc::NOTE_REVOKE
        | libc::NOTE_LINK;

    const FILE_VNODE_FFLAGS: u32 = libc::NOTE_WRITE
        | libc::NOTE_EXTEND
        | libc::NOTE_ATTRIB
        | libc::NOTE_DELETE
        | libc::NOTE_RENAME
        | libc::NOTE_REVOKE;

    struct OwnedEventFd {
        fd: libc::c_int,
    }

    impl OwnedEventFd {
        fn from_raw(fd: libc::c_int) -> Self {
            Self { fd }
        }

        fn raw(&self) -> libc::c_int {
            self.fd
        }
    }

    impl Drop for OwnedEventFd {
        fn drop(&mut self) {
            if self.fd >= 0 {
                // SAFETY: `self.fd` is exclusively owned by this wrapper.
                unsafe {
                    libc::close(self.fd);
                }
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct DirIdentity {
        dev: libc::dev_t,
        ino: libc::ino_t,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct FileFingerprint {
        dev: libc::dev_t,
        ino: libc::ino_t,
        size: libc::off_t,
        mtime_sec: libc::time_t,
        mtime_nsec: libc::c_long,
        ctime_sec: libc::time_t,
        ctime_nsec: libc::c_long,
    }

    struct WatchedFileEntry {
        fd: OwnedEventFd,
        fingerprint: FileFingerprint,
    }

    struct WatchSpec {
        root_file_names: &'static [&'static str],
        gitquay_file_names: &'static [&'static str],
        on_event: EventCallback,
    }

    struct GitRootMonitor {
        root_dir: PathBuf,
        root_dir_fd: Option<OwnedEventFd>,
        root_dir_identity: Option<DirIdentity>,
        root_files: HashMap<&'static str, WatchedFileEntry>,
        gitquay_dir_fd: Option<OwnedEventFd>,
        gitquay_dir_identity: Option<DirIdentity>,
        gitquay_files: HashMap<&'static str, WatchedFileEntry>,
        _refs_watcher: Option<RecommendedWatcher>,
        refs_dir_identity: Option<DirIdentity>,
    }

    /// Active macOS hybrid `kqueue` + per-`refs/` `FSEvents` watcher handle.
    pub struct MacOsGitMetadataWatcher {
        kq_fd: OwnedEventFd,
        shutdown: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl MacOsGitMetadataWatcher {
        /// Starts watching the specified Git metadata root directories (`git_dir` and, for linked
        /// worktrees, distinct `git_common_dir`).
        pub fn spawn<F>(
            git_roots: Vec<PathBuf>,
            root_file_names: &'static [&'static str],
            gitquay_file_names: &'static [&'static str],
            on_event: F,
        ) -> Result<Self, AppError>
        where
            F: Fn(PlatformFsEvent) + Send + Sync + 'static,
        {
            // SAFETY: `kqueue()` takes no arguments and returns a new FD or -1 on error.
            let raw_kq = unsafe { libc::kqueue() };
            if raw_kq < 0 {
                let err = std::io::Error::last_os_error();
                return Err(AppError::platform(
                    "project.watcher.init",
                    format!("Failed to create macOS kqueue watcher: {err}"),
                ));
            }
            let kq_fd = OwnedEventFd::from_raw(raw_kq);
            // SAFETY: `kq_fd` is a valid open file descriptor.
            unsafe {
                let _ = libc::fcntl(kq_fd.raw(), libc::F_SETFD, libc::FD_CLOEXEC);
            }
            register_wake_event(kq_fd.raw()).map_err(|err| {
                AppError::platform(
                    "project.watcher.init",
                    format!("Failed to initialize macOS kqueue wake filter: {err}"),
                )
            })?;

            let spec = WatchSpec {
                root_file_names,
                gitquay_file_names,
                on_event: Arc::new(on_event),
            };

            let mut monitors = Vec::with_capacity(git_roots.len());
            for (idx, root_dir) in git_roots.into_iter().enumerate() {
                let stage = if idx == 0 {
                    "project.watcher.watch_git_dir"
                } else {
                    "project.watcher.watch_common_dir"
                };
                monitors.push(GitRootMonitor::new(kq_fd.raw(), root_dir, &spec, stage)?);
            }

            let shutdown = Arc::new(AtomicBool::new(false));
            let thread_shutdown = Arc::clone(&shutdown);
            let kq_raw = kq_fd.raw();

            let thread = std::thread::Builder::new()
                .name("gitquay-macos-kqueue".to_string())
                .spawn(move || {
                    run_kqueue_loop(kq_raw, monitors, spec, thread_shutdown);
                })
                .map_err(|err| {
                    AppError::platform(
                        "project.watcher.init",
                        format!("Failed to spawn macOS watcher thread: {err}"),
                    )
                })?;

            Ok(Self {
                kq_fd,
                shutdown,
                thread: Some(thread),
            })
        }
    }

    impl Drop for MacOsGitMetadataWatcher {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            trigger_wake_event(self.kq_fd.raw());
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
            // `self.kq_fd` is dropped only after `handle.join()` completes.
        }
    }

    impl GitRootMonitor {
        fn new(
            kq: libc::c_int,
            root_dir: PathBuf,
            spec: &WatchSpec,
            stage: &'static str,
        ) -> Result<Self, AppError> {
            let (root_fd, root_id) = open_dir_evtonly(&root_dir).map_err(|err| {
                AppError::io(
                    stage,
                    format!(
                        "Failed to open Git metadata directory '{}': {err}",
                        root_dir.display()
                    ),
                    Some(root_dir.display().to_string()),
                )
            })?;
            register_vnode(kq, root_fd.raw(), DIR_VNODE_FFLAGS).map_err(|err| {
                AppError::io(
                    stage,
                    format!(
                        "Failed to watch Git metadata directory '{}': {err}",
                        root_dir.display()
                    ),
                    Some(root_dir.display().to_string()),
                )
            })?;

            let mut monitor = Self {
                root_dir,
                root_dir_fd: Some(root_fd),
                root_dir_identity: Some(root_id),
                root_files: HashMap::new(),
                gitquay_dir_fd: None,
                gitquay_dir_identity: None,
                gitquay_files: HashMap::new(),
                _refs_watcher: None,
                refs_dir_identity: None,
            };

            let empty_fired = HashSet::new();
            let root_fd_raw = monitor.root_dir_fd.as_ref().map(OwnedEventFd::raw);
            reconcile_watched_file_set(
                kq,
                root_fd_raw,
                &monitor.root_dir,
                spec.root_file_names,
                &mut monitor.root_files,
                &empty_fired,
                false,
                &spec.on_event,
            )?;

            // Attach `gitquay/` strictly relative to the verified `root_dir_fd` so a symlinked
            // `gitquay` is rejected atomically by `O_NOFOLLOW | O_DIRECTORY`.
            let gitquay_dir = monitor.root_dir.join("gitquay");
            if let Some(parent_fd) = root_fd_raw {
                match open_child_dir_evtonly(parent_fd, "gitquay") {
                    Ok((gq_fd, gq_id)) => {
                        register_vnode(kq, gq_fd.raw(), DIR_VNODE_FFLAGS).map_err(|err| {
                            AppError::io(
                                "project.watcher.watch_gitquay",
                                format!(
                                    "Failed to watch GitQuay metadata directory '{}': {err}",
                                    gitquay_dir.display()
                                ),
                                Some(gitquay_dir.display().to_string()),
                            )
                        })?;
                        let gq_fd_raw = gq_fd.raw();
                        monitor.gitquay_dir_fd = Some(gq_fd);
                        monitor.gitquay_dir_identity = Some(gq_id);
                        reconcile_watched_file_set(
                            kq,
                            Some(gq_fd_raw),
                            &gitquay_dir,
                            spec.gitquay_file_names,
                            &mut monitor.gitquay_files,
                            &empty_fired,
                            false,
                            &spec.on_event,
                        )?;
                    }
                    Err(err) if is_absent_or_non_real_dir_error(&err) => {}
                    Err(err) => {
                        return Err(AppError::io(
                            "project.watcher.watch_gitquay",
                            format!(
                                "Failed to open GitQuay metadata directory '{}': {err}",
                                gitquay_dir.display()
                            ),
                            Some(gitquay_dir.display().to_string()),
                        ));
                    }
                }

                let refs_dir = monitor.root_dir.join("refs");
                match child_dir_identity(parent_fd, "refs") {
                    Ok(Some(refs_id)) => {
                        let refs_watcher = spawn_refs_fsevent_watcher(&refs_dir, &spec.on_event)?;
                        monitor._refs_watcher = Some(refs_watcher);
                        monitor.refs_dir_identity = Some(refs_id);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        return Err(AppError::io(
                            "project.watcher.watch_refs",
                            format!(
                                "Failed to inspect Git refs directory '{}': {err}",
                                refs_dir.display()
                            ),
                            Some(refs_dir.display().to_string()),
                        ));
                    }
                }
            }

            Ok(monitor)
        }

        fn reconcile(&mut self, kq: libc::c_int, fired_fds: &HashSet<libc::c_int>, spec: &WatchSpec) {
            match path_dir_identity(&self.root_dir) {
                Ok(current_root_id) if current_root_id != self.root_dir_identity => {
                    self.root_dir_fd = None;
                    self.root_dir_identity = None;
                    if current_root_id.is_some() {
                        match open_dir_evtonly(&self.root_dir).and_then(|(fd, id)| {
                            register_vnode(kq, fd.raw(), DIR_VNODE_FFLAGS).map(|()| (fd, id))
                        }) {
                            Ok((fd, actual_id)) => {
                                self.root_dir_fd = Some(fd);
                                self.root_dir_identity = Some(actual_id);
                            }
                            Err(err) if is_absent_or_non_real_dir_error(&err) => {}
                            Err(err) => {
                                (spec.on_event)(PlatformFsEvent::Error(AppError::io(
                                    "project.watcher.watch_git_dir",
                                    format!(
                                        "Failed to watch Git metadata directory '{}': {err}",
                                        self.root_dir.display()
                                    ),
                                    Some(self.root_dir.display().to_string()),
                                )));
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    (spec.on_event)(PlatformFsEvent::Error(AppError::io(
                        "project.watcher.watch_git_dir",
                        format!(
                            "Failed to inspect Git metadata directory '{}': {err}",
                            self.root_dir.display()
                        ),
                        Some(self.root_dir.display().to_string()),
                    )));
                }
            }

            let root_fd_raw = self.root_dir_fd.as_ref().map(OwnedEventFd::raw);
            let _ = reconcile_watched_file_set(
                kq,
                root_fd_raw,
                &self.root_dir,
                spec.root_file_names,
                &mut self.root_files,
                fired_fds,
                true,
                &spec.on_event,
            );

            let gitquay_dir = self.root_dir.join("gitquay");
            let current_gq_id = match root_fd_raw {
                Some(parent_fd) => match child_dir_identity(parent_fd, "gitquay") {
                    Ok(id) => id,
                    Err(err) => {
                        (spec.on_event)(PlatformFsEvent::Error(AppError::io(
                            "project.watcher.watch_gitquay",
                            format!(
                                "Failed to inspect GitQuay metadata directory '{}': {err}",
                                gitquay_dir.display()
                            ),
                            Some(gitquay_dir.display().to_string()),
                        )));
                        self.gitquay_dir_identity
                    }
                },
                None => None,
            };

            if current_gq_id != self.gitquay_dir_identity {
                // Drop stale descriptor and clear recorded identity BEFORE attempting registration
                // so a failed registration stays eligible for retry on the next reconcile.
                self.gitquay_dir_fd = None;
                self.gitquay_dir_identity = None;
                if let (Some(parent_fd), Some(_)) = (root_fd_raw, current_gq_id) {
                    match open_child_dir_evtonly(parent_fd, "gitquay").and_then(|(fd, id)| {
                        register_vnode(kq, fd.raw(), DIR_VNODE_FFLAGS).map(|()| (fd, id))
                    }) {
                        Ok((fd, actual_id)) => {
                            self.gitquay_dir_fd = Some(fd);
                            self.gitquay_dir_identity = Some(actual_id);
                        }
                        Err(err) if is_absent_or_non_real_dir_error(&err) => {}
                        Err(err) => {
                            (spec.on_event)(PlatformFsEvent::Error(AppError::io(
                                "project.watcher.watch_gitquay",
                                format!(
                                    "Failed to watch newly created GitQuay metadata directory '{}': {err}",
                                    gitquay_dir.display()
                                ),
                                Some(gitquay_dir.display().to_string()),
                            )));
                        }
                    }
                }
            }

            // Reconcile state files strictly relative to the verified `gitquay_dir_fd`.
            // When `gitquay` is missing or a symlink, `gitquay_dir_fd` is `None`, so no child
            // paths under the symlink target can ever be opened or watched.
            let gq_fd_raw = self.gitquay_dir_fd.as_ref().map(OwnedEventFd::raw);
            let _ = reconcile_watched_file_set(
                kq,
                gq_fd_raw,
                &gitquay_dir,
                spec.gitquay_file_names,
                &mut self.gitquay_files,
                fired_fds,
                true,
                &spec.on_event,
            );

            let refs_dir = self.root_dir.join("refs");
            let current_refs_id = match root_fd_raw {
                Some(parent_fd) => match child_dir_identity(parent_fd, "refs") {
                    Ok(id) => id,
                    Err(err) => {
                        (spec.on_event)(PlatformFsEvent::Error(AppError::io(
                            "project.watcher.watch_refs",
                            format!(
                                "Failed to inspect Git refs directory '{}': {err}",
                                refs_dir.display()
                            ),
                            Some(refs_dir.display().to_string()),
                        )));
                        self.refs_dir_identity
                    }
                },
                None => None,
            };

            if current_refs_id != self.refs_dir_identity {
                // Drop stale watcher and clear recorded identity BEFORE attempting registration
                // so a failed registration stays eligible for retry on the next reconcile.
                self._refs_watcher = None;
                self.refs_dir_identity = None;
                if let Some(new_refs_id) = current_refs_id {
                    match spawn_refs_fsevent_watcher(&refs_dir, &spec.on_event) {
                        Ok(watcher) => {
                            self._refs_watcher = Some(watcher);
                            self.refs_dir_identity = Some(new_refs_id);
                            // Scan any ref files written in the window between `mkdir refs`
                            // and `FSEventStreamStart`. Existing kqueue watches on `git_dir`
                            // and `gitquay/` are completely unaffected.
                            scan_real_files_recursive(&refs_dir, &spec.on_event);
                        }
                        Err(err) => {
                            (spec.on_event)(PlatformFsEvent::Error(err));
                        }
                    }
                }
            }
        }
    }

    fn run_kqueue_loop(
        kq: libc::c_int,
        mut monitors: Vec<GitRootMonitor>,
        spec: WatchSpec,
        shutdown: Arc<AtomicBool>,
    ) {
        let mut events: [libc::kevent; 32] = [libc::kevent {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        }; 32];

        while !shutdown.load(Ordering::SeqCst) {
            // SAFETY: `kq` is valid for the lifetime of this thread; `events` is a valid buffer.
            let n = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    std::ptr::null(),
                )
            };

            if shutdown.load(Ordering::SeqCst) {
                break;
            }

            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                (spec.on_event)(PlatformFsEvent::Error(AppError::platform(
                    "project.watcher.event",
                    format!("macOS kqueue wait failed: {err}"),
                )));
                break;
            }

            let count = n as usize;
            let mut fired_fds = HashSet::with_capacity(count);
            for ev in &events[..count] {
                let filter = ev.filter;
                let ident = ev.ident;
                if filter == libc::EVFILT_VNODE {
                    fired_fds.insert(ident as libc::c_int);
                }
            }

            if !fired_fds.is_empty() {
                for monitor in &mut monitors {
                    monitor.reconcile(kq, &fired_fds, &spec);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_watched_file_set(
        kq: libc::c_int,
        dir_fd: Option<libc::c_int>,
        dir_path: &Path,
        names: &[&'static str],
        tracked: &mut HashMap<&'static str, WatchedFileEntry>,
        fired_fds: &HashSet<libc::c_int>,
        emit_changes: bool,
        on_event: &EventCallback,
    ) -> Result<(), AppError> {
        let Some(verified_dir_fd) = dir_fd else {
            // Directory does not exist or failed real-directory verification (e.g., symlink).
            // Release any previously tracked FDs without opening anything under `dir_path`.
            if !tracked.is_empty() {
                let removed: Vec<&'static str> = tracked.keys().copied().collect();
                tracked.clear();
                if emit_changes {
                    for name in removed {
                        on_event(PlatformFsEvent::Path(dir_path.join(name)));
                    }
                }
            }
            return Ok(());
        };

        for &name in names {
            let full_path = dir_path.join(name);
            let current_fp = match child_file_fingerprint(verified_dir_fd, name) {
                Ok(fp) => fp,
                Err(err) => {
                    let app_err = AppError::io(
                        "project.watcher.watch_file",
                        format!(
                            "Failed to inspect Git metadata file '{}': {err}",
                            full_path.display()
                        ),
                        Some(full_path.display().to_string()),
                    );
                    if !emit_changes {
                        return Err(app_err);
                    }
                    on_event(PlatformFsEvent::Error(app_err));
                    continue;
                }
            };

            let prev_state = tracked
                .get(name)
                .map(|entry| (entry.fingerprint.clone(), fired_fds.contains(&entry.fd.raw())));

            match (prev_state, current_fp) {
                (None, None) => {}
                (Some(_), None) => {
                    tracked.remove(name);
                    if emit_changes {
                        on_event(PlatformFsEvent::Path(full_path));
                    }
                }
                (None, Some(_)) => {
                    attach_child_file_watch(
                        kq,
                        verified_dir_fd,
                        &full_path,
                        name,
                        tracked,
                        emit_changes,
                        on_event,
                    )?;
                    if emit_changes {
                        on_event(PlatformFsEvent::Path(full_path));
                    }
                }
                (Some((old_fp, fd_fired)), Some(new_fp)) => {
                    if old_fp.dev != new_fp.dev || old_fp.ino != new_fp.ino {
                        // Drop the old FD before opening the replacement inode so the kernel
                        // deregisters the old kevent cleanly.
                        tracked.remove(name);
                        attach_child_file_watch(
                            kq,
                            verified_dir_fd,
                            &full_path,
                            name,
                            tracked,
                            emit_changes,
                            on_event,
                        )?;
                        if emit_changes {
                            on_event(PlatformFsEvent::Path(full_path));
                        }
                    } else if old_fp != new_fp || fd_fired {
                        if let Some(entry) = tracked.get_mut(name) {
                            entry.fingerprint = new_fp;
                        }
                        if emit_changes {
                            on_event(PlatformFsEvent::Path(full_path));
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn attach_child_file_watch(
        kq: libc::c_int,
        verified_dir_fd: libc::c_int,
        full_path: &Path,
        name: &'static str,
        tracked: &mut HashMap<&'static str, WatchedFileEntry>,
        emit_errors_to_callback: bool,
        on_event: &EventCallback,
    ) -> Result<(), AppError> {
        match open_child_file_evtonly(verified_dir_fd, name).and_then(|(fd, fp)| {
            register_vnode(kq, fd.raw(), FILE_VNODE_FFLAGS).map(|()| (fd, fp))
        }) {
            Ok((fd, fp)) => {
                tracked.insert(
                    name,
                    WatchedFileEntry {
                        fd,
                        fingerprint: fp,
                    },
                );
                Ok(())
            }
            Err(err) if is_absent_or_non_regular_file_error(&err) => Ok(()),
            Err(err) => {
                // Keep `name` absent from `tracked` so subsequent reconciles retry registration.
                let app_err = AppError::io(
                    "project.watcher.watch_file",
                    format!(
                        "Failed to watch Git metadata file '{}': {err}",
                        full_path.display()
                    ),
                    Some(full_path.display().to_string()),
                );
                if !emit_errors_to_callback {
                    Err(app_err)
                } else {
                    on_event(PlatformFsEvent::Error(app_err));
                    Ok(())
                }
            }
        }
    }

    fn spawn_refs_fsevent_watcher(
        refs_dir: &Path,
        on_event: &EventCallback,
    ) -> Result<RecommendedWatcher, AppError> {
        let cb = Arc::clone(on_event);
        let mut watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| match res {
                Err(err) => {
                    cb(PlatformFsEvent::Error(AppError::platform(
                        "project.watcher.event",
                        format!("Filesystem watcher error: {err}"),
                    )));
                }
                Ok(event) => {
                    if event.need_rescan() {
                        cb(PlatformFsEvent::Rescan(
                            "OS filesystem watcher indicated events may have been dropped."
                                .to_string(),
                        ));
                    }
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    for path in event.paths {
                        cb(PlatformFsEvent::Path(path));
                    }
                }
            },
            NotifyConfig::default(),
        )
        .map_err(|err| {
            AppError::platform(
                "project.watcher.init",
                format!(
                    "Failed to initialize Git refs watcher for '{}': {err}",
                    refs_dir.display()
                ),
            )
        })?;

        watcher
            .watch(refs_dir, RecursiveMode::Recursive)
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

        Ok(watcher)
    }

    fn scan_real_files_recursive(dir: &Path, on_event: &EventCallback) {
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(child_meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if child_meta.file_type().is_symlink() {
                continue;
            }
            if child_meta.is_dir() {
                scan_real_files_recursive(&path, on_event);
            } else if child_meta.is_file() {
                on_event(PlatformFsEvent::Path(path));
            }
        }
    }

    fn is_absent_or_non_real_dir_error(err: &std::io::Error) -> bool {
        matches!(
            err.raw_os_error(),
            Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR)
        )
    }

    fn is_absent_or_non_regular_file_error(err: &std::io::Error) -> bool {
        matches!(
            err.raw_os_error(),
            Some(libc::ENOENT | libc::ELOOP | libc::EINVAL)
        )
    }

    fn fstat_fd(fd: libc::c_int) -> std::io::Result<libc::stat> {
        // SAFETY: `libc::stat` is a plain C struct where zero-initialization is valid.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` is a valid open file descriptor and `st` is writable.
        let rc = unsafe { libc::fstat(fd, &mut st) };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(st)
        }
    }

    fn fstatat_nofollow(dir_fd: libc::c_int, name: &str) -> std::io::Result<libc::stat> {
        let c_name = CString::new(name).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Entry name contains an interior NUL byte",
            )
        })?;
        // SAFETY: `libc::stat` is a plain C struct where zero-initialization is valid.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `dir_fd` is a verified open directory FD and `c_name` is a valid C string.
        let rc =
            unsafe { libc::fstatat(dir_fd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(st)
        }
    }

    fn path_dir_identity(path: &Path) -> std::io::Result<Option<DirIdentity>> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Path contains an interior NUL byte",
            )
        })?;
        // SAFETY: `libc::stat` is a plain C struct where zero-initialization is valid.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `c_path` is a valid NUL-terminated C string and `st` is writable.
        let rc = unsafe { libc::lstat(c_path.as_ptr(), &mut st) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if is_absent_or_non_real_dir_error(&err) {
                return Ok(None);
            }
            return Err(err);
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Ok(None);
        }
        Ok(Some(DirIdentity {
            dev: st.st_dev,
            ino: st.st_ino,
        }))
    }

    fn child_dir_identity(
        parent_fd: libc::c_int,
        name: &str,
    ) -> std::io::Result<Option<DirIdentity>> {
        match fstatat_nofollow(parent_fd, name) {
            Ok(st) => {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    Ok(None)
                } else {
                    Ok(Some(DirIdentity {
                        dev: st.st_dev,
                        ino: st.st_ino,
                    }))
                }
            }
            Err(err) if is_absent_or_non_real_dir_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn child_file_fingerprint(
        dir_fd: libc::c_int,
        name: &str,
    ) -> std::io::Result<Option<FileFingerprint>> {
        match fstatat_nofollow(dir_fd, name) {
            Ok(st) => {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
                    Ok(None)
                } else {
                    Ok(Some(fingerprint_from_stat(&st)))
                }
            }
            Err(err) if is_absent_or_non_regular_file_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn fingerprint_from_stat(st: &libc::stat) -> FileFingerprint {
        FileFingerprint {
            dev: st.st_dev,
            ino: st.st_ino,
            size: st.st_size,
            mtime_sec: st.st_mtime,
            mtime_nsec: st.st_mtime_nsec,
            ctime_sec: st.st_ctime,
            ctime_nsec: st.st_ctime_nsec,
        }
    }

    fn open_dir_evtonly(path: &Path) -> std::io::Result<(OwnedEventFd, DirIdentity)> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Path contains an interior NUL byte",
            )
        })?;
        // SAFETY: `c_path` is a valid NUL-terminated C string and `O_CREAT` is not set.
        let raw_fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_EVTONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY,
            )
        };
        if raw_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedEventFd::from_raw(raw_fd);
        let st = fstat_fd(fd.raw())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(std::io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        Ok((
            fd,
            DirIdentity {
                dev: st.st_dev,
                ino: st.st_ino,
            },
        ))
    }

    fn open_child_dir_evtonly(
        parent_fd: libc::c_int,
        name: &str,
    ) -> std::io::Result<(OwnedEventFd, DirIdentity)> {
        let c_name = CString::new(name).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Directory name contains an interior NUL byte",
            )
        })?;
        // SAFETY: `parent_fd` is a verified open directory FD and `c_name` is a valid C string.
        let raw_fd = unsafe {
            libc::openat(
                parent_fd,
                c_name.as_ptr(),
                libc::O_EVTONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY,
            )
        };
        if raw_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedEventFd::from_raw(raw_fd);
        let st = fstat_fd(fd.raw())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(std::io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        Ok((
            fd,
            DirIdentity {
                dev: st.st_dev,
                ino: st.st_ino,
            },
        ))
    }

    fn open_child_file_evtonly(
        dir_fd: libc::c_int,
        name: &str,
    ) -> std::io::Result<(OwnedEventFd, FileFingerprint)> {
        let c_name = CString::new(name).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "File name contains an interior NUL byte",
            )
        })?;
        // SAFETY: `dir_fd` is a verified open directory FD and `c_name` is a valid C string.
        let raw_fd = unsafe {
            libc::openat(
                dir_fd,
                c_name.as_ptr(),
                libc::O_EVTONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if raw_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedEventFd::from_raw(raw_fd);
        let st = fstat_fd(fd.raw())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok((fd, fingerprint_from_stat(&st)))
    }

    fn register_vnode(kq: libc::c_int, fd: libc::c_int, fflags: u32) -> std::io::Result<()> {
        let change = libc::kevent {
            ident: fd as libc::uintptr_t,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_CLEAR,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: `kq` is a valid kqueue FD and `change` points to one valid `kevent`.
        let rc = unsafe {
            libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null())
        };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn register_wake_event(kq: libc::c_int) -> std::io::Result<()> {
        let change = libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: `kq` is a valid kqueue FD and `change` points to one valid `kevent`.
        let rc = unsafe {
            libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null())
        };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn trigger_wake_event(kq: libc::c_int) {
        let change = libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: 0,
            fflags: libc::NOTE_TRIGGER,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: `kq` remains open until the kqueue thread is joined in `Drop`.
        unsafe {
            let _ = libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null());
        }
    }
}
