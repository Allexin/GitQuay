//! Comprehensive real-repository integration test suite for the Zero-Stash
//! Pull / Integrate / Switch Branch Transaction Engine (`docs/SPECIFICATION.md` В§В§4.2вЂ“4.4).
//!
//! Every test uses real temporary Git repositories (`tempfile::TempDir`) and asserts
//! the zero-stash invariant (neither `refs/stash` nor its reflog ever exists) without
//! ever invoking `git stash`.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::ErrorCategory;
use crate::git::{DiffEntry, GitCommand, GitRunner};
use crate::tx::{
    abort_external_git_state, cancel_transaction, continue_after_local_conflicts,
    continue_after_merge_conflicts, execute_transaction, finalize_transaction,
    inspect_recovery_state, invoke_merge_tool, journal_path, list_tx_refs,
    mark_transaction_manually_resolved, read_journal, resolve_conflict, resolve_git_dirs,
    resume_transaction, rollback_active_transaction, AfterUpdateFuture, AfterUpdateHook,
    ConflictKind, ConflictPhase, ConflictResolution, ExternalGitStateKind, MergeToolConfig,
    MergeToolVerificationStatus, PreflightOptions, RecoveryState, SnapshotRequest,
    TransactionOperation, TransactionState,
};

async fn test_runner() -> GitRunner {
    GitRunner::resolve_default(None)
        .await
        .expect("system git (>= 2.30) must be available for tx engine integration tests")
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

async fn head_oid(runner: &GitRunner, repo: &Path) -> String {
    git_ok(runner, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string()
}

async fn current_branch(runner: &GitRunner, repo: &Path) -> String {
    git_ok(runner, repo, "symbolic-ref", &["--short", "HEAD"])
        .await
        .trim()
        .to_string()
}

async fn write_tree_oid(runner: &GitRunner, repo: &Path) -> String {
    git_ok(runner, repo, "write-tree", &[])
        .await
        .trim()
        .to_string()
}

/// Verifies `refs/stash` and its reflog do not exist without ever invoking `git stash`.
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

async fn assert_tx_cleaned_up(runner: &GitRunner, repo: &Path, git_dir: &Path) {
    assert!(
        read_journal(git_dir)
            .expect("read_journal should succeed")
            .is_none(),
        "transaction.json must be removed after finalize/rollback"
    );
    assert!(
        !journal_path(git_dir).exists(),
        "transaction.json file must not exist on disk"
    );
    let tx_refs = list_tx_refs(runner, repo, None)
        .await
        .expect("list_tx_refs should succeed");
    assert!(
        tx_refs.is_empty(),
        "refs/gitquay/tx/* must be empty after finalize/rollback, found: {tx_refs:?}"
    );
    assert!(!git_dir.join("MERGE_HEAD").exists(), "MERGE_HEAD must not remain");
    assert!(
        !git_dir.join("CHERRY_PICK_HEAD").exists(),
        "CHERRY_PICK_HEAD must not remain"
    );
    assert_stash_is_empty(runner, repo, git_dir).await;
}

async fn init_repo(runner: &GitRunner) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let repo = dir.path();
    git_ok(runner, repo, "init", &["-b", "main"]).await;
    git_ok(runner, repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(runner, repo, "config", &["user.email", "test@gitquay.local"]).await;
    git_ok(runner, repo, "config", &["core.autocrlf", "false"]).await;

    fs::write(repo.join("base.txt"), "base-v1\n").expect("write base.txt");
    fs::write(repo.join("shared.txt"), "shared-v1\n").expect("write shared.txt");
    git_ok(runner, repo, "add", &["."]).await;
    git_ok(runner, repo, "commit", &["-m", "initial commit"]).await;
    dir
}

struct RecordingAfterUpdateHook {
    recorded: Arc<Mutex<Vec<DiffEntry>>>,
}

impl AfterUpdateHook for RecordingAfterUpdateHook {
    fn on_after_update<'a>(
        &'a self,
        _repo_path: &'a Path,
        changed_files: &'a [DiffEntry],
    ) -> AfterUpdateFuture<'a> {
        let recorded = Arc::clone(&self.recorded);
        let files = changed_files.to_vec();
        Box::pin(async move {
            recorded.lock().expect("lock").extend(files);
            Ok(())
        })
    }
}

/// Builds a cross-platform external merge tool command for testing.
#[cfg(target_os = "windows")]
fn shell_merge_tool(powershell_script: &str) -> MergeToolConfig {
    MergeToolConfig {
        executable: "powershell".to_string(),
        args: vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            powershell_script.to_string(),
        ],
        builtin_merge_proxy: false,
    }
}

#[cfg(not(target_os = "windows"))]
fn shell_merge_tool(sh_script: &str) -> MergeToolConfig {
    MergeToolConfig {
        executable: "sh".to_string(),
        args: vec!["-c".to_string(), sh_script.to_string()],
        builtin_merge_proxy: false,
    }
}

// ---------------------------------------------------------------------------
// 1. Pull: Clean fast-forward with dirty tree + AfterUpdateHook
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pull_fast_forward_with_dirty_tree_and_after_update_hook() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create a simulated remote branch `remote_main` ahead of `main`.
    git_ok(&runner, repo, "checkout", &["-b", "remote_main"]).await;
    fs::write(repo.join("remote_new.txt"), "from-server\n").unwrap();
    git_ok(&runner, repo, "add", &["remote_new.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Return to `main` and make dirty local edits + non-colliding untracked file.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("base.txt"), "local-dirty-edit\n").unwrap();
    fs::write(repo.join("safe_untracked.txt"), "keep-me\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "remote_main".to_string(),
        target_commit: server_oid.clone(),
    };

    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("clean pull should succeed");
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);
    assert!(step.conflicts.is_empty());
    assert_eq!(head_oid(&runner, repo).await, server_oid);

    // Finalize and verify AfterUpdateHook receives changed files.
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let hook = RecordingAfterUpdateHook {
        recorded: Arc::clone(&recorded),
    };
    let finalized = finalize_transaction(&runner, repo, &step.journal.id, Some(&hook), None)
        .await
        .expect("finalize should succeed");
    assert_eq!(finalized.journal.state, TransactionState::Finalizing);
    assert!(
        finalized
            .changed_files
            .iter()
            .any(|d| d.path == "remote_new.txt"),
        "changed_files should include remote_new.txt: {:?}",
        finalized.changed_files
    );
    assert_eq!(recorded.lock().unwrap().len(), finalized.changed_files.len());

    // Local dirty edit, server file, and non-colliding untracked file all preserved.
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "local-dirty-edit\n");
    assert_eq!(fs::read_to_string(repo.join("remote_new.txt")).unwrap(), "from-server\n");
    assert_eq!(fs::read_to_string(repo.join("safe_untracked.txt")).unwrap(), "keep-me\n");

    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 2. Pull: Two-Phase Conflicts (Phase 1 MERGE_CONFLICTS + Phase 2 LOCAL_CONFLICTS)
//    verifying Keep Local & Use Server direction mapping in BOTH phases!
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pull_two_phase_conflicts_map_keep_local_and_use_server_correctly() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Seed common ancestor with 5 files.
    fs::write(repo.join("p1_keep_local.txt"), "ancestor\n").unwrap();
    fs::write(repo.join("p1_use_server.txt"), "ancestor\n").unwrap();
    fs::write(repo.join("p1_deleted_local.txt"), "ancestor\n").unwrap();
    fs::write(repo.join("p2_keep_local.txt"), "ancestor\n").unwrap();
    fs::write(repo.join("p2_use_server.txt"), "ancestor\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "seed 5 files"]).await;

    // Server branch modifies all 5 files.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("p1_keep_local.txt"), "server-p1\n").unwrap();
    fs::write(repo.join("p1_use_server.txt"), "server-p1\n").unwrap();
    fs::write(repo.join("p1_deleted_local.txt"), "server-modified\n").unwrap();
    fs::write(repo.join("p2_keep_local.txt"), "server-p2\n").unwrap();
    fs::write(repo.join("p2_use_server.txt"), "server-p2\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "server changes"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Local `main` has diverged commit touching the 3 Phase-1 files.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("p1_keep_local.txt"), "local-commit-p1\n").unwrap();
    fs::write(repo.join("p1_use_server.txt"), "local-commit-p1\n").unwrap();
    fs::remove_file(repo.join("p1_deleted_local.txt")).unwrap();
    git_ok(&runner, repo, "add", &["-A"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local diverged commit"]).await;

    // Plus dirty uncommitted working-tree edits touching the 2 Phase-2 files.
    fs::write(repo.join("p2_keep_local.txt"), "local-dirty-p2\n").unwrap();
    fs::write(repo.join("p2_use_server.txt"), "local-dirty-p2\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    // Execute -> stops in Phase 1 MERGE_CONFLICTS.
    let p1 = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("pull should pause at Phase 1 conflicts");
    assert_eq!(p1.journal.state, TransactionState::MergeConflicts);
    assert_eq!(p1.conflicts.len(), 3);
    assert!(p1
        .conflicts
        .iter()
        .any(|c| c.path == "p1_deleted_local.txt" && c.kind == ConflictKind::DeletedByLocal));

    // Attempting to continue before resolving must fail cleanly.
    let premature = continue_after_merge_conflicts(&runner, repo, None)
        .await
        .expect_err("cannot continue with unresolved Phase 1 conflicts");
    assert_eq!(premature.stage, "tx.engine.unresolved_conflicts");

    // Resolve Phase 1 conflicts.
    resolve_conflict(
        &runner,
        repo,
        &p1.journal,
        "p1_keep_local.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();
    resolve_conflict(
        &runner,
        repo,
        &p1.journal,
        "p1_use_server.txt",
        ConflictResolution::UseServer,
        None,
    )
    .await
    .unwrap();
    resolve_conflict(
        &runner,
        repo,
        &p1.journal,
        "p1_deleted_local.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();

    // Advance Phase 1 -> commits merge -> applies dirty worktree -> stops in Phase 2 LOCAL_CONFLICTS.
    let p2 = continue_after_merge_conflicts(&runner, repo, None)
        .await
        .expect("should advance to Phase 2 conflicts");
    assert_eq!(p2.journal.state, TransactionState::LocalConflicts);
    assert_eq!(p2.conflicts.len(), 2);
    assert!(p2
        .conflicts
        .iter()
        .all(|c| c.phase == ConflictPhase::LocalConflicts));

    // Resolve Phase 2 conflicts (reversed Git ours/theirs under the hood!).
    resolve_conflict(
        &runner,
        repo,
        &p2.journal,
        "p2_keep_local.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();
    resolve_conflict(
        &runner,
        repo,
        &p2.journal,
        "p2_use_server.txt",
        ConflictResolution::UseServer,
        None,
    )
    .await
    .unwrap();

    // Advance Phase 2 -> READY_TO_REVIEW.
    let ready = continue_after_local_conflicts(&runner, repo, None)
        .await
        .expect("should advance to READY_TO_REVIEW");
    assert_eq!(ready.journal.state, TransactionState::ReadyToReview);
    assert!(ready.conflicts.is_empty());

    // Finalize.
    finalize_transaction(&runner, repo, &ready.journal.id, None, None)
        .await
        .expect("finalize should succeed");

    // Verify exact final file contents across all 5 files!
    assert_eq!(
        fs::read_to_string(repo.join("p1_keep_local.txt")).unwrap(),
        "local-commit-p1\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("p1_use_server.txt")).unwrap(),
        "server-p1\n"
    );
    assert!(
        !repo.join("p1_deleted_local.txt").exists(),
        "p1_deleted_local.txt should remain deleted after KeepLocal"
    );
    assert_eq!(
        fs::read_to_string(repo.join("p2_keep_local.txt")).unwrap(),
        "local-dirty-p2\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("p2_use_server.txt")).unwrap(),
        "server-p2\n"
    );

    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 3. Integrate & Switch Branch (with dirty tree + colliding untracked file)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn integrate_branch_preserves_dirty_changes_and_finalizes() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "feature/ui"]).await;
    fs::write(repo.join("feature.txt"), "feature-work\n").unwrap();
    git_ok(&runner, repo, "add", &["feature.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add feature.txt"]).await;
    let feature_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("main_only.txt"), "main-commit\n").unwrap();
    git_ok(&runner, repo, "add", &["main_only.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "main commit"]).await;

    // Dirty local change on main.
    fs::write(repo.join("base.txt"), "dirty-on-main\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Integrate,
        target_ref: "feature/ui".to_string(),
        target_commit: feature_oid,
    };

    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("integrate should succeed cleanly");
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    finalize_transaction(&runner, repo, &step.journal.id, None, None)
        .await
        .expect("finalize should succeed");

    assert_eq!(current_branch(&runner, repo).await, "main");
    assert_eq!(fs::read_to_string(repo.join("feature.txt")).unwrap(), "feature-work\n");
    assert_eq!(fs::read_to_string(repo.join("main_only.txt")).unwrap(), "main-commit\n");
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "dirty-on-main\n");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

#[tokio::test]
async fn switch_branch_with_dirty_tree_and_colliding_untracked_supports_cancel_and_apply() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create `other` branch adding `collide.txt` and `other_file.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "other"]).await;
    fs::write(repo.join("other_file.txt"), "from-other\n").unwrap();
    fs::write(repo.join("collide.txt"), "other-version\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "other branch commit"]).await;
    let other_oid = head_oid(&runner, repo).await;

    // Return to `main` with staged+unstaged edits + colliding untracked `collide.txt`.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let main_oid = head_oid(&runner, repo).await;
    fs::write(repo.join("base.txt"), "staged-content\n").unwrap();
    git_ok(&runner, repo, "add", &["base.txt"]).await;
    fs::write(repo.join("base.txt"), "unstaged-worktree-content\n").unwrap();
    fs::write(repo.join("collide.txt"), "local-untracked-collide\n").unwrap();
    let pre_index_tree = write_tree_oid(&runner, repo).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::SwitchBranch,
        target_ref: "other".to_string(),
        target_commit: other_oid.clone(),
    };

    // First attempt: SwitchBranch hits LOCAL_CONFLICTS on `collide.txt`, then user Cancels!
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("switch should pause at local conflict on colliding untracked file");
    assert_eq!(step.journal.state, TransactionState::LocalConflicts);
    assert_eq!(step.conflicts.len(), 1);
    assert_eq!(step.conflicts[0].path, "collide.txt");

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel rollback should succeed");

    // Verify `main` AND `other` branch refs, worktree, colliding untracked file, and indexTree!
    assert_eq!(current_branch(&runner, repo).await, "main");
    assert_eq!(head_oid(&runner, repo).await, main_oid);
    assert_eq!(
        git_ok(&runner, repo, "rev-parse", &["refs/heads/other"])
            .await
            .trim(),
        other_oid,
        "target branch `other` must never be moved during SwitchBranch rollback"
    );
    assert_eq!(
        write_tree_oid(&runner, repo).await,
        pre_index_tree,
        "staged vs unstaged indexTree must be restored byte-for-byte"
    );
    assert_eq!(
        fs::read_to_string(repo.join("base.txt")).unwrap(),
        "unstaged-worktree-content\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("collide.txt")).unwrap(),
        "local-untracked-collide\n"
    );
    assert!(!repo.join("other_file.txt").exists());
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Second attempt: SwitchBranch -> resolve `collide.txt` with KeepLocal -> Apply!
    let step2 = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("second switch should pause at local conflict");
    resolve_conflict(
        &runner,
        repo,
        &step2.journal,
        "collide.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();
    continue_after_local_conflicts(&runner, repo, None)
        .await
        .unwrap();
    finalize_transaction(&runner, repo, &step2.journal.id, None, None)
        .await
        .unwrap();

    assert_eq!(current_branch(&runner, repo).await, "other");
    assert_eq!(head_oid(&runner, repo).await, other_oid);
    assert_eq!(
        fs::read_to_string(repo.join("collide.txt")).unwrap(),
        "local-untracked-collide\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("base.txt")).unwrap(),
        "unstaged-worktree-content\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 4. 3-Way Merge Tool Verification (exit code, modification, conflict markers,
//    and consistent $LOCAL/$REMOTE/$BASE mapping in BOTH Phase 1 and Phase 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merge_tool_verifies_exit_code_modification_markers_and_direction_in_both_phases() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Seed ancestor for Phase 1 and Phase 2 files.
    fs::write(repo.join("p1_merge.txt"), "BASE_P1\n").unwrap();
    fs::write(repo.join("p2_merge.txt"), "BASE_P2\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "seed merge tool files"]).await;

    // Server branch.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("p1_merge.txt"), "SERVER_P1\n").unwrap();
    fs::write(repo.join("p2_merge.txt"), "SERVER_P2\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "server edits"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Local diverged commit for Phase 1 + dirty edit for Phase 2.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("p1_merge.txt"), "LOCAL_P1\n").unwrap();
    git_ok(&runner, repo, "add", &["p1_merge.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local commit p1"]).await;
    fs::write(repo.join("p2_merge.txt"), "LOCAL_DIRTY_P2\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let p1 = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("should hit Phase 1 conflict");
    assert_eq!(p1.journal.state, TransactionState::MergeConflicts);

    // Case A: Non-zero exit code (even though tool writes clean output) -> NOT resolved.
    #[cfg(target_os = "windows")]
    let tool_nonzero = shell_merge_tool("Set-Content -Path $env:MERGED -Value 'edited'; exit 2");
    #[cfg(not(target_os = "windows"))]
    let tool_nonzero = shell_merge_tool("printf 'edited\\n' > \"$MERGED\"; exit 2");

    let res_a = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &p1.journal,
        "p1_merge.txt",
        &tool_nonzero,
        None,
    )
    .await
    .unwrap();
    assert!(!res_a.resolved);
    assert_eq!(res_a.status, MergeToolVerificationStatus::NonZeroExit);
    assert_eq!(res_a.exit_code, 2);
    assert!(!runner.unmerged_files(repo, None).await.unwrap().is_empty());

    // Case B: Exit 0 without modifying `$MERGED` -> NOT resolved.
    #[cfg(target_os = "windows")]
    let tool_noop = shell_merge_tool("exit 0");
    #[cfg(not(target_os = "windows"))]
    let tool_noop = shell_merge_tool("exit 0");

    let res_b = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &p1.journal,
        "p1_merge.txt",
        &tool_noop,
        None,
    )
    .await
    .unwrap();
    assert!(!res_b.resolved);
    assert_eq!(res_b.status, MergeToolVerificationStatus::Unmodified);

    // Case C: Exit 0 and modifies `$MERGED`, but conflict markers remain -> NOT resolved.
    #[cfg(target_os = "windows")]
    let tool_markers = shell_merge_tool(
        "Set-Content -Path $env:MERGED -Value \"<<<<<<< HEAD`nlocal`n=======`nserver`n>>>>>>> server\"",
    );
    #[cfg(not(target_os = "windows"))]
    let tool_markers = shell_merge_tool(
        "printf '<<<<<<< HEAD\\nlocal\\n=======\\nserver\\n>>>>>>> server\\n' > \"$MERGED\"",
    );

    let res_c = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &p1.journal,
        "p1_merge.txt",
        &tool_markers,
        None,
    )
    .await
    .unwrap();
    assert!(!res_c.resolved);
    assert_eq!(
        res_c.status,
        MergeToolVerificationStatus::ConflictMarkersRemain
    );

    // Case D (Phase 1): Tool combines $BASE, $LOCAL, $REMOTE and writes clean output -> RESOLVED!
    #[cfg(target_os = "windows")]
    let tool_combine = shell_merge_tool(
        "$b=(Get-Content -Raw $env:BASE).Trim(); $l=(Get-Content -Raw $env:LOCAL).Trim(); $r=(Get-Content -Raw $env:REMOTE).Trim(); Set-Content -NoNewline -Path $env:MERGED -Value \"B=$b|L=$l|R=$r\"",
    );
    #[cfg(not(target_os = "windows"))]
    let tool_combine = shell_merge_tool(
        "printf 'B=%s|L=%s|R=%s' \"$(tr -d '\\r\\n' < \"$BASE\")\" \"$(tr -d '\\r\\n' < \"$LOCAL\")\" \"$(tr -d '\\r\\n' < \"$REMOTE\")\" > \"$MERGED\"",
    );

    let res_d1 = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &p1.journal,
        "p1_merge.txt",
        &tool_combine,
        None,
    )
    .await
    .unwrap();
    assert!(res_d1.resolved);
    assert_eq!(res_d1.status, MergeToolVerificationStatus::Resolved);
    assert_eq!(
        fs::read_to_string(repo.join("p1_merge.txt")).unwrap(),
        "B=BASE_P1|L=LOCAL_P1|R=SERVER_P1"
    );

    // Advance to Phase 2 LOCAL_CONFLICTS and run the EXACT same merge tool!
    // $LOCAL MUST still be the user's dirty version and $REMOTE MUST still be the server's version!
    let p2 = continue_after_merge_conflicts(&runner, repo, None)
        .await
        .expect("should reach Phase 2 conflicts");
    assert_eq!(p2.journal.state, TransactionState::LocalConflicts);

    let res_d2 = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &p2.journal,
        "p2_merge.txt",
        &tool_combine,
        None,
    )
    .await
    .unwrap();
    assert!(res_d2.resolved);
    assert_eq!(res_d2.status, MergeToolVerificationStatus::Resolved);
    assert_eq!(
        fs::read_to_string(repo.join("p2_merge.txt")).unwrap(),
        "B=BASE_P2|L=LOCAL_DIRTY_P2|R=SERVER_P2"
    );

    continue_after_local_conflicts(&runner, repo, None)
        .await
        .unwrap();
    finalize_transaction(&runner, repo, &p2.journal.id, None, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 5. Cancel & Crash Recovery: Exact Byte-for-Byte Rollback (HEAD, worktree,
//    colliding untracked files, staged vs unstaged indexTree)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_restores_head_worktree_colliding_untracked_and_exact_index_tree_byte_for_byte() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Add a tracked file to delete in worktree later.
    fs::write(repo.join("to_delete.txt"), "will-delete-in-worktree\n").unwrap();
    git_ok(&runner, repo, "add", &["to_delete.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add to_delete.txt"]).await;

    // Server branch modifies `shared.txt` and adds `colliding.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-conflict\n").unwrap();
    fs::write(repo.join("colliding.txt"), "server-colliding\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Local `main` diverges on `shared.txt` (guarantees Phase 1 MERGE_CONFLICTS).
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-commit-conflict\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local diverged"]).await;
    let original_head = head_oid(&runner, repo).await;

    // Build complex staged vs unstaged split + colliding untracked + safe untracked:
    // 1) `base.txt`: staged = "v2_staged", worktree = "v3_worktree"
    fs::write(repo.join("base.txt"), "v2_staged\n").unwrap();
    git_ok(&runner, repo, "add", &["base.txt"]).await;
    fs::write(repo.join("base.txt"), "v3_worktree\n").unwrap();
    // 2) `staged_new.txt`: new file staged = "new_staged", worktree = "new_worktree"
    fs::write(repo.join("staged_new.txt"), "new_staged\n").unwrap();
    git_ok(&runner, repo, "add", &["staged_new.txt"]).await;
    fs::write(repo.join("staged_new.txt"), "new_worktree\n").unwrap();
    // 3) `to_delete.txt`: deleted in worktree only (still present in index)
    fs::remove_file(repo.join("to_delete.txt")).unwrap();
    // 4) `colliding.txt`: untracked colliding with server commit
    fs::write(repo.join("colliding.txt"), "my-local-untracked\n").unwrap();
    // 5) `safe_untracked.txt`: non-colliding untracked
    fs::write(repo.join("safe_untracked.txt"), "untouched\n").unwrap();

    let pre_index_tree = write_tree_oid(&runner, repo).await;
    let pre_staged_base = git_ok(&runner, repo, "show", &[":base.txt"]).await;
    let pre_staged_new = git_ok(&runner, repo, "show", &[":staged_new.txt"]).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    // Execute -> pauses in MERGE_CONFLICTS (simulating crash right here!).
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("pull should stop at MERGE_CONFLICTS");
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    // Simulate app restart -> startup inspection detects RECOVERY_REQUIRED.
    let recovery = inspect_recovery_state(&runner, repo, None)
        .await
        .expect("inspect_recovery_state should succeed");
    match recovery {
        RecoveryState::TransactionRecoveryRequired {
            journal,
            interrupted_state,
            unmerged_files,
            can_rollback,
            can_resume,
            can_mark_resolved,
        } => {
            assert_eq!(journal.state, TransactionState::RecoveryRequired);
            assert_eq!(interrupted_state, TransactionState::MergeConflicts);
            assert_eq!(unmerged_files, vec!["shared.txt".to_string()]);
            assert!(can_rollback);
            assert!(can_resume);
            assert!(!can_mark_resolved);
        }
        other => panic!("expected TransactionRecoveryRequired, got {other:?}"),
    }

    // Mark-as-manually-resolved MUST refuse while conflicts are still unmerged.
    let manual_err = mark_transaction_manually_resolved(&runner, repo, &step.journal.id, None)
        .await
        .expect_err("manual resolve must refuse when unmerged files exist");
    assert_eq!(manual_err.stage, "tx.recovery.unresolved_conflicts");

    // Crash Recovery Rollback (uses identical rollback_transaction code path as Cancel).
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect("crash recovery rollback should succeed");

    // Verify exact byte-for-byte restoration of everything!
    assert_eq!(current_branch(&runner, repo).await, "main");
    assert_eq!(head_oid(&runner, repo).await, original_head);
    assert_eq!(
        write_tree_oid(&runner, repo).await,
        pre_index_tree,
        "indexTree must match pre-operation staging area byte-for-byte"
    );
    assert_eq!(git_ok(&runner, repo, "show", &[":base.txt"]).await, pre_staged_base);
    assert_eq!(
        git_ok(&runner, repo, "show", &[":staged_new.txt"]).await,
        pre_staged_new
    );
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "v3_worktree\n");
    assert_eq!(
        fs::read_to_string(repo.join("staged_new.txt")).unwrap(),
        "new_worktree\n"
    );
    assert!(!repo.join("to_delete.txt").exists());
    assert_eq!(
        fs::read_to_string(repo.join("colliding.txt")).unwrap(),
        "my-local-untracked\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("safe_untracked.txt")).unwrap(),
        "untouched\n"
    );

    // `colliding.txt` must be untracked again (not staged in index).
    let status = runner.status(repo, None).await.unwrap();
    assert!(
        status
            .entries
            .iter()
            .any(|e| e.path == "colliding.txt" && e.xy == "??"),
        "colliding.txt must be untracked again after rollback: {:?}",
        status.entries
    );

    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
    assert_eq!(
        inspect_recovery_state(&runner, repo, None).await.unwrap(),
        RecoveryState::Clean
    );
}

// ---------------------------------------------------------------------------
// 6. Crash Recovery: Resume Conflict Resolution & Mark as Manually Resolved
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crash_recovery_resume_and_mark_manually_resolved() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Server edits `shared.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Local `main` has dirty edit on `shared.txt` (triggers Phase 2 LOCAL_CONFLICTS).
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-dirty-v2\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let p2 = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("should pause in LOCAL_CONFLICTS");
    assert_eq!(p2.journal.state, TransactionState::LocalConflicts);

    // Simulate crash & restart -> inspect -> Resume Conflict Resolution!
    let inspected = inspect_recovery_state(&runner, repo, None).await.unwrap();
    assert!(matches!(
        inspected,
        RecoveryState::TransactionRecoveryRequired {
            interrupted_state: TransactionState::LocalConflicts,
            can_resume: true,
            ..
        }
    ));

    let resumed = resume_transaction(&runner, repo, None)
        .await
        .expect("resume should restore LOCAL_CONFLICTS");
    assert_eq!(resumed.journal.state, TransactionState::LocalConflicts);
    assert_eq!(resumed.conflicts.len(), 1);

    // Resolve and advance to READY_TO_REVIEW, then simulate another restart and use
    // "Mark as Manually Resolved".
    resolve_conflict(
        &runner,
        repo,
        &resumed.journal,
        "shared.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();
    let ready = continue_after_local_conflicts(&runner, repo, None)
        .await
        .unwrap();
    assert_eq!(ready.journal.state, TransactionState::ReadyToReview);

    mark_transaction_manually_resolved(&runner, repo, &ready.journal.id, None)
        .await
        .expect("mark_transaction_manually_resolved should succeed in clean READY_TO_REVIEW");

    assert_eq!(
        fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "local-dirty-v2\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 7. External Interrupted Git State Detection & Clean Abort (MERGE / REBASE / CHERRY-PICK)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn external_interrupted_merge_rebase_and_cherry_pick_can_be_detected_and_aborted() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create two diverged branches modifying `shared.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "other"]).await;
    fs::write(repo.join("shared.txt"), "other-branch-change\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "other change"]).await;
    let other_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "main-branch-change\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "main change"]).await;
    let main_oid = head_oid(&runner, repo).await;

    // 1. External MERGE conflict (no GitQuay journal).
    let _ = runner
        .run(GitCommand::new("merge").cwd(repo).arg(&other_oid))
        .await;
    let state = inspect_recovery_state(&runner, repo, None).await.unwrap();
    assert!(matches!(
        state,
        RecoveryState::ExternalGitState { ref state } if state.kind == ExternalGitStateKind::Merge
    ));
    let aborted = abort_external_git_state(&runner, repo, None)
        .await
        .expect("abort external merge should succeed")
        .expect("should report aborted merge");
    assert_eq!(aborted.kind, ExternalGitStateKind::Merge);
    assert_eq!(head_oid(&runner, repo).await, main_oid);
    assert_eq!(
        inspect_recovery_state(&runner, repo, None).await.unwrap(),
        RecoveryState::Clean
    );

    // 2. External CHERRY-PICK conflict (no GitQuay journal).
    let _ = runner
        .run(GitCommand::new("cherry-pick").cwd(repo).arg(&other_oid))
        .await;
    let state = inspect_recovery_state(&runner, repo, None).await.unwrap();
    assert!(matches!(
        state,
        RecoveryState::ExternalGitState { ref state } if state.kind == ExternalGitStateKind::CherryPick
    ));
    let aborted = abort_external_git_state(&runner, repo, None)
        .await
        .expect("abort external cherry-pick should succeed")
        .expect("should report aborted cherry-pick");
    assert_eq!(aborted.kind, ExternalGitStateKind::CherryPick);
    assert_eq!(head_oid(&runner, repo).await, main_oid);
    assert_eq!(
        inspect_recovery_state(&runner, repo, None).await.unwrap(),
        RecoveryState::Clean
    );

    // 3. External REBASE conflict (no GitQuay journal).
    let _ = runner
        .run(GitCommand::new("rebase").cwd(repo).arg(&other_oid))
        .await;
    let state = inspect_recovery_state(&runner, repo, None).await.unwrap();
    assert!(matches!(
        state,
        RecoveryState::ExternalGitState { ref state } if state.kind == ExternalGitStateKind::Rebase
    ));
    let aborted = abort_external_git_state(&runner, repo, None)
        .await
        .expect("abort external rebase should succeed")
        .expect("should report aborted rebase");
    assert_eq!(aborted.kind, ExternalGitStateKind::Rebase);
    assert_eq!(head_oid(&runner, repo).await, main_oid);
    assert_eq!(
        inspect_recovery_state(&runner, repo, None).await.unwrap(),
        RecoveryState::Clean
    );

    // 4. Calling abort_external_git_state while a GitQuay journal IS active must fail cleanly.
    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "other".to_string(),
        target_commit: other_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("pull should stop in MERGE_CONFLICTS");
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    let err = abort_external_git_state(&runner, repo, None)
        .await
        .expect_err("external abort must refuse when GitQuay journal is active");
    assert_eq!(err.category, ErrorCategory::TransactionFailed);
    assert_eq!(err.stage, "tx.external_abort.active_journal");

    cancel_transaction(&runner, repo, &step.journal.id, None).await.unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 8. Regression: File/directory, symlink, and case-only collisions (Finding 1)
// ---------------------------------------------------------------------------

fn probe_real_symlink_support() -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
    #[cfg(target_os = "windows")]
    {
        let Ok(probe_dir) = tempfile::tempdir() else {
            return false;
        };
        let target = probe_dir.path().join("target_dir");
        let link = probe_dir.path().join("probe_link");
        if fs::create_dir_all(&target).is_err() {
            return false;
        }
        std::os::windows::fs::symlink_dir(&target, &link).is_ok()
    }
}

#[tokio::test]
async fn clean_worktree_handles_file_dir_symlink_and_case_only_collisions_safely() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // On Unix and elevated/Developer-Mode Windows (including GitHub Actions `windows-latest`),
    // explicitly enable `core.symlinks = true` so Git materializes real filesystem symlinks
    // rather than falling back to plain text files.
    let symlinks_supported = probe_real_symlink_support();
    if symlinks_supported {
        git_ok(&runner, repo, "config", &["core.symlinks", "true"]).await;
    }

    // Create a sibling directory outside the worktree to prove symlink traversal never escapes.
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside_sentinel = outside_dir.path().join("sentinel.txt");
    fs::write(&outside_sentinel, "do-not-delete\n").unwrap();

    // Commit a Git symlink entry `escape_link -> <outside_dir>` using update-index (works on
    // Windows without needing elevated symlink privilege). Always store POSIX forward slashes
    // (relative sibling path when under the same temp parent) so Git for Windows's `mingw_readlink`
    // (which converts `\` -> `/`) matches the index blob byte-for-byte when `core.symlinks = true`
    // on elevated Windows runners.
    let link_target = outside_dir
        .path()
        .file_name()
        .filter(|_| outside_dir.path().parent() == repo.parent())
        .map(|name| format!("../{}", name.to_string_lossy()))
        .unwrap_or_else(|| outside_dir.path().to_string_lossy().replace('\\', "/"));
    let link_target_blob = runner
        .run(
            GitCommand::new("hash-object")
                .cwd(repo)
                .args(["-w", "--stdin"])
                .stdin_bytes(link_target.into_bytes()),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git_ok(
        &runner,
        repo,
        "update-index",
        &[
            "--add",
            "--cacheinfo",
            "120000",
            &link_target_blob,
            "escape_link",
        ],
    )
    .await;
    fs::write(repo.join("CaseFile.txt"), "head-case\n").unwrap();
    git_ok(&runner, repo, "add", &["CaseFile.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add symlink and CaseFile"]).await;

    // Materialize `escape_link` into the working tree via Git and verify real symlink behavior
    // when supported by the host OS/privileges.
    git_ok(&runner, repo, "checkout", &["--", "escape_link"]).await;
    let escape_path = repo.join("escape_link");
    let materialized_meta =
        fs::symlink_metadata(&escape_path).expect("Git should materialize escape_link");
    if symlinks_supported {
        assert!(
            crate::platform::fs_ops::is_symlink_or_junction(&materialized_meta),
            "when real symlinks are supported, Git must materialize escape_link as a real symlink"
        );
    }
    let clean_status = git_ok(&runner, repo, "status", &["--porcelain=v2", "-z"]).await;
    assert!(
        clean_status.is_empty(),
        "materialized symlink must be clean in git status, got: {clean_status:?}"
    );

    // Server branch adds a file `docs` (D/F collision with untracked `docs/nested/note.txt`).
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("docs"), "server-docs-file\n").unwrap();
    git_ok(&runner, repo, "add", &["docs"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add docs file"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`:
    // 1. Create untracked `docs/nested/note.txt` (D/F collision with incoming file `docs`).
    // 2. Replace `escape_link` with a local directory `escape_link/sentinel.txt` (simulating a
    //    dirty directory colliding with a tracked symlink in HEAD).
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::create_dir_all(repo.join("docs").join("nested")).unwrap();
    fs::write(repo.join("docs").join("nested").join("note.txt"), "local-note\n").unwrap();
    if let Ok(meta) = fs::symlink_metadata(&escape_path) {
        if crate::platform::fs_ops::is_symlink_dir(&meta) || meta.file_type().is_dir() {
            fs::remove_dir(&escape_path).expect("remove materialized directory symlink");
        } else {
            fs::remove_file(&escape_path).expect("remove materialized file/symlink");
        }
    }
    fs::create_dir_all(&escape_path).unwrap();
    fs::write(escape_path.join("sentinel.txt"), "local-child\n").unwrap();

    // Also test case-only collision via `core.ignorecase = true`.
    git_ok(&runner, repo, "config", &["core.ignorecase", "true"]).await;
    fs::write(repo.join("casefile.txt"), "local-case-edit\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("pull with D/F, symlink, and case collisions should not fail catastrophically");

    // Outside sentinel MUST remain completely untouched!
    assert_eq!(
        fs::read_to_string(&outside_sentinel).unwrap(),
        "do-not-delete\n",
        "cleaning collisions must never follow symlinks outside the worktree"
    );
    assert!(
        matches!(
            step.journal.state,
            TransactionState::ReadyToReview | TransactionState::LocalConflicts
        ),
        "unexpected state: {:?}",
        step.journal.state
    );

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel should restore pre-op state");
    assert_eq!(
        fs::read_to_string(repo.join("docs").join("nested").join("note.txt")).unwrap(),
        "local-note\n"
    );
    assert_eq!(
        fs::read_to_string(escape_path.join("sentinel.txt")).unwrap(),
        "local-child\n",
        "cancel must restore the original local colliding directory bytes"
    );
    assert_eq!(
        fs::read_to_string(&outside_sentinel).unwrap(),
        "do-not-delete\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 9. Regression: Staged-only content is rejected before cleaning worktree (Finding 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rejects_staged_only_content_before_cleaning_worktree() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("remote_only.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["remote_only.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let original_head = head_oid(&runner, repo).await;

    // Stage version B, then edit working tree back to HEAD version A (`base-v1\n`).
    fs::write(repo.join("base.txt"), "staged-only-version-B\n").unwrap();
    git_ok(&runner, repo, "add", &["base.txt"]).await;
    fs::write(repo.join("base.txt"), "base-v1\n").unwrap();
    let pre_index_tree = write_tree_oid(&runner, repo).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let err = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect_err("staged-only content must be rejected before cleaning worktree");
    assert_eq!(err.stage, "tx.engine.staged_only_changes");

    // Both staged version B and working tree version A must remain completely untouched.
    assert_eq!(head_oid(&runner, repo).await, original_head);
    assert_eq!(write_tree_oid(&runner, repo).await, pre_index_tree);
    assert_eq!(
        git_ok(&runner, repo, "show", &[":base.txt"]).await,
        "staged-only-version-B\n"
    );
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "base-v1\n");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Case 2: Stage version B of an existing tracked file, then DELETE the working copy!
    // Both diffs (`HEAD..indexTree` and `HEAD..worktreeCommit`) contain `base.txt`, but the
    // worktree deleted it; Phase 2 would replay the deletion and Apply would drop staged B.
    fs::remove_file(repo.join("base.txt")).unwrap();
    let err2 = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect_err("staged B with deleted working copy must be rejected before cleaning worktree");
    assert_eq!(err2.stage, "tx.engine.staged_only_changes");
    assert_eq!(
        git_ok(&runner, repo, "show", &[":base.txt"]).await,
        "staged-only-version-B\n",
        "staged version B must remain intact in index"
    );
    assert!(!repo.join("base.txt").exists());
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 10. Regression: Terminal cleanup checkpoints & missing snapshot guard (Finding 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn terminal_cleanup_checkpoints_survive_interruption_between_ref_and_journal_deletion() {
    use crate::error::AppError;
    use crate::tx::journal::arm_before_delete_journal_fault;
    use crate::tx::write_journal_atomic;

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("server_add.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["server_add.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server add"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("base.txt"), "local-edit\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid.clone(),
    };

    // Case A: Real `finalize_transaction` interrupted right before `delete_journal` (after
    // persisting `Finalizing + cleanup_only = true` and unpinning all refs).
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    arm_before_delete_journal_fault(
        &git_dir,
        AppError::io("tx.journal.delete", "simulated crash before journal delete", None),
    );
    let fin_err = finalize_transaction(&runner, repo, &step.journal.id, None, None)
        .await
        .expect_err("fault injection should interrupt right before journal delete");
    assert_eq!(fin_err.stage, "tx.journal.delete");

    // Production code MUST have persisted `Finalizing + cleanup_only = true` and deleted refs!
    let persisted = read_journal(&git_dir).unwrap().expect("journal should still exist");
    assert_eq!(persisted.state, TransactionState::Finalizing);
    assert!(persisted.cleanup_only);
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());

    // Cancel / Rollback MUST refuse once Finalizing is durable!
    let cancel_err = cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect_err("cancel must refuse once FINALIZING is durable");
    assert_eq!(cancel_err.stage, "tx.rollback.already_finalizing");

    let inspected = inspect_recovery_state(&runner, repo, None).await.unwrap();
    assert!(matches!(
        inspected,
        RecoveryState::TransactionRecoveryRequired {
            interrupted_state: TransactionState::Finalizing,
            can_resume: true,
            ..
        }
    ));

    // Resuming finishes cleanup without touching worktree.
    resume_transaction(&runner, repo, None)
        .await
        .expect("resume should finish cleanup_only FINALIZING");
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "local-edit\n");
    assert_eq!(head_oid(&runner, repo).await, server_oid);
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Case B: Real `rollback_active_transaction` interrupted right before `delete_journal`,
    // followed by `git gc --prune=now` pruning unpinned snapshot objects!
    let dir_b = init_repo(&runner).await;
    let repo_b = dir_b.path();
    let git_dir_b = resolve_git_dirs(&runner, repo_b, None).await.unwrap().git_dir;

    git_ok(&runner, repo_b, "checkout", &["-b", "server"]).await;
    fs::write(repo_b.join("server_add2.txt"), "server2\n").unwrap();
    git_ok(&runner, repo_b, "add", &["server_add2.txt"]).await;
    git_ok(&runner, repo_b, "commit", &["-m", "server add 2"]).await;
    let server_oid2 = head_oid(&runner, repo_b).await;

    git_ok(&runner, repo_b, "checkout", &["main"]).await;
    fs::write(repo_b.join("base.txt"), "restored-precious-work\n").unwrap();
    let req2 = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid2.clone(),
    };
    let step2 = execute_transaction(&runner, repo_b, &req2, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step2.journal.state, TransactionState::ReadyToReview);

    arm_before_delete_journal_fault(
        &git_dir_b,
        AppError::io("tx.journal.delete", "simulated crash after rollback ref delete", None),
    );
    let rb_err = rollback_active_transaction(&runner, repo_b, Some(&step2.journal.id), None)
        .await
        .expect_err("fault injection should interrupt right before journal delete");
    assert_eq!(rb_err.stage, "tx.journal.delete");

    let persisted_rb = read_journal(&git_dir_b).unwrap().expect("journal should exist");
    assert_eq!(persisted_rb.state, TransactionState::RollingBack);
    assert!(persisted_rb.cleanup_only);
    assert!(list_tx_refs(&runner, repo_b, None).await.unwrap().is_empty());

    // Prune unpinned snapshot objects and retry rollback: must succeed without touching worktree!
    git_ok(&runner, repo_b, "gc", &["--prune=now"]).await;
    rollback_active_transaction(&runner, repo_b, Some(&step2.journal.id), None)
        .await
        .expect("cleanup_only rollback retry must succeed even after git gc --prune=now");
    assert_eq!(
        fs::read_to_string(repo_b.join("base.txt")).unwrap(),
        "restored-precious-work\n",
        "already-restored worktree edits must never be erased by a cleanup_only rollback retry"
    );
    assert_tx_cleaned_up(&runner, repo_b, &git_dir_b).await;

    // Case C: Real `mark_transaction_manually_resolved` interrupted right before `delete_journal`
    // must persist `Finalizing + cleanup_only = true` before unpinning refs so Cancel refuses!
    let step3 = execute_transaction(&runner, repo_b, &req2, PreflightOptions::default())
        .await
        .unwrap();
    arm_before_delete_journal_fault(
        &git_dir_b,
        AppError::io("tx.journal.delete", "simulated crash in mark manually resolved", None),
    );
    let manual_err = mark_transaction_manually_resolved(&runner, repo_b, &step3.journal.id, None)
        .await
        .expect_err("fault injection should interrupt before journal delete");
    assert_eq!(manual_err.stage, "tx.journal.delete");

    let persisted_manual = read_journal(&git_dir_b).unwrap().expect("journal should exist");
    assert_eq!(persisted_manual.state, TransactionState::Finalizing);
    assert!(persisted_manual.cleanup_only);
    assert!(list_tx_refs(&runner, repo_b, None).await.unwrap().is_empty());

    let cancel_after_manual = cancel_transaction(&runner, repo_b, &step3.journal.id, None)
        .await
        .expect_err("cancel must refuse after mark_transaction_manually_resolved committed");
    assert_eq!(cancel_after_manual.stage, "tx.rollback.already_finalizing");

    mark_transaction_manually_resolved(&runner, repo_b, &step3.journal.id, None)
        .await
        .expect("retrying mark_transaction_manually_resolved should finish cleanup");
    assert_tx_cleaned_up(&runner, repo_b, &git_dir_b).await;

    // Case D: Missing snapshot object with `cleanup_only = false` must refuse BEFORE destructive reset!
    let mut broken_journal = step2.journal.clone();
    broken_journal.state = TransactionState::ReadyToReview;
    broken_journal.cleanup_only = false;
    broken_journal.snapshots.worktree_commit =
        Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    write_journal_atomic(&git_dir_b, &broken_journal).unwrap();

    let err = rollback_active_transaction(&runner, repo_b, Some(&broken_journal.id), None)
        .await
        .expect_err("rollback must refuse when snapshot object is missing");
    assert_eq!(err.stage, "tx.rollback.snapshot_missing");
    assert_eq!(
        fs::read_to_string(repo_b.join("base.txt")).unwrap(),
        "restored-precious-work\n",
        "worktree must remain untouched when snapshot verification fails"
    );

    crate::tx::delete_journal(&git_dir_b).unwrap();
    assert_tx_cleaned_up(&runner, repo_b, &git_dir_b).await;
}

// ---------------------------------------------------------------------------
// 11. Regression: Concurrent Apply/Cancel serialization & stale conflict request (Finding 4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_apply_and_cancel_serialize_and_stale_conflict_request_is_rejected() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("base.txt"), "dirty-work\n").unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid.clone(),
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    // Race Apply (finalize) and Cancel concurrently on the same worktree.
    let (apply_res, cancel_res) = tokio::join!(
        finalize_transaction(&runner, repo, &step.journal.id, None, None),
        cancel_transaction(&runner, repo, &step.journal.id, None),
    );
    assert_ne!(
        apply_res.is_ok(),
        cancel_res.is_ok(),
        "exactly one of concurrent Apply/Cancel must succeed; apply={apply_res:?}, cancel={cancel_res:?}"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Test stale Apply, stale Cancel, AND stale conflict requests against a replacement transaction!
    let dir2 = init_repo(&runner).await;
    let repo2 = dir2.path();
    let git_dir2 = resolve_git_dirs(&runner, repo2, None).await.unwrap().git_dir;

    git_ok(&runner, repo2, "checkout", &["-b", "server"]).await;
    fs::write(repo2.join("shared.txt"), "server-conflict\n").unwrap();
    git_ok(&runner, repo2, "add", &["shared.txt"]).await;
    git_ok(&runner, repo2, "commit", &["-m", "server conflict"]).await;
    let s2_oid = head_oid(&runner, repo2).await;

    git_ok(&runner, repo2, "checkout", &["main"]).await;
    fs::write(repo2.join("shared.txt"), "local-dirty\n").unwrap();

    let req_tx1 = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: s2_oid.clone(),
    };
    let tx1 = execute_transaction(&runner, repo2, &req_tx1, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(tx1.journal.state, TransactionState::LocalConflicts);
    let stale_journal = tx1.journal.clone();

    cancel_transaction(&runner, repo2, &stale_journal.id, None)
        .await
        .unwrap();

    // Start replacement Tx #2 (new ID).
    let tx2 = execute_transaction(&runner, repo2, &req_tx1, PreflightOptions::default())
        .await
        .unwrap();
    assert_ne!(tx2.journal.id, stale_journal.id);

    // 1. Stale conflict request using Tx #1's journal MUST be rejected!
    let err = resolve_conflict(
        &runner,
        repo2,
        &stale_journal,
        "shared.txt",
        ConflictResolution::UseServer,
        None,
    )
    .await
    .expect_err("stale journal must be rejected");
    assert_eq!(err.stage, "tx.conflict.stale_transaction");

    // 2. Stale Cancel using Tx #1's ID MUST be rejected without cancelling Tx #2!
    let stale_cancel_err = cancel_transaction(&runner, repo2, &stale_journal.id, None)
        .await
        .expect_err("stale cancel must be rejected");
    assert_eq!(stale_cancel_err.stage, "tx.rollback.stale_transaction");

    // 3. Stale Apply using Tx #1's ID MUST be rejected without finalizing Tx #2!
    let stale_apply_err = finalize_transaction(&runner, repo2, &stale_journal.id, None, None)
        .await
        .expect_err("stale finalize must be rejected");
    assert_eq!(stale_apply_err.stage, "tx.engine.stale_transaction");

    // Tx #2's conflict must still be completely untouched.
    assert_eq!(
        runner.unmerged_files(repo2, None).await.unwrap(),
        vec!["shared.txt".to_string()]
    );

    cancel_transaction(&runner, repo2, &tx2.journal.id, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo2, &git_dir2).await;
}

// ---------------------------------------------------------------------------
// 12. Regression: branch.<name>.mergeOptions & merge.autoStash (Finding 5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merge_enforces_commit_no_squash_and_no_autostash_despite_branch_merge_options() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("server_file.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["server_file.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("local_file.txt"), "local\n").unwrap();
    git_ok(&runner, repo, "add", &["local_file.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local diverged commit"]).await;

    // Configure hostile repo-local merge options including `--autostash` that would otherwise
    // leave MERGE_HEAD, squash instead of merging, or trigger git stash!
    git_ok(
        &runner,
        repo,
        "config",
        &[
            "branch.main.mergeOptions",
            "--no-commit --squash --autostash",
        ],
    )
    .await;
    git_ok(&runner, repo, "config", &["merge.autoStash", "true"]).await;

    fs::write(repo.join("base.txt"), "dirty-edit\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid.clone(),
    };

    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect("pull should override mergeOptions and complete cleanly");
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);
    assert!(!git_dir.join("MERGE_HEAD").exists());
    assert!(!git_dir.join("SQUASH_MSG").exists());

    // Confirm a real merge commit integrated `server_oid`.
    runner
        .run(
            GitCommand::new("merge-base")
                .cwd(repo)
                .args(["--is-ancestor", &server_oid, "HEAD"]),
        )
        .await
        .expect("server_oid must be an ancestor of HEAD");

    finalize_transaction(&runner, repo, &step.journal.id, None, None)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "dirty-edit\n");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 13. Regression: Externally aborted Phase 1 merge detected on Resume (Finding 6)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resume_and_continue_reject_externally_aborted_phase1_merge() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local v2"]).await;
    let original_head = head_oid(&runner, repo).await;
    fs::write(repo.join("base.txt"), "dirty-local\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    // Simulate user running `git merge --abort` externally while GitQuay is closed.
    git_ok(&runner, repo, "merge", &["--abort"]).await;
    assert!(!git_dir.join("MERGE_HEAD").exists());

    // Both resume_transaction and continue_after_merge_conflicts MUST refuse!
    let resume_err = resume_transaction(&runner, repo, None)
        .await
        .expect_err("resume must detect externally aborted merge");
    assert_eq!(resume_err.stage, "tx.engine.merge_aborted_externally");

    let cont_err = continue_after_merge_conflicts(&runner, repo, None)
        .await
        .expect_err("continue must detect externally aborted merge");
    assert_eq!(cont_err.stage, "tx.engine.merge_aborted_externally");

    // Journal is still recoverable via rollback!
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect("rollback should recover cleanly after external merge abort");
    assert_eq!(head_oid(&runner, repo).await, original_head);
    assert_eq!(fs::read_to_string(repo.join("base.txt")).unwrap(), "dirty-local\n");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 14. Regression: SwitchBranch stale target & ignored file protection (Finding 7)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switch_branch_rejects_stale_target_and_protects_ignored_file() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    fs::write(repo.join(".gitignore"), "build.log\n").unwrap();
    git_ok(&runner, repo, "add", &[".gitignore"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add gitignore"]).await;

    // Create `other` at C1 (does not track `build.log`), then advance `other` to C2 which
    // force-adds `build.log`.
    git_ok(&runner, repo, "checkout", &["-b", "other"]).await;
    fs::write(repo.join("other_c1.txt"), "c1\n").unwrap();
    git_ok(&runner, repo, "add", &["other_c1.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "other C1"]).await;
    let stale_c1 = head_oid(&runner, repo).await;

    fs::write(repo.join("build.log"), "tracked-on-other-c2\n").unwrap();
    git_ok(&runner, repo, "add", &["-f", "build.log"]).await;
    git_ok(&runner, repo, "commit", &["-m", "other C2 tracks build.log"]).await;

    // On `main`, create local ignored `build.log` (not colliding with stale_c1!).
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let main_head = head_oid(&runner, repo).await;
    fs::write(repo.join("build.log"), "local-precious-ignored-log\n").unwrap();

    // Request SwitchBranch to `other` pinned at `stale_c1` while `refs/heads/other` is at C2.
    let request = SnapshotRequest {
        operation: TransactionOperation::SwitchBranch,
        target_ref: "other".to_string(),
        target_commit: stale_c1,
    };

    let err = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect_err("stale SwitchBranch target must be rejected");
    assert_eq!(err.stage, "tx.engine.target_moved");

    // Must remain on `main` and local ignored `build.log` must NOT be overwritten!
    assert_eq!(current_branch(&runner, repo).await, "main");
    assert_eq!(head_oid(&runner, repo).await, main_head);
    assert_eq!(
        fs::read_to_string(repo.join("build.log")).unwrap(),
        "local-precious-ignored-log\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Also test a concurrent branch move occurring BETWEEN the pre-switch probe and `git switch`!
    // Reset `other` to `stale_c1`, arm the hook to fast-forward `refs/heads/other` to C2 right
    // before `git switch` executes, and verify post-switch HEAD verification rejects and rolls back!
    let c2_oid = git_ok(&runner, repo, "rev-parse", &["refs/heads/other"])
        .await
        .trim()
        .to_string();
    git_ok(&runner, repo, "branch", &["-f", "other", &request.target_commit]).await;

    let repo_for_hook = repo.to_path_buf();
    let c2_for_hook = c2_oid.clone();
    let git_exe = runner.executable().to_path_buf();
    crate::tx::engine::set_before_switch_hook(&git_dir, move || {
        let status = std::process::Command::new(&git_exe)
            .current_dir(&repo_for_hook)
            .args(["update-ref", "refs/heads/other", &c2_for_hook])
            .status()
            .expect("update-ref in before_switch hook");
        assert!(status.success());
    });

    // Remove `build.log` temporarily so `git switch` actually succeeds onto C2 (triggering our
    // post-switch HEAD verification rather than `--no-overwrite-ignore`).
    fs::remove_file(repo.join("build.log")).unwrap();
    fs::write(repo.join("base.txt"), "dirty-before-race\n").unwrap();

    let race_err = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .expect_err("concurrent branch move between probe and switch must be caught post-switch");
    assert_eq!(race_err.stage, "tx.engine.target_moved");
    assert_eq!(current_branch(&runner, repo).await, "main");
    assert_eq!(head_oid(&runner, repo).await, main_head);
    assert_eq!(
        fs::read_to_string(repo.join("base.txt")).unwrap(),
        "dirty-before-race\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 15. Regression: Relative repo_path, timestamp-only edit, & custom
//     conflict-marker-size in 3-Way Merge Tool (Findings 8 & 9)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merge_tool_handles_relative_repo_path_timestamp_only_and_custom_conflict_marker_size() {
    let runner = test_runner().await;

    // Create a temporary repo inside a relative path under `target/` so we can pass a true
    // relative `repo_path` without mutating process-global `current_dir`.
    let rel_repo_name = format!(
        "target/tx_rel_merge_test_{}_{}",
        std::process::id(),
        crate::tx::generate_tx_id()
    );
    let rel_repo_path = std::path::PathBuf::from(&rel_repo_name);
    fs::create_dir_all(&rel_repo_path).expect("create relative test repo dir");

    struct DirCleanup(std::path::PathBuf);
    impl Drop for DirCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = DirCleanup(rel_repo_path.clone());

    git_ok(&runner, &rel_repo_path, "init", &["-b", "main"]).await;
    git_ok(&runner, &rel_repo_path, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(
        &runner,
        &rel_repo_path,
        "config",
        &["user.email", "test@gitquay.local"],
    )
    .await;
    git_ok(&runner, &rel_repo_path, "config", &["core.autocrlf", "false"]).await;

    // Configure non-default `conflict-marker-size=10` for `.txt` files.
    fs::write(rel_repo_path.join(".gitattributes"), "*.txt conflict-marker-size=10\n").unwrap();
    fs::write(rel_repo_path.join("custom.txt"), "BASE_CUSTOM\n").unwrap();
    git_ok(&runner, &rel_repo_path, "add", &["."]).await;
    git_ok(&runner, &rel_repo_path, "commit", &["-m", "seed custom"]).await;

    git_ok(&runner, &rel_repo_path, "checkout", &["-b", "server"]).await;
    fs::write(rel_repo_path.join("custom.txt"), "SERVER_CUSTOM\n").unwrap();
    git_ok(&runner, &rel_repo_path, "add", &["custom.txt"]).await;
    git_ok(&runner, &rel_repo_path, "commit", &["-m", "server edit"]).await;
    let server_oid = head_oid(&runner, &rel_repo_path).await;

    git_ok(&runner, &rel_repo_path, "checkout", &["main"]).await;
    fs::write(rel_repo_path.join("custom.txt"), "LOCAL_CUSTOM\n").unwrap();
    git_ok(&runner, &rel_repo_path, "add", &["custom.txt"]).await;
    git_ok(&runner, &rel_repo_path, "commit", &["-m", "local edit"]).await;

    let git_dir = rel_repo_path.join(".git");
    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };

    let p1 = execute_transaction(&runner, &rel_repo_path, &request, PreflightOptions::default())
        .await
        .expect("pull should pause in MERGE_CONFLICTS");
    assert_eq!(p1.journal.state, TransactionState::MergeConflicts);

    // 1. Timestamp-only touch (mtime advances, bytes identical) -> MUST be rejected as Unmodified!
    #[cfg(target_os = "windows")]
    let tool_touch = shell_merge_tool(
        "(Get-Item $env:MERGED).LastWriteTime = (Get-Date).AddMinutes(5); exit 0",
    );
    #[cfg(not(target_os = "windows"))]
    let tool_touch = shell_merge_tool("touch -d '+5 minutes' \"$MERGED\" 2>/dev/null || touch \"$MERGED\"; exit 0");

    let res_touch = invoke_merge_tool(
        &runner,
        &rel_repo_path,
        &git_dir,
        &p1.journal,
        "custom.txt",
        &tool_touch,
        None,
    )
    .await
    .unwrap();
    assert!(!res_touch.resolved);
    assert_eq!(res_touch.status, MergeToolVerificationStatus::Unmodified);

    // 2. Tool modifies text while leaving 10-char conflict markers intact -> MUST be rejected!
    #[cfg(target_os = "windows")]
    let tool_custom_markers = shell_merge_tool(
        "Set-Content -Path $env:MERGED -Value \"edited`n<<<<<<<<<< HEAD`nlocal`n==========`nserver`n>>>>>>>>>> server\"",
    );
    #[cfg(not(target_os = "windows"))]
    let tool_custom_markers = shell_merge_tool(
        "printf 'edited\\n<<<<<<<<<< HEAD\\nlocal\\n==========\\nserver\\n>>>>>>>>>> server\\n' > \"$MERGED\"",
    );

    let res_markers = invoke_merge_tool(
        &runner,
        &rel_repo_path,
        &git_dir,
        &p1.journal,
        "custom.txt",
        &tool_custom_markers,
        None,
    )
    .await
    .unwrap();
    assert!(!res_markers.resolved);
    assert_eq!(
        res_markers.status,
        MergeToolVerificationStatus::ConflictMarkersRemain
    );

    // 3. Tool resolves cleanly using `$MERGED` via relative `repo_path` invocation -> RESOLVED!
    #[cfg(target_os = "windows")]
    let tool_clean = shell_merge_tool("Set-Content -NoNewline -Path $env:MERGED -Value 'RESOLVED_REL'");
    #[cfg(not(target_os = "windows"))]
    let tool_clean = shell_merge_tool("printf 'RESOLVED_REL' > \"$MERGED\"");

    let res_clean = invoke_merge_tool(
        &runner,
        &rel_repo_path,
        &git_dir,
        &p1.journal,
        "custom.txt",
        &tool_clean,
        None,
    )
    .await
    .unwrap();
    assert!(res_clean.resolved);
    assert_eq!(res_clean.status, MergeToolVerificationStatus::Resolved);
    assert_eq!(
        fs::read_to_string(rel_repo_path.join("custom.txt")).unwrap(),
        "RESOLVED_REL"
    );

    continue_after_merge_conflicts(&runner, &rel_repo_path, None)
        .await
        .unwrap();
    finalize_transaction(&runner, &rel_repo_path, &p1.journal.id, None, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, &rel_repo_path, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 16. Regression: Rollback refuses to reset unrelated branch after external
//     branch switch (Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_refuses_to_reset_unrelated_branch_after_external_branch_switch() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create an unrelated branch `other_branch` with its own distinct commit.
    git_ok(&runner, repo, "checkout", &["-b", "other_branch"]).await;
    fs::write(repo.join("other_work.txt"), "precious-other-branch\n").unwrap();
    git_ok(&runner, repo, "add", &["other_work.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "other branch commit"]).await;
    let other_branch_oid = head_oid(&runner, repo).await;

    // Create `server` branch conflicting with `main`.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local v2"]).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    // User externally aborts the merge and switches to `other_branch` before attempting rollback.
    git_ok(&runner, repo, "merge", &["--abort"]).await;
    git_ok(&runner, repo, "checkout", &["other_branch"]).await;

    let err = rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect_err("rollback must refuse to reset an unrelated attached branch");
    assert_eq!(err.stage, "tx.rollback.branch_changed");

    // `other_branch` MUST remain completely untouched at its original commit!
    assert_eq!(current_branch(&runner, repo).await, "other_branch");
    assert_eq!(
        git_ok(&runner, repo, "rev-parse", &["refs/heads/other_branch"])
            .await
            .trim(),
        other_branch_oid,
        "unrelated branch ref must never be moved to originalHead"
    );

    // Switching back to `main` allows rollback to succeed cleanly.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect("rollback should succeed once back on original branch");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 17. Regression: Externally discarded Phase 2 (`git reset --hard HEAD`)
//     detected on Resume/Continue (Finding 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resume_and_continue_reject_externally_discarded_phase2_local_conflicts() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let original_head = head_oid(&runner, repo).await;
    fs::write(repo.join("shared.txt"), "precious-local-dirty\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::LocalConflicts);

    // User externally runs `git reset --hard HEAD`, clearing unmerged index entries and edits.
    git_ok(&runner, repo, "reset", &["--hard", "HEAD"]).await;

    // Both resume_transaction and continue_after_local_conflicts MUST refuse!
    let resume_err = resume_transaction(&runner, repo, None)
        .await
        .expect_err("resume must detect externally discarded Phase 2 edits");
    assert_eq!(resume_err.stage, "tx.engine.local_changes_discarded_externally");

    let cont_err = continue_after_local_conflicts(&runner, repo, None)
        .await
        .expect_err("continue must detect externally discarded Phase 2 edits");
    assert_eq!(cont_err.stage, "tx.engine.local_changes_discarded_externally");

    // Pinned snapshot is still intact: rollback recovers the user's precious local edit!
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect("rollback must recover local edits after external reset");
    assert_eq!(head_oid(&runner, repo).await, original_head);
    assert_eq!(
        fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "precious-local-dirty\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 18. Regression: Oversized `conflict-marker-size` attribute does not panic (Finding 5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merge_tool_handles_oversized_conflict_marker_size_without_panicking() {
    use crate::tx::has_conflict_markers_with_size;

    // Direct zero-allocation check with usize::MAX must never panic or OOM.
    assert!(!has_conflict_markers_with_size(b"clean text\n", usize::MAX));

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Hostile `.gitattributes` setting `conflict-marker-size` to u64::MAX / usize::MAX.
    fs::write(
        repo.join(".gitattributes"),
        "*.txt conflict-marker-size=18446744073709551615\n",
    )
    .unwrap();
    fs::write(repo.join("huge.txt"), "BASE\n").unwrap();
    git_ok(&runner, repo, "add", &["."]).await;
    git_ok(&runner, repo, "commit", &["-m", "seed oversized marker attr"]).await;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("huge.txt"), "SERVER\n").unwrap();
    git_ok(&runner, repo, "add", &["huge.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server edit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("huge.txt"), "LOCAL\n").unwrap();
    git_ok(&runner, repo, "add", &["huge.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "local edit"]).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    // Tool edits file but leaves standard 7-char conflict markers (which Git fell back to).
    #[cfg(target_os = "windows")]
    let tool_markers = shell_merge_tool(
        "Set-Content -Path $env:MERGED -Value \"edited`n<<<<<<< HEAD`nlocal`n=======`nserver`n>>>>>>> server\"",
    );
    #[cfg(not(target_os = "windows"))]
    let tool_markers = shell_merge_tool(
        "printf 'edited\\n<<<<<<< HEAD\\nlocal\\n=======\\nserver\\n>>>>>>> server\\n' > \"$MERGED\"",
    );

    let res = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &step.journal,
        "huge.txt",
        &tool_markers,
        None,
    )
    .await
    .expect("oversized conflict-marker-size must not panic or error");
    assert!(!res.resolved);
    assert_eq!(res.status, MergeToolVerificationStatus::ConflictMarkersRemain);

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}


// ---------------------------------------------------------------------------
// 19. Regression: Interrupted rollback between reset and restore refuses
//     Mark as Manually Resolved and preserves snapshots (Iteration 3 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mark_manually_resolved_refuses_interrupted_rollback_and_preserves_snapshots() {
    use crate::error::AppError;
    use crate::tx::recovery::arm_after_rollback_reset_fault;

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("server_only.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["server_only.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let original_head = head_oid(&runner, repo).await;
    fs::write(repo.join("base.txt"), "precious-local-edit\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    // Interrupt rollback right after `git reset --hard <originalHead>` and BEFORE restoring
    // `worktreeCommit` / `indexTree`. At this point, worktree & index look clean!
    arm_after_rollback_reset_fault(
        &git_dir,
        AppError::io("tx.rollback.restore_worktree", "simulated crash after reset --hard", None),
    );
    let rb_err = rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect_err("fault should interrupt rollback between reset and restore");
    assert_eq!(rb_err.stage, "tx.rollback.restore_worktree");

    // Stale ID must be rejected.
    let stale_err = mark_transaction_manually_resolved(&runner, repo, "stale-tx-id", None)
        .await
        .expect_err("stale tx id must be rejected");
    assert_eq!(stale_err.stage, "tx.recovery.stale_transaction");

    // Mark as Manually Resolved MUST refuse while in ROLLING_BACK, keeping snapshots intact!
    let manual_err =
        mark_transaction_manually_resolved(&runner, repo, &step.journal.id, None)
            .await
            .expect_err("mark_transaction_manually_resolved must refuse during ROLLING_BACK");
    assert_eq!(manual_err.stage, "tx.recovery.already_rolling_back");
    assert_eq!(
        read_journal(&git_dir).unwrap().unwrap().state,
        TransactionState::RollingBack
    );
    assert!(!list_tx_refs(&runner, repo, None).await.unwrap().is_empty());

    // Retrying rollback finishes restoring the user's precious local edit!
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect("retrying rollback must restore saved snapshots");
    assert_eq!(head_oid(&runner, repo).await, original_head);
    assert_eq!(
        fs::read_to_string(repo.join("base.txt")).unwrap(),
        "precious-local-edit\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 20. Regression: External hard reset in LOCAL_CONFLICTS (even with unrelated
//     edit) and in READY_TO_REVIEW cannot be finalized (Iteration 3 Finding 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn external_hard_reset_in_local_conflicts_with_unrelated_edit_and_in_ready_to_review_are_rejected() {
    let runner = test_runner().await;

    // Case A: LOCAL_CONFLICTS + `git reset --hard HEAD` + unrelated edit to `base.txt`.
    let dir_a = init_repo(&runner).await;
    let repo_a = dir_a.path();
    let git_dir_a = resolve_git_dirs(&runner, repo_a, None).await.unwrap().git_dir;

    git_ok(&runner, repo_a, "checkout", &["-b", "server"]).await;
    fs::write(repo_a.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo_a, "add", &["shared.txt"]).await;
    git_ok(&runner, repo_a, "commit", &["-m", "server v2"]).await;
    let server_a = head_oid(&runner, repo_a).await;

    git_ok(&runner, repo_a, "checkout", &["main"]).await;
    let orig_a = head_oid(&runner, repo_a).await;
    fs::write(repo_a.join("shared.txt"), "precious-phase2-local\n").unwrap();

    let req_a = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_a,
    };
    let step_a = execute_transaction(&runner, repo_a, &req_a, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step_a.journal.state, TransactionState::LocalConflicts);

    git_ok(&runner, repo_a, "reset", &["--hard", "HEAD"]).await;
    // Unrelated tracked edit must NOT fool Phase 2 verification!
    fs::write(repo_a.join("base.txt"), "unrelated-edit\n").unwrap();

    let err_a = continue_after_local_conflicts(&runner, repo_a, None)
        .await
        .expect_err("hard reset + unrelated edit must still be rejected");
    assert_eq!(err_a.stage, "tx.engine.local_changes_discarded_externally");

    rollback_active_transaction(&runner, repo_a, Some(&step_a.journal.id), None)
        .await
        .unwrap();
    assert_eq!(head_oid(&runner, repo_a).await, orig_a);
    assert_eq!(
        fs::read_to_string(repo_a.join("shared.txt")).unwrap(),
        "precious-phase2-local\n"
    );
    assert_tx_cleaned_up(&runner, repo_a, &git_dir_a).await;

    // Case B: READY_TO_REVIEW + `git reset --hard HEAD` -> finalize MUST be rejected!
    let dir_b = init_repo(&runner).await;
    let repo_b = dir_b.path();
    let git_dir_b = resolve_git_dirs(&runner, repo_b, None).await.unwrap().git_dir;

    git_ok(&runner, repo_b, "checkout", &["-b", "server"]).await;
    fs::write(repo_b.join("remote_new.txt"), "server\n").unwrap();
    git_ok(&runner, repo_b, "add", &["remote_new.txt"]).await;
    git_ok(&runner, repo_b, "commit", &["-m", "server commit"]).await;
    let server_b = head_oid(&runner, repo_b).await;

    git_ok(&runner, repo_b, "checkout", &["main"]).await;
    let orig_b = head_oid(&runner, repo_b).await;
    fs::write(repo_b.join("base.txt"), "precious-ready-local\n").unwrap();

    let req_b = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_b,
    };
    let step_b = execute_transaction(&runner, repo_b, &req_b, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step_b.journal.state, TransactionState::ReadyToReview);

    git_ok(&runner, repo_b, "reset", &["--hard", "HEAD"]).await;

    let fin_err = finalize_transaction(&runner, repo_b, &step_b.journal.id, None, None)
        .await
        .expect_err("finalize must refuse when READY_TO_REVIEW index tree was reset externally");
    assert_eq!(fin_err.stage, "tx.engine.local_changes_discarded_externally");

    // Snapshots are still pinned: rollback recovers the original local edit!
    rollback_active_transaction(&runner, repo_b, Some(&step_b.journal.id), None)
        .await
        .unwrap();
    assert_eq!(head_oid(&runner, repo_b).await, orig_b);
    assert_eq!(
        fs::read_to_string(repo_b.join("base.txt")).unwrap(),
        "precious-ready-local\n"
    );
    assert_tx_cleaned_up(&runner, repo_b, &git_dir_b).await;
}

// ---------------------------------------------------------------------------
// 21. Regression: Rollback refuses to rewind a user commit made after
//     interruption (Iteration 3 Finding 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_refuses_to_rewind_user_commit_made_after_interruption() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("server_only.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["server_only.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("base.txt"), "dirty-edit\n").unwrap();

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    // User creates an independent commit on `main` while GitQuay is closed.
    fs::write(repo.join("user_new_commit.txt"), "important-user-commit\n").unwrap();
    git_ok(&runner, repo, "add", &["user_new_commit.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "user commit after interruption"]).await;
    let user_commit_oid = head_oid(&runner, repo).await;

    let err = rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect_err("rollback must refuse to rewind an independent user commit");
    assert_eq!(err.stage, "tx.rollback.head_moved");

    // User's commit on `main` MUST remain completely intact!
    assert_eq!(head_oid(&runner, repo).await, user_commit_oid);
    assert_eq!(
        fs::read_to_string(repo.join("user_new_commit.txt")).unwrap(),
        "important-user-commit\n"
    );
}

// ---------------------------------------------------------------------------
// 22. Regression: Rollback restores exact raw LF bytes even under
//     `.gitattributes` `text eol=crlf` conversion (Iteration 3 Finding 4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_restores_exact_raw_lf_bytes_under_text_eol_crlf_conversion() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    fs::write(repo.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    fs::write(repo.join("eol_file.txt"), b"initial\r\n").unwrap();
    fs::write(repo.join("clean_lf.txt"), b"clean-v1\nline2\n").unwrap();
    git_ok(
        &runner,
        repo,
        "add",
        &[".gitattributes", "eol_file.txt", "clean_lf.txt"],
    )
    .await;
    git_ok(&runner, repo, "commit", &["-m", "add eol=crlf attribute"]).await;

    // Server branch modifies `clean_lf.txt` (which will be Git-clean on `main`!) and adds `remote_only.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("remote_only.txt"), b"server\r\n").unwrap();
    fs::write(repo.join("clean_lf.txt"), b"server-clean-v2\r\nline2\r\n").unwrap();
    git_ok(&runner, repo, "add", &["remote_only.txt", "clean_lf.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Case A: Dirty repo with BOTH a dirty LF file (`eol_file.txt`) AND a Git-clean LF file
    // (`clean_lf.txt`) whose normalized content matches HEAD but raw bytes on disk are LF!
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let raw_lf_dirty = b"dirty-line-1\ndirty-line-2\n";
    let raw_lf_clean = b"clean-v1\nline2\n";
    fs::write(repo.join("eol_file.txt"), raw_lf_dirty).unwrap();
    fs::write(repo.join("clean_lf.txt"), raw_lf_clean).unwrap();
    let pre_index_tree = write_tree_oid(&runner, repo).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid.clone(),
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel rollback should succeed");

    // Raw bytes on disk MUST match the original LF bytes byte-for-byte for BOTH files!
    assert_eq!(
        fs::read(repo.join("eol_file.txt")).unwrap(),
        raw_lf_dirty,
        "rollback must restore exact raw LF bytes for dirty file under text eol=crlf"
    );
    assert_eq!(
        fs::read(repo.join("clean_lf.txt")).unwrap(),
        raw_lf_clean,
        "rollback must restore exact raw LF bytes for Git-clean file modified by target"
    );
    assert_eq!(write_tree_oid(&runner, repo).await, pre_index_tree);
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Case B: Completely Git-clean repo (`has_local_changes == false`) with `clean_lf.txt`
    // having raw LF bytes on disk while target modifies it!
    git_ok(&runner, repo, "checkout", &["--", "eol_file.txt"]).await;
    fs::write(repo.join("clean_lf.txt"), raw_lf_clean).unwrap();
    let step_clean = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert!(!step_clean.journal.has_local_changes);
    assert_eq!(step_clean.journal.state, TransactionState::ReadyToReview);

    cancel_transaction(&runner, repo, &step_clean.journal.id, None)
        .await
        .expect("cancel rollback on clean repo should succeed");
    assert_eq!(
        fs::read(repo.join("clean_lf.txt")).unwrap(),
        raw_lf_clean,
        "rollback on Git-clean repo must still restore exact raw LF bytes for target-modified file"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 23. Regression: 3-Way Merge Tool rejects conflicted symlink without
//     touching the symlink target outside the worktree (Iteration 3 Finding 5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merge_tool_rejects_conflicted_symlink_without_touching_outside_target() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside_target = outside_dir.path().join("outside_secret.txt");
    fs::write(&outside_target, "untouched-outside-target\n").unwrap();

    // Commit a Git symlink `ext_link` (mode 120000) in the common ancestor.
    let base_blob = runner
        .run(
            GitCommand::new("hash-object")
                .cwd(repo)
                .args(["-w", "--stdin"])
                .stdin_bytes(b"initial_target".to_vec()),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git_ok(
        &runner,
        repo,
        "update-index",
        &["--add", "--cacheinfo", "120000", &base_blob, "ext_link"],
    )
    .await;
    git_ok(&runner, repo, "commit", &["-m", "add base symlink"]).await;

    // Server branch updates `ext_link` to point to `server_target`.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    let server_blob = runner
        .run(
            GitCommand::new("hash-object")
                .cwd(repo)
                .args(["-w", "--stdin"])
                .stdin_bytes(b"server_target".to_vec()),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git_ok(
        &runner,
        repo,
        "update-index",
        &["--add", "--cacheinfo", "120000", &server_blob, "ext_link"],
    )
    .await;
    git_ok(&runner, repo, "commit", &["-m", "server symlink change"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // Local `main` updates `ext_link` to point to `outside_target` (using POSIX forward slashes
    // so Git for Windows's `mingw_readlink` matches the index blob when `core.symlinks = true`).
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let local_link_target = outside_dir
        .path()
        .file_name()
        .filter(|_| outside_dir.path().parent() == repo.parent())
        .map(|name| format!("../{}/outside_secret.txt", name.to_string_lossy()))
        .unwrap_or_else(|| outside_target.to_string_lossy().replace('\\', "/"));
    let local_blob = runner
        .run(
            GitCommand::new("hash-object")
                .cwd(repo)
                .args(["-w", "--stdin"])
                .stdin_bytes(local_link_target.into_bytes()),
        )
        .await
        .unwrap()
        .stdout_str()
        .trim()
        .to_string();
    git_ok(
        &runner,
        repo,
        "update-index",
        &["--add", "--cacheinfo", "120000", &local_blob, "ext_link"],
    )
    .await;
    git_ok(&runner, repo, "commit", &["-m", "local symlink change"]).await;

    let request = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &request, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::MergeConflicts);

    // Hostile merge tool that overwrites `$MERGED` directly.
    #[cfg(target_os = "windows")]
    let tool = shell_merge_tool("Set-Content -Path $env:MERGED -Value 'OVERWRITTEN'");
    #[cfg(not(target_os = "windows"))]
    let tool = shell_merge_tool("printf 'OVERWRITTEN' > \"$MERGED\"");

    let err = invoke_merge_tool(
        &runner,
        repo,
        &git_dir,
        &step.journal,
        "ext_link",
        &tool,
        None,
    )
    .await
    .expect_err("invoke_merge_tool must reject symlink conflicts");
    assert_eq!(err.stage, "tx.merge_tool.symlink_unsupported");

    // Outside symlink target MUST remain completely untouched!
    assert_eq!(
        fs::read_to_string(&outside_target).unwrap(),
        "untouched-outside-target\n"
    );

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 24. Regression: External reset after resolving last Phase 2 conflict with
//     Keep Local is rejected before Continue (Iteration 4 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn continue_rejects_external_reset_after_resolving_last_phase2_conflict() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    let orig_head = head_oid(&runner, repo).await;
    fs::write(repo.join("shared.txt"), "local-keep-me\n").unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::LocalConflicts);

    // Resolve the last Phase 2 conflict with Keep Local (pending list becomes empty and
    // expected_review_index_tree is immediately persisted).
    resolve_conflict(
        &runner,
        repo,
        &step.journal,
        "shared.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();

    // User externally runs `git reset --hard HEAD` BEFORE calling Continue!
    git_ok(&runner, repo, "reset", &["--hard", "HEAD"]).await;

    let err = continue_after_local_conflicts(&runner, repo, None)
        .await
        .expect_err("Continue must reject externally reset index after last conflict resolved");
    assert_eq!(err.stage, "tx.engine.local_changes_discarded_externally");

    // Snapshots are still intact; rollback recovers the user's original edit!
    rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .unwrap();
    assert_eq!(head_oid(&runner, repo).await, orig_head);
    assert_eq!(
        fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "local-keep-me\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 25. Regression: Crash rollback after Phase 1 merge commit AND retry after
//     MERGING_REMOTE -> ROLLING_BACK before reset (Iteration 4 Finding 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crash_rollback_succeeds_after_phase1_merge_commit_and_merging_remote_retry() {
    use crate::error::AppError;
    use crate::tx::recovery::arm_before_rollback_reset_fault;
    use crate::tx::write_journal_atomic;

    let runner = test_runner().await;

    // Case A: Crash right after Phase 1 merge commit in MERGE_CONFLICTS (before `apply_local_phase`
    // updates `transaction.json` with the new expected HEAD).
    let dir_a = init_repo(&runner).await;
    let repo_a = dir_a.path();
    let git_dir_a = resolve_git_dirs(&runner, repo_a, None).await.unwrap().git_dir;

    git_ok(&runner, repo_a, "checkout", &["-b", "server"]).await;
    fs::write(repo_a.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo_a, "add", &["shared.txt"]).await;
    git_ok(&runner, repo_a, "commit", &["-m", "server v2"]).await;
    let server_a = head_oid(&runner, repo_a).await;

    git_ok(&runner, repo_a, "checkout", &["main"]).await;
    fs::write(repo_a.join("shared.txt"), "local-commit-v2\n").unwrap();
    git_ok(&runner, repo_a, "add", &["shared.txt"]).await;
    git_ok(&runner, repo_a, "commit", &["-m", "local v2"]).await;
    let orig_a = head_oid(&runner, repo_a).await;
    fs::write(repo_a.join("base.txt"), "dirty-work-a\n").unwrap();

    let req_a = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_a,
    };
    let step_a = execute_transaction(&runner, repo_a, &req_a, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step_a.journal.state, TransactionState::MergeConflicts);

    resolve_conflict(
        &runner,
        repo_a,
        &step_a.journal,
        "shared.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();
    // Simulate git commit completing, then process exiting BEFORE `apply_local_phase` persists HEAD!
    git_ok(&runner, repo_a, "commit", &["--no-edit"]).await;
    assert_ne!(head_oid(&runner, repo_a).await, orig_a);
    assert_eq!(
        read_journal(&git_dir_a).unwrap().unwrap().state,
        TransactionState::MergeConflicts
    );

    rollback_active_transaction(&runner, repo_a, Some(&step_a.journal.id), None)
        .await
        .expect("rollback must recognize transaction's own Phase 1 merge commit in MERGE_CONFLICTS");
    assert_eq!(head_oid(&runner, repo_a).await, orig_a);
    assert_eq!(fs::read_to_string(repo_a.join("base.txt")).unwrap(), "dirty-work-a\n");
    assert_tx_cleaned_up(&runner, repo_a, &git_dir_a).await;

    // Case B: Rollback accepts a completed merge in MERGING_REMOTE, persists ROLLING_BACK +
    // verified HEAD, and crashes BEFORE `reset --hard`; retry MUST succeed!
    let dir_b = init_repo(&runner).await;
    let repo_b = dir_b.path();
    let git_dir_b = resolve_git_dirs(&runner, repo_b, None).await.unwrap().git_dir;

    git_ok(&runner, repo_b, "checkout", &["-b", "server"]).await;
    fs::write(repo_b.join("server_new.txt"), "server\n").unwrap();
    git_ok(&runner, repo_b, "add", &["server_new.txt"]).await;
    git_ok(&runner, repo_b, "commit", &["-m", "server commit"]).await;
    let server_b = head_oid(&runner, repo_b).await;

    git_ok(&runner, repo_b, "checkout", &["main"]).await;
    fs::write(repo_b.join("local_new.txt"), "local\n").unwrap();
    git_ok(&runner, repo_b, "add", &["local_new.txt"]).await;
    git_ok(&runner, repo_b, "commit", &["-m", "local diverged"]).await;
    let orig_b = head_oid(&runner, repo_b).await;
    fs::write(repo_b.join("base.txt"), "dirty-work-b\n").unwrap();

    let req_b = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_b,
    };
    let step_b = execute_transaction(&runner, repo_b, &req_b, PreflightOptions::default())
        .await
        .unwrap();
    let merge_head = head_oid(&runner, repo_b).await;
    assert_ne!(merge_head, orig_b);

    // Simulate crash right after `git merge` committed while journal still says `MERGING_REMOTE`
    // with `expected_head == orig_b`.
    let mut crashed_journal = step_b.journal.clone();
    crashed_journal.state = TransactionState::MergingRemote;
    crashed_journal.expected_head = Some(orig_b.clone());
    write_journal_atomic(&git_dir_b, &crashed_journal).unwrap();

    // First rollback attempt accepts the merge commit, persists ROLLING_BACK + verified HEAD,
    // and crashes right before `reset --hard`!
    arm_before_rollback_reset_fault(
        &git_dir_b,
        AppError::io("tx.rollback.reset_hard", "simulated crash before reset --hard", None),
    );
    let err_b = rollback_active_transaction(&runner, repo_b, Some(&step_b.journal.id), None)
        .await
        .expect_err("fault should stop right before reset --hard");
    assert_eq!(err_b.stage, "tx.rollback.reset_hard");

    let persisted = read_journal(&git_dir_b).unwrap().unwrap();
    assert_eq!(persisted.state, TransactionState::RollingBack);
    assert_eq!(persisted.expected_head.as_deref(), Some(merge_head.as_str()));

    // Second rollback attempt (retry) MUST succeed and restore orig_b + dirty worktree!
    rollback_active_transaction(&runner, repo_b, Some(&step_b.journal.id), None)
        .await
        .expect("retrying rollback after MERGING_REMOTE -> ROLLING_BACK interruption must succeed");
    assert_eq!(head_oid(&runner, repo_b).await, orig_b);
    assert_eq!(fs::read_to_string(repo_b.join("base.txt")).unwrap(), "dirty-work-b\n");
    assert_tx_cleaned_up(&runner, repo_b, &git_dir_b).await;
}

// ---------------------------------------------------------------------------
// 26. Regression: Truncated/corrupted raw backup fails integrity check before
//     destructive rollback AND malformed journal IDs/keys cannot escape raw/
//     (Iteration 4 Findings 4 & 5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_verifies_raw_backup_integrity_and_rejects_malformed_journal_paths() {
    use crate::tx::journal::{delete_raw_worktree_dir, raw_worktree_dir, sha256_hex};

    // Standard FIPS 180-4 SHA-256 test vector check.
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("server_file.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["server_file.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("base.txt"), "dirty-integrity-test\n").unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid.clone(),
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    // Truncate the raw backup file on disk: rollback MUST refuse BEFORE running reset --hard!
    let backup = step
        .journal
        .snapshots
        .raw_worktree_files
        .get("base.txt")
        .expect("base.txt should have raw backup");
    let raw_file_path = raw_worktree_dir(&git_dir, &step.journal.id)
        .unwrap()
        .join(&backup.file_key);
    fs::write(&raw_file_path, b"trunc").unwrap();

    let corrupt_err = rollback_active_transaction(&runner, repo, Some(&step.journal.id), None)
        .await
        .expect_err("truncated raw backup must fail integrity check before destructive rollback");
    assert_eq!(corrupt_err.stage, "tx.rollback.snapshot_corrupted");
    // HEAD must NOT have been reset!
    assert_eq!(head_oid(&runner, repo).await, server_oid);

    // Clean up transaction for the path-traversal test.
    finalize_transaction(&runner, repo, &step.journal.id, None, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;

    // Malformed journal with traversal tx_id and backup file_key must be rejected and leave
    // external paths completely untouched!
    let victim_dir = dir.path().join("victim_dir");
    fs::create_dir_all(&victim_dir).unwrap();
    let victim_file = victim_dir.join("keep.txt");
    fs::write(&victim_file, "must-survive\n").unwrap();

    let del_err = delete_raw_worktree_dir(&git_dir, "../../../victim_dir")
        .expect_err("traversal tx_id must be rejected");
    assert_eq!(del_err.stage, "tx.journal.invalid_id");
    assert_eq!(fs::read_to_string(&victim_file).unwrap(), "must-survive\n");

    let mut bad_id_journal = step.journal.clone();
    bad_id_journal.id = "../../../victim_dir".to_string();
    fs::write(
        journal_path(&git_dir),
        serde_json::to_string_pretty(&bad_id_journal).unwrap(),
    )
    .unwrap();
    let read_id_err = read_journal(&git_dir).expect_err("malformed tx_id must fail read_journal");
    assert_eq!(read_id_err.stage, "tx.journal.invalid_id");
    assert_eq!(fs::read_to_string(&victim_file).unwrap(), "must-survive\n");

    let mut bad_key_journal = step.journal.clone();
    bad_key_journal
        .snapshots
        .raw_worktree_files
        .get_mut("base.txt")
        .unwrap()
        .file_key = "../../../../victim_dir/keep.txt".to_string();
    fs::write(
        journal_path(&git_dir),
        serde_json::to_string_pretty(&bad_key_journal).unwrap(),
    )
    .unwrap();
    let read_key_err =
        read_journal(&git_dir).expect_err("malformed backup file_key must fail read_journal");
    assert_eq!(read_key_err.stage, "tx.journal.invalid_backup_key");
    assert_eq!(fs::read_to_string(&victim_file).unwrap(), "must-survive\n");

    crate::tx::delete_journal(&git_dir).unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 27. Regression: Incoming rename source with LF bytes under `text eol=crlf`
//     is restored byte-for-byte on Cancel (Iteration 5 Findings 1 & 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_restores_exact_raw_lf_bytes_for_incoming_rename_source_under_eol_crlf() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    fs::write(repo.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    let raw_lf_orig = b"rename-source-line-1\nrename-source-line-2\n";
    fs::write(repo.join("orig_name.txt"), raw_lf_orig).unwrap();
    git_ok(&runner, repo, "add", &[".gitattributes", "orig_name.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add rename source"]).await;

    // Server branch renames `orig_name.txt` -> `renamed_name.txt`.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    git_ok(&runner, repo, "mv", &["orig_name.txt", "renamed_name.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "rename orig_name to renamed_name"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`, ensure `orig_name.txt` is Git-clean but has raw LF bytes on disk.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("orig_name.txt"), raw_lf_orig).unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .expect("pull with incoming rename should succeed");
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);
    assert!(repo.join("renamed_name.txt").exists());
    assert!(!repo.join("orig_name.txt").exists());

    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel rollback should succeed");

    assert!(!repo.join("renamed_name.txt").exists());
    assert_eq!(
        fs::read(repo.join("orig_name.txt")).unwrap(),
        raw_lf_orig,
        "rollback must restore incoming rename source with exact raw LF bytes under text eol=crlf"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 28. Regression: Colliding transaction ID fails exclusively without deleting
//     another capture's raw backup directory (Iteration 5 Finding 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn colliding_tx_id_preserves_existing_raw_backup_directory() {
    use crate::tx::journal::raw_worktree_dir;
    use crate::tx::snapshot::create_snapshot_internal;

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dirs = resolve_git_dirs(&runner, repo, None).await.unwrap();

    let colliding_id = "20261208-120000-abcdef".to_string();
    let existing_raw_dir = raw_worktree_dir(&git_dirs.git_dir, &colliding_id).unwrap();
    fs::create_dir_all(&existing_raw_dir).unwrap();
    let existing_backup = existing_raw_dir.join("0.bin");
    fs::write(&existing_backup, b"existing-capture-backup").unwrap();

    // Dirty the repo so snapshot capture attempts to create raw backups for `colliding_id`.
    fs::write(repo.join("base.txt"), "new-dirty-content\n").unwrap();
    let head = head_oid(&runner, repo).await;
    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "main".to_string(),
        target_commit: head,
    };

    let err = create_snapshot_internal(&runner, repo, &git_dirs, &req, colliding_id, None)
        .await
        .expect_err("colliding raw backup directory must fail exclusively");
    assert_eq!(err.stage, "tx.snapshot.raw_worktree_exists");

    // Pre-existing backup file MUST remain completely intact!
    assert_eq!(
        fs::read(&existing_backup).unwrap(),
        b"existing-capture-backup",
        "colliding transaction ID must never delete an existing capture's raw backups"
    );
}

// ---------------------------------------------------------------------------
// 29. Regression: Continue persists READY_TO_REVIEW before removing Phase 2
//     Git markers, and Resume retries marker cleanup cleanly (Iteration 5 Finding 4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn continue_persists_ready_to_review_before_marker_cleanup_and_resume_retries_cleanup() {
    use crate::error::AppError;
    use crate::tx::engine::arm_before_cleanup_cp_markers_fault;

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-dirty-v2\n").unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::LocalConflicts);

    // Simulate user resolving and staging the conflict externally in Git (leaving
    // `pending_local_conflicts` non-empty in the journal while `MERGE_MSG` is still present).
    fs::write(repo.join("shared.txt"), "manually-merged-in-git\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    assert!(git_dir.join("MERGE_MSG").exists());

    // Interrupt Continue right AFTER persisting `READY_TO_REVIEW` and BEFORE removing `MERGE_MSG`.
    arm_before_cleanup_cp_markers_fault(
        &git_dir,
        AppError::io("tx.engine.cleanup_markers", "simulated crash before marker removal", None),
    );
    let err = continue_after_local_conflicts(&runner, repo, None)
        .await
        .expect_err("fault should interrupt before marker cleanup");
    assert_eq!(err.stage, "tx.engine.cleanup_markers");

    // Journal MUST already be durably persisted as `READY_TO_REVIEW` with empty pending list!
    let persisted = read_journal(&git_dir).unwrap().expect("journal should exist");
    assert_eq!(persisted.state, TransactionState::ReadyToReview);
    assert!(persisted.pending_local_conflicts.is_empty());
    assert!(git_dir.join("MERGE_MSG").exists());

    // Resuming retries marker cleanup cleanly and returns `READY_TO_REVIEW`.
    let resumed = resume_transaction(&runner, repo, None)
        .await
        .expect("resume should retry marker cleanup and succeed");
    assert_eq!(resumed.journal.state, TransactionState::ReadyToReview);
    assert!(!git_dir.join("MERGE_MSG").exists());

    finalize_transaction(&runner, repo, &step.journal.id, None, None)
        .await
        .expect("finalize should succeed");
    assert_eq!(
        fs::read_to_string(repo.join("shared.txt")).unwrap(),
        "manually-merged-in-git\n"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 30. Regression: Resuming a READY_TO_REVIEW transaction preserves an external
//     user-initiated CHERRY_PICK_HEAD / MERGE_MSG (Iteration 6 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resume_in_ready_to_review_preserves_external_cherry_pick_markers() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create `side` branch modifying `shared.txt` (to cherry-pick externally later).
    git_ok(&runner, repo, "checkout", &["-b", "side"]).await;
    fs::write(repo.join("shared.txt"), "side-cherry-pick-change\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "side commit"]).await;
    let side_oid = head_oid(&runner, repo).await;

    // Create `server` branch modifying `shared.txt` differently.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-change\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`, run a clean Pull that reaches READY_TO_REVIEW with no pending marker cleanup.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);
    assert!(!step.journal.pending_phase2_marker_cleanup);

    // User externally starts a cherry-pick of `side_oid` (conflicting on `shared.txt`,
    // creating `.git/CHERRY_PICK_HEAD` and `.git/MERGE_MSG`).
    let _ = runner
        .run(GitCommand::new("cherry-pick").cwd(repo).arg(&side_oid))
        .await;
    let cp_head_path = git_dir.join("CHERRY_PICK_HEAD");
    let merge_msg_path = git_dir.join("MERGE_MSG");
    assert!(cp_head_path.exists(), "external cherry-pick must create CHERRY_PICK_HEAD");
    assert!(merge_msg_path.exists(), "external cherry-pick must create MERGE_MSG");
    let expected_cp_head = fs::read_to_string(&cp_head_path).unwrap();
    let expected_merge_msg = fs::read_to_string(&merge_msg_path).unwrap();

    // Resuming GitQuay's READY_TO_REVIEW transaction MUST NOT delete the external cherry-pick!
    let resumed = resume_transaction(&runner, repo, None)
        .await
        .expect("resume in READY_TO_REVIEW should succeed without touching external markers");
    assert_eq!(resumed.journal.state, TransactionState::ReadyToReview);
    assert!(
        cp_head_path.exists(),
        "external CHERRY_PICK_HEAD must be preserved on resume"
    );
    assert!(
        merge_msg_path.exists(),
        "external MERGE_MSG must be preserved on resume"
    );
    assert_eq!(fs::read_to_string(&cp_head_path).unwrap(), expected_cp_head);
    assert_eq!(fs::read_to_string(&merge_msg_path).unwrap(), expected_merge_msg);

    // Abort external cherry-pick cleanly and cancel GitQuay transaction.
    git_ok(&runner, repo, "cherry-pick", &["--abort"]).await;
    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 31. Regression: Rollback flushes entire ancestor directory chain for a
//     recreated nested path (`a/b/file.bin`) before `cleanup_only` (Finding 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rollback_flushes_entire_ancestor_directory_chain_for_recreated_nested_path() {
    use crate::tx::journal::{start_recording_synced_dirs, take_recorded_synced_dirs};

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let abs_repo = std::path::absolute(repo).unwrap();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Seed nested tracked file `a/b/file.bin`.
    fs::create_dir_all(repo.join("a").join("b")).unwrap();
    fs::write(repo.join("a").join("b").join("file.bin"), b"initial-nested\n").unwrap();
    git_ok(&runner, repo, "add", &["a/b/file.bin"]).await;
    git_ok(&runner, repo, "commit", &["-m", "add nested a/b/file.bin"]).await;

    // Server deletes `a/b/file.bin` (removing `a/b` and `a` from worktree during Pull).
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    git_ok(&runner, repo, "rm", &["a/b/file.bin"]).await;
    git_ok(&runner, repo, "commit", &["-m", "delete nested file"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`, make a dirty edit to `a/b/file.bin`.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let raw_nested = b"dirty-nested-bytes\nline2\n";
    fs::write(repo.join("a").join("b").join("file.bin"), raw_nested).unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert!(matches!(
        step.journal.state,
        TransactionState::LocalConflicts | TransactionState::ReadyToReview
    ));

    // Record every synced directory during rollback.
    start_recording_synced_dirs();
    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel rollback should recreate nested subtree and sync ancestor chain");
    let synced = take_recorded_synced_dirs();

    assert_eq!(
        fs::read(repo.join("a").join("b").join("file.bin")).unwrap(),
        raw_nested
    );

    let dir_ab = abs_repo.join("a").join("b");
    let dir_a = abs_repo.join("a");
    let checkpoint_marker = git_dir.join("__CLEANUP_ONLY_CHECKPOINT__");
    let checkpoint_pos = synced
        .iter()
        .position(|p| p == &checkpoint_marker)
        .expect("cleanup_only checkpoint must be recorded in trace");
    let pos_ab = synced
        .iter()
        .position(|p| p == &dir_ab)
        .unwrap_or_else(|| panic!("expected '{}' to be synced, synced={synced:?}", dir_ab.display()));
    let pos_a = synced
        .iter()
        .position(|p| p == &dir_a)
        .unwrap_or_else(|| panic!("expected '{}' to be synced, synced={synced:?}", dir_a.display()));
    let pos_root = synced
        .iter()
        .position(|p| p == &abs_repo)
        .unwrap_or_else(|| {
            panic!(
                "expected worktree root '{}' to be synced, synced={synced:?}",
                abs_repo.display()
            )
        });
    assert!(
        pos_ab < checkpoint_pos && pos_a < checkpoint_pos && pos_root < checkpoint_pos,
        "all ancestor directory syncs ({pos_ab}, {pos_a}, {pos_root}) must precede cleanup_only checkpoint ({checkpoint_pos})"
    );
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 32. Regression: Resume with `pending_phase2_marker_cleanup = true` and
//     absent `CHERRY_PICK_HEAD` preserves foreign `MERGE_HEAD` & `MERGE_MSG`
//     (Iteration 7 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resume_with_pending_cleanup_preserves_foreign_merge_head_and_merge_msg() {
    use crate::error::AppError;
    use crate::tx::engine::arm_before_cleanup_cp_markers_fault;

    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create `external_branch` modifying `shared.txt` (for an external merge later).
    git_ok(&runner, repo, "checkout", &["-b", "external_branch"]).await;
    fs::write(repo.join("shared.txt"), "external-merge-content\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "external branch commit"]).await;
    let external_oid = head_oid(&runner, repo).await;

    // Create `server` branch modifying `shared.txt` differently.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-v2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server v2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`, make a dirty edit to `shared.txt` to hit Phase 2 LOCAL_CONFLICTS.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    fs::write(repo.join("shared.txt"), "local-dirty-v2\n").unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::LocalConflicts);

    resolve_conflict(
        &runner,
        repo,
        &step.journal,
        "shared.txt",
        ConflictResolution::KeepLocal,
        None,
    )
    .await
    .unwrap();

    // Interrupt Continue right after persisting `READY_TO_REVIEW` with
    // `pending_phase2_marker_cleanup = true` and before removing `MERGE_MSG`.
    arm_before_cleanup_cp_markers_fault(
        &git_dir,
        AppError::io("tx.engine.cleanup_markers", "simulated crash before marker removal", None),
    );
    let err = continue_after_local_conflicts(&runner, repo, None)
        .await
        .expect_err("fault should interrupt before marker cleanup");
    assert_eq!(err.stage, "tx.engine.cleanup_markers");

    let persisted = read_journal(&git_dir).unwrap().unwrap();
    assert_eq!(persisted.state, TransactionState::ReadyToReview);
    assert!(persisted.pending_phase2_marker_cleanup);

    // User externally resets Phase 2 state and starts an external merge of `external_branch`,
    // leaving `MERGE_HEAD` and a foreign `MERGE_MSG` with NO `CHERRY_PICK_HEAD`.
    git_ok(&runner, repo, "reset", &["--hard", "HEAD"]).await;
    let _ = runner
        .run(GitCommand::new("merge").cwd(repo).arg(&external_oid))
        .await;
    let merge_head_path = git_dir.join("MERGE_HEAD");
    let merge_msg_path = git_dir.join("MERGE_MSG");
    assert!(merge_head_path.exists());
    assert!(merge_msg_path.exists());
    assert!(!git_dir.join("CHERRY_PICK_HEAD").exists());
    let expected_merge_head = fs::read_to_string(&merge_head_path).unwrap();
    let expected_merge_msg = fs::read_to_string(&merge_msg_path).unwrap();

    // Resume MUST refuse and preserve BOTH foreign `MERGE_HEAD` and foreign `MERGE_MSG`!
    let resume_err = resume_transaction(&runner, repo, None)
        .await
        .expect_err("resume must refuse to delete foreign MERGE_MSG when MERGE_HEAD is active");
    assert_eq!(resume_err.stage, "tx.engine.foreign_git_state");
    assert_eq!(
        fs::read_to_string(&merge_head_path).unwrap(),
        expected_merge_head
    );
    assert_eq!(
        fs::read_to_string(&merge_msg_path).unwrap(),
        expected_merge_msg
    );

    // Also test a foreign `MERGE_MSG` even when `MERGE_HEAD` is absent!
    git_ok(&runner, repo, "merge", &["--abort"]).await;
    fs::write(&merge_msg_path, "Custom user merge message\n").unwrap();
    let msg_err = resume_transaction(&runner, repo, None)
        .await
        .expect_err("resume must refuse to delete MERGE_MSG whose content is not gitquay:tx-snapshot");
    assert_eq!(msg_err.stage, "tx.engine.foreign_git_state");
    assert_eq!(
        fs::read_to_string(&merge_msg_path).unwrap(),
        "Custom user merge message\n"
    );

    // Clean up foreign MERGE_MSG and cancel transaction.
    fs::remove_file(&merge_msg_path).unwrap();
    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .unwrap();
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 33. Regression: Cancel/rollback refuses when external `git revert` is active
//     (`REVERT_HEAD`) and preserves revert markers, index, and worktree
//     (Iteration 8 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancel_refuses_when_external_revert_is_active_and_preserves_state() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create a server branch with two commits on `shared.txt` so reverting the first commit
    // conflicts with the second commit while keeping HEAD unchanged.
    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("shared.txt"), "server-step-1\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server step 1"]).await;
    let revert_target_oid = head_oid(&runner, repo).await;

    fs::write(repo.join("shared.txt"), "server-step-2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server step 2"]).await;
    let server_oid = head_oid(&runner, repo).await;

    // On `main`, run a clean Pull that reaches READY_TO_REVIEW.
    git_ok(&runner, repo, "checkout", &["main"]).await;
    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let step = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .unwrap();
    assert_eq!(step.journal.state, TransactionState::ReadyToReview);

    // User externally starts a conflicting `git revert` of `revert_target_oid`.
    let _ = runner
        .run(
            GitCommand::new("revert")
                .cwd(repo)
                .args(["--no-edit", &revert_target_oid]),
        )
        .await;

    let revert_head_path = git_dir.join("REVERT_HEAD");
    let merge_msg_path = git_dir.join("MERGE_MSG");
    assert!(revert_head_path.exists(), "external revert must create REVERT_HEAD");
    assert!(merge_msg_path.exists(), "external revert must create MERGE_MSG");

    let pre_revert_head = fs::read(&revert_head_path).unwrap();
    let pre_merge_msg = fs::read(&merge_msg_path).unwrap();
    let pre_index_bytes = fs::read(git_dir.join("index")).unwrap();
    let pre_worktree_bytes = fs::read(repo.join("shared.txt")).unwrap();

    // Cancel/rollback MUST refuse with `tx.rollback.foreign_git_state` BEFORE any mutation!
    let err = cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect_err("cancel must refuse while external REVERT_HEAD is active");
    assert_eq!(err.stage, "tx.rollback.foreign_git_state");

    // Verify REVERT_HEAD, MERGE_MSG, index, and worktree are ALL completely unchanged!
    assert_eq!(fs::read(&revert_head_path).unwrap(), pre_revert_head);
    assert_eq!(fs::read(&merge_msg_path).unwrap(), pre_merge_msg);
    assert_eq!(fs::read(git_dir.join("index")).unwrap(), pre_index_bytes);
    assert_eq!(fs::read(repo.join("shared.txt")).unwrap(), pre_worktree_bytes);

    // Once user aborts their external revert, Cancel succeeds cleanly.
    git_ok(&runner, repo, "revert", &["--abort"]).await;
    cancel_transaction(&runner, repo, &step.journal.id, None)
        .await
        .expect("cancel should succeed once external revert is aborted");
    assert_tx_cleaned_up(&runner, repo, &git_dir).await;
}

// ---------------------------------------------------------------------------
// 34. Regression: Transaction startup (preflight) refuses during a resolved,
//     staged external `git revert` (`REVERT_HEAD`) and preserves all state
//     (Iteration 9 Finding 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn execute_transaction_refuses_during_resolved_staged_external_revert() {
    let runner = test_runner().await;
    let dir = init_repo(&runner).await;
    let repo = dir.path();
    let git_dir = resolve_git_dirs(&runner, repo, None).await.unwrap().git_dir;

    // Create two sequential commits on `main` touching `shared.txt`, plus a `server` branch.
    fs::write(repo.join("shared.txt"), "step-1\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "step 1"]).await;
    let revert_target_oid = head_oid(&runner, repo).await;

    fs::write(repo.join("shared.txt"), "step-2\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "step 2"]).await;

    git_ok(&runner, repo, "checkout", &["-b", "server"]).await;
    fs::write(repo.join("remote_new.txt"), "server\n").unwrap();
    git_ok(&runner, repo, "add", &["remote_new.txt"]).await;
    git_ok(&runner, repo, "commit", &["-m", "server commit"]).await;
    let server_oid = head_oid(&runner, repo).await;

    git_ok(&runner, repo, "checkout", &["main"]).await;

    // Start a conflicting external `git revert`, then RESOLVE and STAGE it so the index is
    // writable (no unmerged entries) while `REVERT_HEAD` and `MERGE_MSG` are still active!
    let _ = runner
        .run(
            GitCommand::new("revert")
                .cwd(repo)
                .args(["--no-edit", &revert_target_oid]),
        )
        .await;
    fs::write(repo.join("shared.txt"), "resolved-revert-content\n").unwrap();
    git_ok(&runner, repo, "add", &["shared.txt"]).await;

    let revert_head_path = git_dir.join("REVERT_HEAD");
    let merge_msg_path = git_dir.join("MERGE_MSG");
    assert!(revert_head_path.exists());
    assert!(merge_msg_path.exists());
    assert!(runner.unmerged_files(repo, None).await.unwrap().is_empty());

    let pre_revert_head = fs::read(&revert_head_path).unwrap();
    let pre_merge_msg = fs::read(&merge_msg_path).unwrap();
    let pre_index_bytes = fs::read(git_dir.join("index")).unwrap();
    let pre_worktree_bytes = fs::read(repo.join("shared.txt")).unwrap();

    let req = SnapshotRequest {
        operation: TransactionOperation::Pull,
        target_ref: "server".to_string(),
        target_commit: server_oid,
    };
    let err = execute_transaction(&runner, repo, &req, PreflightOptions::default())
        .await
        .expect_err("starting a transaction during an active external revert must fail preflight");
    assert_eq!(err.stage, "tx.preflight.external_state");

    // REVERT_HEAD, MERGE_MSG, index, and worktree must ALL remain completely unchanged,
    // and no transaction journal or private refs may be created!
    assert_eq!(fs::read(&revert_head_path).unwrap(), pre_revert_head);
    assert_eq!(fs::read(&merge_msg_path).unwrap(), pre_merge_msg);
    assert_eq!(fs::read(git_dir.join("index")).unwrap(), pre_index_bytes);
    assert_eq!(fs::read(repo.join("shared.txt")).unwrap(), pre_worktree_bytes);
    assert!(read_journal(&git_dir).unwrap().is_none());
    assert!(list_tx_refs(&runner, repo, None).await.unwrap().is_empty());
    assert_stash_is_empty(&runner, repo, &git_dir).await;
}

#[cfg(target_os = "windows")]
#[test]
fn remove_colliding_worktree_entry_handles_windows_directory_reparse_points_safely() {
    use std::process::Command;

    let repo_dir = tempfile::tempdir().expect("repo tempdir");
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside_sentinel = outside_dir.path().join("sentinel.txt");
    fs::write(&outside_sentinel, "do-not-delete\n").unwrap();

    let junction_path = repo_dir.path().join("escape_junction");
    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            junction_path.to_str().unwrap(),
            outside_dir.path().to_str().unwrap(),
        ])
        .status()
        .expect("mklink /J should execute");
    assert!(status.success(), "mklink /J must succeed");

    // 1. Traversing through a directory junction ancestor must be rejected.
    let ancestor_err = crate::tx::engine::remove_colliding_worktree_entry(
        repo_dir.path(),
        "escape_junction/sentinel.txt",
    )
    .expect_err("must refuse to traverse Windows directory junction ancestor");
    assert_eq!(ancestor_err.stage, "tx.engine.unsafe_path");
    assert_eq!(
        fs::read_to_string(&outside_sentinel).unwrap(),
        "do-not-delete\n"
    );

    // 2. Removing the colliding directory junction leaf itself must unlink only the reparse point
    //    and leave the external target directory and sentinel completely untouched.
    crate::tx::engine::remove_colliding_worktree_entry(repo_dir.path(), "escape_junction")
        .expect("removing colliding directory junction leaf should succeed");
    assert!(!junction_path.exists());
    assert_eq!(
        fs::read_to_string(&outside_sentinel).unwrap(),
        "do-not-delete\n"
    );
}
