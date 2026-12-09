//! Unit and real-repository integration tests for per-project dual-lane actors,
//! debounced FS watcher (including linked worktrees & selective registration),
//! and configurable remote polling (`ls-remote` -> `fetch` ref convergence).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, Notify};
use tokio::time::timeout;

use crate::config::AppSettings;
use crate::error::ErrorCategory;
use crate::git::{GitCommand, GitRunner};
use crate::project::*;
use crate::tx::preflight::GitDirs;

async fn resolve_test_git() -> GitRunner {
    GitRunner::resolve_default(None)
        .await
        .expect("system git >= 2.30 must be available for integration tests")
}

fn dummy_git_dirs(repo_root: &Path) -> GitDirs {
    let git_dir = repo_root.join(".git");
    GitDirs {
        git_dir: git_dir.clone(),
        git_common_dir: git_dir,
    }
}

async fn init_real_git_repo(git: &GitRunner, repo_path: &Path) {
    fs::create_dir_all(repo_path).expect("create repo dir");
    git.run(
        GitCommand::new("init")
            .cwd(repo_path)
            .args(["--initial-branch=main"]),
    )
    .await
    .expect("git init");
    fs::write(repo_path.join("README.md"), "init\n").expect("write README");
    git.run(GitCommand::new("add").cwd(repo_path).arg("README.md"))
        .await
        .expect("git add");
    git.run(
        GitCommand::new("commit")
            .cwd(repo_path)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Initial commit"]),
    )
    .await
    .expect("git commit");
}

async fn recv_matching_event<F>(
    rx: &mut broadcast::Receiver<ProjectEvent>,
    limit: Duration,
    mut predicate: F,
) -> ProjectEvent
where
    F: FnMut(&ProjectEvent) -> bool,
{
    timeout(limit, async {
        loop {
            match rx.recv().await {
                Ok(ev) if predicate(&ev) => return ev,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    panic!("project event channel closed before expected event arrived");
                }
            }
        }
    })
    .await
    .expect("timed out waiting for expected ProjectEvent")
}

#[tokio::test]
async fn dual_lane_enforces_exclusive_mutation_reject_and_serialize_policies() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-1", dir.path(), dummy_git_dirs(dir.path()));

    let entered_pull = Arc::new(Notify::new());
    let release_pull = Arc::new(Notify::new());

    let core_pull = Arc::clone(&core);
    let entered_clone = Arc::clone(&entered_pull);
    let release_clone = Arc::clone(&release_pull);
    let pull_task = tokio::spawn(async move {
        core_pull
            .run_mutation(
                MutationOperation::Pull,
                MutationContentionPolicy::Reject,
                move || async move {
                    entered_clone.notify_one();
                    release_clone.notified().await;
                    Ok("pull-done")
                },
            )
            .await
    });

    entered_pull.notified().await;
    assert!(core.is_mutation_active());
    assert_eq!(core.active_mutation(), Some(MutationOperation::Pull));

    // Concurrent mutation with Reject policy fails immediately with busy error.
    let err = core
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async { Ok::<(), _>(()) },
        )
        .await
        .expect_err("concurrent mutation must be rejected under Reject policy");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "project.mutation.busy");
    assert!(err.message.contains("Pull"));

    // Concurrent mutation with Serialize policy queues cleanly until Pull releases.
    let push_started = Arc::new(AtomicBool::new(false));
    let push_started_clone = Arc::clone(&push_started);
    let core_push = Arc::clone(&core);
    let push_task = tokio::spawn(async move {
        core_push
            .run_mutation(
                MutationOperation::Push,
                MutationContentionPolicy::Serialize,
                move || async move {
                    push_started_clone.store(true, Ordering::SeqCst);
                    Ok("push-done")
                },
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !push_started.load(Ordering::SeqCst),
        "serialized Push must wait until Pull finishes"
    );

    release_pull.notify_one();
    assert_eq!(pull_task.await.unwrap().unwrap(), "pull-done");
    assert_eq!(push_task.await.unwrap().unwrap(), "push-done");
    assert!(push_started.load(Ordering::SeqCst));
    assert!(!core.is_mutation_active());
    assert_eq!(core.active_mutation(), None);
}

#[tokio::test]
async fn mutation_cancels_running_background_ops_and_pauses_new_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-2", dir.path(), dummy_git_dirs(dir.path()));

    let bg1_started = Arc::new(Notify::new());
    let bg2_started = Arc::new(Notify::new());
    let bg_cancelled_count = Arc::new(AtomicUsize::new(0));

    let spawn_bg = |op: BackgroundOperation, started: Arc<Notify>| {
        let core = Arc::clone(&core);
        let cancelled = Arc::clone(&bg_cancelled_count);
        tokio::spawn(async move {
            core.run_background(op, move |token| async move {
                started.notify_one();
                token.cancelled().await;
                cancelled.fetch_add(1, Ordering::SeqCst);
                Err::<(), _>(crate::error::AppError::new(
                    ErrorCategory::Cancelled,
                    "test.bg.cancelled",
                    "Cancelled",
                    "cancelled by mutation",
                    crate::error::TechnicalDetails::default(),
                    Vec::new(),
                    true,
                ))
            })
            .await
        })
    };

    let bg1 = spawn_bg(BackgroundOperation::Status, Arc::clone(&bg1_started));
    let bg2 = spawn_bg(BackgroundOperation::Log, Arc::clone(&bg2_started));

    bg1_started.notified().await;
    bg2_started.notified().await;
    assert_eq!(core.active_background_count(), 2);

    let mutation_entered = Arc::new(Notify::new());
    let mutation_release = Arc::new(Notify::new());
    let core_mut = Arc::clone(&core);
    let entered_c = Arc::clone(&mutation_entered);
    let release_c = Arc::clone(&mutation_release);

    let mut_task = tokio::spawn(async move {
        let core_inner = Arc::clone(&core_mut);
        core_mut
            .run_mutation(
                MutationOperation::SwitchBranch,
                MutationContentionPolicy::Reject,
                move || async move {
                    // By the time the mutation body runs, all cancelled background ops must have exited.
                    assert_eq!(core_inner.active_background_count(), 0);
                    entered_c.notify_one();
                    release_c.notified().await;
                    Ok(())
                },
            )
            .await
    });

    mutation_entered.notified().await;
    assert_eq!(bg_cancelled_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        bg1.await.unwrap().unwrap_err().category,
        ErrorCategory::Cancelled
    );
    assert_eq!(
        bg2.await.unwrap().unwrap_err().category,
        ErrorCategory::Cancelled
    );

    // New background op while mutation is active must be paused/rejected immediately.
    let paused_err = core
        .run_background(BackgroundOperation::DiffPreview, |_tok| async { Ok(()) })
        .await
        .expect_err("background lane must be paused while mutation is active");
    assert_eq!(paused_err.category, ErrorCategory::Cancelled);

    mutation_release.notify_one();
    mut_task.await.unwrap().expect("mutation should succeed");

    // Once mutation finishes, background lane resumes cleanly.
    let res = core
        .run_background(BackgroundOperation::Status, |tok| async move {
            assert!(!tok.is_cancelled());
            Ok(42usize)
        })
        .await
        .expect("background op should succeed after mutation finishes");
    assert_eq!(res, 42);
}

#[tokio::test]
async fn close_drains_running_mutation_cancels_waiting_mutation_and_blocks_reopen_until_drained() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;

    let manager = Arc::new(ProjectManager::new());
    let make_cfg = || ProjectActorConfig {
        project_id: "proj-close".to_string(),
        repo_path: dir.path().to_path_buf(),
        git_dirs: None,
        git_runner: git.clone(),
        watcher: FsWatcherConfig {
            enabled: false,
            ..FsWatcherConfig::default()
        },
        poller: RemotePollConfig {
            enabled: false,
            ..RemotePollConfig::default()
        },
    };

    let handle = manager
        .open_project(make_cfg())
        .await
        .expect("open project");
    let mut events = handle.subscribe();

    let running_entered = Arc::new(Notify::new());
    let running_release = Arc::new(Notify::new());
    let running_done = Arc::new(AtomicBool::new(false));

    let h1 = handle.clone();
    let entered_c = Arc::clone(&running_entered);
    let release_c = Arc::clone(&running_release);
    let done_c = Arc::clone(&running_done);
    let running_mut = tokio::spawn(async move {
        h1.run_mutation(
            MutationOperation::Pull,
            MutationContentionPolicy::Reject,
            move || async move {
                entered_c.notify_one();
                release_c.notified().await;
                done_c.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
    });

    running_entered.notified().await;

    // Queue a second serialized mutation waiting behind Pull.
    let waiting_ran = Arc::new(AtomicBool::new(false));
    let waiting_ran_c = Arc::clone(&waiting_ran);
    let h2 = handle.clone();
    let waiting_mut = tokio::spawn(async move {
        h2.run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Serialize,
            move || async move {
                waiting_ran_c.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
    });

    tokio::time::sleep(Duration::from_millis(30)).await;

    // Start closing while Pull is still running and Commit is waiting.
    let mgr_close = Arc::clone(&manager);
    let close_task = tokio::spawn(async move { mgr_close.close_project("proj-close").await });

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !close_task.is_finished(),
        "close_project must wait until the running mutation drains"
    );

    // Reopening the same project while closing MUST be rejected so two mutation lanes can never
    // operate on the same checkout concurrently.
    let reopen_err = manager
        .open_project(make_cfg())
        .await
        .expect_err("reopen must be rejected while close is draining");
    assert_eq!(reopen_err.category, ErrorCategory::InvalidInput);

    // Release the running mutation.
    running_release.notify_one();
    running_mut.await.unwrap().expect("running mutation completes");

    // Waiting mutation MUST be cancelled and never execute its body.
    let wait_err = waiting_mut
        .await
        .unwrap()
        .expect_err("waiting mutation must be cancelled on shutdown");
    assert_eq!(wait_err.category, ErrorCategory::Cancelled);
    assert!(!waiting_ran.load(Ordering::SeqCst));

    // Close finishes AFTER running mutation drained and emits ProjectClosed.
    assert!(close_task.await.unwrap());
    assert!(running_done.load(Ordering::SeqCst));
    let closed = recv_matching_event(&mut events, Duration::from_secs(3), |e| {
        matches!(e, ProjectEvent::ProjectClosed { .. })
    })
    .await;
    assert_eq!(
        closed,
        ProjectEvent::ProjectClosed {
            project_id: "proj-close".to_string()
        }
    );

    // Now reopening succeeds cleanly.
    let reopened = manager
        .open_project(make_cfg())
        .await
        .expect("reopen after close should succeed");
    assert_eq!(reopened.project_id(), "proj-close");
    manager.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multithreaded_fs_notifications_never_emit_during_mutation_and_never_lose_refreshes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-race", dir.path(), dummy_git_dirs(dir.path()));
    let mut rx = core.subscribe();

    let total_paths = 60usize;
    let collector = tokio::spawn(async move {
        let mut inside_mutation = false;
        let mut seen_paths = BTreeSet::new();
        loop {
            match rx.recv().await {
                Ok(ProjectEvent::MutationStarted { .. }) => {
                    inside_mutation = true;
                }
                Ok(ProjectEvent::MutationFinished { .. }) => {
                    inside_mutation = false;
                }
                Ok(ProjectEvent::FsChanged { changed_paths, .. }) => {
                    assert!(
                        !inside_mutation,
                        "FsChanged must NEVER be emitted between MutationStarted and MutationFinished"
                    );
                    for p in changed_paths {
                        seen_paths.insert(p);
                    }
                    if seen_paths.len() == total_paths {
                        break;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    panic!("collector lagged by {n} events");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
        seen_paths
    });

    // Concurrently hammer rapid mutations and FS notifications from separate tasks.
    let core_mut = Arc::clone(&core);
    let mut_hammer = tokio::spawn(async move {
        for _ in 0..30 {
            core_mut
                .run_mutation(
                    MutationOperation::Commit,
                    MutationContentionPolicy::Serialize,
                    || async {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        Ok(())
                    },
                )
                .await
                .expect("mutation succeeds");
            tokio::task::yield_now().await;
        }
    });

    let core_fs = Arc::clone(&core);
    let fs_hammer = tokio::spawn(async move {
        for i in 0..total_paths {
            core_fs.notify_fs_changes(vec![format!("file_{i}.txt")], false);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });

    mut_hammer.await.unwrap();
    fs_hammer.await.unwrap();

    let seen = timeout(Duration::from_secs(5), collector)
        .await
        .expect("all FS notifications must be delivered without loss")
        .unwrap();
    assert_eq!(seen.len(), total_paths);
}

async fn collect_fs_changed_paths_until<F>(
    rx: &mut broadcast::Receiver<ProjectEvent>,
    limit: Duration,
    mut satisfied: F,
) -> BTreeSet<String>
where
    F: FnMut(&BTreeSet<String>) -> bool,
{
    let mut seen = BTreeSet::new();
    let res = timeout(limit, async {
        loop {
            match rx.recv().await {
                Ok(ProjectEvent::FsChanged {
                    changed_paths,
                    git_metadata_changed,
                    ..
                }) => {
                    assert!(
                        git_metadata_changed,
                        "expected git_metadata_changed: true for FsChanged({changed_paths:?})"
                    );
                    for p in changed_paths {
                        seen.insert(p);
                    }
                    if satisfied(&seen) {
                        return;
                    }
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    panic!(
                        "project event channel closed before expected FsChanged paths arrived; seen={seen:?}"
                    );
                }
            }
        }
    })
    .await;
    assert!(
        res.is_ok(),
        "timed out waiting for expected FsChanged paths; seen={seen:?}"
    );
    seen
}

async fn assert_no_fs_changed(
    rx: &mut broadcast::Receiver<ProjectEvent>,
    window: Duration,
    context: &str,
) {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Ok(ev @ ProjectEvent::FsChanged { .. })) => {
                panic!("unexpected FsChanged during {context}: {ev:?}");
            }
            Ok(Ok(_)) => continue,
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => return,
            Err(_) => return,
        }
    }
}

#[test]
fn fs_watcher_path_filter_and_selective_watch_dirs_watch_only_git_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("worktree");
    let git_dir = dir.path().join("main/.git/worktrees/worktree");
    let git_common_dir = dir.path().join("main/.git");

    fs::create_dir_all(repo.join("Source")).unwrap();
    fs::create_dir_all(repo.join("Intermediate/Build")).unwrap();
    fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::create_dir_all(git_dir.join("gitquay/raw/tx-1")).unwrap();
    fs::create_dir_all(git_common_dir.join("refs/heads")).unwrap();
    fs::create_dir_all(git_common_dir.join("objects/ab")).unwrap();
    fs::create_dir_all(git_common_dir.join("logs/refs/heads")).unwrap();
    fs::create_dir_all(git_common_dir.join("lfs/objects/ab")).unwrap();

    // Watched Git metadata paths (per-worktree git_dir & shared git_common_dir).
    assert_eq!(
        classify_watched_path(&repo, &git_dir, &git_common_dir, &git_dir.join("HEAD")),
        Some(WatchedPathKind::GitMetadata(".git/HEAD".to_string()))
    );
    assert_eq!(
        classify_watched_path(&repo, &git_dir, &git_common_dir, &git_dir.join("index")),
        Some(WatchedPathKind::GitMetadata(".git/index".to_string()))
    );
    assert_eq!(
        classify_watched_path(
            &repo,
            &git_dir,
            &git_common_dir,
            &git_common_dir.join("packed-refs")
        ),
        Some(WatchedPathKind::GitMetadata(".git/packed-refs".to_string()))
    );
    for state_file in ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "FETCH_HEAD"] {
        assert_eq!(
            classify_watched_path(&repo, &git_dir, &git_common_dir, &git_dir.join(state_file)),
            Some(WatchedPathKind::GitMetadata(format!(".git/{state_file}")))
        );
    }
    assert_eq!(
        classify_watched_path(
            &repo,
            &git_dir,
            &git_common_dir,
            &git_common_dir.join("refs/heads/main")
        ),
        Some(WatchedPathKind::GitMetadata(
            ".git/refs/heads/main".to_string()
        ))
    );
    for gq_file in [
        "transaction.json",
        "state.json",
        "ignore",
        "config.cached.json",
    ] {
        assert_eq!(
            classify_watched_path(
                &repo,
                &git_dir,
                &git_common_dir,
                &git_dir.join("gitquay").join(gq_file)
            ),
            Some(WatchedPathKind::GitMetadata(format!(
                ".git/gitquay/{gq_file}"
            )))
        );
    }

    // All working-tree files and internal Git/GitQuay noise/lock/temp files must be ignored.
    for ignored in [
        repo.join("README.md"),
        repo.join("Source/Main.cpp"),
        repo.join("Intermediate/Build/foo.obj"),
        repo.join("node_modules/pkg/index.js"),
        repo.join("target/debug/app"),
        git_common_dir.join("objects/ab/cdef1234"),
        git_common_dir.join("logs/refs/heads/main"),
        git_common_dir.join("lfs/objects/ab/cdef1234"),
        git_dir.join("index.lock"),
        git_dir.join("HEAD.lock"),
        git_common_dir.join("packed-refs.lock"),
        git_common_dir.join("refs/heads/main.lock"),
        git_dir.join("gitquay/tmp_index"),
        git_dir.join("gitquay/.state.json.123.1.tmp"),
        git_dir.join("gitquay/raw/tx-1/0.bin"),
    ] {
        assert_eq!(
            classify_watched_path(&repo, &git_dir, &git_common_dir, &ignored),
            None,
            "expected '{}' to be ignored",
            ignored.display()
        );
    }

    // Selective directory watch list includes ONLY `.git` metadata directories
    // (never `repo_root` or any working-tree subdirectory, and never `objects`/`logs`/`lfs`/`raw`).
    let watched_dirs = collect_selective_watch_dirs(&repo, &git_dir, &git_common_dir);
    assert!(!watched_dirs.contains(&repo));
    assert!(!watched_dirs.iter().any(|p| p.starts_with(&repo)));
    assert!(watched_dirs.contains(&git_dir));
    assert!(watched_dirs.contains(&git_dir.join("gitquay")));
    assert!(watched_dirs.contains(&git_common_dir));
    assert!(watched_dirs.contains(&git_common_dir.join("refs")));
    assert!(watched_dirs.contains(&git_common_dir.join("refs/heads")));

    assert!(!watched_dirs.iter().any(|p| p.ends_with("Intermediate")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("node_modules")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("target")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("objects")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("logs")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("lfs")));
    assert!(!watched_dirs.iter().any(|p| p.ends_with("raw")));
}

#[tokio::test]
async fn debounced_fs_watcher_ignores_worktree_watches_git_metadata_and_defers_during_mutation() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_root = dir.path().to_path_buf();
    init_real_git_repo(&git, &repo_root).await;
    fs::create_dir_all(repo_root.join("Source")).expect("create Source dir");
    fs::create_dir_all(repo_root.join("Intermediate")).expect("create Intermediate dir");
    let git_dir = repo_root.join(".git");
    // Ensure `.git/gitquay` does not exist yet so we also verify dynamic watch attachment.
    assert!(!git_dir.join("gitquay").exists());

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-watch".to_string(),
            repo_path: repo_root.clone(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(120),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open project with watcher");

    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 1. Working-tree edits & creations must NOT emit FsChanged.
    fs::write(repo_root.join("alpha.txt"), "hello").expect("write alpha");
    fs::write(repo_root.join("Source/Main.cpp"), "int main() {}").expect("write Source/Main.cpp");
    fs::write(repo_root.join("Intermediate/ignored.obj"), "noise").expect("write ignored");
    assert_no_fs_changed(&mut events, Duration::from_millis(300), "working-tree writes").await;

    // 2. Ignored `.git` internals (objects, logs, lfs, lock files) must NOT emit FsChanged.
    fs::create_dir_all(git_dir.join("objects/ff")).expect("create objects subdir");
    fs::write(git_dir.join("objects/ff/deadbeef"), "obj").expect("write object");
    fs::create_dir_all(git_dir.join("logs")).expect("create logs dir");
    fs::write(git_dir.join("logs/custom.log"), "log").expect("write log");
    fs::create_dir_all(git_dir.join("lfs/objects/aa")).expect("create lfs dir");
    fs::write(git_dir.join("lfs/objects/aa/blob.bin"), "lfs").expect("write lfs");
    fs::write(git_dir.join("index.lock"), "lock").expect("write index.lock");
    fs::remove_file(git_dir.join("index.lock")).expect("remove index.lock");
    assert_no_fs_changed(&mut events, Duration::from_millis(300), "ignored git internals").await;

    // 3. Rapid Git metadata updates coalesce into a single FsChanged event with git_metadata_changed: true.
    fs::write(git_dir.join("FETCH_HEAD"), "0000000000000000000000000000000000000000\n")
        .expect("write FETCH_HEAD");
    fs::write(git_dir.join("packed-refs"), "# pack-refs with: peeled fully-peeled sorted \n")
        .expect("write packed-refs");

    let ev = recv_matching_event(&mut events, Duration::from_secs(5), |e| {
        matches!(e, ProjectEvent::FsChanged { .. })
    })
    .await;
    if let ProjectEvent::FsChanged {
        project_id,
        changed_paths,
        git_metadata_changed,
    } = ev
    {
        assert_eq!(project_id, "proj-watch");
        assert!(git_metadata_changed);
        assert!(
            changed_paths.iter().any(|p| p == ".git/FETCH_HEAD")
                && changed_paths.iter().any(|p| p == ".git/packed-refs"),
            "expected BOTH .git/FETCH_HEAD and .git/packed-refs coalesced, got {changed_paths:?}"
        );
    }

    // 4. Staging & branching via real Git updates `.git/index`, `.git/HEAD`, and `.git/refs/heads/*`.
    git.add_paths(&repo_root, ["alpha.txt"], None)
        .await
        .expect("git add");
    let index_seen = collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
        seen.contains(".git/index")
    })
    .await;
    assert!(index_seen.contains(".git/index"));

    git.run(
        GitCommand::new("checkout")
            .cwd(&repo_root)
            .args(["-b", "feature/watch-test"]),
    )
    .await
    .expect("git checkout -b");
    let checkout_seen =
        collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
            seen.contains(".git/HEAD") && seen.contains(".git/refs/heads/feature/watch-test")
        })
        .await;
    assert!(
        checkout_seen.contains(".git/HEAD"),
        "expected exact .git/HEAD in {checkout_seen:?}"
    );
    assert!(
        checkout_seen.contains(".git/refs/heads/feature/watch-test"),
        "expected exact .git/refs/heads/feature/watch-test in {checkout_seen:?}"
    );
    tokio::time::sleep(Duration::from_millis(160)).await;
    while events.try_recv().is_ok() {}

    // 5. Dynamically creating `.git/gitquay` after watcher start attaches watching so
    //    `transaction.json` emits FsChanged while `.git/gitquay/raw/*` remains ignored.
    fs::create_dir_all(git_dir.join("gitquay/raw/tx-1")).expect("create gitquay/raw");
    fs::write(git_dir.join("gitquay/raw/tx-1/0.bin"), "backup").expect("write raw backup");
    assert_no_fs_changed(&mut events, Duration::from_millis(260), "gitquay/raw writes").await;

    fs::write(git_dir.join("gitquay/transaction.json"), r#"{"id":"tx-1"}"#)
        .expect("write transaction.json");
    let tx_ev = recv_matching_event(&mut events, Duration::from_secs(5), |e| {
        matches!(
            e,
            ProjectEvent::FsChanged {
                git_metadata_changed: true,
                ..
            }
        )
    })
    .await;
    if let ProjectEvent::FsChanged { changed_paths, .. } = tx_ev {
        assert!(
            changed_paths
                .iter()
                .any(|p| p == ".git/gitquay/transaction.json"),
            "expected .git/gitquay/transaction.json in {changed_paths:?}"
        );
    }

    // 6. Git metadata changes during an active mutation are deferred until the mutation completes.
    let mutation_entered = Arc::new(Notify::new());
    let mutation_release = Arc::new(Notify::new());
    let h_mut = handle.clone();
    let entered_c = Arc::clone(&mutation_entered);
    let release_c = Arc::clone(&mutation_release);

    let mut_task = tokio::spawn(async move {
        h_mut
            .run_mutation(
                MutationOperation::Commit,
                MutationContentionPolicy::Reject,
                move || async move {
                    entered_c.notify_one();
                    release_c.notified().await;
                    Ok(())
                },
            )
            .await
    });

    mutation_entered.notified().await;
    while events.try_recv().is_ok() {}

    fs::write(git_dir.join("gitquay/state.json"), r#"{"ok":true}"#)
        .expect("write state.json during mutation");
    assert_no_fs_changed(
        &mut events,
        Duration::from_millis(260),
        "active mutation deferral",
    )
    .await;

    mutation_release.notify_one();
    mut_task.await.unwrap().expect("mutation succeeds");

    let deferred_ev = recv_matching_event(&mut events, Duration::from_secs(5), |e| {
        matches!(e, ProjectEvent::FsChanged { .. })
    })
    .await;
    if let ProjectEvent::FsChanged {
        changed_paths,
        git_metadata_changed,
        ..
    } = deferred_ev
    {
        assert!(git_metadata_changed);
        assert!(
            changed_paths.iter().any(|p| p == ".git/gitquay/state.json"),
            "expected deferred .git/gitquay/state.json in {changed_paths:?}"
        );
    }

    assert!(manager.close_project("proj-watch").await);
}

#[tokio::test]
async fn linked_worktree_watcher_detects_shared_common_dir_ref_updates() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let main_repo = dir.path().join("main_repo");
    let linked_wt = dir.path().join("linked_wt");

    init_real_git_repo(&git, &main_repo).await;
    git.run(
        GitCommand::new("worktree")
            .cwd(&main_repo)
            .args(["add", "-b", "wt-branch", linked_wt.to_str().unwrap()]),
    )
    .await
    .expect("git worktree add");

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-wt".to_string(),
            repo_path: linked_wt.clone(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(60),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open linked worktree project");

    // Verify per-worktree git_dir differs from shared git_common_dir.
    assert_ne!(handle.git_dir(), handle.git_common_dir());

    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Working-tree edits inside the linked worktree must NOT emit FsChanged.
    fs::write(linked_wt.join("local_edit.txt"), "worktree edit").expect("write worktree file");
    assert_no_fs_changed(
        &mut events,
        Duration::from_millis(240),
        "linked worktree working-tree write",
    )
    .await;

    // Create a new branch in the main repo -> updates shared `git_common_dir/refs/heads/shared-feature`.
    git.run(
        GitCommand::new("branch")
            .cwd(&main_repo)
            .arg("shared-feature"),
    )
    .await
    .expect("create shared branch");

    let shared_seen =
        collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
            seen.contains(".git/refs/heads/shared-feature")
        })
        .await;
    assert!(
        shared_seen.contains(".git/refs/heads/shared-feature"),
        "expected exact .git/refs/heads/shared-feature in {shared_seen:?}"
    );

    // Creating per-worktree `git_dir/gitquay/transaction.json` dynamically attaches watching.
    let wt_gitquay = handle.git_dir().join("gitquay");
    fs::create_dir_all(&wt_gitquay).expect("create linked worktree gitquay dir");
    fs::write(wt_gitquay.join("transaction.json"), r#"{"id":"wt-tx"}"#)
        .expect("write linked worktree transaction.json");
    let tx_seen = collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
        seen.contains(".git/gitquay/transaction.json")
    })
    .await;
    assert!(
        tx_seen.contains(".git/gitquay/transaction.json"),
        "expected linked worktree .git/gitquay/transaction.json in {tx_seen:?}"
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn fs_watcher_dynamically_attaches_missing_refs_root_and_detects_subsequent_ref_updates() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_root = dir.path().to_path_buf();
    init_real_git_repo(&git, &repo_root).await;

    // Pack all refs and remove `.git/refs` BEFORE starting the watcher so the `refs/` root
    // does not exist at initial watch registration time.
    git.run(GitCommand::new("pack-refs").cwd(&repo_root).arg("--all"))
        .await
        .expect("git pack-refs --all");
    let git_dir = repo_root.join(".git");
    let refs_dir = git_dir.join("refs");
    fs::remove_dir_all(&refs_dir).expect("remove .git/refs before watcher start");
    assert!(!refs_dir.exists());

    let core = ProjectActorCore::new("proj-missing-refs", &repo_root, dummy_git_dirs(&repo_root));
    let mut events = core.subscribe();
    let watcher = ProjectFsWatcher::spawn(
        Arc::clone(&core),
        FsWatcherConfig {
            enabled: true,
            debounce: Duration::from_millis(60),
        },
    )
    .expect("spawn watcher when .git/refs is missing");
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 1. Create the missing `.git/refs/heads` directory first, wait for dynamic attachment,
    //    and drain any directory-creation event so the subsequent ref update is tested cleanly.
    fs::create_dir_all(refs_dir.join("heads")).expect("create .git/refs/heads");
    tokio::time::sleep(Duration::from_millis(200)).await;
    while events.try_recv().is_ok() {}

    // 2. Perform a separate ref update inside the newly attached `refs/` tree and assert the
    //    exact ref file path is observed.
    let head_oid_out = git
        .run(GitCommand::new("rev-parse").cwd(&repo_root).arg("HEAD"))
        .await
        .expect("rev-parse HEAD");
    let head_oid = String::from_utf8(head_oid_out.stdout)
        .expect("rev-parse HEAD utf8")
        .trim()
        .to_string();
    fs::write(refs_dir.join("heads/late-branch"), format!("{head_oid}\n"))
        .expect("write .git/refs/heads/late-branch");

    let late_seen = collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
        seen.contains(".git/refs/heads/late-branch")
    })
    .await;
    assert!(
        late_seen.contains(".git/refs/heads/late-branch"),
        "expected exact .git/refs/heads/late-branch in {late_seen:?}"
    );

    // 3. Also verify a nested ref subdir created afterward AND an existing root metadata file
    //    update both continue to emit exact events without gaps.
    git.run(
        GitCommand::new("branch")
            .cwd(&repo_root)
            .arg("nested/deep-branch"),
    )
    .await
    .expect("create nested/deep-branch");
    fs::write(git_dir.join("FETCH_HEAD"), format!("{head_oid}\n")).expect("write FETCH_HEAD");

    let post_seen = collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
        seen.contains(".git/refs/heads/nested/deep-branch") && seen.contains(".git/FETCH_HEAD")
    })
    .await;
    assert!(post_seen.contains(".git/refs/heads/nested/deep-branch"));
    assert!(post_seen.contains(".git/FETCH_HEAD"));

    core.signal_shutdown();
    watcher.join().await;
}

#[test]
fn ls_remote_parser_refspec_and_remote_validation_work_correctly() {
    let sample = "\
1111111111111111111111111111111111111111\trefs/heads/main
2222222222222222222222222222222222222222\trefs/heads/feature/a
3333333333333333333333333333333333333333\trefs/tags/v1.0
4444444444444444444444444444444444444444\trefs/tags/v1.0^{}
";
    let parsed = parse_ls_remote_output(sample);
    assert_eq!(parsed.len(), 3);
    assert!(!parsed.contains_key("refs/tags/v1.0^{}"));

    let spec = parse_fetch_refspec("+refs/heads/*:refs/remotes/origin/*").unwrap();
    assert_eq!(
        spec.map_remote_ref("refs/heads/main").as_deref(),
        Some("refs/remotes/origin/main")
    );
    assert_eq!(spec.dst_for_each_ref_pattern(), "refs/remotes/origin");

    // Option-injection remote names must be rejected.
    for bad in ["--upload-pack=evil", "-v", "", "origin bad", "a..b"] {
        let err = validate_remote_name(bad, "project.poll.remote")
            .expect_err(&format!("expected '{bad}' to be rejected"));
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    let mut next: BTreeMap<String, String> = parsed.clone();
    next.insert(
        "refs/heads/main".to_string(),
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
    );
    next.remove("refs/heads/feature/a");
    let diff = diff_remote_refs(&parsed, &next);
    assert_eq!(
        diff,
        vec![
            "refs/heads/feature/a".to_string(),
            "refs/heads/main".to_string(),
        ]
    );
}

#[tokio::test]
async fn remote_polling_converges_after_remote_rollback_and_honors_custom_refspec() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    // 1. Initialize bare remote + initial commit B via work_b.
    fs::create_dir_all(&bare_path).expect("create bare dir");
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .expect("init bare remote");

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .expect("clone work_b");

    fs::write(work_b.join("README.md"), "commit B\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Commit B"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();
    let oid_b = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();

    // Clone work_a and configure a custom fetch refspec (`+refs/heads/main:refs/remotes/origin/custom-main`).
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "remote.origin.fetch",
                "+refs/heads/main:refs/remotes/origin/custom-main",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-converge", &work_a, dirs_a);

    // First poll sees custom-main doesn't exist yet -> fetches commit B into refs/remotes/origin/custom-main.
    let out1 = poll_remote_once(&core, &git, "origin")
        .await
        .expect("first poll should fetch into custom refspec");
    assert!(out1.changed);
    assert!(out1.fetched);
    let local_after_1 = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/custom-main"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    assert_eq!(local_after_1, oid_b);

    // Push commit C to remote and fetch it, then force-push remote BACK to commit B
    // (simulating B -> C fetched -> remote returns to B).
    fs::write(work_b.join("README.md"), "commit C\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Commit C"]),
    )
    .await
    .unwrap();
    git.run(GitCommand::new("push").cwd(&work_b).args(["origin", "HEAD:main"]))
        .await
        .unwrap();
    let oid_c = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();

    // Poll fetches C.
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out2.fetched);
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/custom-main"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_c
    );

    // Force-reset remote main BACK to B.
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["--force", "origin", &format!("{oid_b}:refs/heads/main")]),
    )
    .await
    .unwrap();

    // Next poll reconciles against actual local tracking ref (C != B) and MUST fetch B!
    let out3 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(
        out3.changed && out3.fetched,
        "poller must reconcile against actual tracking refs and converge back to B"
    );
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/custom-main"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_b
    );
}

#[tokio::test]
async fn persisted_poll_interval_zero_disables_polling_at_project_startup() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;

    let settings = AppSettings {
        remote_poll_interval_secs: 0,
        ..AppSettings::default()
    };
    let poll_cfg = RemotePollConfig::from_app_settings(&settings, "origin");
    assert!(!poll_cfg.is_active());

    let manager = ProjectManager::new();
    let handle = manager
        .open_project_with_settings("proj-nopoll", dir.path(), git, &settings)
        .await
        .expect("open project with poll interval 0");
    assert!(
        !handle.has_poller(),
        "poller must NOT be spawned when remote_poll_interval_secs == 0"
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn aborted_close_future_still_drains_and_releases_reservation() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;

    let manager = Arc::new(ProjectManager::new());
    let make_cfg = || ProjectActorConfig {
        project_id: "proj-abort".to_string(),
        repo_path: dir.path().to_path_buf(),
        git_dirs: None,
        git_runner: git.clone(),
        watcher: FsWatcherConfig {
            enabled: false,
            ..FsWatcherConfig::default()
        },
        poller: RemotePollConfig {
            enabled: false,
            ..RemotePollConfig::default()
        },
    };

    let handle = manager.open_project(make_cfg()).await.expect("open");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let h = handle.clone();
    let e_c = Arc::clone(&entered);
    let r_c = Arc::clone(&release);
    let mut_task = tokio::spawn(async move {
        h.run_mutation(
            MutationOperation::Pull,
            MutationContentionPolicy::Reject,
            move || async move {
                e_c.notify_one();
                r_c.notified().await;
                Ok(())
            },
        )
        .await
    });
    entered.notified().await;

    // Start close_project and ABORT the caller's future while the mutation is still running.
    let mgr_c = Arc::clone(&manager);
    let close_task = tokio::spawn(async move { mgr_c.close_project("proj-abort").await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    close_task.abort();
    let _ = close_task.await;

    // Release the mutation; the detached teardown must finish draining and free the slot.
    release.notify_one();
    mut_task.await.unwrap().expect("mutation completes");

    // `shutdown_all` waits for any in-flight Closing slot to settle cleanly.
    manager.shutdown_all().await;

    // Reopening must now succeed (no permanent leaked reservation).
    let reopened = manager
        .open_project(make_cfg())
        .await
        .expect("reopen after aborted close must succeed");
    assert_eq!(reopened.project_id(), "proj-abort");
    manager.shutdown_all().await;
}

#[tokio::test]
async fn opening_repo_root_and_subdirectory_under_different_ids_is_rejected() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;
    let sub_dir = dir.path().join("src/nested");
    fs::create_dir_all(&sub_dir).expect("create nested subdir");

    let manager = ProjectManager::new();
    let _root = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-root".to_string(),
            repo_path: dir.path().to_path_buf(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open repo root");

    let err = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-sub".to_string(),
            repo_path: sub_dir,
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect_err("opening a subdirectory of an already-open worktree must be rejected");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    manager.shutdown_all().await;
}

#[test]
fn project_actor_start_checks_runtime_before_git_resolution_without_panicking() {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    let dir = tempfile::tempdir().expect("tempdir");
    let mut fut = Box::pin(ProjectActor::start(ProjectActorConfig {
        project_id: "proj-nort-actor".to_string(),
        repo_path: dir.path().to_path_buf(),
        git_dirs: None,
        git_runner: GitRunner::new("git"),
        watcher: FsWatcherConfig::default(),
        poller: RemotePollConfig::default(),
    }));

    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match Pin::as_mut(&mut fut).poll(&mut cx) {
        Poll::Ready(Err(err)) => {
            assert_eq!(err.category, ErrorCategory::Platform);
            assert_eq!(err.stage, "project.runtime.missing");
        }
        other => panic!("expected immediate Ready(Err(project.runtime.missing)), got {other:?}"),
    }
}

#[tokio::test]
async fn project_actor_start_rejects_invalid_poller_remote_without_leaking_watcher() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;

    let err = ProjectActor::start(ProjectActorConfig {
        project_id: "proj-bad-remote".to_string(),
        repo_path: dir.path().to_path_buf(),
        git_dirs: None,
        git_runner: git,
        watcher: FsWatcherConfig {
            enabled: true,
            debounce: Duration::from_millis(50),
        },
        poller: RemotePollConfig {
            enabled: true,
            interval: Duration::from_secs(10),
            remote: "--upload-pack=evil".to_string(),
            poll_immediately: false,
        },
    })
    .await
    .expect_err("invalid poller remote must fail startup cleanly");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "project.poll.remote");
}

#[tokio::test]
async fn fs_watcher_ignores_directory_moved_into_checkout_and_edits_in_worktree() {
    let git = resolve_test_git().await;
    let outer = tempfile::tempdir().expect("outer tempdir");
    let repo_root = outer.path().join("repo");
    let external_dir = outer.path().join("external_folder");
    init_real_git_repo(&git, &repo_root).await;
    fs::create_dir_all(&external_dir).expect("create external folder");
    fs::write(external_dir.join("notes.txt"), "before move").expect("write notes");

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-move".to_string(),
            repo_path: repo_root.clone(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(60),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open project");

    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Move the external directory into the working tree and edit files inside it ->
    // working-tree watching is disabled so no FsChanged event may fire.
    let moved_dir = repo_root.join("moved_folder");
    fs::rename(&external_dir, &moved_dir).expect("move directory into checkout");
    fs::write(moved_dir.join("notes.txt"), "after move edit").expect("edit inside moved dir");
    assert_no_fs_changed(
        &mut events,
        Duration::from_millis(260),
        "moving and editing directory inside working tree",
    )
    .await;

    // Staging that file updates `.git/index`, which MUST emit FsChanged with `git_metadata_changed: true`.
    git.add_paths(&repo_root, ["moved_folder/notes.txt"], None)
        .await
        .expect("git add moved file");
    let seen = collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
        seen.contains(".git/index")
    })
    .await;
    assert!(
        seen.contains(".git/index"),
        "expected .git/index in {seen:?}"
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn poller_honors_negative_refspecs_mid_wildcards_and_missing_fetch_config() {
    // 1. Unit check for negative exclusions, mid-refspec wildcards, and custom namespaces.
    let rules = FetchRefspecRules::parse_lines([
        "+refs/heads/*:refs/remotes/origin/*",
        "^refs/heads/private/*",
        "+refs/heads/rel-*/v1:refs/remotes/origin/releases/*/v1",
        "+refs/pull/*/head:refs/remotes/origin/pr/*",
    ]);
    assert!(rules.map_remote_ref("refs/heads/private/secret").is_empty());
    assert_eq!(
        rules.map_remote_ref("refs/heads/rel-2026/v1"),
        vec![
            "refs/remotes/origin/rel-2026/v1".to_string(),
            "refs/remotes/origin/releases/2026/v1".to_string(),
        ]
    );
    assert_eq!(
        rules.map_remote_ref("refs/pull/42/head"),
        vec!["refs/remotes/origin/pr/42".to_string()]
    );

    // 2. Real bare remote test: negative refspec prevents repeated fetches of excluded branches.
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "base\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Base"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();

    // Push an excluded branch `private/secret` to the bare remote and fetch it FIRST so
    // `refs/remotes/origin/private/secret` ALREADY exists locally before adding the exclusion.
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "HEAD:refs/heads/private/secret"]),
    )
    .await
    .unwrap();
    git.run(GitCommand::new("fetch").cwd(&work_a).arg("origin"))
        .await
        .unwrap();
    // Confirm the local tracking ref exists before adding the negative refspec.
    git.run(
        GitCommand::new("rev-parse")
            .cwd(&work_a)
            .args(["--verify", "refs/remotes/origin/private/secret"]),
    )
    .await
    .expect("private/secret tracking ref should exist before adding negative refspec");

    // Now add negative refspec excluding `refs/heads/private/*`.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--add", "remote.origin.fetch", "^refs/heads/private/*"]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-neg", &work_a, dirs_a);

    // Excluded branch (even when its tracking ref already exists locally!) must NOT trigger
    // repeated fetches on any poll cycle.
    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!out1.changed && !out1.fetched);
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!out2.changed && !out2.fetched);

    // 3. Unset `remote.origin.fetch` completely -> poller must NOT synthesize nonexistent mappings.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    let out3 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!out3.changed && !out3.fetched);
}

#[tokio::test]
async fn running_poller_fetches_on_short_interval_and_pauses_during_mutation() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "v1\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "v1"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-live-poll".to_string(),
            repo_path: work_a.clone(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: true,
                interval: Duration::from_millis(80),
                remote: "origin".to_string(),
                poll_immediately: true,
            },
        })
        .await
        .expect("open with live poller");
    assert!(handle.has_poller());

    let mut events = handle.subscribe();
    let _first = recv_matching_event(&mut events, Duration::from_secs(5), |e| {
        matches!(e, ProjectEvent::RemotePolled { online: true, changed: false, .. })
    })
    .await;

    // 1. Push v2 from work_b -> live poller detects and fetches automatically.
    fs::write(work_b.join("README.md"), "v2\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "v2"]),
    )
    .await
    .unwrap();
    git.run(GitCommand::new("push").cwd(&work_b).args(["origin", "HEAD:main"]))
        .await
        .unwrap();

    let _upd1 = recv_matching_event(&mut events, Duration::from_secs(10), |e| {
        matches!(e, ProjectEvent::RemoteUpdated { .. })
    })
    .await;

    // 2. Hold an exclusive mutation while pushing v3 -> poller must pause until mutation ends.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let h_mut = handle.clone();
    let e_c = Arc::clone(&entered);
    let r_c = Arc::clone(&release);
    let mut_task = tokio::spawn(async move {
        h_mut
            .run_mutation(
                MutationOperation::Commit,
                MutationContentionPolicy::Reject,
                move || async move {
                    e_c.notify_one();
                    r_c.notified().await;
                    Ok(())
                },
            )
            .await
    });
    entered.notified().await;
    while events.try_recv().is_ok() {}

    fs::write(work_b.join("README.md"), "v3\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "v3"]),
    )
    .await
    .unwrap();
    git.run(GitCommand::new("push").cwd(&work_b).args(["origin", "HEAD:main"]))
        .await
        .unwrap();
    let oid_v3 = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();

    // Wait > 2 poll intervals while mutation is active: zero RemoteUpdated events may fire.
    tokio::time::sleep(Duration::from_millis(240)).await;
    while let Ok(ev) = events.try_recv() {
        assert!(
            !matches!(ev, ProjectEvent::RemoteUpdated { .. }),
            "poller must pause during active mutation, got {ev:?}"
        );
    }

    // Release mutation -> poller resumes and fetches v3.
    release.notify_one();
    mut_task.await.unwrap().expect("mutation succeeds");

    let _upd2 = recv_matching_event(&mut events, Duration::from_secs(10), |e| {
        matches!(e, ProjectEvent::RemoteUpdated { .. })
    })
    .await;
    assert_eq!(
        git.run(GitCommand::new("rev-parse").cwd(&work_a).arg("origin/main"))
            .await
            .unwrap()
            .stdout_str()
            .trim(),
        oid_v3
    );

    manager.shutdown_all().await;
}

#[test]
fn spawning_watcher_or_poller_without_tokio_runtime_returns_structured_error_without_panicking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-nort", dir.path(), dummy_git_dirs(dir.path()));

    let watcher_err = ProjectFsWatcher::spawn(Arc::clone(&core), FsWatcherConfig::default())
        .err()
        .expect("spawning watcher outside Tokio runtime must return Err, not panic");
    assert_eq!(watcher_err.category, ErrorCategory::Platform);
    assert_eq!(watcher_err.stage, "project.runtime.missing");

    let poller_err = ProjectRemotePoller::spawn(
        Arc::clone(&core),
        GitRunner::new("git"),
        RemotePollConfig::default(),
    )
    .err()
    .expect("spawning poller outside Tokio runtime must return Err, not panic");
    assert_eq!(poller_err.category, ErrorCategory::Platform);
    assert_eq!(poller_err.stage, "project.runtime.missing");
}

#[tokio::test]
async fn dropping_actor_or_manager_signals_shutdown_and_cancels_tasks() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-drop".to_string(),
            repo_path: dir.path().to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(50),
            },
            poller: RemotePollConfig {
                enabled: true,
                interval: Duration::from_secs(60),
                remote: "origin".to_string(),
                poll_immediately: false,
            },
        })
        .await
        .expect("open project");

    let shutdown_tok = handle.core().shutdown_token();
    assert!(!shutdown_tok.is_cancelled());

    // Dropping the manager drops the owned ProjectActor, immediately signalling shutdown.
    drop(manager);
    assert!(
        shutdown_tok.is_cancelled(),
        "dropping ProjectManager must signal actor shutdown"
    );
}

#[tokio::test]
async fn concurrent_closes_and_shutdown_all_with_inflight_transitions_never_hang() {
    let git = resolve_test_git().await;
    let dir1 = tempfile::tempdir().expect("tempdir1");
    let dir2 = tempfile::tempdir().expect("tempdir2");
    init_real_git_repo(&git, dir1.path()).await;
    init_real_git_repo(&git, dir2.path()).await;

    let manager = Arc::new(ProjectManager::new());
    let h1 = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-c1".to_string(),
            repo_path: dir1.path().to_path_buf(),
            git_dirs: None,
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open c1");
    let h2 = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-c2".to_string(),
            repo_path: dir2.path().to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open c2");

    // Hold mutations on both projects so closes stay in `Closing` concurrently.
    let entered1 = Arc::new(Notify::new());
    let release1 = Arc::new(Notify::new());
    let entered2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());

    let e1 = Arc::clone(&entered1);
    let r1 = Arc::clone(&release1);
    let m1 = tokio::spawn(async move {
        h1.run_mutation(MutationOperation::Pull, MutationContentionPolicy::Reject, move || async move {
            e1.notify_one();
            r1.notified().await;
            Ok(())
        })
        .await
    });
    let e2 = Arc::clone(&entered2);
    let r2 = Arc::clone(&release2);
    let m2 = tokio::spawn(async move {
        h2.run_mutation(MutationOperation::Commit, MutationContentionPolicy::Reject, move || async move {
            e2.notify_one();
            r2.notified().await;
            Ok(())
        })
        .await
    });

    entered1.notified().await;
    entered2.notified().await;

    // Launch two concurrent close_project calls for c1, one for c2, and shutdown_all.
    let mgr_a = Arc::clone(&manager);
    let c1_a = tokio::spawn(async move { mgr_a.close_project("proj-c1").await });
    let mgr_b = Arc::clone(&manager);
    let c1_b = tokio::spawn(async move { mgr_b.close_project("proj-c1").await });
    let mgr_c = Arc::clone(&manager);
    let shut = tokio::spawn(async move { mgr_c.shutdown_all().await });

    tokio::time::sleep(Duration::from_millis(30)).await;
    // Release c1 first, then c2 slightly later to exercise sticky completion across staggered drains.
    release1.notify_one();
    tokio::time::sleep(Duration::from_millis(30)).await;
    release2.notify_one();

    timeout(Duration::from_secs(5), async {
        m1.await.unwrap().unwrap();
        m2.await.unwrap().unwrap();
        assert!(c1_a.await.unwrap());
        assert!(c1_b.await.unwrap());
        shut.await.unwrap();
    })
    .await
    .expect("concurrent closes and shutdown_all must never hang");

    assert!(manager.list_open_projects().await.is_empty());
}

#[tokio::test]
async fn opening_subdirectory_first_anchors_toplevel_watches_siblings_and_blocks_root_duplicate() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;
    let sub_dir = dir.path().join("sub/nested");
    let sibling_dir = dir.path().join("sibling");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::create_dir_all(&sibling_dir).unwrap();

    let manager = ProjectManager::new();
    // Pass pre-resolved `Some(git_dirs)` resolved from the subdirectory to verify that
    // `open_project` (and `ProjectActor::start`) STILL anchor the actor & watcher at the
    // true top-level checkout root.
    let pre_resolved = crate::tx::preflight::resolve_git_dirs(&git, &sub_dir, None)
        .await
        .expect("resolve git dirs from subdir");
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-child-first".to_string(),
            repo_path: sub_dir,
            git_dirs: Some(pre_resolved),
            git_runner: git.clone(),
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(60),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("opening subdirectory with pre-resolved git_dirs should anchor at top-level root");

    let canonical_root = fs::canonicalize(dir.path()).unwrap();
    let canonical_handle_root = fs::canonicalize(handle.repo_path()).unwrap();
    assert_eq!(canonical_handle_root, canonical_root);

    // Working-tree edits in sibling directories must NOT emit FsChanged, while Git metadata
    // updates at the anchored top-level repository MUST emit FsChanged.
    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::write(sibling_dir.join("hello.txt"), "sibling edit").unwrap();
    assert_no_fs_changed(
        &mut events,
        Duration::from_millis(240),
        "sibling working-tree write",
    )
    .await;

    git.run(
        GitCommand::new("branch")
            .cwd(dir.path())
            .arg("anchored-branch"),
    )
    .await
    .expect("create branch at top-level repo");

    let anchored_seen =
        collect_fs_changed_paths_until(&mut events, Duration::from_secs(5), |seen| {
            seen.contains(".git/refs/heads/anchored-branch")
        })
        .await;
    assert!(
        anchored_seen.contains(".git/refs/heads/anchored-branch"),
        "expected exact .git/refs/heads/anchored-branch in {anchored_seen:?}"
    );

    // Opening the checkout root under another ID must now be rejected.
    let err = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-root-dup".to_string(),
            repo_path: dir.path().to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect_err("opening checkout root when child already opened it must be rejected");
    assert_eq!(err.category, ErrorCategory::InvalidInput);

    manager.shutdown_all().await;
}

#[tokio::test]
async fn fs_watcher_detects_edits_after_deleting_and_recreating_gitquay_metadata_dir() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    init_real_git_repo(&git, dir.path()).await;
    let gitquay_dir = dir.path().join(".git/gitquay");
    fs::create_dir_all(&gitquay_dir).unwrap();
    fs::write(gitquay_dir.join("state.json"), r#"{"v":1}"#).unwrap();

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-recreate".to_string(),
            repo_path: dir.path().to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(60),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open project");

    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Delete `.git/gitquay` completely, then recreate it at the exact same path.
    fs::remove_dir_all(&gitquay_dir).expect("delete gitquay dir");
    tokio::time::sleep(Duration::from_millis(150)).await;
    fs::create_dir_all(&gitquay_dir).expect("recreate gitquay dir");
    tokio::time::sleep(Duration::from_millis(150)).await;
    while events.try_recv().is_ok() {}

    // Write `transaction.json` inside recreated `.git/gitquay` -> watcher MUST dynamically re-attach and detect it.
    fs::write(gitquay_dir.join("transaction.json"), r#"{"v":2}"#)
        .expect("write transaction.json after recreate");

    let ev = recv_matching_event(&mut events, Duration::from_secs(5), |e| {
        matches!(
            e,
            ProjectEvent::FsChanged {
                git_metadata_changed: true,
                ..
            }
        )
    })
    .await;
    if let ProjectEvent::FsChanged { changed_paths, .. } = ev {
        assert!(
            changed_paths
                .iter()
                .any(|p| p == ".git/gitquay/transaction.json"),
            "expected .git/gitquay/transaction.json in {changed_paths:?}"
        );
    }

    manager.shutdown_all().await;
}

#[tokio::test]
async fn poller_supports_remote_head_and_abbreviated_fetch_sources() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "v1\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "v1"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();

    // Configure BOTH a `HEAD` mapping and an abbreviated source `main` mapping.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+HEAD:refs/remotes/origin/default",
            ]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+main:refs/remotes/origin/abbr-main",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-head-abbr", &work_a, dirs_a);

    // Initial poll fetches BOTH refs/remotes/origin/default (from HEAD) and abbr-main (from main).
    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out1.changed && out1.fetched);

    // Unchanged remote produces no fetch on next poll.
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!out2.changed && !out2.fetched);

    // Advance main (and thus bare remote HEAD) -> next poll detects and updates BOTH.
    fs::write(work_b.join("README.md"), "v2\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "v2"]),
    )
    .await
    .unwrap();
    git.run(GitCommand::new("push").cwd(&work_b).args(["origin", "HEAD:main"]))
        .await
        .unwrap();
    let oid_v2 = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();

    let out3 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out3.changed && out3.fetched);
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/default"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_v2
    );
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/abbr-main"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_v2
    );
}

#[tokio::test]
async fn poller_prunes_deleted_branch_under_mixed_wildcard_and_abbreviated_refspecs() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "base\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "base"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "HEAD:refs/heads/temp-branch"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    // Mix standard wildcard refspec AND an abbreviated exact source refspec.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+main:refs/remotes/origin/abbr-main",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-mixed-prune", &work_a, dirs_a);

    // Initial poll creates abbr-main; second poll is quiet.
    let init_out = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(init_out.changed && init_out.fetched);
    let quiet1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!quiet1.changed && !quiet1.fetched);

    // Delete `temp-branch` on the bare remote.
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "--delete", "temp-branch"]),
    )
    .await
    .unwrap();

    // Next poll MUST detect the deletion, prune `refs/remotes/origin/temp-branch`, and then
    // settle into a quiet poll.
    let prune_out = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(prune_out.changed && prune_out.fetched);
    assert!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .args(["--verify", "refs/remotes/origin/temp-branch"]),
        )
        .await
        .is_err(),
        "deleted remote branch tracking ref must be pruned"
    );

    let quiet2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(
        !quiet2.changed && !quiet2.fetched,
        "poll after pruning deleted branch must be quiet"
    );
}

#[tokio::test]
async fn poller_resolves_abbreviated_source_to_tag_before_branch_matching_git_precedence() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();

    // Commit A -> tag `shared` points here.
    fs::write(work_b.join("README.md"), "commit A\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Commit A"]),
    )
    .await
    .unwrap();
    let oid_tag = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git.run(GitCommand::new("tag").cwd(&work_b).arg("shared"))
        .await
        .unwrap();

    // Commit B -> branch `shared` points here (different commit from tag `shared`!).
    fs::write(work_b.join("README.md"), "commit B\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "Commit B"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "HEAD:refs/heads/shared", "refs/tags/shared"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+shared:refs/remotes/origin/shared-ref",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-tag-prec", &work_a, dirs_a);

    // First poll fetches the tag's commit (Git precedence: refs/tags/shared before refs/heads/shared).
    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out1.changed && out1.fetched);
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/shared-ref"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_tag
    );

    // Second poll MUST be quiet (no repeated fetch due to branch vs tag mismatch).
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!out2.changed && !out2.fetched);
}

#[tokio::test]
async fn poller_tracks_direct_head_destination_ref_and_converges() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "snap\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "snap"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+refs/heads/main:refs/remotes/origin/snapshots/HEAD",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-direct-head", &work_a, dirs_a);

    // First poll fetches direct non-symbolic destination `refs/remotes/origin/snapshots/HEAD`.
    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out1.changed && out1.fetched);

    // Second poll MUST see the direct `/HEAD` ref and converge cleanly with no fetch.
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(
        !out2.changed && !out2.fetched,
        "direct non-symbolic /HEAD destination must converge cleanly"
    );
}

#[tokio::test]
async fn fs_watcher_rejects_symlink_to_external_directory_created_after_start() {
    let git = resolve_test_git().await;
    let outer = tempfile::tempdir().expect("outer tempdir");
    let repo_root = outer.path().join("repo");
    let external_dir = outer.path().join("external_target");
    init_real_git_repo(&git, &repo_root).await;
    fs::create_dir_all(&external_dir).unwrap();

    let manager = ProjectManager::new();
    let handle = manager
        .open_project(ProjectActorConfig {
            project_id: "proj-symlink".to_string(),
            repo_path: repo_root.clone(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: true,
                debounce: Duration::from_millis(60),
            },
            poller: RemotePollConfig {
                enabled: false,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open project");

    let mut events = handle.subscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Seed a state file in the external target BEFORE linking `.git/gitquay` to verify
    // that neither creating the symlink nor updating the seeded target triggers a watch
    // or emits `FsChanged`.
    fs::write(external_dir.join("transaction.json"), r#"{"seeded":true}"#).unwrap();

    let link_path = handle.git_dir().join("gitquay");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&external_dir, &link_path);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_dir(&external_dir, &link_path);

    if link_res.is_ok() {
        assert!(
            !is_real_dir(&link_path),
            "symlink to directory must be rejected by is_real_dir"
        );
        let watched =
            collect_selective_watch_dirs(&repo_root, handle.git_dir(), handle.git_common_dir());
        assert!(
            !watched.contains(&link_path) && !watched.contains(&external_dir),
            "symlink root and external target must never be registered for watching"
        );

        // Linking a symlinked `.git/gitquay` whose target already contains `transaction.json`
        // must NOT emit FsChanged.
        assert_no_fs_changed(
            &mut events,
            Duration::from_millis(240),
            "creating symlinked .git/gitquay with seeded target",
        )
        .await;

        // Updating the seeded file inside the external directory must also NOT emit FsChanged.
        fs::write(external_dir.join("transaction.json"), r#"{"outside":true}"#).unwrap();
        assert_no_fs_changed(
            &mut events,
            Duration::from_millis(240),
            "external symlink target write",
        )
        .await;
    }

    manager.shutdown_all().await;
}

#[tokio::test]
async fn poller_preserves_branch_reappearing_at_same_oid_between_ls_remote_and_fetch() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "base\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "base"]),
    )
    .await
    .unwrap();
    let oid_base = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main", "HEAD:refs/heads/reappear"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    // Mix wildcard + abbreviated exact source refspecs.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+main:refs/remotes/origin/abbr-main",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-reappear", &work_a, dirs_a);
    let _ = poll_remote_once(&core, &git, "origin").await.unwrap();

    // Delete `reappear` on the bare remote so `ls-remote` sees it as missing.
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "--delete", "reappear"]),
    )
    .await
    .unwrap();

    // Between `ls-remote` and `git fetch`, re-push `reappear` at the EXACT same commit OID.
    let git_hook = git.clone();
    let work_b_hook = work_b.clone();
    let out = crate::project::poller::poll_remote_once_with_before_fetch(
        &core,
        &git,
        "origin",
        move || async move {
            git_hook
                .run(
                    GitCommand::new("push")
                        .cwd(&work_b_hook)
                        .args(["origin", "HEAD:refs/heads/reappear"]),
                )
                .await
                .expect("re-push reappear between ls-remote and fetch");
        },
    )
    .await
    .unwrap();
    assert!(out.changed && out.fetched);

    // Fetch's own live ref view saw `reappear` present -> its tracking ref MUST NOT be deleted!
    let live_oid = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .args(["--verify", "refs/remotes/origin/reappear"]),
        )
        .await
        .expect("reappearing branch tracking ref must NOT be deleted")
        .stdout_str()
        .trim()
        .to_string();
    assert_eq!(live_oid, oid_base);

    // Next poll must be quiet.
    let quiet = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!quiet.changed && !quiet.fetched);

    // Part 2: Tag-deleted-between-advertisement-and-fetch race.
    // Push tag `shared` at commit base (oid_base) and branch `shared` at a newer commit (oid_branch),
    // configure abbreviated refspec `+shared:refs/remotes/origin/shared-ref`, then delete tag `shared`
    // between `ls-remote` and `fetch`. Git MUST resolve `shared` live to the still-live branch
    // instead of aborting on the vanished tag.
    git.run(GitCommand::new("tag").cwd(&work_b).arg("shared"))
        .await
        .unwrap();
    fs::write(work_b.join("README.md"), "branch shared\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "branch shared"]),
    )
    .await
    .unwrap();
    let oid_branch = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["origin", "HEAD:refs/heads/shared", "refs/tags/shared"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+shared:refs/remotes/origin/shared-ref",
            ]),
    )
    .await
    .unwrap();

    let git_hook2 = git.clone();
    let work_b_hook2 = work_b.clone();
    let tag_race_out = crate::project::poller::poll_remote_once_with_before_fetch(
        &core,
        &git,
        "origin",
        move || async move {
            git_hook2
                .run(
                    GitCommand::new("push")
                        .cwd(&work_b_hook2)
                        .args(["origin", ":refs/tags/shared"]),
                )
                .await
                .expect("delete tag shared between ls-remote and fetch");
        },
    )
    .await
    .expect("fetch must resolve abbreviated shorthand to live branch when tag vanishes");
    assert!(tag_race_out.changed && tag_race_out.fetched);

    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/remotes/origin/shared-ref"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_branch
    );
    let quiet_after_tag_race = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(!quiet_after_tag_race.changed && !quiet_after_tag_race.fetched);
}

#[tokio::test]
async fn poller_expands_abbreviated_remotes_destination_and_settles_quietly() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "abbr dst\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "abbr dst"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    // Abbreviated destination `remotes/origin/abbr-dst` -> Git expands to `refs/remotes/origin/abbr-dst`.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args([
                "--add",
                "remote.origin.fetch",
                "+main:remotes/origin/abbr-dst",
            ]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-abbr-dst", &work_a, dirs_a);

    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out1.changed && out1.fetched);

    // Next poll MUST find `refs/remotes/origin/abbr-dst` and be quiet.
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(
        !out2.changed && !out2.fetched,
        "abbreviated remotes/ destination must converge cleanly"
    );
}

#[tokio::test]
async fn poller_expands_bare_destination_for_tag_source_to_refs_heads_and_settles() {
    let git = resolve_test_git().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let bare_path = dir.path().join("remote.git");
    let work_a = dir.path().join("work_a");
    let work_b = dir.path().join("work_b");

    fs::create_dir_all(&bare_path).unwrap();
    git.run(
        GitCommand::new("init")
            .cwd(&bare_path)
            .args(["--bare", "--initial-branch=main"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_b"]),
    )
    .await
    .unwrap();
    fs::write(work_b.join("README.md"), "tag v1\n").unwrap();
    git.run(GitCommand::new("add").cwd(&work_b).arg("README.md"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("commit")
            .cwd(&work_b)
            .config("user.name", "GitQuay Test")
            .config("user.email", "test@gitquay.local")
            .args(["-m", "tag v1"]),
    )
    .await
    .unwrap();
    let oid_v1 = git
        .run(GitCommand::new("rev-parse").cwd(&work_b).arg("HEAD"))
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git.run(GitCommand::new("tag").cwd(&work_b).arg("v1"))
        .await
        .unwrap();
    git.run(
        GitCommand::new("push")
            .cwd(&work_b)
            .args(["-u", "origin", "HEAD:main", "refs/tags/v1"]),
    )
    .await
    .unwrap();

    git.run(
        GitCommand::new("clone")
            .cwd(dir.path())
            .args([bare_path.to_str().unwrap(), "work_a"]),
    )
    .await
    .unwrap();
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--unset-all", "remote.origin.fetch"]),
    )
    .await
    .unwrap();
    // Bare destination `mirror` for tag source -> Git expands to `refs/heads/mirror`.
    git.run(
        GitCommand::new("config")
            .cwd(&work_a)
            .args(["--add", "remote.origin.fetch", "+refs/tags/v1:mirror"]),
    )
    .await
    .unwrap();

    let dirs_a = crate::tx::preflight::resolve_git_dirs(&git, &work_a, None)
        .await
        .unwrap();
    let core = ProjectActorCore::new("proj-tag-bare-dst", &work_a, dirs_a);

    let out1 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(out1.changed && out1.fetched);
    assert_eq!(
        git.run(
            GitCommand::new("rev-parse")
                .cwd(&work_a)
                .arg("refs/heads/mirror"),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim(),
        oid_v1
    );

    // Next poll MUST recognize `refs/heads/mirror` and settle quietly without refetching.
    let out2 = poll_remote_once(&core, &git, "origin").await.unwrap();
    assert!(
        !out2.changed && !out2.fetched,
        "tag source mapped to bare destination must settle after one fetch"
    );
}

#[tokio::test]
async fn status_background_operations_are_serialized_and_waiters_cancel_on_mutation_and_shutdown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-status-bound", dir.path(), dummy_git_dirs(dir.path()));

    // 1. Two concurrent BackgroundOperation::Status calls are serialized (max 1 active at once).
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let first_entered = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let second_entered = Arc::new(AtomicBool::new(false));

    let s1 = {
        let core = Arc::clone(&core);
        let active = Arc::clone(&active);
        let max_active = Arc::clone(&max_active);
        let entered = Arc::clone(&first_entered);
        let release = Arc::clone(&release_first);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |_tok| async move {
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(cur, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                active.fetch_sub(1, Ordering::SeqCst);
                Ok("status-1")
            })
            .await
        })
    };

    first_entered.notified().await;

    let s2 = {
        let core = Arc::clone(&core);
        let active = Arc::clone(&active);
        let max_active = Arc::clone(&max_active);
        let entered = Arc::clone(&second_entered);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |_tok| async move {
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(cur, Ordering::SeqCst);
                entered.store(true, Ordering::SeqCst);
                active.fetch_sub(1, Ordering::SeqCst);
                Ok("status-2")
            })
            .await
        })
    };

    // Wait until the second status task is registered and queued on the semaphore.
    timeout(Duration::from_secs(2), async {
        while core.active_background_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("second status op must register in background lane");

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !second_entered.load(Ordering::SeqCst),
        "second Status op must wait until first Status op completes"
    );
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    release_first.notify_one();
    assert_eq!(s1.await.unwrap().unwrap(), "status-1");
    assert_eq!(s2.await.unwrap().unwrap(), "status-2");
    assert!(second_entered.load(Ordering::SeqCst));
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    // 2. A waiting Status op is immediately cancelled when a mutation starts (without waiting
    //    for the first Status op to release the semaphore or ever invoking the waiter's closure).
    let holder_entered = Arc::new(Notify::new());
    let holder_release = Arc::new(Notify::new());
    let waiter_ran_on_mutation = Arc::new(AtomicBool::new(false));

    let holder_task = {
        let core = Arc::clone(&core);
        let entered = Arc::clone(&holder_entered);
        let release = Arc::clone(&holder_release);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |tok| async move {
                entered.notify_one();
                tok.cancelled().await;
                release.notified().await;
                Err::<(), _>(crate::error::AppError::new(
                    ErrorCategory::Cancelled,
                    "test.status.holder",
                    "Cancelled",
                    "holder cancelled by mutation",
                    crate::error::TechnicalDetails::default(),
                    Vec::new(),
                    true,
                ))
            })
            .await
        })
    };

    holder_entered.notified().await;

    let waiter_task = {
        let core = Arc::clone(&core);
        let ran = Arc::clone(&waiter_ran_on_mutation);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |_tok| async move {
                ran.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
        })
    };

    timeout(Duration::from_secs(2), async {
        while core.active_background_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("waiting status op must be queued");

    let core_mut = Arc::clone(&core);
    let mutation_task = tokio::spawn(async move {
        core_mut
            .run_mutation(
                MutationOperation::Commit,
                MutationContentionPolicy::Reject,
                || async { Ok("mutation-ok") },
            )
            .await
    });

    // Waiter MUST cancel immediately even while holder_task has not yet unwound!
    let waiter_err = timeout(Duration::from_secs(2), waiter_task)
        .await
        .expect("waiting status op must wake immediately when mutation starts")
        .unwrap()
        .expect_err("waiting status op must return Cancelled error");
    assert_eq!(waiter_err.category, ErrorCategory::Cancelled);
    assert!(
        !waiter_ran_on_mutation.load(Ordering::SeqCst),
        "preempted waiting Status op must never run its body"
    );

    // Let holder finish unwinding so mutation proceeds and succeeds.
    holder_release.notify_one();
    assert_eq!(
        holder_task.await.unwrap().unwrap_err().category,
        ErrorCategory::Cancelled
    );
    assert_eq!(
        timeout(Duration::from_secs(2), mutation_task)
            .await
            .expect("mutation must complete once holder unwinds")
            .unwrap()
            .unwrap(),
        "mutation-ok"
    );

    // 3. A waiting Status op is immediately cancelled on shutdown and never blocks drain_lanes().
    let shutdown_holder_entered = Arc::new(Notify::new());
    let shutdown_holder_release = Arc::new(Notify::new());
    let waiter_ran_on_shutdown = Arc::new(AtomicBool::new(false));

    let shutdown_holder = {
        let core = Arc::clone(&core);
        let entered = Arc::clone(&shutdown_holder_entered);
        let release = Arc::clone(&shutdown_holder_release);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |tok| async move {
                entered.notify_one();
                tok.cancelled().await;
                release.notified().await;
                Err::<(), _>(crate::error::AppError::new(
                    ErrorCategory::Cancelled,
                    "test.status.shutdown",
                    "Cancelled",
                    "holder cancelled by shutdown",
                    crate::error::TechnicalDetails::default(),
                    Vec::new(),
                    true,
                ))
            })
            .await
        })
    };

    shutdown_holder_entered.notified().await;

    let shutdown_waiter = {
        let core = Arc::clone(&core);
        let ran = Arc::clone(&waiter_ran_on_shutdown);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::Status, move |_tok| async move {
                ran.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
        })
    };

    timeout(Duration::from_secs(2), async {
        while core.active_background_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("shutdown waiting status op must be queued");

    core.signal_shutdown();

    let shutdown_waiter_err = timeout(Duration::from_secs(2), shutdown_waiter)
        .await
        .expect("waiting status op must cancel immediately on shutdown")
        .unwrap()
        .expect_err("waiting status op must fail with Cancelled on shutdown");
    assert_eq!(shutdown_waiter_err.category, ErrorCategory::Cancelled);
    assert!(
        !waiter_ran_on_shutdown.load(Ordering::SeqCst),
        "shutdown waiting Status op must never run its body"
    );

    shutdown_holder_release.notify_one();
    assert_eq!(
        shutdown_holder.await.unwrap().unwrap_err().category,
        ErrorCategory::Cancelled
    );
    timeout(Duration::from_secs(2), core.drain_lanes())
        .await
        .expect("drain_lanes must complete cleanly after shutdown");
}

#[tokio::test]
async fn pending_tracker_query_does_not_block_status_permit_and_cancels_on_mutation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = ProjectActorCore::new("proj-tracker-lane", dir.path(), dummy_git_dirs(dir.path()));

    let tracker_entered = Arc::new(Notify::new());
    let tracker_cancelled = Arc::new(AtomicBool::new(false));

    let tracker_task = {
        let core = Arc::clone(&core);
        let entered = Arc::clone(&tracker_entered);
        let cancelled = Arc::clone(&tracker_cancelled);
        tokio::spawn(async move {
            core.run_background(BackgroundOperation::TrackerQuery, move |tok| async move {
                entered.notify_one();
                tok.cancelled().await;
                cancelled.store(true, Ordering::SeqCst);
                Err::<(), _>(crate::error::AppError::new(
                    ErrorCategory::Cancelled,
                    "test.tracker.cancelled",
                    "Cancelled",
                    "tracker query cancelled by mutation",
                    crate::error::TechnicalDetails::default(),
                    Vec::new(),
                    true,
                ))
            })
            .await
        })
    };

    tracker_entered.notified().await;

    // While a slow TrackerQuery is in flight, BackgroundOperation::Status MUST immediately
    // acquire the status permit and complete without waiting for the tracker HTTP request.
    let status_res = timeout(
        Duration::from_secs(2),
        core.run_background(BackgroundOperation::Status, |_tok| async move {
            Ok("status-immediate")
        }),
    )
    .await
    .expect("Status op must not wait behind a pending TrackerQuery")
    .expect("Status op must succeed while TrackerQuery is pending");
    assert_eq!(status_res, "status-immediate");

    // Starting an exclusive mutation MUST still cancel the pending TrackerQuery cleanly.
    let mut_res = timeout(
        Duration::from_secs(2),
        core.run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async { Ok("mutation-after-tracker-cancel") },
        ),
    )
    .await
    .expect("mutation must preempt pending TrackerQuery")
    .expect("mutation must succeed");
    assert_eq!(mut_res, "mutation-after-tracker-cancel");
    assert!(tracker_cancelled.load(Ordering::SeqCst));
    assert_eq!(
        tracker_task.await.unwrap().unwrap_err().category,
        ErrorCategory::Cancelled
    );
}
