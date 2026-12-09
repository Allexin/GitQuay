//! Unit and integration tests for application shell, System Tray, Exit Guard,
//! Stable/QA updater configuration, mutation admission freeze, release scripts,
//! workflow structure, and Linux bundle package dependencies.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::oneshot;

use crate::config::{TraySettings, UpdateChannel};
use crate::git::{GitCommand, GitRunner};
use crate::project::{
    FsWatcherConfig, MutationContentionPolicy, MutationOperation, ProjectActorConfig,
    ProjectManager, RemotePollConfig,
};
use crate::shell::{
    apply_native_minimize_to_window, build_exit_guard_status, decide_app_exit_action,
    decide_window_close_action, decide_window_minimize_action, ensure_exit_guard_idle,
    evaluate_exit_guard, restore_window_from_tray, should_show_window_on_startup,
    toggle_window_visibility, update_endpoint_for_channel, validate_minisign_pubkey_b64,
    validate_release_version, ActiveMutationSummary, AppExitDecision, ExitGuardController,
    UpdaterService, WindowCloseDecision, WindowMinimizeDecision, WindowVisibilityControl,
    QA_UPDATER_ENDPOINT, STABLE_UPDATER_ENDPOINT,
};
use crate::workflows::CloneManager;

#[test]
fn resolves_canonical_github_releases_endpoints_for_stable_and_qa_channels() {
    assert_eq!(
        update_endpoint_for_channel(UpdateChannel::Stable),
        "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json"
    );
    assert_eq!(
        update_endpoint_for_channel(UpdateChannel::Qa),
        "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json"
    );
    assert_eq!(
        update_endpoint_for_channel(UpdateChannel::Stable),
        STABLE_UPDATER_ENDPOINT
    );
    assert_eq!(
        update_endpoint_for_channel(UpdateChannel::Qa),
        QA_UPDATER_ENDPOINT
    );
}

#[test]
fn validates_minisign_ed25519_public_key_format() {
    let valid_b64 = "dW50cnVzdGVkIGNvbW1lbnQ6IEdpdFF1YXkgdXBkYXRlciBwdWJsaWMga2V5IChyZXBsYWNlIHdpdGggcHJvZHVjdGlvbiBrZXkgYmVmb3JlIHJlbGVhc2UpClJXUWY2TFJDR0E5aTUzbWxZZWNPNEl6VDUxVEdQcHZXdWNOU0NoMUNCTTBRVGFMbjczWTdHRk8zCg==";
    assert!(
        validate_minisign_pubkey_b64(valid_b64).is_ok(),
        "valid base64-encoded minisign Ed25519 key should pass"
    );

    assert!(validate_minisign_pubkey_b64("not-valid-base64!!!").is_err());

    // Missing `untrusted comment:` header
    let bad_header = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        "wrong header\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n",
    );
    assert!(validate_minisign_pubkey_b64(&bad_header).is_err());

    // Wrong algorithm prefix (not `Ed`)
    let mut wrong_alg = vec![0u8; 42];
    wrong_alg[0] = b'X';
    wrong_alg[1] = b'X';
    let wrong_alg_key = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!(
            "untrusted comment: bad alg\n{}\n",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &wrong_alg)
        ),
    );
    assert!(validate_minisign_pubkey_b64(&wrong_alg_key).is_err());

    // Wrong length (32 bytes instead of 42)
    let short_key = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!(
            "untrusted comment: short\n{}\n",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, vec![b'R'; 32])
        ),
    );
    assert!(validate_minisign_pubkey_b64(&short_key).is_err());
}

#[test]
fn validates_release_versions_for_stable_and_qa_channels() {
    assert_eq!(
        validate_release_version(UpdateChannel::Stable, "1.2.3").unwrap(),
        ("1.2.3".to_string(), "v1.2.3".to_string())
    );
    assert_eq!(
        validate_release_version(UpdateChannel::Stable, "v2.0.0").unwrap(),
        ("2.0.0".to_string(), "v2.0.0".to_string())
    );
    assert!(validate_release_version(UpdateChannel::Stable, "1.2.3-qa.1").is_err());
    assert!(validate_release_version(UpdateChannel::Stable, "1.2").is_err());

    assert_eq!(
        validate_release_version(UpdateChannel::Qa, "1.2.3-qa.1").unwrap(),
        ("1.2.3-qa.1".to_string(), "v1.2.3-qa.1".to_string())
    );
    assert_eq!(
        validate_release_version(UpdateChannel::Qa, "v1.2.3-qa.42").unwrap(),
        ("1.2.3-qa.42".to_string(), "v1.2.3-qa.42".to_string())
    );
    assert!(validate_release_version(UpdateChannel::Qa, "1.2.3").is_err());
    assert!(validate_release_version(UpdateChannel::Qa, "1.2.3-qa 1").is_err());
}

#[test]
fn window_close_minimize_and_startup_decisions_respect_tray_settings_and_exit_guard() {
    let idle = build_exit_guard_status(Vec::new(), 0);
    let busy = build_exit_guard_status(
        vec![ActiveMutationSummary {
            project_id: "proj-unreal".to_string(),
            operation: MutationOperation::Pull,
        }],
        0,
    );

    let default_tray = TraySettings {
        minimize_to_tray: false,
        start_minimized: false,
        autostart: false,
    };
    let minimize_tray = TraySettings {
        minimize_to_tray: true,
        start_minimized: true,
        autostart: true,
    };

    assert!(should_show_window_on_startup(&default_tray));
    assert!(!should_show_window_on_startup(&minimize_tray));

    // Native minimize button respects `minimizeToTray`
    assert_eq!(
        decide_window_minimize_action(&minimize_tray, true),
        WindowMinimizeDecision::HideToTray
    );
    assert_eq!(
        decide_window_minimize_action(&minimize_tray, false),
        WindowMinimizeDecision::KeepNormal
    );
    assert_eq!(
        decide_window_minimize_action(&default_tray, true),
        WindowMinimizeDecision::KeepNormal
    );

    // When minimizeToTray is true, closing the window hides to tray (even while busy or idle)
    assert_eq!(
        decide_window_close_action(&minimize_tray, &idle, false),
        WindowCloseDecision::HideToTray
    );
    assert_eq!(
        decide_window_close_action(&minimize_tray, &busy, false),
        WindowCloseDecision::HideToTray
    );

    // When minimizeToTray is false, busy mutations block close via Exit Guard
    assert_eq!(
        decide_window_close_action(&default_tray, &busy, false),
        WindowCloseDecision::BlockWithExitGuard
    );
    assert_eq!(
        decide_window_close_action(&default_tray, &idle, false),
        WindowCloseDecision::AllowClose
    );

    // Force exit override bypasses both minimizeToTray and Exit Guard
    assert_eq!(
        decide_window_close_action(&minimize_tray, &busy, true),
        WindowCloseDecision::AllowClose
    );

    // Explicit app exit (e.g. tray Quit) respects Exit Guard unless forced
    assert_eq!(
        decide_app_exit_action(&idle, false),
        AppExitDecision::AllowExit
    );
    assert_eq!(
        decide_app_exit_action(&busy, false),
        AppExitDecision::BlockWithExitGuard
    );
    assert_eq!(
        decide_app_exit_action(&busy, true),
        AppExitDecision::AllowExit
    );

    let controller = ExitGuardController::new();
    assert!(!controller.is_force_exit_allowed());
    controller.allow_force_exit();
    assert!(controller.is_force_exit_allowed());
    controller.reset_force_exit();
    assert!(!controller.is_force_exit_allowed());
}

struct MockWindowControl {
    visible: Cell<bool>,
    minimized: Cell<bool>,
    focused: Cell<bool>,
}

impl MockWindowControl {
    fn new(visible: bool, minimized: bool) -> Self {
        Self {
            visible: Cell::new(visible),
            minimized: Cell::new(minimized),
            focused: Cell::new(visible && !minimized),
        }
    }
}

impl WindowVisibilityControl for MockWindowControl {
    fn is_visible(&self) -> bool {
        self.visible.get()
    }

    fn is_minimized(&self) -> bool {
        self.minimized.get()
    }

    fn hide_window(&self) {
        self.visible.set(false);
        self.focused.set(false);
    }

    fn unminimize_window(&self) {
        self.minimized.set(false);
    }

    fn show_window(&self) {
        self.visible.set(true);
    }

    fn focus_window(&self) {
        self.focused.set(true);
    }
}

#[test]
fn native_minimize_notification_hides_to_tray_and_tray_restore_unminimizes_and_focuses() {
    let tray_disabled = TraySettings {
        minimize_to_tray: false,
        start_minimized: false,
        autostart: false,
    };
    let tray_enabled = TraySettings {
        minimize_to_tray: true,
        start_minimized: false,
        autostart: false,
    };

    // 1. With minimizeToTray disabled, native minimize leaves window in taskbar/Dock normally.
    let win = MockWindowControl::new(true, true);
    assert!(!apply_native_minimize_to_window(&tray_disabled, &win));
    assert!(win.is_visible());
    assert!(win.is_minimized());

    // 2. With minimizeToTray enabled, native minimize (including macOS NSWindowDidMiniaturizeNotification)
    //    hides the window to the system tray.
    assert!(apply_native_minimize_to_window(&tray_enabled, &win));
    assert!(!win.is_visible());
    assert!(win.is_minimized());

    // 3. Restoring from tray unminimizes, shows, and focuses the window cleanly.
    restore_window_from_tray(&win);
    assert!(win.is_visible());
    assert!(!win.is_minimized());
    assert!(win.focused.get());

    // 4. Tray Show/Hide toggle hides visible window and restores hidden/miniaturized window.
    assert!(!toggle_window_visibility(&win));
    assert!(!win.is_visible());
    assert!(toggle_window_visibility(&win));
    assert!(win.is_visible());
    assert!(!win.is_minimized());
    assert!(win.focused.get());
}

async fn init_temp_git_repo(git: &GitRunner, dir: &Path) {
    git.run(GitCommand::new("init").cwd(dir).arg("--initial-branch=main"))
        .await
        .expect("git init should succeed");
    git.run(
        GitCommand::new("config")
            .cwd(dir)
            .args(["user.name", "GitQuay Test"]),
    )
    .await
    .expect("git config user.name");
    git.run(
        GitCommand::new("config")
            .cwd(dir)
            .args(["user.email", "test@gitquay.dev"]),
    )
    .await
    .expect("git config user.email");
    std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    git.run(GitCommand::new("add").cwd(dir).arg("README.md"))
        .await
        .expect("git add");
    git.run(
        GitCommand::new("commit")
            .cwd(dir)
            .args(["-m", "Initial commit"]),
    )
    .await
    .expect("git commit");
}

#[tokio::test]
async fn exit_guard_blocks_during_active_and_closing_project_mutations_and_clones() {
    let temp = TempDir::new().expect("tempdir should be created");
    let git = GitRunner::resolve_default(None)
        .await
        .expect("git should be available");
    init_temp_git_repo(&git, temp.path()).await;

    let project_manager = Arc::new(ProjectManager::new());
    let clone_manager = Arc::new(CloneManager::new());

    let handle = project_manager
        .open_project(ProjectActorConfig {
            project_id: "proj-exit-guard".to_string(),
            repo_path: temp.path().to_path_buf(),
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
        .expect("project should open");

    // Idle state allows immediate exit.
    let idle_status = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(idle_status.can_exit_immediately);
    assert!(idle_status.active_mutations.is_empty());
    assert_eq!(idle_status.active_clones, 0);
    assert!(idle_status.message.is_none());

    // Start an exclusive Pull mutation and hold it open.
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let mutation_handle = handle.clone();
    let mutation_task = tokio::spawn(async move {
        mutation_handle
            .run_mutation(
                MutationOperation::Pull,
                MutationContentionPolicy::Reject,
                || async move {
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                },
            )
            .await
    });

    started_rx.await.expect("mutation should start");

    let busy_status = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(!busy_status.can_exit_immediately);
    assert_eq!(
        busy_status.active_mutations,
        vec![ActiveMutationSummary {
            project_id: "proj-exit-guard".to_string(),
            operation: MutationOperation::Pull,
        }]
    );
    assert!(busy_status
        .message
        .as_deref()
        .is_some_and(|m| m.contains("proj-exit-guard") && m.contains("Update from Server")));

    // Transition the project slot to `Closing` while the mutation is still draining.
    let pm_for_close = Arc::clone(&project_manager);
    let close_task = tokio::spawn(async move { pm_for_close.close_project("proj-exit-guard").await });

    // Wait until `list_open_projects` no longer includes `proj-exit-guard` (slot is now `Closing`).
    let mut transitioned = false;
    for _ in 0..50 {
        if project_manager.list_open_projects().await.is_empty() {
            transitioned = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        transitioned,
        "project should transition to Closing slot while draining mutation"
    );

    // Exit Guard MUST STILL see the draining mutation on the Closing slot!
    let closing_busy_status = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(
        !closing_busy_status.can_exit_immediately,
        "exit guard must remain active while a Closing project drains its in-flight mutation"
    );
    assert_eq!(
        closing_busy_status.active_mutations,
        vec![ActiveMutationSummary {
            project_id: "proj-exit-guard".to_string(),
            operation: MutationOperation::Pull,
        }]
    );

    // Release mutation and verify both close_project and exit guard finish cleanly.
    let _ = release_tx.send(());
    mutation_task
        .await
        .expect("mutation task join")
        .expect("mutation should succeed");
    assert!(close_task.await.expect("close task join"));

    let cleared_status = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(cleared_status.can_exit_immediately);
    assert!(cleared_status.active_mutations.is_empty());

    // Verify active clone also triggers exit guard until completed.
    let clone_dest = temp.path().join("cloned-repo");
    let (_clone_id, _token, clone_guard) = clone_manager
        .register(Some("clone-guard-test"), &clone_dest)
        .expect("clone should register");
    let clone_busy = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(!clone_busy.can_exit_immediately);
    assert_eq!(clone_busy.active_clones, 1);
    assert!(clone_busy
        .message
        .as_deref()
        .is_some_and(|m| m.contains("1 active repository clone")));

    drop(clone_guard);
    let clone_cleared = evaluate_exit_guard(&project_manager, &clone_manager).await;
    assert!(clone_cleared.can_exit_immediately);
    assert_eq!(clone_cleared.active_clones, 0);

    project_manager.shutdown_all().await;
    assert!(!temp.path().join(".git").join("refs").join("stash").exists());
}

#[tokio::test]
async fn updater_install_lock_and_admission_freeze_prevent_races_with_mutations_and_clones() {
    let temp = TempDir::new().expect("tempdir should be created");
    let git = GitRunner::resolve_default(None)
        .await
        .expect("git should be available");
    init_temp_git_repo(&git, temp.path()).await;

    let project_manager = Arc::new(ProjectManager::new());
    let clone_manager = Arc::new(CloneManager::new());
    let updater_service = UpdaterService::new();

    let handle = project_manager
        .open_project(ProjectActorConfig {
            project_id: "proj-update-freeze".to_string(),
            repo_path: temp.path().to_path_buf(),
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
        .expect("project should open");

    // 1. Backend install serialization rejects overlapping installs.
    let lock_guard = updater_service
        .try_lock_install()
        .expect("first install lock should succeed");
    let overlap_err = updater_service
        .try_lock_install()
        .expect_err("overlapping install lock must be rejected");
    assert_eq!(overlap_err.stage, "updater.install.in_progress");
    drop(lock_guard);

    // 2. Freezing admission rejects new project mutations AND new clones cleanly.
    let mutation_pause = project_manager.pause_mutation_admission();
    let clone_pause = clone_manager.pause_admission();
    assert!(project_manager.is_mutation_admission_paused());
    assert!(clone_manager.is_admission_paused());

    let mut_err = handle
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async { Ok(()) },
        )
        .await
        .expect_err("mutation must be rejected while update admission freeze is active");
    assert_eq!(mut_err.stage, "project.mutation.updating");

    let clone_err = clone_manager
        .register(Some("clone-during-update"), &temp.path().join("dest"))
        .err()
        .expect("clone must be rejected while update admission freeze is active");
    assert_eq!(clone_err.stage, "clone.updating");

    // Dropping freeze restores normal admission.
    drop(mutation_pause);
    drop(clone_pause);
    assert!(!project_manager.is_mutation_admission_paused());
    assert!(!clone_manager.is_admission_paused());

    // 3. A mutation started during download is caught by post-download freeze + exit-guard recheck.
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let h2 = handle.clone();
    let mut_task = tokio::spawn(async move {
        h2.run_mutation(
            MutationOperation::Push,
            MutationContentionPolicy::Reject,
            || async move {
                let _ = started_tx.send(());
                let _ = release_rx.await;
                Ok(())
            },
        )
        .await
    });
    started_rx.await.expect("mutation started");

    let post_download_freeze = project_manager.pause_mutation_admission();
    let recheck = evaluate_exit_guard(&project_manager, &clone_manager).await;
    let busy_err = ensure_exit_guard_idle("updater.install.busy", &recheck, "busy")
        .expect_err("post-download recheck must reject install while mutation is active");
    assert_eq!(busy_err.stage, "updater.install.busy");
    drop(post_download_freeze);

    let _ = release_tx.send(());
    mut_task.await.expect("join").expect("mutation completes");
    project_manager.shutdown_all().await;
}

#[test]
fn tauri_conf_declares_linux_git_deps_updater_ed25519_pubkey_and_matching_versions() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .expect("src-tauri should have repo root parent");

    let tauri_conf_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
        .expect("tauri.conf.json should be readable");
    let tauri_conf: serde_json::Value =
        serde_json::from_str(&tauri_conf_raw).expect("tauri.conf.json should be valid JSON");

    // 1. Linux .deb and .rpm package dependencies include git & git-lfs
    let deb_depends = tauri_conf["bundle"]["linux"]["deb"]["depends"]
        .as_array()
        .expect("bundle.linux.deb.depends must be an array");
    let rpm_depends = tauri_conf["bundle"]["linux"]["rpm"]["depends"]
        .as_array()
        .expect("bundle.linux.rpm.depends must be an array");

    for required in ["git", "git-lfs"] {
        assert!(
            deb_depends.iter().any(|v| v.as_str() == Some(required)),
            "bundle.linux.deb.depends must include '{required}'"
        );
        assert!(
            rpm_depends.iter().any(|v| v.as_str() == Some(required)),
            "bundle.linux.rpm.depends must include '{required}'"
        );
    }

    // 2. Updater artifacts & Ed25519 minisign public key & Stable endpoint
    assert_eq!(
        tauri_conf["bundle"]["createUpdaterArtifacts"].as_bool(),
        Some(true),
        "bundle.createUpdaterArtifacts must be true for signed updater bundles"
    );

    let pubkey = tauri_conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey must be a string");
    validate_minisign_pubkey_b64(pubkey)
        .expect("plugins.updater.pubkey must be a valid Ed25519 minisign public key");

    let endpoints = tauri_conf["plugins"]["updater"]["endpoints"]
        .as_array()
        .expect("plugins.updater.endpoints must be an array");
    assert!(
        endpoints
            .iter()
            .any(|v| v.as_str() == Some(STABLE_UPDATER_ENDPOINT)),
        "plugins.updater.endpoints must include the Stable GitHub Releases endpoint"
    );

    // 3. Version consistency across tauri.conf.json, Cargo.toml, and package.json
    let tauri_version = tauri_conf["version"]
        .as_str()
        .expect("tauri.conf.json version must be a string");
    let cargo_version = env!("CARGO_PKG_VERSION");
    let pkg_raw =
        std::fs::read_to_string(repo_root.join("package.json")).expect("package.json readable");
    let pkg_json: serde_json::Value =
        serde_json::from_str(&pkg_raw).expect("package.json valid JSON");
    let pkg_version = pkg_json["version"]
        .as_str()
        .expect("package.json version must be a string");

    assert_eq!(tauri_version, cargo_version);
    assert_eq!(pkg_version, cargo_version);
}

#[test]
fn release_workflow_structure_is_valid_for_github_actions_and_signing() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .expect("src-tauri should have repo root parent");
    let workflow = std::fs::read_to_string(
        repo_root
            .join(".github")
            .join("workflows")
            .join("release.yml"),
    )
    .expect(".github/workflows/release.yml must exist");

    let lines: Vec<&str> = workflow.lines().collect();

    // 1. Verify `fail-fast: false` is nested under `strategy:` (6-space indent), NOT under `build:` (4-space indent)
    let strategy_idx = lines
        .iter()
        .position(|l| *l == "    strategy:")
        .expect("build job must declare `    strategy:`");
    let fail_fast_idx = lines
        .iter()
        .position(|l| l.trim() == "fail-fast: false")
        .expect("build strategy must declare `fail-fast: false`");
    assert!(
        fail_fast_idx > strategy_idx && lines[fail_fast_idx] == "      fail-fast: false",
        "`fail-fast: false` must be directly under `    strategy:` with 6-space indentation"
    );

    // 2. Prepare job checks out the requested tag for workflow_dispatch
    assert!(
        workflow.contains("ref: ${{ inputs.tag || github.ref_name }}"),
        "prepare job must check out the dispatched tag rather than the default branch"
    );

    // 3. Windows builds BOTH NSIS and MSI for Stable & QA, deriving a WiX-compatible MSI version
    //    for prerelease QA builds while preserving the app's QA semver.
    assert!(
        workflow.contains("--bundles nsis,msi")
            && workflow.contains("deriveWixInstallerVersion")
            && workflow.contains("bundle\\\":{\\\"windows\\\":{\\\"wix\\\":{\\\"version\\\""),
        "build job must build NSIS+MSI for Windows Stable and QA with derived WiX MSI version on prereleases"
    );

    // 4. macOS artifacts are renamed uniquely per platform_key so aarch64 and x86_64 never collide
    assert!(
        workflow.contains("GitQuay_${VERSION}_${PLATFORM_KEY}.app.tar.gz"),
        "macOS updater bundles must be uniquely named per architecture"
    );

    // 5. Uses scripts/generate-update-manifest.mjs for cryptographic verification & manifest generation
    assert!(
        workflow.contains("node scripts/generate-update-manifest.mjs"),
        "publish job must invoke scripts/generate-update-manifest.mjs"
    );

    // 6. Draft-first release publication + atomic publish after upload
    assert!(
        workflow.contains("--draft") && workflow.contains("--draft=false"),
        "workflow must create/upload to draft release before publishing"
    );

    // 7. Rolling QA tag Git commands apply AGENTS.md Git env and -c overrides without mutating global config
    assert!(
        workflow.contains("LC_ALL: C")
            && workflow.contains("GIT_TERMINAL_PROMPT: \"0\"")
            && workflow.contains("GIT_EDITOR: \"true\"")
            && workflow.contains("-c core.quotePath=false")
            && workflow.contains("-c color.ui=never"),
        "workflow git commands must apply required AGENTS.md environment and -c overrides"
    );

    // 8. Verification step explicitly runs under `shell: bash` so a pnpm test failure aborts
    //    immediately on Windows instead of continuing into `cargo test`.
    let verify_idx = lines
        .iter()
        .position(|l| l.trim() == "- name: Run verification checks")
        .expect("workflow must contain Run verification checks step");
    assert_eq!(
        lines.get(verify_idx + 1).map(|l| l.trim()),
        Some("shell: bash"),
        "Run verification checks step must declare `shell: bash`"
    );

    // 9. All GitHub Actions are pinned to Node 24-compatible major versions (no legacy Node 20 @v4).
    assert!(workflow.contains("uses: actions/checkout@v7"));
    assert!(workflow.contains("uses: actions/setup-node@v7"));
    assert!(workflow.contains("uses: actions/upload-artifact@v7"));
    assert!(workflow.contains("uses: actions/download-artifact@v8"));
    assert!(workflow.contains("uses: pnpm/action-setup@v6"));
    assert!(
        !workflow.contains("actions/checkout@v4")
            && !workflow.contains("actions/setup-node@v4")
            && !workflow.contains("actions/upload-artifact@v4")
            && !workflow.contains("actions/download-artifact@v4")
            && !workflow.contains("pnpm/action-setup@v4"),
        "workflow must not retain deprecated Node 20 @v4 actions"
    );
}

fn setup_release_sandbox(repo_root: &Path) -> TempDir {
    let temp = TempDir::new().expect("sandbox tempdir");
    let root = temp.path();

    std::fs::create_dir_all(root.join("scripts")).expect("mkdir scripts");
    std::fs::create_dir_all(root.join("src-tauri")).expect("mkdir src-tauri");

    std::fs::copy(
        repo_root.join("scripts").join("release.ps1"),
        root.join("scripts").join("release.ps1"),
    )
    .expect("copy release.ps1");
    std::fs::copy(
        repo_root.join("scripts").join("release.sh"),
        root.join("scripts").join("release.sh"),
    )
    .expect("copy release.sh");

    std::fs::write(
        root.join("src-tauri").join("tauri.conf.json"),
        "{\n  \"productName\": \"GitQuay\",\n  \"version\": \"0.1.0\"\n}\n",
    )
    .expect("write tauri.conf.json");
    std::fs::write(
        root.join("src-tauri").join("Cargo.toml"),
        "[package]\nname = \"gitquay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = { version = \"1.0\" }\n",
    )
    .expect("write Cargo.toml");
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"gitquay\",\n  \"version\": \"0.1.0\"\n}\n",
    )
    .expect("write package.json");

    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .args(["-c", "core.quotePath=false", "-c", "color.ui=never"])
            .args(args)
            .output()
            .expect("git should execute");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };

    run_git(&["init", "--initial-branch=main"]);
    run_git(&["config", "user.name", "GitQuay Release Test"]);
    run_git(&["config", "user.email", "release@gitquay.dev"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "chore: initial sandbox commit"]);
    temp
}

#[cfg(target_os = "windows")]
#[test]
fn release_ps1_behavioral_dry_run_stable_and_qa_execution() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .expect("src-tauri should have repo root parent");
    let sandbox = setup_release_sandbox(repo_root);
    let root = sandbox.path();
    let script = root.join("scripts").join("release.ps1");

    let run_ps1 = |extra_args: &[&str]| {
        Command::new("powershell")
            .current_dir(root)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args(extra_args)
            .output()
            .expect("powershell should execute release.ps1")
    };

    // 1. Rejects mismatched channel/version combinations
    let bad_stable = run_ps1(&["--channel", "stable", "--version", "1.0.0-qa.1", "--dry-run"]);
    assert!(!bad_stable.status.success());
    let bad_qa = run_ps1(&["--channel", "qa", "--version", "1.0.0", "--dry-run"]);
    assert!(!bad_qa.status.success());

    // 2. Dry-run makes zero modifications and shows draft publish command
    let dry = run_ps1(&["--channel", "stable", "--version", "1.0.0", "--dry-run"]);
    assert!(
        dry.status.success(),
        "dry-run should succeed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("--draft"), "dry-run must plan draft release");
    assert!(
        std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("\"0.1.0\""),
        "dry-run must not mutate manifests"
    );

    // 3. Stable release (--skip-push) with explicit --notes-file bumps all 3 manifests,
    //    preserves dependency versions, creates CHANGELOG.md, commits with AIDE trailer, and tags v1.0.0.
    let notes_dir = TempDir::new().expect("notes tempdir");
    let notes_path = notes_dir.path().join("notes.md");
    std::fs::write(&notes_path, "### Features\n- First stable release\n").expect("write notes");

    let stable_out = run_ps1(&[
        "--channel",
        "stable",
        "--version",
        "v1.0.0",
        "--notes-file",
        notes_path.to_str().unwrap(),
        "--skip-push",
    ]);
    assert!(
        stable_out.status.success(),
        "stable release failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&stable_out.stdout),
        String::from_utf8_lossy(&stable_out.stderr)
    );

    assert!(std::fs::read_to_string(root.join("src-tauri").join("tauri.conf.json"))
        .unwrap()
        .contains("\"1.0.0\""));
    let cargo_after = std::fs::read_to_string(root.join("src-tauri").join("Cargo.toml")).unwrap();
    assert!(cargo_after.contains("version = \"1.0.0\""));
    assert!(
        cargo_after.contains("serde = { version = \"1.0\" }"),
        "dependency version must remain untouched"
    );
    assert!(std::fs::read_to_string(root.join("package.json"))
        .unwrap()
        .contains("\"1.0.0\""));

    let changelog_after_stable = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    assert!(changelog_after_stable.contains("## [v1.0.0]"));
    assert!(changelog_after_stable.contains("First stable release"));

    let log_msg = Command::new("git")
        .current_dir(root)
        .args(["log", "-1", "--pretty=format:%B"])
        .output()
        .expect("git log");
    let commit_body = String::from_utf8_lossy(&log_msg.stdout);
    assert!(commit_body.contains("release: v1.0.0 (stable)"));
    assert!(commit_body.contains("Co-Authored-By: AIDE <aide@basov.link>"));

    // 4. QA release (--skip-push) WITHOUT --notes-file exercises auto-drafted notes and
    //    prepends v1.0.1-qa.1 above v1.0.0 in CHANGELOG.md.
    let qa_out = run_ps1(&["--channel", "qa", "--version", "1.0.1-qa.1", "--skip-push"]);
    assert!(
        qa_out.status.success(),
        "qa release failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&qa_out.stdout),
        String::from_utf8_lossy(&qa_out.stderr)
    );

    assert!(std::fs::read_to_string(root.join("package.json"))
        .unwrap()
        .contains("\"1.0.1-qa.1\""));
    let changelog_after_qa = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    let qa_pos = changelog_after_qa
        .find("## [v1.0.1-qa.1]")
        .expect("QA section should be in CHANGELOG.md");
    let stable_pos = changelog_after_qa
        .find("## [v1.0.0]")
        .expect("Stable section should still be in CHANGELOG.md");
    assert!(qa_pos < stable_pos, "newer QA section must be prepended above prior section");

    let tags_out = Command::new("git")
        .current_dir(root)
        .args(["tag", "-l"])
        .output()
        .expect("git tag -l");
    let tags = String::from_utf8_lossy(&tags_out.stdout);
    assert!(tags.contains("v1.0.0"));
    assert!(tags.contains("v1.0.1-qa.1"));

    // 5. Regression: simulate GitHub Actions windows-latest UTF-8 console code page (65001)
    //    where `[Console]::InputEncoding` defaults to UTF8Encoding($true) with a 3-byte BOM.
    //    `Invoke-GitAddNulPathspecs` must never emit a UTF-8 BOM into `git add` stdin.
    let ps_cmd = format!(
        "$prev = [Console]::InputEncoding; try {{ [Console]::InputEncoding = New-Object System.Text.UTF8Encoding($true); & '{}' --channel qa --version 1.0.2-qa.1 --skip-push }} finally {{ [Console]::InputEncoding = $prev }}",
        script.display().to_string().replace('\'', "''")
    );
    let bom_out = Command::new("powershell")
        .current_dir(root)
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_cmd])
        .output()
        .expect("powershell should execute release.ps1 under UTF-8 BOM InputEncoding");
    assert!(
        bom_out.status.success(),
        "release.ps1 failed under UTF-8 BOM Console.InputEncoding: stdout={}, stderr={}",
        String::from_utf8_lossy(&bom_out.stdout),
        String::from_utf8_lossy(&bom_out.stderr)
    );
    assert!(std::fs::read_to_string(root.join("package.json"))
        .unwrap()
        .contains("\"1.0.2-qa.1\""));

    // 6. When PowerShell 7+ (`pwsh`) is installed, also cover the `StandardInputEncoding` branch
    //    under a BOM-emitting `[Console]::InputEncoding`.
    if matches!(
        Command::new("pwsh").arg("--version").output(),
        Ok(out) if out.status.success()
    ) {
        let pwsh_cmd = format!(
            "$prev = [Console]::InputEncoding; try {{ [Console]::InputEncoding = New-Object System.Text.UTF8Encoding($true); & '{}' --channel qa --version 1.0.3-qa.1 --skip-push }} finally {{ [Console]::InputEncoding = $prev }}",
            script.display().to_string().replace('\'', "''")
        );
        let pwsh_out = Command::new("pwsh")
            .current_dir(root)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &pwsh_cmd,
            ])
            .output()
            .expect("pwsh should execute release.ps1 under UTF-8 BOM InputEncoding");
        assert!(
            pwsh_out.status.success(),
            "release.ps1 failed under pwsh UTF-8 BOM Console.InputEncoding: stdout={}, stderr={}",
            String::from_utf8_lossy(&pwsh_out.stdout),
            String::from_utf8_lossy(&pwsh_out.stderr)
        );
        assert!(std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("\"1.0.3-qa.1\""));
    }
}

#[test]
fn release_sh_behavioral_dry_run_stable_and_qa_when_bash_available() {
    let bash_probe = Command::new("bash").arg("--version").output();
    if !matches!(bash_probe, Ok(out) if out.status.success()) {
        // Windows hosts without bash on PATH still verify release.sh contract below.
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir.parent().unwrap();
        let sh = std::fs::read_to_string(repo_root.join("scripts").join("release.sh")).unwrap();
        assert!(sh.contains("status --porcelain=v2 -z"));
        assert!(sh.contains("add --pathspec-from-file=- --pathspec-file-nul"));
        assert!(sh.contains("LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_EDITOR=true"));
        assert!(sh.contains("--draft"));
        assert!(sh.contains("Co-Authored-By: AIDE <aide@basov.link>"));
        return;
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap();
    let sandbox = setup_release_sandbox(repo_root);
    let root = sandbox.path();
    let script = root.join("scripts").join("release.sh");

    let run_sh = |extra_args: &[&str]| {
        Command::new("bash")
            .current_dir(root)
            .arg(&script)
            .args(extra_args)
            .output()
            .expect("bash should execute release.sh")
    };

    let syntax = Command::new("bash")
        .arg("-n")
        .arg(&script)
        .output()
        .expect("bash -n");
    assert!(syntax.status.success(), "release.sh syntax check failed");

    assert!(!run_sh(&["--channel", "stable", "--version", "1.0.0-qa.1", "--dry-run"])
        .status
        .success());
    assert!(!run_sh(&["--channel", "qa", "--version", "1.0.0", "--dry-run"])
        .status
        .success());

    let dry = run_sh(&["--channel", "stable", "--version", "1.0.0", "--dry-run"]);
    assert!(dry.status.success());
    assert!(String::from_utf8_lossy(&dry.stdout).contains("--draft"));

    let stable = run_sh(&["--channel", "stable", "--version", "1.0.0", "--skip-push"]);
    assert!(
        stable.status.success(),
        "release.sh stable failed: {}",
        String::from_utf8_lossy(&stable.stderr)
    );
    assert!(std::fs::read_to_string(root.join("package.json"))
        .unwrap()
        .contains("\"1.0.0\""));

    let qa = run_sh(&["--channel", "qa", "--version", "1.0.1-qa.1", "--skip-push"]);
    assert!(
        qa.status.success(),
        "release.sh qa failed: {}",
        String::from_utf8_lossy(&qa.stderr)
    );
    assert!(std::fs::read_to_string(root.join("package.json"))
        .unwrap()
        .contains("\"1.0.1-qa.1\""));
}
