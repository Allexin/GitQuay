//! End-to-end integration tests invoking the compiled `gitquay` binary's `merge-proxy`
//! subcommand directly and through the Zero-Stash Transaction Engine's 3-Way Merge Tool flow.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
use tempfile::TempDir;

use gitquay_lib::error::ErrorCategory;
use gitquay_lib::git::{CancellationToken, GitCommand, GitRunner};
use gitquay_lib::merge_proxy::{build_merge_proxy_tool_config, MergeProxyExitCode};
use gitquay_lib::tx::conflict::{invoke_merge_tool, MergeToolConfig, MergeToolVerificationStatus};
use gitquay_lib::tx::engine::{execute_transaction, finalize_transaction};
use gitquay_lib::tx::journal::{TransactionOperation, TransactionState};
use gitquay_lib::tx::preflight::{resolve_git_dirs, PreflightOptions};
use gitquay_lib::tx::snapshot::SnapshotRequest;

fn gitquay_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_gitquay"))
}

fn write_fake_editor(dir: &Path, stem: &str, win_body: &str, unix_body: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = unix_body;
        let path = dir.join(format!("{stem}.cmd"));
        fs::write(&path, win_body).expect("write fake editor cmd");
        path
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = win_body;
        let path = dir.join(format!("{stem}.sh"));
        fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).expect("write fake editor sh");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod +x");
        path
    }
}

#[test]
fn cli_binary_merge_proxy_diff_and_merge_exit_codes_and_save_verification() {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();

    let project = root.join("Game.uproject");
    let remote = root.join("remote.uasset");
    let local = root.join("local.uasset");
    let base = root.join("base.uasset");
    let merged = root.join("merged.uasset");
    let resolved_src = root.join("resolved.uasset");
    let conflicted_src = root.join("conflicted.txt");

    fs::write(&project, "{}").expect("write uproject");
    fs::write(&remote, b"remote\n").expect("write remote");
    fs::write(&local, b"local\n").expect("write local");
    fs::write(&base, b"base\n").expect("write base");
    fs::write(&merged, b"initial\n").expect("write merged");
    fs::write(&resolved_src, b"\x00RESOLVED_UASSET_DATA").expect("write resolved");
    fs::write(&conflicted_src, b"<<<<<<< HEAD\na\n=======\nb\n>>>>>>> main\n")
        .expect("write conflicted");

    let editor_ok = write_fake_editor(
        root,
        "editor_ok",
        &format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = resolved_src.display()
        ),
        &format!("cp \"{src}\" \"$6\"\nexit 0", src = resolved_src.display()),
    );
    let editor_noop = write_fake_editor(root, "editor_noop", "@echo off\r\nexit /B 0\r\n", "exit 0");
    let editor_markers = write_fake_editor(
        root,
        "editor_markers",
        &format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = conflicted_src.display()
        ),
        &format!("cp \"{src}\" \"$6\"\nexit 0", src = conflicted_src.display()),
    );

    // 1. Diff mode succeeds with exit code 0.
    let diff_out = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &editor_noop.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "diff",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy diff");
    assert_eq!(
        diff_out.status.code(),
        Some(MergeProxyExitCode::Success.code()),
        "diff stderr: {}",
        String::from_utf8_lossy(&diff_out.stderr)
    );

    // 2. Unsaved merge returns MergeUnsaved (exit 5) with clear stderr diagnostic.
    let unsaved_out = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &editor_noop.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "merge",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
            "--base",
            &base.display().to_string(),
            "--merged",
            &merged.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy unsaved");
    assert_eq!(
        unsaved_out.status.code(),
        Some(MergeProxyExitCode::MergeUnsaved.code())
    );
    assert!(String::from_utf8_lossy(&unsaved_out.stderr).contains("Merged Asset Was Not Saved"));
    assert_eq!(fs::read(&merged).unwrap(), b"initial\n");

    // 3. Conflict markers remaining returns ConflictMarkersRemain (exit 6) and leaves original untouched.
    let markers_out = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &editor_markers.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "merge",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
            "--base",
            &base.display().to_string(),
            "--merged",
            &merged.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy conflict markers");
    assert_eq!(
        markers_out.status.code(),
        Some(MergeProxyExitCode::ConflictMarkersRemain.code())
    );
    assert!(String::from_utf8_lossy(&markers_out.stderr).contains("Conflict Markers Remain"));
    assert_eq!(fs::read(&merged).unwrap(), b"initial\n");

    // 4. Verified merge returns exit 0 and writes merged binary bytes atomically.
    let ok_out = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &editor_ok.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "merge",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
            "--base",
            &base.display().to_string(),
            "--merged",
            &merged.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy ok");
    assert_eq!(
        ok_out.status.code(),
        Some(MergeProxyExitCode::Success.code()),
        "merge ok stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    assert_eq!(fs::read(&merged).unwrap(), b"\x00RESOLVED_UASSET_DATA");

    // 5. Missing required args in merge mode fails with exit code 2.
    let bad_args = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &editor_ok.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "merge",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy bad args");
    assert_eq!(bad_args.status.code(), Some(MergeProxyExitCode::InvalidArguments.code()));
}

async fn git_ok(runner: &GitRunner, repo: &Path, sub: &str, args: &[&str]) -> String {
    runner
        .run(GitCommand::new(sub).cwd(repo).args(args.iter().copied()))
        .await
        .unwrap_or_else(|e| panic!("git {sub} {args:?} failed: {e}"))
        .stdout_str()
}

#[tokio::test]
async fn merge_proxy_integrates_with_zero_stash_tx_invoke_merge_tool() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");

    let runner = GitRunner::resolve_default(None)
        .await
        .expect("system git should resolve");
    git_ok(&runner, &repo, "init", &["-b", "main"]).await;
    git_ok(&runner, &repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&runner, &repo, "config", &["user.email", "test@gitquay.local"]).await;

    let uproject = repo.join("Demo.uproject");
    fs::write(&uproject, r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#).expect("uproject");
    let asset = repo.join("Content").join("Hero.uasset");
    fs::create_dir_all(asset.parent().unwrap()).expect("content dir");
    fs::write(&asset, b"\x00BASE_BINARY_ASSET").expect("base asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "base"]).await;

    // Server branch modifies binary asset.
    git_ok(&runner, &repo, "checkout", &["-b", "server"]).await;
    fs::write(&asset, b"\x00SERVER_BINARY_ASSET").expect("server asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "server change"]).await;
    let server_commit = git_ok(&runner, &repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Local main branch makes a conflicting binary commit.
    git_ok(&runner, &repo, "checkout", &["main"]).await;
    fs::write(&asset, b"\x00LOCAL_BINARY_ASSET").expect("local asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "local change"]).await;

    let tx = execute_transaction(
        &runner,
        &repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "server".to_string(),
            target_commit: server_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute tx should reach MergeConflicts");
    assert_eq!(tx.journal.state, TransactionState::MergeConflicts);

    let git_dirs = resolve_git_dirs(&runner, &repo, None)
        .await
        .expect("git dirs");

    // 1. Unsaved fake editor -> invoke_merge_tool reports NonZeroExit (because merge-proxy exited 5).
    let noop_editor = write_fake_editor(temp.path(), "ue_noop", "@echo off\r\nexit /B 0\r\n", "exit 0");
    let noop_cfg = build_merge_proxy_tool_config(&gitquay_bin(), &noop_editor, &uproject);
    let unsaved_res = invoke_merge_tool(
        &runner,
        &repo,
        &git_dirs.git_dir,
        &tx.journal,
        "Content/Hero.uasset",
        &noop_cfg,
        None,
    )
    .await
    .expect("invoke_merge_tool should return structured result");
    assert!(!unsaved_res.resolved);
    assert_eq!(unsaved_res.status, MergeToolVerificationStatus::NonZeroExit);
    assert_eq!(
        unsaved_res.exit_code,
        MergeProxyExitCode::MergeUnsaved.code()
    );

    // 2. Saving fake editor -> merge-proxy verifies & writes merged binary -> invoke_merge_tool resolves & stages it!
    let merged_fixture = temp.path().join("merged_hero.uasset");
    fs::write(&merged_fixture, b"\x00MERGED_BINARY_ASSET_V2").expect("write merged fixture");
    let save_editor = write_fake_editor(
        temp.path(),
        "ue_save",
        &format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = merged_fixture.display()
        ),
        &format!("cp \"{src}\" \"$6\"\nexit 0", src = merged_fixture.display()),
    );
    let save_cfg = build_merge_proxy_tool_config(&gitquay_bin(), &save_editor, &uproject);
    let resolved_res = invoke_merge_tool(
        &runner,
        &repo,
        &git_dirs.git_dir,
        &tx.journal,
        "Content/Hero.uasset",
        &save_cfg,
        None,
    )
    .await
    .expect("invoke_merge_tool with saving merge-proxy should succeed");
    assert!(resolved_res.resolved);
    assert_eq!(resolved_res.status, MergeToolVerificationStatus::Resolved);
    assert_eq!(fs::read(&asset).unwrap(), b"\x00MERGED_BINARY_ASSET_V2");

    // Continue & finalize cleanly; assert zero `refs/stash` entries were ever created.
    let continued = gitquay_lib::tx::engine::continue_after_merge_conflicts(&runner, &repo, None)
        .await
        .expect("continue tx");
    assert_eq!(continued.journal.state, TransactionState::ReadyToReview);
    finalize_transaction(&runner, &repo, &tx.journal.id, None, None)
        .await
        .expect("finalize tx");

    let stash_refs = runner
        .for_each_ref(&repo, &["refs/stash"], None)
        .await
        .expect("for-each-ref refs/stash should succeed");
    assert!(stash_refs.is_empty(), "refs/stash must remain empty");
    assert!(
        !git_dirs.git_dir.join("logs").join("refs").join("stash").exists(),
        "stash reflog must not exist"
    );
}

fn is_pid_alive(pid: u32) -> bool {
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
    sys.process(target)
        .is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
}

#[test]
fn cli_binary_merge_proxy_rejects_deleted_staged_output_and_preserves_original() {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();

    let project = root.join("Game.uproject");
    let remote = root.join("remote.uasset");
    let local = root.join("local.uasset");
    let base = root.join("base.uasset");
    let merged = root.join("merged.uasset");

    fs::write(&project, "{}").unwrap();
    fs::write(&remote, b"remote").unwrap();
    fs::write(&local, b"local").unwrap();
    fs::write(&base, b"base").unwrap();
    fs::write(&merged, b"\x00ORIGINAL_ASSET_BYTES").unwrap();

    let delete_editor = write_fake_editor(
        root,
        "editor_del",
        "@echo off\r\ndel /F /Q \"%~6\"\r\nexit /B 0\r\n",
        "rm -f \"$6\"\nexit 0",
    );

    let out = Command::new(gitquay_bin())
        .args([
            "merge-proxy",
            "--editor",
            &delete_editor.display().to_string(),
            "--project",
            &project.display().to_string(),
            "--mode",
            "merge",
            "--remote",
            &remote.display().to_string(),
            "--local",
            &local.display().to_string(),
            "--base",
            &base.display().to_string(),
            "--merged",
            &merged.display().to_string(),
        ])
        .output()
        .expect("run gitquay merge-proxy");

    assert_eq!(
        out.status.code(),
        Some(MergeProxyExitCode::MergeUnsaved.code()),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read(&merged).expect("original merged must still exist"),
        b"\x00ORIGINAL_ASSET_BYTES"
    );
}

#[test]
fn cli_binary_merge_proxy_interrupt_signal_terminates_editor_and_cleans_temp_dir() {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();

    let custom_tmp = root.join("proxy_tmp");
    fs::create_dir_all(&custom_tmp).expect("create custom tmp");

    let project = root.join("Game.uproject");
    let remote = root.join("remote.uasset");
    let local = root.join("local.uasset");
    let ready_file = root.join("editor_ready.txt");

    fs::write(&project, "{}").unwrap();
    fs::write(&remote, b"remote").unwrap();
    fs::write(&local, b"local").unwrap();

    // Fake editor spawns a long-lived worker process, writes the worker's PID and isolated TMP
    // directory to `ready_file`, and waits until terminated by merge-proxy's interrupt handler.
    let slow_editor = write_fake_editor(
        root,
        "editor_interrupt",
        &format!(
            "@echo off\r\n\
             powershell.exe -NoLogo -NoProfile -Command \"$w = Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoLogo','-NoProfile','-Command','Start-Sleep -Seconds 60') -WindowStyle Hidden -PassThru; Set-Content -Path '{ready}' -Value ($w.Id.ToString() + ',' + $env:TMP) -NoNewline; Wait-Process -Id $w.Id\"\r\n\
             exit /B 0\r\n",
            ready = ready_file.display()
        ),
        &format!(
            "sleep 60 &\n\
             WPID=$!\n\
             printf '%s,%s' \"$WPID\" \"$TMP\" > \"{ready}\"\n\
             wait \"$WPID\"\n\
             exit 0",
            ready = ready_file.display()
        ),
    );

    let mut cmd = Command::new(gitquay_bin());
    cmd.args([
        "merge-proxy",
        "--editor",
        &slow_editor.display().to_string(),
        "--project",
        &project.display().to_string(),
        "--mode",
        "diff",
        "--remote",
        &remote.display().to_string(),
        "--local",
        &local.display().to_string(),
    ])
    .env("TEMP", &custom_tmp)
    .env("TMP", &custom_tmp)
    .env("TMPDIR", &custom_tmp)
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    // On Windows, place the child in its own console process group so CTRL_BREAK_EVENT
    // targets ONLY the child process group without interrupting the test runner.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = cmd.spawn().expect("spawn gitquay merge-proxy");
    let proxy_pid = child.id();

    // Wait for the fake editor and its worker to start and record the PID + isolated temp dir.
    let deadline = Instant::now() + Duration::from_secs(15);
    let ready_contents = loop {
        if let Ok(s) = fs::read_to_string(&ready_file) {
            if !s.trim().is_empty() && s.contains(',') {
                break s;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for fake editor to launch under gitquay merge-proxy"
        );
        std::thread::sleep(Duration::from_millis(50));
    };

    let (raw_worker_pid, recorded_tmp) = ready_contents
        .trim()
        .split_once(',')
        .expect("ready file must contain '<pid>,<tmp>'");
    let worker_pid: u32 = raw_worker_pid.parse().expect("valid worker pid");
    assert!(
        recorded_tmp.starts_with(&custom_tmp.display().to_string()),
        "isolated temp dir '{recorded_tmp}' should live under '{}'",
        custom_tmp.display()
    );
    assert!(
        is_pid_alive(worker_pid),
        "editor worker (PID {worker_pid}) must be alive before interrupting CLI"
    );

    // Deliver orderly OS interrupt signal to the `gitquay merge-proxy` binary.
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let rc = unsafe { kill(proxy_pid as i32, 15) }; // SIGTERM
        assert_eq!(rc, 0, "sending SIGTERM to gitquay merge-proxy must succeed");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, proxy_pid) };
        assert_ne!(
            ok, 0,
            "GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, {proxy_pid}) must succeed"
        );
    }

    // Wait for `gitquay merge-proxy` to exit cleanly with MergeProxyExitCode::Cancelled (130).
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait on merge-proxy") {
            break status;
        }
        assert!(
            Instant::now() < wait_deadline,
            "gitquay merge-proxy did not exit promptly after interrupt signal"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        status.code(),
        Some(MergeProxyExitCode::Cancelled.code()),
        "interrupted gitquay merge-proxy should exit with Cancelled (130)"
    );
    let mut stderr_buf = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        use std::io::Read;
        let _ = stderr.read_to_string(&mut stderr_buf);
    }
    assert!(
        stderr_buf.contains("[cli.merge_proxy.cancelled]"),
        "interrupted CLI should report structured cancellation diagnostic on stderr: {stderr_buf}"
    );

    // Verify the spawned editor worker process was cleanly terminated.
    let mut worker_alive = true;
    for _ in 0..40 {
        if !is_pid_alive(worker_pid) {
            worker_alive = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !worker_alive,
        "editor worker (PID {worker_pid}) survived CLI interruption!"
    );

    // Verify the isolated `gitquay-merge-proxy-*` temp directory was removed on disk.
    let remaining: Vec<PathBuf> = fs::read_dir(&custom_tmp)
        .expect("read custom_tmp")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(
        remaining.is_empty(),
        "isolated temp directory must be removed after CLI interruption; remaining: {remaining:?}"
    );
}

#[tokio::test]
async fn invoke_merge_tool_cancellation_terminates_sigterm_resistant_editor_descendant_and_cleans_staging() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");

    let runner = GitRunner::resolve_default(None)
        .await
        .expect("system git should resolve");
    git_ok(&runner, &repo, "init", &["-b", "main"]).await;
    git_ok(&runner, &repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&runner, &repo, "config", &["user.email", "test@gitquay.local"]).await;

    let uproject = repo.join("CancelGame.uproject");
    fs::write(&uproject, r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#).expect("uproject");
    let asset = repo.join("Content").join("Hero.uasset");
    fs::create_dir_all(asset.parent().unwrap()).expect("content dir");
    fs::write(&asset, b"\x00BASE_ASSET").expect("base asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "base"]).await;

    git_ok(&runner, &repo, "checkout", &["-b", "server"]).await;
    fs::write(&asset, b"\x00SERVER_ASSET").expect("server asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "server"]).await;
    let server_commit = git_ok(&runner, &repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, &repo, "checkout", &["main"]).await;
    fs::write(&asset, b"\x00LOCAL_ASSET").expect("local asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "local"]).await;

    let tx = execute_transaction(
        &runner,
        &repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "server".to_string(),
            target_commit: server_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute tx should reach MergeConflicts");
    assert_eq!(tx.journal.state, TransactionState::MergeConflicts);

    let git_dirs = resolve_git_dirs(&runner, &repo, None)
        .await
        .expect("git dirs");
    let original_bytes = fs::read(&asset).expect("read original conflicted asset");

    // Fake editor spawns a SIGTERM-resistant descendant (on Unix: installs `trap '' TERM` BEFORE
    // signalling readiness; on Windows: spawns a hidden grandchild PowerShell process) while the
    // parent editor exits immediately on SIGTERM (Unix) or waits (Windows).
    let ready_file = temp.path().join("tx_editor_worker.pid");
    let resistant_editor = write_fake_editor(
        temp.path(),
        "ue_sigterm_resistant",
        &format!(
            "@echo off\r\n\
             powershell.exe -NoLogo -NoProfile -Command \"$w = Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoLogo','-NoProfile','-Command','Start-Sleep -Seconds 60') -WindowStyle Hidden -PassThru; Set-Content -Path '{ready}' -Value $w.Id -NoNewline; Wait-Process -Id $w.Id\"\r\n\
             exit /B 0\r\n",
            ready = ready_file.display()
        ),
        &format!(
            "trap 'exit 0' TERM\n\
             /bin/sh -c \"trap '' TERM; printf '%s' \\$\\$ > '{ready}'; sleep 60\" &\n\
             sleep 60\n\
             exit 0",
            ready = ready_file.display()
        ),
    );

    let cfg = build_merge_proxy_tool_config(&gitquay_bin(), &resistant_editor, &uproject);
    let cancel_token = CancellationToken::new();
    let cancel_for_task = cancel_token.clone();

    let runner_clone = runner.clone();
    let repo_clone = repo.clone();
    let git_dir_clone = git_dirs.git_dir.clone();
    let journal_clone = tx.journal.clone();

    let merge_task = tokio::spawn(async move {
        invoke_merge_tool(
            &runner_clone,
            &repo_clone,
            &git_dir_clone,
            &journal_clone,
            "Content/Hero.uasset",
            &cfg,
            Some(cancel_for_task),
        )
        .await
    });

    // Wait until the SIGTERM-resistant worker has installed its trap and published its PID.
    let deadline = Instant::now() + Duration::from_secs(15);
    let worker_pid: u32 = loop {
        if let Ok(s) = fs::read_to_string(&ready_file) {
            if let Ok(pid) = s.trim().parse::<u32>() {
                break pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for editor descendant to start under invoke_merge_tool"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };

    assert!(
        is_pid_alive(worker_pid),
        "editor descendant (PID {worker_pid}) must be alive before cancellation"
    );

    // Cancel the transaction's merge tool invocation.
    cancel_token.cancel();

    let err = tokio::time::timeout(Duration::from_secs(10), merge_task)
        .await
        .expect("invoke_merge_tool must finish promptly after cancellation")
        .expect("merge task must not panic")
        .expect_err("cancelled invoke_merge_tool must return ErrorCategory::Cancelled");
    assert_eq!(err.category, ErrorCategory::Cancelled);

    // Assert the SIGTERM-resistant editor descendant was terminated cleanly.
    let mut still_alive = true;
    for _ in 0..40 {
        if !is_pid_alive(worker_pid) {
            still_alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !still_alive,
        "SIGTERM-resistant editor descendant (PID {worker_pid}) survived invoke_merge_tool cancellation!"
    );

    // Assert ALL staging directories under `<git_dir>/gitquay/merge_tmp` were cleaned up.
    let merge_tmp = git_dirs.git_dir.join("gitquay").join("merge_tmp");
    if merge_tmp.is_dir() {
        let leftover: Vec<PathBuf> = fs::read_dir(&merge_tmp)
            .expect("read merge_tmp")
            .flatten()
            .map(|e| e.path())
            .collect();
        assert!(
            leftover.is_empty(),
            "merge_tmp staging directories must be completely cleaned up after cancellation; remaining: {leftover:?}"
        );
    }

    // Original conflicted file must remain untouched.
    assert_eq!(fs::read(&asset).unwrap(), original_bytes);
}

#[test]
fn cli_binary_merge_proxy_interrupt_during_staging_cleans_up_temp_dir() {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();

    let custom_tmp = root.join("staging_interrupt_tmp");
    fs::create_dir_all(&custom_tmp).expect("create custom tmp");

    let project = root.join("BigAssetGame.uproject");
    let remote = root.join("HugeAsset.uasset");
    let local = root.join("LocalAsset.uasset");
    fs::write(&project, "{}").unwrap();
    // Create a large 48 MiB asset so staging takes observable time to copy in 64 KiB chunks.
    {
        use std::io::Write;
        let mut f = fs::File::create(&remote).expect("create large remote");
        let block = vec![0x5Au8; 1024 * 1024];
        for _ in 0..48 {
            f.write_all(&block).expect("write 1MB block");
        }
    }
    fs::write(&local, b"local").unwrap();

    // Even if staging finishes very quickly on a fast NVMe before the signal arrives, the editor
    // sleeps so the CLI interrupt handler still proves clean exit (130) and zero temp dir leaks.
    let slow_editor = write_fake_editor(
        root,
        "editor_wait",
        "@echo off\r\npowershell.exe -NoLogo -NoProfile -Command \"Start-Sleep -Seconds 30\"\r\nexit /B 0\r\n",
        "sleep 30\nexit 0",
    );

    let mut cmd = Command::new(gitquay_bin());
    cmd.args([
        "merge-proxy",
        "--editor",
        &slow_editor.display().to_string(),
        "--project",
        &project.display().to_string(),
        "--mode",
        "diff",
        "--remote",
        &remote.display().to_string(),
        "--local",
        &local.display().to_string(),
    ])
    .env("TEMP", &custom_tmp)
    .env("TMP", &custom_tmp)
    .env("TMPDIR", &custom_tmp)
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = cmd.spawn().expect("spawn gitquay merge-proxy");
    let proxy_pid = child.id();

    // Poll at 1ms intervals until the per-invocation `gitquay-merge-proxy-*` staging dir appears
    // (indicating the CLI has registered its signal handlers and entered staging).
    let appear_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let has_dir = fs::read_dir(&custom_tmp)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().is_dir());
        if has_dir {
            break;
        }
        assert!(
            Instant::now() < appear_deadline,
            "timed out waiting for staging directory to appear"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    // Immediately interrupt the CLI right as staging begins!
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let rc = unsafe { kill(proxy_pid as i32, 15) };
        assert_eq!(rc, 0, "sending SIGTERM during staging must succeed");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, proxy_pid) };
        assert_ne!(
            ok, 0,
            "GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, {proxy_pid}) must succeed"
        );
    }

    let wait_deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        assert!(
            Instant::now() < wait_deadline,
            "gitquay merge-proxy did not exit promptly when interrupted during staging"
        );
        std::thread::sleep(Duration::from_millis(25));
    };

    assert_eq!(
        status.code(),
        Some(MergeProxyExitCode::Cancelled.code()),
        "CLI interrupted during staging must exit with Cancelled (130)"
    );

    let remaining: Vec<PathBuf> = fs::read_dir(&custom_tmp)
        .expect("read custom_tmp")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(
        remaining.is_empty(),
        "staging temp directory must be completely cleaned up after staging interruption; remaining: {remaining:?}"
    );
}

#[tokio::test]
async fn invoke_merge_tool_builtin_route_resolves_relative_args_and_never_intercepts_external_gitquay_binary() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");

    // Verify our process CWD is genuinely outside the temporary repository so relative paths
    // would fail if resolved against the GUI/test process CWD instead of `abs_repo_path`.
    let process_cwd = std::env::current_dir().expect("current_dir");
    assert_ne!(process_cwd, repo);
    assert!(!process_cwd.join("Game.uproject").exists());

    let runner = GitRunner::resolve_default(None)
        .await
        .expect("system git should resolve");
    git_ok(&runner, &repo, "init", &["-b", "main"]).await;
    git_ok(&runner, &repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&runner, &repo, "config", &["user.email", "test@gitquay.local"]).await;

    let uproject = repo.join("Game.uproject");
    fs::write(&uproject, r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#).expect("uproject");
    let asset = repo.join("Content").join("Hero.uasset");
    fs::create_dir_all(asset.parent().unwrap()).expect("content dir");
    fs::write(&asset, b"\x00BASE_REL").expect("base asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "base"]).await;

    git_ok(&runner, &repo, "checkout", &["-b", "server"]).await;
    fs::write(&asset, b"\x00SERVER_REL").expect("server asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "server"]).await;
    let server_commit = git_ok(&runner, &repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, &repo, "checkout", &["main"]).await;
    fs::write(&asset, b"\x00LOCAL_REL").expect("local asset");
    git_ok(&runner, &repo, "add", &["."]).await;
    git_ok(&runner, &repo, "commit", &["-m", "local"]).await;

    let tx = execute_transaction(
        &runner,
        &repo,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "server".to_string(),
            target_commit: server_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute tx should reach MergeConflicts");
    assert_eq!(tx.journal.state, TransactionState::MergeConflicts);

    let git_dirs = resolve_git_dirs(&runner, &repo, None)
        .await
        .expect("git dirs");
    let original_bytes = fs::read(&asset).expect("read original conflicted asset");

    // Place a fake editor script INSIDE `<repo>/tools/` so we can pass a repo-relative `--editor`
    // and repo-relative `--project Game.uproject`.
    let tools_dir = repo.join("tools");
    fs::create_dir_all(&tools_dir).expect("create tools dir");
    let merged_fixture = temp.path().join("rel_merged.uasset");
    fs::write(&merged_fixture, b"\x00RESOLVED_VIA_RELATIVE_PATHS").expect("write merged fixture");
    let editor_sentinel = temp.path().join("builtin_editor_ran.txt");

    let rel_editor_abs = write_fake_editor(
        &tools_dir,
        "rel_editor",
        &format!(
            "@echo off\r\n\
             >\"{sentinel}\" echo %~1\r\n\
             copy /Y \"{src}\" \"%~6\" >nul\r\n\
             exit /B 0\r\n",
            sentinel = editor_sentinel.display(),
            src = merged_fixture.display()
        ),
        &format!(
            "printf '%s' \"$1\" > \"{sentinel}\"\n\
             cp \"{src}\" \"$6\"\n\
             exit 0",
            sentinel = editor_sentinel.display(),
            src = merged_fixture.display()
        ),
    );
    let rel_editor_arg = PathBuf::from("tools").join(rel_editor_abs.file_name().unwrap());

    // -----------------------------------------------------------------------
    // Part 1: Explicitly configured external binary literally named `gitquay` /
    // `gitquay.exe` (with `builtin_merge_proxy: false`) MUST NOT be intercepted
    // even when passed `["merge-proxy", "--editor", ...]`.
    // -----------------------------------------------------------------------
    let alt_bin_dir = temp.path().join("alt_bin");
    fs::create_dir_all(&alt_bin_dir).expect("create alt_bin");

    #[cfg(windows)]
    let alt_gitquay = {
        // Copy standalone Windows `cmd.exe` to `<temp>/alt_bin/gitquay.exe`: when invoked
        // externally with `stdin = null` and `["merge-proxy", ...]`, `cmd.exe` exits 0 without
        // modifying `$MERGED` (`MergeToolVerificationStatus::Unmodified`, exit 0). By contrast,
        // GitQuay's built-in `merge-proxy` would have launched `rel_editor`, created
        // `editor_sentinel`, and resolved `$MERGED` (and never exits 0 on an unmodified merge).
        let dst = alt_bin_dir.join("gitquay.exe");
        let sys_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let cmd_exe = sys_root.join("System32").join("cmd.exe");
        fs::copy(&cmd_exe, &dst).expect("copy cmd.exe as alt gitquay.exe");
        dst
    };
    #[cfg(not(windows))]
    let (alt_gitquay, ext_sentinel) = {
        use std::os::unix::fs::PermissionsExt;
        let dst = alt_bin_dir.join("gitquay");
        let ext_sentinel = temp.path().join("external_alt_ran.txt");
        fs::write(
            &dst,
            format!(
                "#!/bin/sh\necho EXTERNAL > \"{}\"\nexit 1\n",
                ext_sentinel.display()
            ),
        )
        .expect("write alt gitquay script");
        let mut perms = fs::metadata(&dst).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&dst, perms).expect("chmod +x");
        (dst, ext_sentinel)
    };

    let external_cfg = MergeToolConfig {
        executable: alt_gitquay.display().to_string(),
        args: vec![
            "merge-proxy".to_string(),
            "--editor".to_string(),
            rel_editor_arg.display().to_string(),
            "--project".to_string(),
            "Game.uproject".to_string(),
            "--mode".to_string(),
            "merge".to_string(),
            "--remote".to_string(),
            "$REMOTE".to_string(),
            "--local".to_string(),
            "$LOCAL".to_string(),
            "--base".to_string(),
            "$BASE".to_string(),
            "--merged".to_string(),
            "$MERGED".to_string(),
        ],
        builtin_merge_proxy: false,
    };

    let ext_res = invoke_merge_tool(
        &runner,
        &repo,
        &git_dirs.git_dir,
        &tx.journal,
        "Content/Hero.uasset",
        &external_cfg,
        None,
    )
    .await
    .expect("external alt gitquay binary should run externally without error");
    assert!(!ext_res.resolved);
    #[cfg(windows)]
    {
        assert_eq!(
            ext_res.status,
            MergeToolVerificationStatus::Unmodified,
            "external cmd.exe copied as gitquay.exe must exit 0 without running built-in merge-proxy"
        );
        assert_eq!(ext_res.exit_code, 0);
    }
    #[cfg(not(windows))]
    {
        assert_eq!(ext_res.status, MergeToolVerificationStatus::NonZeroExit);
        assert_eq!(
            ext_res.exit_code, 1,
            "external alternate binary named gitquay must be executed directly (exit 1), not intercepted"
        );
        assert!(
            ext_sentinel.is_file(),
            "external alternate binary named gitquay must actually have executed"
        );
    }
    assert!(
        !editor_sentinel.exists(),
        "built-in merge-proxy editor must NOT run when builtin_merge_proxy is false"
    );
    assert_eq!(fs::read(&asset).unwrap(), original_bytes);

    // -----------------------------------------------------------------------
    // Part 2: Explicitly selecting the built-in route (`builtin_merge_proxy: true`)
    // with repo-relative `--editor tools/rel_editor.*` and `--project Game.uproject`
    // while process CWD is outside the repo MUST resolve against `abs_repo_path`
    // and succeed cleanly!
    // -----------------------------------------------------------------------
    let builtin_cfg = build_merge_proxy_tool_config(
        &gitquay_bin(),
        &rel_editor_arg,
        Path::new("Game.uproject"),
    );
    assert!(builtin_cfg.builtin_merge_proxy);

    let builtin_res = invoke_merge_tool(
        &runner,
        &repo,
        &git_dirs.git_dir,
        &tx.journal,
        "Content/Hero.uasset",
        &builtin_cfg,
        None,
    )
    .await
    .expect("built-in merge-proxy with repo-relative paths should succeed");
    assert!(builtin_res.resolved);
    assert_eq!(builtin_res.status, MergeToolVerificationStatus::Resolved);
    assert_eq!(fs::read(&asset).unwrap(), b"\x00RESOLVED_VIA_RELATIVE_PATHS");

    // Verify the editor received the absolute repository-resolved path to `Game.uproject`.
    let recorded_project = fs::read_to_string(&editor_sentinel)
        .expect("editor sentinel must be written by built-in route");
    assert_eq!(
        recorded_project.trim(),
        std::path::absolute(&uproject)
            .expect("abs uproject")
            .display()
            .to_string()
    );
}
