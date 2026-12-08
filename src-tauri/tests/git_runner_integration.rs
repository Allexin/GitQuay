//! Real temporary-repository integration tests for `GitRunner`, parsers, progress events,
//! literal NUL-delimited stdin pathspecs, process-tree cancellation, and cross-platform Git resolution.

use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gitquay_lib::error::{AppError, ErrorCategory, RecoveryAction};
use gitquay_lib::git::{
    linux_install_guidance_from_os_release, macos_install_guidance, resolve_git,
    resolve_git_with_options, AheadBehind, CancellationToken, DiffStatus, GitCommand,
    GitProbeError, GitProbeResult, GitProgress, GitResolutionIssue, GitRunner, GitSource,
    GitVersion, PushFlag, RefKind, ResolveOptions, StatusKind, TargetPlatform,
};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn init_temp_repo(runner: &GitRunner) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    runner
        .run(
            GitCommand::new("init")
                .cwd(dir.path())
                .args(["-b", "main"]),
        )
        .await
        .expect("git init should succeed");

    // Configure local repo identity only (never touch global ~/.gitconfig).
    runner
        .run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.name", "GitQuay Test"]),
        )
        .await
        .expect("set local user.name");
    runner
        .run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.email", "test@gitquay.local"]),
        )
        .await
        .expect("set local user.email");

    dir
}

fn write_repo_file(repo: &Path, rel_path: &str, contents: &str) {
    let full = repo.join(rel_path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&full, contents).expect("write repo file");
}

#[tokio::test]
async fn enforces_env_and_per_call_config_without_mutating_global_gitconfig() {
    let resolved = resolve_git(None)
        .await
        .expect("host should have git >= 2.30 with git-lfs");
    assert!(resolved.version.meets_minimum());
    assert!(resolved.lfs_version.is_some());

    let runner = GitRunner::from_resolved(&resolved);
    let repo = init_temp_repo(&runner).await;
    let fake_home = tempfile::tempdir().expect("fake home dir");
    let global_cfg = fake_home.path().join(".gitconfig");

    // Verify per-call -c flags take effect from command line without creating ~/.gitconfig,
    // and that mandatory flags win even when a caller tries to override them (case-insensitively).
    for (key, caller_override, expected) in [
        ("core.quotePath", ("core.QUOTEPATH", "true"), "false"),
        ("color.ui", ("color.UI", "always"), "never"),
        ("difftool.prompt", ("difftool.PROMPT", "true"), "false"),
        (
            "mergetool.keepBackup",
            ("mergetool.KEEPBACKUP", "true"),
            "false",
        ),
    ] {
        let out = runner
            .run(
                GitCommand::new("config")
                    .cwd(repo.path())
                    .config(caller_override.0, caller_override.1)
                    .env("GIT_CONFIG_GLOBAL", global_cfg.to_string_lossy().as_ref())
                    .args(["--show-origin", "--get", key]),
            )
            .await
            .expect("git config --get should succeed");

        let line = out.stdout_str();
        assert!(
            line.contains("command line:") && line.trim().ends_with(expected),
            "expected mandatory command-line override for {key}={expected}, got: {line}"
        );
    }

    // Observe all three mandatory environment variables inside the child process, even when
    // the caller attempts to pass conflicting values via `.env(...)`.
    let env_out = runner
        .run(
            GitCommand::new("showenv")
                .cwd(repo.path())
                .env("LC_ALL", "ru_RU.UTF-8")
                .env("GIT_TERMINAL_PROMPT", "1")
                .env("GIT_EDITOR", "vim")
                .config(
                    "alias.showenv",
                    "!printf '%s|%s|%s' \"$LC_ALL\" \"$GIT_TERMINAL_PROMPT\" \"$GIT_EDITOR\"",
                ),
        )
        .await
        .expect("env observation alias should succeed");

    assert_eq!(env_out.stdout_str(), "C|0|true");

    assert!(
        !global_cfg.exists(),
        "GitRunner must never create or mutate global ~/.gitconfig"
    );
}

#[tokio::test]
async fn handles_unicode_space_filenames_pathspec_stdin_and_renames() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let repo = init_temp_repo(&runner).await;

    let file_a = "folder with spaces/hello world.txt";
    let file_b = "Контент/привет мир.txt";
    let file_c = "日本語/テスト ファイル.txt";

    write_repo_file(repo.path(), file_a, "alpha line 1\nalpha line 2\n");
    write_repo_file(repo.path(), file_b, "привет из GitQuay\n");
    write_repo_file(repo.path(), file_c, "日本語のテキスト\n");

    // Untracked status check before staging
    let st_before = runner.status(repo.path(), None).await.expect("status before");
    let untracked: Vec<&str> = st_before
        .entries
        .iter()
        .filter(|e| e.kind == StatusKind::Untracked)
        .map(|e| e.path.as_str())
        .collect();
    assert!(untracked.contains(&file_a));
    assert!(untracked.contains(&file_b));
    assert!(untracked.contains(&file_c));

    // Stage via --literal-pathspecs --pathspec-from-file=- --pathspec-file-nul over stdin
    runner
        .add_paths(repo.path(), [file_a, file_b, file_c], None)
        .await
        .expect("add_paths via NUL stdin should succeed");

    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Add Unicode and space files"]),
        )
        .await
        .expect("initial commit");

    // Rename a Unicode/space file and inspect status --porcelain=v2 -z
    let renamed_b = "Контент/переименованный файл.txt";
    runner
        .run(
            GitCommand::new("mv")
                .cwd(repo.path())
                .args([file_b, renamed_b]),
        )
        .await
        .expect("git mv should succeed");

    let st_rename = runner.status(repo.path(), None).await.expect("status rename");
    let rename_entry = st_rename
        .entries
        .iter()
        .find(|e| e.kind == StatusKind::RenamedOrCopied)
        .expect("status should report RenamedOrCopied entry");
    assert_eq!(rename_entry.path, renamed_b);
    assert_eq!(rename_entry.orig_path.as_deref(), Some(file_b));
    assert_eq!(rename_entry.score, Some(100));

    // Commit rename and verify diff --name-status -z
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Rename Unicode file"]),
        )
        .await
        .expect("rename commit");

    let diff = runner
        .diff_name_status(repo.path(), "HEAD~1", "HEAD", None)
        .await
        .expect("diff_name_status should succeed");
    assert_eq!(diff.len(), 1);
    assert_eq!(diff[0].status, DiffStatus::Renamed);
    assert_eq!(diff[0].score, Some(100));
    assert_eq!(diff[0].old_path.as_deref(), Some(file_b));
    assert_eq!(diff[0].path, renamed_b);
}

#[tokio::test]
async fn add_paths_treats_glob_metacharacters_literally() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let repo = init_temp_repo(&runner).await;

    write_repo_file(repo.path(), "asset[1].txt", "literal bracket file\n");
    write_repo_file(repo.path(), "asset1.txt", "non-bracket file\n");

    // Staging literal "asset[1].txt" MUST NOT match "asset1.txt" via glob expansion.
    runner
        .add_paths(repo.path(), ["asset[1].txt"], None)
        .await
        .expect("add_paths should stage literal bracket filename");

    let status = runner.status(repo.path(), None).await.expect("status");

    let staged = status
        .entries
        .iter()
        .find(|e| e.path == "asset[1].txt")
        .expect("asset[1].txt should appear in status");
    assert_eq!(staged.kind, StatusKind::Ordinary);
    assert_eq!(staged.index_status, 'A');

    let untouched = status
        .entries
        .iter()
        .find(|e| e.path == "asset1.txt")
        .expect("asset1.txt should remain in status");
    assert_eq!(
        untouched.kind,
        StatusKind::Untracked,
        "asset1.txt must remain untracked when staging literal asset[1].txt"
    );
}

#[tokio::test]
async fn detects_unmerged_conflict_files_in_real_repo() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let repo = init_temp_repo(&runner).await;

    let conflict_file = "conflict dir/данные файла.txt";
    write_repo_file(repo.path(), conflict_file, "base content\n");
    runner
        .add_paths(repo.path(), [conflict_file], None)
        .await
        .expect("add base");
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Base"]),
        )
        .await
        .expect("commit base");

    // Branch A modifies conflict_file
    runner
        .run(
            GitCommand::new("checkout")
                .cwd(repo.path())
                .args(["-b", "feature/conflict"]),
        )
        .await
        .expect("checkout feature");
    write_repo_file(repo.path(), conflict_file, "feature version\n");
    runner
        .add_paths(repo.path(), [conflict_file], None)
        .await
        .expect("add feature");
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Feature change"]),
        )
        .await
        .expect("commit feature");

    // Back on main, make a conflicting change
    runner
        .run(
            GitCommand::new("checkout")
                .cwd(repo.path())
                .arg("main"),
        )
        .await
        .expect("checkout main");
    write_repo_file(repo.path(), conflict_file, "main version\n");
    runner
        .add_paths(repo.path(), [conflict_file], None)
        .await
        .expect("add main");
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Main change"]),
        )
        .await
        .expect("commit main");

    // Attempt merge -> expect conflict
    let merge_res = runner
        .run(
            GitCommand::new("merge")
                .cwd(repo.path())
                .arg("feature/conflict"),
        )
        .await;
    assert!(merge_res.is_err(), "conflicting merge should exit non-zero");

    // Verify unmerged_files parser
    let unmerged = runner
        .unmerged_files(repo.path(), None)
        .await
        .expect("unmerged_files should succeed");
    assert_eq!(unmerged, vec![conflict_file.to_string()]);

    // Verify status --porcelain=v2 -z reports StatusKind::Unmerged
    let status = runner.status(repo.path(), None).await.expect("status");
    let unmerged_entry = status
        .entries
        .iter()
        .find(|e| e.kind == StatusKind::Unmerged)
        .expect("status should include unmerged entry");
    assert_eq!(unmerged_entry.path, conflict_file);
    assert_eq!(unmerged_entry.xy, "UU");
}

#[tokio::test]
async fn tests_refs_log_control_bytes_ahead_behind_push_porcelain_and_progress() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");

    // Create bare remote repo
    let bare = tempfile::tempdir().expect("bare remote tempdir");
    runner
        .run(
            GitCommand::new("init")
                .cwd(bare.path())
                .args(["--bare", "-b", "main"]),
        )
        .await
        .expect("init bare remote");

    // Create local repo and point origin to bare remote
    let repo = init_temp_repo(&runner).await;
    runner
        .run(
            GitCommand::new("remote")
                .cwd(repo.path())
                .args(["add", "origin", &bare.path().to_string_lossy()]),
        )
        .await
        .expect("add remote");

    write_repo_file(repo.path(), "README.md", "# GitQuay\n");
    runner
        .add_paths(repo.path(), ["README.md"], None)
        .await
        .expect("add README");
    // Include literal 0x1e (RS) and 0x1f (US) control bytes in subject and body to verify
    // unambiguous NUL-framed log parsing.
    let msg_with_delimiters = "Initial\x1fcommit\x1eheader\n\nBody\x1fline 1\nBody\x1eline 2";
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", msg_with_delimiters]),
        )
        .await
        .expect("initial commit");

    // Push with progress callback
    let seen_progress: Arc<Mutex<Vec<GitProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let cb_sink = Arc::clone(&seen_progress);
    let push_res = runner
        .push_porcelain(
            repo.path(),
            "origin",
            "main:main",
            Some(Arc::new(move |ev| {
                cb_sink.lock().unwrap().push(ev);
            })),
            None,
        )
        .await
        .expect("initial push should succeed");

    assert!(push_res.done);
    assert!(!push_res.has_rejected());
    assert_eq!(push_res.updates.len(), 1);
    assert_eq!(push_res.updates[0].flag, PushFlag::NewRef);
    assert!(
        !seen_progress.lock().unwrap().is_empty(),
        "git push --progress should emit structured progress events"
    );

    // Set upstream tracking branch
    runner
        .run(
            GitCommand::new("branch")
                .cwd(repo.path())
                .args(["--set-upstream-to=origin/main", "main"]),
        )
        .await
        .expect("set upstream");

    // Make a second local commit so we are 1 ahead, 0 behind
    write_repo_file(repo.path(), "second.txt", "second\n");
    runner
        .add_paths(repo.path(), ["second.txt"], None)
        .await
        .expect("add second");
    runner
        .run(
            GitCommand::new("commit")
                .cwd(repo.path())
                .args(["-m", "Second commit"]),
        )
        .await
        .expect("second commit");

    // Check ahead/behind
    let ab = runner
        .ahead_behind(repo.path(), "HEAD", "@{upstream}", None)
        .await
        .expect("ahead_behind");
    assert_eq!(ab, AheadBehind { ahead: 1, behind: 0 });

    // Check for-each-ref
    let refs = runner
        .for_each_ref(repo.path(), &[], None)
        .await
        .expect("for_each_ref");
    let local_main = refs
        .iter()
        .find(|r| r.refname == "refs/heads/main")
        .expect("local main ref");
    assert_eq!(local_main.kind, RefKind::LocalBranch);
    assert!(local_main.is_head);
    assert_eq!(local_main.upstream.as_deref(), Some("origin/main"));

    let remote_main = refs
        .iter()
        .find(|r| r.refname == "refs/remotes/origin/main")
        .expect("remote main ref");
    assert_eq!(remote_main.kind, RefKind::RemoteBranch);

    // Check log --first-parent preserves 0x1e/0x1f bytes cleanly
    let commits = runner
        .log_first_parent(repo.path(), 10, None)
        .await
        .expect("log_first_parent");
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].subject, "Second commit");
    assert_eq!(commits[1].subject, "Initial\x1fcommit\x1eheader");
    assert_eq!(commits[1].body, "Body\x1fline 1\nBody\x1eline 2");

    // Simulate non-fast-forward push rejection via a second clone pushing first
    let other_clone = tempfile::tempdir().expect("other clone dir");
    runner
        .run(
            GitCommand::new("clone").args([
                &bare.path().to_string_lossy().into_owned(),
                &other_clone.path().to_string_lossy().into_owned(),
            ]),
        )
        .await
        .expect("clone bare");
    runner
        .run(
            GitCommand::new("config")
                .cwd(other_clone.path())
                .args(["user.name", "Other Dev"]),
        )
        .await
        .unwrap();
    runner
        .run(
            GitCommand::new("config")
                .cwd(other_clone.path())
                .args(["user.email", "other@gitquay.local"]),
        )
        .await
        .unwrap();
    write_repo_file(other_clone.path(), "remote_only.txt", "from remote\n");
    runner
        .add_paths(other_clone.path(), ["remote_only.txt"], None)
        .await
        .unwrap();
    runner
        .run(
            GitCommand::new("commit")
                .cwd(other_clone.path())
                .args(["-m", "Remote advance"]),
        )
        .await
        .unwrap();
    runner
        .push_porcelain(other_clone.path(), "origin", "main:main", None, None)
        .await
        .expect("other clone push succeeds");

    // Now pushing from original repo must fail with GitPushRejected + UpdateFromServer
    let rejected_err = runner
        .push_porcelain(repo.path(), "origin", "main:main", None, None)
        .await
        .expect_err("non-fast-forward push should be rejected");
    assert_eq!(rejected_err.category, ErrorCategory::GitPushRejected);
    assert!(rejected_err
        .recovery_actions
        .contains(&RecoveryAction::UpdateFromServer));
}

async fn wait_for_pid_file(pid_file: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(raw) = std::fs::read_to_string(pid_file) {
            if let Ok(parsed) = raw.trim().parse::<u32>() {
                return parsed;
            }
        }
        assert!(
            Instant::now() < deadline,
            "descendant did not write its PID file in time"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn is_pid_alive(pid_val: u32) -> bool {
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    sys.process(Pid::from_u32(pid_val)).is_some()
}

async fn assert_pid_exited(pid_val: u32) {
    let mut exited = false;
    for _ in 0..40 {
        if !is_pid_alive(pid_val) {
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        exited,
        "descendant process (PID {pid_val}) must be terminated"
    );
}

#[tokio::test]
async fn cancels_in_flight_git_command_and_terminates_descendant_process() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let workdir = tempfile::tempdir().expect("tempdir");
    let pid_file = workdir.path().join("descendant.pid");
    let token = CancellationToken::new();

    // Do NOT use `exec` (which can change native Win32 PID on MSYS2): keep the shell alive
    // with the exact PID recorded from `/proc/$$/winpid` (MSYS/Windows) or `$$` (Unix).
    let pid_file_str = pid_file.to_string_lossy().replace('\\', "/");
    let alias_cmd = format!(
        "!sh -c 'if [ -r /proc/$$/winpid ]; then cat /proc/$$/winpid > \"{pid_file_str}\"; else echo $$ > \"{pid_file_str}\"; fi; sleep 15; true'"
    );

    let pid_file_watch = pid_file.clone();
    let trigger = token.clone();
    let waiter_handle = tokio::spawn(async move {
        let pid = wait_for_pid_file(&pid_file_watch).await;
        // Confirm the recorded native PID is actually alive before cancelling.
        assert!(
            is_pid_alive(pid),
            "recorded descendant PID {pid} should be running before cancel"
        );
        trigger.cancel();
        pid
    });

    let started = Instant::now();
    let err = runner
        .run(
            GitCommand::new("hang")
                .cwd(workdir.path())
                .config("alias.hang", alias_cmd)
                .stage("git.cancel_test")
                .cancel_token(token),
        )
        .await
        .expect_err("cancelled command must return Err");

    let descendant_pid = waiter_handle.await.expect("waiter task should succeed");
    let elapsed = started.elapsed();

    assert_eq!(err.category, ErrorCategory::Cancelled);
    assert!(err.recoverable);
    assert!(
        elapsed < Duration::from_secs(5),
        "cancellation should terminate the child promptly (took {elapsed:?})"
    );

    assert_pid_exited(descendant_pid).await;
}

#[tokio::test]
async fn cancels_after_git_exits_while_descendant_holds_pipe_open() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let workdir = tempfile::tempdir().expect("tempdir");
    let pid_file = workdir.path().join("pipe_holder.pid");
    let token = CancellationToken::new();

    // Launch a background `sh` child (not a `( ... )` subshell, so `$$` is the background
    // helper's own PID rather than the already-exited parent shell's PID) that inherits stdout
    // and sleeps while the outer `sh` and `git` processes exit immediately.
    let pid_file_str = pid_file.to_string_lossy().replace('\\', "/");
    let alias_cmd = format!(
        "!sh -c 'sh -c \"if [ -r /proc/\\$\\$/winpid ]; then cat /proc/\\$\\$/winpid > \\\"{pid_file_str}\\\"; else echo \\$\\$ > \\\"{pid_file_str}\\\"; fi; sleep 15; true\" &'"
    );

    let pid_file_watch = pid_file.clone();
    let trigger = token.clone();
    let waiter_handle = tokio::spawn(async move {
        let pid = wait_for_pid_file(&pid_file_watch).await;
        // Give direct `git` process a moment to exit while the background helper holds stdout.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            is_pid_alive(pid),
            "background pipe-holding helper PID {pid} should still be alive before cancel"
        );
        trigger.cancel();
        pid
    });

    let started = Instant::now();
    let err = runner
        .run(
            GitCommand::new("hangpipe")
                .cwd(workdir.path())
                .config("alias.hangpipe", alias_cmd)
                .stage("git.cancel_pipe_test")
                .cancel_token(token),
        )
        .await
        .expect_err("cancelling while descendant holds pipe must return Err");

    let helper_pid = waiter_handle.await.expect("waiter task should succeed");
    assert_eq!(err.category, ErrorCategory::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancellation during pipe drain should return promptly"
    );

    assert_pid_exited(helper_pid).await;
}

#[tokio::test]
async fn dropping_run_future_terminates_descendant_process() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let workdir = tempfile::tempdir().expect("tempdir");
    let pid_file = workdir.path().join("aborted.pid");

    let pid_file_str = pid_file.to_string_lossy().replace('\\', "/");
    let alias_cmd = format!(
        "!sh -c 'if [ -r /proc/$$/winpid ]; then cat /proc/$$/winpid > \"{pid_file_str}\"; else echo $$ > \"{pid_file_str}\"; fi; sleep 15; true'"
    );

    let wd = workdir.path().to_path_buf();
    let run_handle = tokio::spawn(async move {
        let _ = runner
            .run(
                GitCommand::new("hangdrop")
                    .cwd(wd)
                    .config("alias.hangdrop", alias_cmd)
                    .stage("git.abort_test"),
            )
            .await;
    });

    let descendant_pid = wait_for_pid_file(&pid_file).await;
    assert!(
        is_pid_alive(descendant_pid),
        "descendant PID {descendant_pid} should be alive before future abort"
    );

    // Abort the spawned task, dropping `GitRunner::run`'s future without using CancellationToken.
    run_handle.abort();
    let _ = run_handle.await;

    assert_pid_exited(descendant_pid).await;
}

#[tokio::test]
async fn cross_platform_resolution_and_os_release_guidance_integration() {
    // Linux with Debian/Ubuntu os-release and missing Git
    let opts = ResolveOptions {
        platform: TargetPlatform::Linux,
        user_override: None,
        app_data_dir: None,
        path_env: Some(OsString::new()),
        os_release_contents: Some(
            "ID=ubuntu\nID_LIKE=debian\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n".to_string(),
        ),
    };
    let err = resolve_git_with_options(&opts, |_| {
        Box::pin(async { Err(GitProbeError::new("not found")) })
    })
    .await
    .expect_err("should fail when no git on PATH");

    assert!(!err.guidance.can_auto_provision_portable);
    assert_eq!(err.guidance.distro_id.as_deref(), Some("ubuntu"));
    assert!(err.guidance.commands[0].contains("sudo apt update && sudo apt install -y git git-lfs"));

    let app_err: AppError = err.into();
    assert_eq!(app_err.category, ErrorCategory::Platform);
    assert!(app_err.message.contains("apt install -y git git-lfs"));

    // macOS guidance check
    let mac = macos_install_guidance(GitResolutionIssue::NotFound);
    assert!(!mac.can_auto_provision_portable);
    assert!(mac.commands.iter().any(|c| c == "xcode-select --install"));
    assert!(mac.commands.iter().any(|c| c == "brew install git git-lfs"));

    // Linux Arch & openSUSE checks
    let arch = linux_install_guidance_from_os_release(
        Some("ID=arch\nPRETTY_NAME=\"Arch Linux\"\n"),
        GitResolutionIssue::NotFound,
    );
    assert!(arch.commands[0].contains("pacman -S --needed git git-lfs"));

    let suse = linux_install_guidance_from_os_release(
        Some("ID=opensuse-leap\nID_LIKE=\"suse opensuse\"\n"),
        GitResolutionIssue::NotFound,
    );
    assert!(suse.commands[0].contains("zypper install -y git git-lfs"));

    // Windows managed portable MinGit resolution (with LFS)
    let tmp = tempfile::tempdir().expect("tempdir");
    let portable_exe = tmp.path().join("GitQuay/tools/git/cmd/git.exe");
    std::fs::create_dir_all(portable_exe.parent().unwrap()).unwrap();
    std::fs::write(&portable_exe, b"").unwrap();

    let win_opts = ResolveOptions {
        platform: TargetPlatform::Windows,
        user_override: None,
        app_data_dir: Some(tmp.path().to_path_buf()),
        path_env: Some(OsString::new()),
        os_release_contents: None,
    };
    let resolved = resolve_git_with_options(&win_opts, |_| {
        Box::pin(async {
            Ok(GitProbeResult {
                version: GitVersion::new(2, 47, 1),
                lfs_version: Some("git-lfs/3.5.1".to_string()),
            })
        })
    })
    .await
    .expect("Windows should resolve managed portable MinGit");

    assert_eq!(resolved.source, GitSource::ManagedPortable);
    assert_eq!(resolved.executable, portable_exe);

    // Windows managed MinGit WITHOUT LFS falls back to PATH Git WITH LFS
    let path_dir = tmp.path().join("SystemGit");
    let path_exe = path_dir.join("git.exe");
    std::fs::create_dir_all(&path_dir).unwrap();
    std::fs::write(&path_exe, b"").unwrap();

    let win_fallback_opts = ResolveOptions {
        path_env: Some(path_dir.as_os_str().to_os_string()),
        ..win_opts
    };
    let resolved = resolve_git_with_options(&win_fallback_opts, |p| {
        let is_portable = p.to_string_lossy().contains("tools");
        Box::pin(async move {
            Ok(GitProbeResult {
                version: GitVersion::new(2, 47, 1),
                lfs_version: if is_portable {
                    None
                } else {
                    Some("git-lfs/3.5.1".to_string())
                },
            })
        })
    })
    .await
    .expect("should fall back to PATH git with LFS");

    assert_eq!(resolved.source, GitSource::SystemPath);
    assert_eq!(resolved.executable, path_exe);
}

#[tokio::test]
async fn lfs_locks_queries_local_lfs_endpoint_and_parses_locks() {
    let runner = GitRunner::resolve_default(None).await.expect("resolve git");
    let repo = init_temp_repo(&runner).await;

    // Start a lightweight localhost HTTP server implementing the Git LFS Locks API (`GET /locks`).
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local LFS mock server");
    let addr = listener.local_addr().expect("local addr");

    // Point local repo `lfs.url` to our local test endpoint (never mutating global config).
    let lfs_url = format!("http://{addr}");
    runner
        .run(
            GitCommand::new("config")
                .cwd(repo.path())
                .args(["lfs.url", &lfs_url]),
        )
        .await
        .expect("set local lfs.url");

    let server_fut = async {
        let (mut socket, _) = listener
            .accept()
            .await
            .map_err(|err| format!("accept LFS client: {err}"))?;
        let mut req_buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let n = socket
                .read(&mut chunk)
                .await
                .map_err(|err| format!("read HTTP request: {err}"))?;
            if n == 0 {
                break;
            }
            req_buf.extend_from_slice(&chunk[..n]);
            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }

        let req_text = String::from_utf8_lossy(&req_buf);
        if !req_text.starts_with("GET /locks") {
            return Err(format!(
                "expected git-lfs to query GET /locks, got: {req_text}"
            ));
        }

        let body = r#"{"locks":[{"id":"lock-42","path":"Content/Hero/Меч героя.uasset","locked_at":"2026-12-08T10:00:00Z","owner":{"name":"Allex"}}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.git-lfs+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket
            .write_all(response.as_bytes())
            .await
            .map_err(|err| format!("write HTTP response: {err}"))?;
        let _ = socket.shutdown().await;
        Ok::<(), String>(())
    };

    let client_fut = async {
        runner
            .lfs_locks(repo.path(), None)
            .await
            .map_err(|err| format!("GitRunner::lfs_locks failed: {err:?}"))
    };

    let (locks, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(client_fut, server_fut)
    })
    .await
    .expect("timed out waiting for mock LFS client/server exchange")
    .expect("mock LFS client/server exchange should succeed");

    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].id, "lock-42");
    assert_eq!(locks[0].path, "Content/Hero/Меч героя.uasset");
    assert_eq!(
        locks[0].owner.as_ref().map(|o| o.name.as_str()),
        Some("Allex")
    );
    assert_eq!(locks[0].locked_at, "2026-12-08T10:00:00Z");
}
