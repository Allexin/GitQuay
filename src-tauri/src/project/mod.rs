//! Per-project isolated state actors, dual-lane concurrency, debounced FS watcher,
//! and configurable background remote polling (`docs/SPECIFICATION.md` §3.2).

pub mod actor;
pub mod events;
pub mod manager;
pub mod poller;
pub mod watcher;

#[cfg(test)]
mod tests;

pub use actor::{MutationContentionPolicy, ProjectActorCore, PROJECT_EVENT_CHANNEL_CAPACITY};
pub use events::{BackgroundOperation, MutationOperation, ProjectEvent};
pub use manager::{
    ActiveProjectMutation, MutationAdmissionGuard, ProjectActor, ProjectActorConfig, ProjectHandle,
    ProjectManager,
};
pub use poller::{
    diff_remote_refs, parse_fetch_refspec, parse_ls_remote_output, poll_remote_once,
    validate_remote_name, FetchRefspec, FetchRefspecRules, ProjectRemotePoller, RefPattern,
    RemotePollConfig, RemotePollOutcome, DEFAULT_REMOTE_NAME,
};
pub use watcher::{
    classify_watched_path, collect_selective_watch_dirs, is_ignored_worktree_dir_name,
    is_real_dir, FsWatcherConfig, ProjectFsWatcher, WatchedPathKind, DEFAULT_FS_DEBOUNCE,
};
