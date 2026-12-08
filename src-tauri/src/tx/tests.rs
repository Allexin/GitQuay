//! Real temporary-repository integration tests for the Zero-Stash Snapshot Manager,
//! Pre-Flight Validation, and Atomic Transaction Journal.

use std::fs;
use std::path::Path;

use crate::error::{AppError, ErrorCategory, RecoveryAction};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::tx::{
    begin_transaction, cleanup_tx_refs, delete_journal, detect_external_git_state, gitquay_dir,
    journal_path, list_tx_refs, read_journal, resolve_git_dirs, run_preflight, EditorCheckFuture,
    EditorGuard, EditorProcessInfo, ExternalGitStateKind, PreflightOptions, SnapshotRequest,
    TransactionOperation, TransactionState,
};

async fn test_runner() -> GitRunner {
    GitRunner::resolve_default(None)
        .await
        .expect("system git (>= 2.30) must be available for tx integration tests")
}

async fn git_ok(runner: &GitRunner, repo: &Path, subcommand: &str, args: &[&str]) -> String {
    runner
        .run(
            GitCommand::new(subcommand)
                .cwd(repo)
                .args(args.iter().copied()),
        )
        .await
        .unwrap_or_else(|err| panic!("git {subcommand} {args:?} failed: {err}"))
        .stdout_str()
}

async fn init_test_repo(runner: &GitRunner) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    init_test_repo_at(runner, dir.path()).await;
    dir
}

async fn init_test_repo_at(runner: &GitRunner, repo: &Path) {
    git_ok(runner, repo, "init", &["-b", "main"]).await;
    git_ok(runner, repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(runner, repo, "config", &["user.email", "test@gitquay.local"]).await;

    fs::write(repo.join("tracked.txt"), "v1\n").expect("write tracked.txt");
    fs::write(repo.join("staged.txt"), "s1\n").expect("write staged.txt");
    fs::write(repo.join("to_delete.txt"), "del\n").expect("write to_delete.txt");

    git_ok(runner, repo, "add", &["."]).await;
    git_ok(runner, repo, "commit", &["-m", "initial commit"]).await;
}

/// Verifies that no Git stash entries exist (`refs/stash` and its reflog are absent),
/// confirming `git stash list` is empty without ever invoking `git stash`.
async fn assert_stash_is_empty(runner: &GitRunner, repo: &Path, git_dir: &Path) {
    let stash_refs = runner
        .for_each_ref(repo, &["refs/stash"], None)
        .await
        .expect("for-each-ref refs/stash should succeed");
    assert!(
        stash_refs.is_empty(),
        "refs/stash must remain empty (zero-stash invariant), found: {stash_refs:?}"
    );
    assert!(
        !git_dir.join("logs").join("refs").join("stash").exists(),
        "stash reflog must not exist"
    );
}

fn assert_no_tmp_indices(git_dir: &Path) {
    let gq = gitquay_dir(git_dir);
    if !gq.exists() {
        return;
    }
    let leftover: Vec<_> = fs::read_dir(&gq)
        .expect("gitquay dir should be readable")
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("tmp_index") || name.ends_with(".tmp")
        })
        .collect();
    assert!(
        leftover.is_empty(),
        "no temporary index or journal files should remain in '{}', found: {leftover:?}",
        gq.display()
    );
}

struct MockEditorGuard {
    running: Option<EditorProcessInfo>,
}

impl EditorGuard for MockEditorGuard {
    fn is_editor_running<'a>(&'a self, _repo_path: &'a Path) -> EditorCheckFuture<'a> {
        let result = self.running.clone();
        Box::pin(async move { Ok(result) })
    }
}

#[tokio::test]
async fn preflight_detects_index_lock_with_os_lock_diagnostics() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();
    let lock_path = repo.join(".git").join("index.lock");

    // 1. Actively held lock on `.git/index.lock`.
    {
        #[cfg(target_os = "windows")]
        let _lock_file = {
            use std::fs::OpenOptions;
            use std::io::Write;
            use std::os::windows::fs::OpenOptionsExt;

            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&lock_path)
                .expect("should create exclusive index.lock");
            f.write_all(b"lock").expect("write index.lock");
            f.flush().expect("flush index.lock");
            f
        };

        #[cfg(not(target_os = "windows"))]
        let _lock_file = {
            use std::fs::OpenOptions;
            use std::io::Write;

            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&lock_path)
                .expect("should create index.lock");
            f.write_all(b"lock").expect("write index.lock");
            f.flush().expect("flush index.lock");
            f
        };

        let err = run_preflight(&runner, repo, PreflightOptions::default())
            .await
            .expect_err("index.lock must fail preflight");
        assert_eq!(err.category, ErrorCategory::FsFileLocked);
        assert_eq!(err.stage, "tx.preflight.index_lock");
        assert!(
            err.technical
                .file_path
                .as_deref()
                .is_some_and(|p| p.ends_with("index.lock")),
            "expected file_path ending in index.lock, got: {:?}",
            err.technical.file_path
        );
        assert!(err.recovery_actions.contains(&RecoveryAction::Retry));

        #[cfg(target_os = "windows")]
        {
            let current_pid = std::process::id();
            assert!(
                err.technical
                    .locking_processes
                    .iter()
                    .any(|p| p.pid == current_pid),
                "Windows Restart Manager should report current PID {current_pid}, got: {:?}",
                err.technical.locking_processes
            );
            assert!(err.technical.locking_process.is_some());
        }
    }

    // 2. Stale `.git/index.lock` (file exists, no open handle) still fails preflight cleanly.
    let stale_err = run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect_err("stale index.lock must still fail preflight");
    assert_eq!(stale_err.category, ErrorCategory::FsFileLocked);

    // 3. Removing `.git/index.lock` allows preflight to succeed.
    fs::remove_file(&lock_path).expect("remove index.lock");
    run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect("preflight should pass once index.lock is removed");
}

#[tokio::test]
async fn preflight_detects_external_merge_rebase_and_cherry_pick_states() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();
    let git_dir = repo.join(".git");

    // MERGE_HEAD
    fs::write(git_dir.join("MERGE_HEAD"), "deadbeef\n").expect("write MERGE_HEAD");
    let detected = detect_external_git_state(&git_dir)
        .expect("detect should succeed")
        .expect("MERGE_HEAD should be detected");
    assert_eq!(detected.kind, ExternalGitStateKind::Merge);
    let err = run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect_err("MERGE_HEAD must fail preflight");
    assert_eq!(err.category, ErrorCategory::TransactionFailed);
    assert_eq!(err.stage, "tx.preflight.external_state");
    fs::remove_file(git_dir.join("MERGE_HEAD")).expect("remove MERGE_HEAD");

    // REBASE_HEAD
    fs::write(git_dir.join("REBASE_HEAD"), "deadbeef\n").expect("write REBASE_HEAD");
    let detected = detect_external_git_state(&git_dir)
        .expect("detect should succeed")
        .expect("REBASE_HEAD should be detected");
    assert_eq!(detected.kind, ExternalGitStateKind::Rebase);
    let err = run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect_err("REBASE_HEAD must fail preflight");
    assert_eq!(err.stage, "tx.preflight.external_state");
    fs::remove_file(git_dir.join("REBASE_HEAD")).expect("remove REBASE_HEAD");

    // rebase-merge directory (without REBASE_HEAD)
    fs::create_dir(git_dir.join("rebase-merge")).expect("create rebase-merge");
    let detected = detect_external_git_state(&git_dir)
        .expect("detect should succeed")
        .expect("rebase-merge should be detected");
    assert_eq!(detected.kind, ExternalGitStateKind::Rebase);
    fs::remove_dir(git_dir.join("rebase-merge")).expect("remove rebase-merge");

    // CHERRY_PICK_HEAD
    fs::write(git_dir.join("CHERRY_PICK_HEAD"), "deadbeef\n").expect("write CHERRY_PICK_HEAD");
    let detected = detect_external_git_state(&git_dir)
        .expect("detect should succeed")
        .expect("CHERRY_PICK_HEAD should be detected");
    assert_eq!(detected.kind, ExternalGitStateKind::CherryPick);
    let err = run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect_err("CHERRY_PICK_HEAD must fail preflight");
    assert_eq!(err.stage, "tx.preflight.external_state");
    fs::remove_file(git_dir.join("CHERRY_PICK_HEAD")).expect("remove CHERRY_PICK_HEAD");

    // Clean state passes.
    assert!(detect_external_git_state(&git_dir)
        .expect("detect should succeed")
        .is_none());
    run_preflight(&runner, repo, PreflightOptions::default())
        .await
        .expect("clean repo should pass preflight");
}

#[tokio::test]
async fn preflight_honors_optional_editor_guard() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    let blocking_guard = MockEditorGuard {
        running: Some(EditorProcessInfo {
            process_name: "UnrealEditor.exe".to_string(),
            pid: Some(14220),
        }),
    };
    let err: AppError = run_preflight(
        &runner,
        repo,
        PreflightOptions {
            editor_guard: Some(&blocking_guard),
            cancel: None,
        },
    )
    .await
    .expect_err("running editor must fail preflight");
    assert_eq!(err.category, ErrorCategory::EditorRunning);
    assert_eq!(err.stage, "tx.preflight.editor");
    assert!(err.recovery_actions.contains(&RecoveryAction::FocusEditor {
        pid: Some(14220),
        process_name: "UnrealEditor.exe".to_string(),
    }));

    let idle_guard = MockEditorGuard { running: None };
    run_preflight(
        &runner,
        repo,
        PreflightOptions {
            editor_guard: Some(&idle_guard),
            cancel: None,
        },
    )
    .await
    .expect("idle editor guard should allow preflight");
}

#[tokio::test]
async fn snapshot_clean_repo_records_index_tree_without_worktree_ref_and_zero_stash() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    // Create a target branch with a new commit.
    git_ok(&runner, repo, "checkout", &["-b", "incoming"]).await;
    fs::write(repo.join("remote_new.txt"), "from server\n").expect("write remote_new.txt");
    git_ok(&runner, repo, "add", &["remote_new.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let target_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    let head_tree = git_ok(&runner, repo, "rev-parse", &["HEAD^{tree}"])
        .await
        .trim()
        .to_string();

    // Add a non-colliding untracked file; clean tracked tree + non-colliding untracked => hasLocalChanges = false.
    fs::write(repo.join("local_notes.txt"), "untracked safe\n").expect("write local_notes.txt");

    let pre_index_bytes = fs::read(repo.join(".git").join("index")).expect("read .git/index");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: target_oid.clone(),
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed on clean repo");

    // Live `.git/index` must be byte-for-byte identical.
    let post_index_bytes = fs::read(repo.join(".git").join("index")).expect("read .git/index");
    assert_eq!(
        post_index_bytes, pre_index_bytes,
        "live .git/index bytes must not be rewritten during snapshot creation"
    );

    let j = &started.journal;
    assert_eq!(j.state, TransactionState::SnapshotCreated);
    assert_eq!(j.operation, TransactionOperation::Pull);
    assert_eq!(j.original_branch.as_deref(), Some("main"));
    assert_eq!(j.original_head, head_oid);
    assert_eq!(j.target_ref, "origin/main");
    assert_eq!(j.target_commit, target_oid);
    assert!(!j.has_local_changes);
    assert_eq!(j.snapshots.index_tree, head_tree);
    assert!(j.snapshots.index_ref.is_none());
    assert!(j.snapshots.worktree_ref.is_none());
    assert!(j.snapshots.worktree_commit.is_none());
    assert!(j.snapshots.untracked_colliding.is_empty());

    // Atomic journal round-trips cleanly.
    let on_disk = read_journal(&started.git_dirs.git_dir)
        .expect("read_journal should succeed")
        .expect("journal file should exist");
    assert_eq!(on_disk, *j);

    assert_no_tmp_indices(&started.git_dirs.git_dir);

    // No private tx refs created for clean repo, and zero stash.
    assert!(list_tx_refs(&runner, repo, None)
        .await
        .expect("list_tx_refs should succeed")
        .is_empty());
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;
}

#[tokio::test]
async fn snapshot_dirty_repo_captures_staged_unstaged_and_colliding_untracked_without_mutating_live_index() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    // Build incoming branch with files that will collide with local untracked files (including glob chars).
    git_ok(&runner, repo, "checkout", &["-b", "incoming"]).await;
    fs::create_dir_all(repo.join("Content")).expect("create Content dir");
    fs::write(repo.join("Content").join("NewAsset.uasset"), "server asset\n")
        .expect("write server NewAsset.uasset");
    fs::write(repo.join("special [1] file.txt"), "server special\n")
        .expect("write server special file");
    fs::write(repo.join("tracked.txt"), "server v2\n").expect("write server tracked.txt");
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "incoming changes"]).await;
    let target_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Create rich local dirty state:
    // 1. Staged AND further modified in worktree (`staged.txt`) — invalidates index cache-tree.
    fs::write(repo.join("staged.txt"), "s2-staged\n").expect("write staged.txt s2");
    git_ok(&runner, repo, "add", &["staged.txt"]).await;
    fs::write(repo.join("staged.txt"), "s3-worktree\n").expect("write staged.txt s3");

    // 2. Unstaged tracked modification (`tracked.txt`).
    fs::write(repo.join("tracked.txt"), "local-unstaged\n").expect("write tracked.txt local");

    // 3. Unstaged tracked deletion (`to_delete.txt`).
    fs::remove_file(repo.join("to_delete.txt")).expect("delete to_delete.txt");

    // 4. Colliding untracked files (one nested, one containing glob brackets).
    fs::create_dir_all(repo.join("Content")).expect("create local Content dir");
    fs::write(repo.join("Content").join("NewAsset.uasset"), "local asset\n")
        .expect("write local NewAsset.uasset");
    fs::write(repo.join("special [1] file.txt"), "local special\n")
        .expect("write local special file");

    // 5. Non-colliding untracked file (must NOT be staged into worktreeCommit).
    fs::create_dir_all(repo.join("notes")).expect("create notes dir");
    fs::write(repo.join("notes").join("local-only.txt"), "keep untouched\n")
        .expect("write local-only.txt");

    // Capture raw `.git/index` bytes IMMEDIATELY before `begin_transaction` (do NOT run `git status`
    // in between, which could refresh the stat cache).
    let pre_index_bytes = fs::read(repo.join(".git").join("index")).expect("read .git/index");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Integrate,
            target_ref: "incoming".to_string(),
            target_commit: target_oid.clone(),
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed on dirty repo");

    // Regression: raw `.git/index` bytes must be 100% untouched (no cache-tree or stat-cache rewrite).
    let post_index_bytes = fs::read(repo.join(".git").join("index")).expect("read .git/index");
    assert_eq!(
        post_index_bytes, pre_index_bytes,
        "live .git/index must remain byte-for-byte identical after snapshot creation"
    );

    let j = &started.journal;
    assert!(j.has_local_changes);
    assert_eq!(j.operation, TransactionOperation::Integrate);
    assert_eq!(j.state, TransactionState::SnapshotCreated);
    assert_eq!(j.original_branch.as_deref(), Some("main"));
    assert_eq!(j.original_head, head_oid);
    assert_eq!(j.target_commit, target_oid);
    assert_eq!(
        j.snapshots.untracked_colliding,
        vec![
            "Content/NewAsset.uasset".to_string(),
            "special [1] file.txt".to_string(),
        ]
    );

    let idx_ref = j
        .snapshots
        .index_ref
        .as_deref()
        .expect("index_ref must be set");
    let wt_ref = j
        .snapshots
        .worktree_ref
        .as_deref()
        .expect("worktree_ref must be set");
    let wt_commit = j
        .snapshots
        .worktree_commit
        .as_deref()
        .expect("worktree_commit must be set");
    assert_eq!(idx_ref, format!("refs/gitquay/tx/{}/index", j.id));
    assert_eq!(wt_ref, format!("refs/gitquay/tx/{}/worktree", j.id));

    // Verify working tree files were completely unmutated.
    assert_eq!(
        fs::read_to_string(repo.join("staged.txt")).unwrap(),
        "s3-worktree\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "local-unstaged\n"
    );
    assert!(!repo.join("to_delete.txt").exists());
    assert_eq!(
        fs::read_to_string(repo.join("Content").join("NewAsset.uasset")).unwrap(),
        "local asset\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes").join("local-only.txt")).unwrap(),
        "keep untouched\n"
    );

    // Temporary index file must have been cleaned up.
    assert_no_tmp_indices(&started.git_dirs.git_dir);

    // Verify both private refs pin `indexTree` and `worktreeCommit`.
    let pinned_idx = git_ok(&runner, repo, "rev-parse", &[idx_ref])
        .await
        .trim()
        .to_string();
    assert_eq!(pinned_idx, j.snapshots.index_tree);
    let pinned_oid = git_ok(&runner, repo, "rev-parse", &[wt_ref])
        .await
        .trim()
        .to_string();
    assert_eq!(pinned_oid, wt_commit);
    let parent_oid = git_ok(&runner, repo, "rev-parse", &[&format!("{wt_commit}^")])
        .await
        .trim()
        .to_string();
    assert_eq!(parent_oid, head_oid);

    let tx_refs = list_tx_refs(&runner, repo, None)
        .await
        .expect("list_tx_refs should succeed");
    assert_eq!(tx_refs.len(), 2);

    // Verify `indexTree` captured the exact pre-operation staging area (s2-staged, v1).
    let index_staged = git_ok(
        &runner,
        repo,
        "show",
        &[&format!("{}:staged.txt", j.snapshots.index_tree)],
    )
    .await;
    assert_eq!(index_staged, "s2-staged\n");
    let index_tracked = git_ok(
        &runner,
        repo,
        "show",
        &[&format!("{}:tracked.txt", j.snapshots.index_tree)],
    )
    .await;
    assert_eq!(index_tracked, "v1\n");

    // Verify `worktreeCommit` captured worktree versions + deletions + colliding untracked only.
    let wt_staged = git_ok(&runner, repo, "show", &[&format!("{wt_commit}:staged.txt")]).await;
    assert_eq!(wt_staged, "s3-worktree\n");
    let wt_tracked = git_ok(&runner, repo, "show", &[&format!("{wt_commit}:tracked.txt")]).await;
    assert_eq!(wt_tracked, "local-unstaged\n");
    let wt_colliding = git_ok(
        &runner,
        repo,
        "show",
        &[&format!("{wt_commit}:Content/NewAsset.uasset")],
    )
    .await;
    assert_eq!(wt_colliding, "local asset\n");
    let wt_special = git_ok(
        &runner,
        repo,
        "show",
        &[&format!("{wt_commit}:special [1] file.txt")],
    )
    .await;
    assert_eq!(wt_special, "local special\n");

    // Deleted tracked file and non-colliding untracked file must NOT be in `worktreeCommit`.
    let ls_tree = git_ok(&runner, repo, "ls-tree", &["-r", "--name-only", wt_commit]).await;
    let tree_files: Vec<&str> = ls_tree.lines().collect();
    assert!(!tree_files.contains(&"to_delete.txt"));
    assert!(!tree_files.contains(&"notes/local-only.txt"));

    // Starting a second transaction while the first journal is active must be rejected in preflight.
    let second_err = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "incoming".to_string(),
            target_commit: target_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect_err("active transaction journal must block new transaction");
    assert_eq!(second_err.category, ErrorCategory::TransactionFailed);
    assert_eq!(second_err.stage, "tx.preflight.active_transaction");

    // Zero-stash invariant.
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;

    // Cleanup helpers remove both refs and journal cleanly.
    cleanup_tx_refs(&runner, repo, j, None)
        .await
        .expect("cleanup_tx_refs should succeed");
    delete_journal(&started.git_dirs.git_dir).expect("delete_journal should succeed");
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());
    assert!(read_journal(&started.git_dirs.git_dir)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn pinned_index_and_worktree_snapshots_survive_git_gc_prune() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Create 3 distinct versions of `staged.txt`: HEAD ("s1"), staged ("s2-staged"), worktree ("s3-worktree").
    fs::write(repo.join("staged.txt"), "s2-staged\n").expect("write staged version");
    git_ok(&runner, repo, "add", &["staged.txt"]).await;
    fs::write(repo.join("staged.txt"), "s3-worktree\n").expect("write worktree version");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed");

    // Overwrite live index and working tree so neither HEAD nor live index references "s2-staged".
    git_ok(&runner, repo, "reset", &["--hard", "HEAD"]).await;

    // Run aggressive immediate GC & prune; both `indexTree` and `worktreeCommit` must stay reachable.
    git_ok(&runner, repo, "gc", &["--prune=now"]).await;
    git_ok(&runner, repo, "prune", &["--expire=now"]).await;

    let j = &started.journal;
    let staged_content = git_ok(
        &runner,
        repo,
        "show",
        &[&format!("{}:staged.txt", j.snapshots.index_tree)],
    )
    .await;
    assert_eq!(
        staged_content, "s2-staged\n",
        "indexTree and staged-only blobs must survive git gc --prune=now"
    );

    let wt_commit = j.snapshots.worktree_commit.as_deref().unwrap();
    let wt_content = git_ok(&runner, repo, "show", &[&format!("{wt_commit}:staged.txt")]).await;
    assert_eq!(
        wt_content, "s3-worktree\n",
        "worktreeCommit must survive git gc --prune=now"
    );
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;
}

#[tokio::test]
async fn snapshot_captures_rm_cached_recreated_untracked_file_against_head() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    // Create an incoming branch that touches an unrelated file and leaves `tracked.txt` unchanged.
    git_ok(&runner, repo, "checkout", &["-b", "incoming"]).await;
    fs::write(repo.join("unrelated.txt"), "server unrelated\n").expect("write unrelated.txt");
    git_ok(&runner, repo, "add", &["unrelated.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "unrelated incoming commit"]).await;
    let target_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, repo, "checkout", &["main"]).await;

    // Stage removal of `tracked.txt` (`git rm --cached`) and recreate it locally with new content.
    git_ok(&runner, repo, "rm", &["--cached", "tracked.txt"]).await;
    fs::write(repo.join("tracked.txt"), "recreated-local-content\n")
        .expect("recreate tracked.txt");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "incoming".to_string(),
            target_commit: target_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed");

    let j = &started.journal;
    assert!(j.has_local_changes);
    assert!(
        j.snapshots
            .untracked_colliding
            .contains(&"tracked.txt".to_string()),
        "recreated file colliding with originalHead must be captured in untracked_colliding, got: {:?}",
        j.snapshots.untracked_colliding
    );

    // `indexTree` preserves the staged removal (`tracked.txt` is absent).
    let index_files = git_ok(
        &runner,
        repo,
        "ls-tree",
        &["-r", "--name-only", &j.snapshots.index_tree],
    )
    .await;
    assert!(
        !index_files.lines().any(|l| l == "tracked.txt"),
        "indexTree must preserve staged git rm --cached"
    );

    // `worktreeCommit` preserves the recreated local file content so cleaning to HEAD cannot lose it.
    let wt_commit = j.snapshots.worktree_commit.as_deref().unwrap();
    let wt_content = git_ok(&runner, repo, "show", &[&format!("{wt_commit}:tracked.txt")]).await;
    assert_eq!(wt_content, "recreated-local-content\n");
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;
}

#[tokio::test]
async fn concurrent_begin_transaction_allows_only_one_winner() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    fs::write(repo.join("tracked.txt"), "concurrent-dirty\n").expect("dirty tracked.txt");
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "origin/main".to_string(),
        target_commit: head_oid,
    };

    let (r1, r2, r3, r4) = tokio::join!(
        begin_transaction(&runner, repo, &req, PreflightOptions::default()),
        begin_transaction(&runner, repo, &req, PreflightOptions::default()),
        begin_transaction(&runner, repo, &req, PreflightOptions::default()),
        begin_transaction(&runner, repo, &req, PreflightOptions::default()),
    );

    let results = [r1, r2, r3, r4];
    let successes: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
    let failures: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();

    assert_eq!(
        successes.len(),
        1,
        "exactly one concurrent begin_transaction must succeed"
    );
    assert_eq!(failures.len(), 3);
    for err in failures {
        assert_eq!(err.category, ErrorCategory::TransactionFailed);
        assert_eq!(err.stage, "tx.preflight.active_transaction");
    }

    let winner = successes[0];
    let on_disk = read_journal(&winner.git_dirs.git_dir)
        .expect("read_journal should succeed")
        .expect("winner journal should exist");
    assert_eq!(on_disk.id, winner.journal.id);

    // Only the winning transaction's refs exist, and no leftover temp files.
    let tx_refs = list_tx_refs(&runner, repo, None).await.unwrap();
    assert_eq!(tx_refs.len(), 2);
    for r in &tx_refs {
        assert!(
            r.refname.contains(&winner.journal.id),
            "unexpected ref '{}' not belonging to winner '{}'",
            r.refname,
            winner.journal.id
        );
    }
    assert_no_tmp_indices(&winner.git_dirs.git_dir);
    assert_stash_is_empty(&runner, repo, &winner.git_dirs.git_dir).await;
}

#[tokio::test]
async fn snapshot_dirty_repo_works_via_relative_repo_path() {
    let runner = test_runner().await;
    let target_dir = Path::new("target");
    fs::create_dir_all(target_dir).expect("target dir should exist");
    let rel_temp =
        tempfile::tempdir_in(target_dir).expect("relative tempdir under target should be created");
    let rel_repo = target_dir.join(
        rel_temp
            .path()
            .file_name()
            .expect("tempdir should have a directory name"),
    );
    assert!(rel_repo.is_relative(), "test repo path must be relative");

    init_test_repo_at(&runner, &rel_repo).await;
    fs::write(rel_repo.join("tracked.txt"), "relative-dirty\n").expect("dirty tracked.txt");
    let head_oid = git_ok(&runner, &rel_repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let started = begin_transaction(
        &runner,
        &rel_repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("dirty snapshot via relative repo_path should succeed");

    assert!(started.git_dirs.git_dir.is_absolute());
    assert!(started.git_dirs.git_common_dir.is_absolute());
    assert!(started.journal.has_local_changes);
    let wt_commit = started.journal.snapshots.worktree_commit.as_deref().unwrap();
    let wt_content =
        git_ok(&runner, &rel_repo, "show", &[&format!("{wt_commit}:tracked.txt")]).await;
    assert_eq!(wt_content, "relative-dirty\n");
    assert_no_tmp_indices(&started.git_dirs.git_dir);
    assert_stash_is_empty(&runner, &rel_repo, &started.git_dirs.git_dir).await;
}

#[tokio::test]
async fn snapshot_handles_detached_head_and_linked_worktree() {
    let runner = test_runner().await;
    let main_dir = init_test_repo(&runner).await;
    let main_repo = main_dir.path();

    // Create a linked worktree in a separate temporary directory.
    let wt_parent = tempfile::tempdir().expect("worktree tempdir should be created");
    let wt_path = wt_parent.path().join("linked-wt");
    git_ok(
        &runner,
        main_repo,
        "worktree",
        &["add", "--detach", wt_path.to_str().unwrap(), "HEAD"],
    )
    .await;

    let dirs = resolve_git_dirs(&runner, &wt_path, None)
        .await
        .expect("resolve_git_dirs should work in linked worktree");
    assert_ne!(
        dirs.git_dir, dirs.git_common_dir,
        "linked worktree must have distinct git_dir and git_common_dir"
    );

    // Dirty a tracked file inside the detached linked worktree.
    fs::write(wt_path.join("tracked.txt"), "worktree-edit\n").expect("edit tracked.txt");

    let head_oid = git_ok(&runner, &wt_path, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let started = begin_transaction(
        &runner,
        &wt_path,
        &SnapshotRequest {
            operation: TransactionOperation::SwitchBranch,
            target_ref: "main".to_string(),
            target_commit: head_oid.clone(),
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed in detached linked worktree");

    assert!(started.journal.original_branch.is_none());
    assert_eq!(started.journal.original_head, head_oid);
    assert!(started.journal.has_local_changes);
    assert!(journal_path(&dirs.git_dir).exists());
    assert!(
        !journal_path(&dirs.git_common_dir).exists(),
        "journal must live in per-worktree git_dir, not git_common_dir"
    );
    assert_no_tmp_indices(&dirs.git_dir);
    assert_stash_is_empty(&runner, &wt_path, &dirs.git_dir).await;
}

#[tokio::test]
async fn cancelled_begin_transaction_leaves_no_journal_refs_or_temp_files() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    fs::write(repo.join("tracked.txt"), "dirty-before-cancel\n").expect("dirty tracked.txt");
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let token = CancellationToken::new();
    token.cancel();

    let err = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        PreflightOptions {
            editor_guard: None,
            cancel: Some(token),
        },
    )
    .await
    .expect_err("pre-cancelled transaction must fail");
    assert_eq!(err.category, ErrorCategory::Cancelled);

    let git_dir = repo.join(".git");
    assert!(read_journal(&git_dir).unwrap().is_none());
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());
    assert_no_tmp_indices(&git_dir);
    assert_stash_is_empty(&runner, repo, &git_dir).await;
}

#[tokio::test]
async fn snapshot_captures_colliding_ignored_files_and_dirs_while_skipping_unrelated_ignored() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    // Commit a `.gitignore` covering a file, a colliding dir, and an unrelated dir.
    fs::write(
        repo.join(".gitignore"),
        "local_secret.txt\nignored_dir/\nunrelated_ignored/\n",
    )
    .expect("write .gitignore");
    git_ok(&runner, repo, "add", &[".gitignore"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add gitignore"]).await;

    // Incoming branch force-adds `local_secret.txt` and `ignored_dir/asset.uasset`.
    git_ok(&runner, repo, "checkout", &["-b", "incoming"]).await;
    fs::write(repo.join("local_secret.txt"), "server secret\n").expect("write server secret");
    fs::create_dir_all(repo.join("ignored_dir")).expect("create ignored_dir");
    fs::write(
        repo.join("ignored_dir").join("asset.uasset"),
        "server asset\n",
    )
    .expect("write server asset");
    git_ok(
        &runner,
        repo,
        "add",
        &["-f", "local_secret.txt", "ignored_dir/asset.uasset"],
    )
    .await;
    git_ok(&runner, repo, "commit", &["-m", "incoming ignored collisions"]).await;
    let target_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, repo, "checkout", &["main"]).await;

    // Create local ignored files: two colliding with incoming, two unrelated.
    fs::write(repo.join("local_secret.txt"), "local secret\n").expect("write local secret");
    fs::create_dir_all(repo.join("ignored_dir")).expect("create local ignored_dir");
    fs::write(
        repo.join("ignored_dir").join("asset.uasset"),
        "local asset\n",
    )
    .expect("write local asset");
    fs::write(
        repo.join("ignored_dir").join("other_ignored.txt"),
        "not colliding\n",
    )
    .expect("write other_ignored.txt");
    fs::create_dir_all(repo.join("unrelated_ignored")).expect("create unrelated_ignored");
    fs::write(
        repo.join("unrelated_ignored").join("cache.bin"),
        "unrelated cache\n",
    )
    .expect("write cache.bin");

    let pre_index_bytes = fs::read(repo.join(".git").join("index")).expect("read .git/index");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "incoming".to_string(),
            target_commit: target_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should capture colliding ignored files");

    assert_eq!(
        fs::read(repo.join(".git").join("index")).expect("read .git/index"),
        pre_index_bytes,
        "live .git/index must remain byte-for-byte unchanged"
    );

    let j = &started.journal;
    assert!(j.has_local_changes);
    assert_eq!(
        j.snapshots.untracked_colliding,
        vec![
            "ignored_dir/asset.uasset".to_string(),
            "local_secret.txt".to_string(),
        ]
    );

    let wt_commit = j.snapshots.worktree_commit.as_deref().unwrap();
    assert_eq!(
        git_ok(&runner, repo, "show", &[&format!("{wt_commit}:local_secret.txt")]).await,
        "local secret\n"
    );
    assert_eq!(
        git_ok(
            &runner,
            repo,
            "show",
            &[&format!("{wt_commit}:ignored_dir/asset.uasset")]
        )
        .await,
        "local asset\n"
    );

    let ls_tree = git_ok(&runner, repo, "ls-tree", &["-r", "--name-only", wt_commit]).await;
    assert!(!ls_tree.lines().any(|l| l == "ignored_dir/other_ignored.txt"));
    assert!(!ls_tree.lines().any(|l| l == "unrelated_ignored/cache.bin"));
    assert_no_tmp_indices(&started.git_dirs.git_dir);
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;
}

#[tokio::test]
async fn preexisting_tx_ref_survives_failed_capture_with_colliding_id() {
    use crate::tx::snapshot::create_snapshot_internal;
    use crate::tx::TransactionJournal;

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Simulate another worktree owning `refs/gitquay/tx/<id>/worktree` pointing to a sentinel OID.
    let colliding_id = "20261208-120000-abcdef".to_string();
    let existing_wt_ref = TransactionJournal::worktree_ref_for_id(&colliding_id);
    let idx_ref = TransactionJournal::index_ref_for_id(&colliding_id);
    git_ok(&runner, repo, "update-ref", &[&existing_wt_ref, &head_oid]).await;

    fs::write(repo.join("tracked.txt"), "dirty-for-collision\n").expect("dirty tracked.txt");
    let git_dirs = resolve_git_dirs(&runner, repo, None)
        .await
        .expect("resolve_git_dirs should succeed");

    let err = create_snapshot_internal(
        &runner,
        repo,
        &git_dirs,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid.clone(),
        },
        colliding_id,
        None,
    )
    .await
    .expect_err("create-only ref transaction must reject colliding ref name");
    assert_eq!(err.stage, "tx.snapshot.update_ref");

    // Pre-existing ref MUST still point to its original sentinel OID, and the paired index ref
    // must NOT have been created (atomic all-or-nothing ref transaction).
    let surviving_oid = git_ok(&runner, repo, "rev-parse", &[&existing_wt_ref])
        .await
        .trim()
        .to_string();
    assert_eq!(
        surviving_oid, head_oid,
        "pre-existing tx ref must survive a failed capture"
    );
    let refs = list_tx_refs(&runner, repo, None).await.unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].refname, existing_wt_ref);
    assert!(!refs.iter().any(|r| r.refname == idx_ref));
    assert_no_tmp_indices(&git_dirs.git_dir);

    // Also verify the identical-OID case (e.g., two linked worktrees sharing the same committed
    // index tree OID): a pre-existing `index` ref pointing to the EXACT proposed `indexTree` OID
    // MUST survive a failed create-only ref transaction without being deleted by cleanup.
    let exact_index_tree = git_ok(&runner, repo, "rev-parse", &["HEAD^{tree}"])
        .await
        .trim()
        .to_string();
    let colliding_idx_id = "20261208-120000-fedcba".to_string();
    let existing_idx_ref = TransactionJournal::index_ref_for_id(&colliding_idx_id);
    let wt_ref_for_idx = TransactionJournal::worktree_ref_for_id(&colliding_idx_id);
    git_ok(
        &runner,
        repo,
        "update-ref",
        &[&existing_idx_ref, &exact_index_tree],
    )
    .await;

    let err2 = create_snapshot_internal(
        &runner,
        repo,
        &git_dirs,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        colliding_idx_id,
        None,
    )
    .await
    .expect_err("create-only ref transaction must reject colliding index ref with identical OID");
    assert_eq!(err2.stage, "tx.snapshot.update_ref");

    let surviving_idx_oid = git_ok(&runner, repo, "rev-parse", &[&existing_idx_ref])
        .await
        .trim()
        .to_string();
    assert_eq!(
        surviving_idx_oid, exact_index_tree,
        "pre-existing index ref with identical OID must survive failed capture untouched"
    );
    let refs_after = list_tx_refs(&runner, repo, None).await.unwrap();
    assert!(!refs_after.iter().any(|r| r.refname == wt_ref_for_idx));
    assert_no_tmp_indices(&git_dirs.git_dir);
}

#[tokio::test]
async fn post_copy_failure_cleans_up_temp_index_and_oid_checked_delete_protects_foreign_refs() {
    use crate::tx::delete_tx_ref_if_matches;
    use crate::tx::snapshot::create_snapshot_internal;

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();
    let git_dirs = resolve_git_dirs(&runner, repo, None)
        .await
        .expect("resolve_git_dirs should succeed");

    // Trigger a failure AFTER the temporary index has been copied to disk by passing an
    // invalid `target_commit` (resolved inside `capture_with_tmp_index`).
    let err = create_snapshot_internal(
        &runner,
        repo,
        &git_dirs,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/nonexistent".to_string(),
            target_commit: "0000000000000000000000000000000000000000".to_string(),
        },
        "20261208-120000-112233".to_string(),
        None,
    )
    .await
    .expect_err("invalid target_commit must fail after tmp_index creation");
    assert_eq!(err.stage, "tx.snapshot.target");
    assert_no_tmp_indices(&git_dirs.git_dir);
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());

    // Verify OID-checked deletion leaves a ref with a different OID untouched and deletes only
    // when the expected OID matches.
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    let refname = "refs/gitquay/tx/20261208-120000-998877/worktree";
    git_ok(&runner, repo, "update-ref", &[refname, &head_oid]).await;

    delete_tx_ref_if_matches(
        &runner,
        repo,
        refname,
        "1111111111111111111111111111111111111111",
        None,
    )
    .await
    .expect("mismatched OID delete should be a safe no-op");
    assert_eq!(
        git_ok(&runner, repo, "rev-parse", &[refname]).await.trim(),
        head_oid,
        "ref owned by another OID must not be deleted"
    );

    delete_tx_ref_if_matches(&runner, repo, refname, &head_oid, None)
        .await
        .expect("matching OID delete should succeed");
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());
}

#[tokio::test]
async fn consistency_check_rejects_external_head_index_and_marker_mutations() {
    use crate::tx::snapshot::{create_snapshot_internal, verify_repo_consistency};

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();
    let git_dirs = resolve_git_dirs(&runner, repo, None)
        .await
        .expect("resolve_git_dirs should succeed");
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let (_journal, fingerprint) = create_snapshot_internal(
        &runner,
        repo,
        &git_dirs,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        "20261208-120000-445566".to_string(),
        None,
    )
    .await
    .expect("snapshot should succeed");

    // 1. Unmodified repository passes consistency verification.
    verify_repo_consistency(&runner, repo, &git_dirs.git_dir, &fingerprint)
        .await
        .expect("unchanged repo should pass consistency check");

    // 2. External MERGE_HEAD marker fails consistency check.
    fs::write(git_dirs.git_dir.join("MERGE_HEAD"), "deadbeef\n").expect("write MERGE_HEAD");
    let merge_err = verify_repo_consistency(&runner, repo, &git_dirs.git_dir, &fingerprint)
        .await
        .expect_err("external MERGE_HEAD must fail consistency check");
    assert_eq!(merge_err.stage, "tx.snapshot.concurrent_mutation");
    fs::remove_file(git_dirs.git_dir.join("MERGE_HEAD")).expect("remove MERGE_HEAD");

    // 3. External staging change (live `.git/index` mutation) fails consistency check.
    fs::write(repo.join("tracked.txt"), "external-staged\n").expect("modify tracked.txt");
    git_ok(&runner, repo, "add", &["tracked.txt"]).await;
    let idx_err = verify_repo_consistency(&runner, repo, &git_dirs.git_dir, &fingerprint)
        .await
        .expect_err("live index mutation must fail consistency check");
    assert_eq!(idx_err.stage, "tx.snapshot.concurrent_mutation");

    // 4. External commit (HEAD mutation) fails consistency check.
    git_ok(&runner, repo, "commit", &["-m", "external commit"]).await;
    let head_err = verify_repo_consistency(&runner, repo, &git_dirs.git_dir, &fingerprint)
        .await
        .expect_err("external HEAD mutation must fail consistency check");
    assert_eq!(head_err.stage, "tx.snapshot.concurrent_mutation");
}

#[tokio::test]
async fn cancellation_during_committed_reference_transaction_cleans_up_confirmed_refs_and_skips_journal() {
    use std::time::Duration;

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    fs::write(repo.join("tracked.txt"), "dirty-for-hook-cancel\n").expect("dirty tracked.txt");
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let committed_marker = repo.join(".git").join("hook_committed.marker");
    let release_marker = repo.join(".git").join("hook_release.marker");
    let committed_sh = committed_marker.to_string_lossy().replace('\\', "/");
    let release_sh = release_marker.to_string_lossy().replace('\\', "/");

    let hooks_dir = repo.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).expect("create hooks dir");
    let hook_path = hooks_dir.join("reference-transaction");
    let hook_script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"committed\" ]; then\n\
           payload=$(cat)\n\
           case \"$payload\" in\n\
             *refs/gitquay/tx/*)\n\
               if [ ! -f \"{release_sh}\" ]; then\n\
                 touch \"{committed_sh}\"\n\
                 i=0\n\
                 while [ ! -f \"{release_sh}\" ] && [ \"$i\" -lt 200 ]; do\n\
                   sleep 0.05\n\
                   i=$((i + 1))\n\
                 done\n\
               fi\n\
               ;;\n\
           esac\n\
         fi\n\
         exit 0\n"
    );
    fs::write(&hook_path, hook_script).expect("write reference-transaction hook");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&hook_path)
            .expect("hook metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hook_path, perms).expect("chmod +x hook");
    }

    let token = CancellationToken::new();
    let cancel_token = token.clone();
    let committed_for_task = committed_marker.clone();
    let release_for_task = release_marker.clone();

    let watcher = tokio::spawn(async move {
        for _ in 0..200 {
            if committed_for_task.exists() {
                cancel_token.cancel();
                fs::write(&release_for_task, b"go").expect("write release marker");
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        // Always release the hook on timeout so the test never hangs.
        let _ = fs::write(&release_for_task, b"timeout");
        false
    });

    let err = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        PreflightOptions {
            editor_guard: None,
            cancel: Some(token),
        },
    )
    .await
    .expect_err("cancellation during committed reference-transaction must fail");

    let hook_observed = watcher.await.expect("watcher task should complete");
    assert!(
        hook_observed,
        "reference-transaction hook must have paused in committed phase"
    );
    assert_eq!(err.category, ErrorCategory::Cancelled);

    // Both confirmed snapshot refs must have been cleaned up and no journal published.
    let git_dir = repo.join(".git");
    assert!(
        list_tx_refs(&runner, repo, None).await.unwrap().is_empty(),
        "both confirmed snapshot refs must be cleaned up on cancellation"
    );
    assert!(
        read_journal(&git_dir).unwrap().is_none(),
        "transaction.json must not be published when cancelled"
    );
    assert_no_tmp_indices(&git_dir);
    assert_stash_is_empty(&runner, repo, &git_dir).await;
}

#[tokio::test]
async fn deleting_private_symbolic_ref_preserves_target_branch() {
    use crate::tx::{delete_tx_ref, delete_tx_ref_if_matches};

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    git_ok(&runner, repo, "branch", &["protected-branch", &head_oid]).await;

    let sym1 = "refs/gitquay/tx/20261208-120000-sym001/worktree";
    let sym2 = "refs/gitquay/tx/20261208-120000-sym002/worktree";
    git_ok(
        &runner,
        repo,
        "symbolic-ref",
        &[sym1, "refs/heads/protected-branch"],
    )
    .await;
    git_ok(
        &runner,
        repo,
        "symbolic-ref",
        &[sym2, "refs/heads/protected-branch"],
    )
    .await;

    delete_tx_ref(&runner, repo, sym1, None)
        .await
        .expect("delete_tx_ref should remove private symbolic ref");
    delete_tx_ref_if_matches(&runner, repo, sym2, &head_oid, None)
        .await
        .expect("delete_tx_ref_if_matches should remove private symbolic ref");

    assert!(
        list_tx_refs(&runner, repo, None).await.unwrap().is_empty(),
        "both private symbolic refs should be deleted"
    );

    let branch_oid = git_ok(
        &runner,
        repo,
        "rev-parse",
        &["--verify", "refs/heads/protected-branch"],
    )
    .await
    .trim()
    .to_string();
    assert_eq!(
        branch_oid, head_oid,
        "target branch must survive cleanup of private symbolic refs pointing to it"
    );
}

#[tokio::test]
async fn cancellation_during_final_consistency_check_cleans_up_refs_and_skips_journal() {
    use crate::tx::snapshot::set_final_verify_hook;

    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    fs::write(repo.join("tracked.txt"), "dirty-for-final-verify-cancel\n")
        .expect("dirty tracked.txt");
    let head_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let git_dirs = resolve_git_dirs(&runner, repo, None)
        .await
        .expect("resolve_git_dirs should succeed");

    let token = CancellationToken::new();
    let cancel_in_hook = token.clone();
    set_final_verify_hook(&git_dirs.git_dir, move || {
        cancel_in_hook.cancel();
    });

    let err = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit: head_oid,
        },
        PreflightOptions {
            editor_guard: None,
            cancel: Some(token),
        },
    )
    .await
    .expect_err("cancellation during final consistency check must abort publication");

    assert_eq!(err.category, ErrorCategory::Cancelled);
    assert_eq!(err.stage, "tx.journal.publish");
    assert!(
        list_tx_refs(&runner, repo, None).await.unwrap().is_empty(),
        "both confirmed snapshot refs must be cleaned up when cancelled during final verification"
    );
    assert!(
        read_journal(&git_dirs.git_dir).unwrap().is_none(),
        "transaction.json must not be published when cancelled during final verification"
    );
    assert_no_tmp_indices(&git_dirs.git_dir);
    assert_stash_is_empty(&runner, repo, &git_dirs.git_dir).await;
}

#[cfg(unix)]
#[tokio::test]
async fn unix_literal_backslash_filename_does_not_collide_with_directory_path() {
    let runner = test_runner().await;
    let dir = init_test_repo(&runner).await;
    let repo = dir.path();

    // Incoming branch adds `dir/file.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "incoming"]).await;
    fs::create_dir_all(repo.join("dir")).expect("create dir");
    fs::write(repo.join("dir").join("file.txt"), "server dir file\n").expect("write dir/file.txt");
    git_ok(&runner, repo, "add", &["dir/file.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add dir/file.txt"]).await;
    let target_oid = git_ok(&runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, repo, "checkout", &["main"]).await;

    // Create an untracked file whose literal filename on Unix contains a backslash: `dir\file.txt`.
    fs::write(repo.join(r"dir\file.txt"), "literal backslash\n").expect("write literal backslash");

    let started = begin_transaction(
        &runner,
        repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "incoming".to_string(),
            target_commit: target_oid,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("begin_transaction should succeed");

    assert!(
        started.journal.snapshots.untracked_colliding.is_empty(),
        "literal backslash filename must not collide with dir/file.txt, got: {:?}",
        started.journal.snapshots.untracked_colliding
    );
    assert!(!started.journal.has_local_changes);
    assert_stash_is_empty(&runner, repo, &started.git_dirs.git_dir).await;
}
