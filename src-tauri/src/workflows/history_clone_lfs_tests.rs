//! Real temporary-repository integration tests for:
//! 1. Commit History (`--first-parent`), Code Review (branch + contiguous commit range),
//!    and Safe Reset to Commit (`git reset --mixed`).
//! 2. Clone Project Wizard (URL parsing, SSH key discovery/ed25519 generation & non-destructive
//!    `~/.ssh/config` setup, `ls-remote` branch listing, smart `ls-tree` + `EngineAdapter` project
//!    root detection, cancellable clone with progress events & project registration).
//! 3. Standard Git LFS Locks (`git lfs locks --json`, `--verify`, `lock`, `unlock`, `--force`,
//!    and optional auto-unlock integrated with `commit_only`, `commit_and_push`, and
//!    `revert_local_changes`) using a real local HTTP Git LFS Locks API server.
//!
//! Every test uses isolated `tempfile::TempDir` repositories and asserts the zero-stash invariant
//! (neither `refs/stash` nor its reflog ever exists) without ever touching `~/.gitconfig` or `~/.ssh`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::adapter::unreal::UNREAL_ADAPTER_ID;
use crate::adapter::{
    AdapterRegistry, ChangedFile, DetectedProject, DiffMergeTool, EditorProcess, EngineAction,
    EngineAdapter, GenericGitAdapter, ProjectContext, GENERIC_ADAPTER_ID,
};
use crate::config::{load_projects_registry, AppSettings, ConfigPaths};
use crate::error::{AppError, ErrorCategory, RecoveryAction};
use crate::git::{DiffStatus, GitCommand, GitRunner};
use crate::platform::shell::ShellLauncher;
use crate::project::{FsWatcherConfig, ProjectActorConfig, ProjectHandle, ProjectManager, RemotePollConfig};
use crate::ue_plugin::{UePluginService, UePluginServiceConfig};
use crate::workflows::*;
use crate::DesktopServices;

// ---------------------------------------------------------------------------
// Shared test helpers & mocks
// ---------------------------------------------------------------------------

async fn test_git() -> GitRunner {
    GitRunner::resolve_default(None)
        .await
        .expect("system git >= 2.30 must be available")
}

async fn git_ok(git: &GitRunner, repo: &Path, subcommand: &str, args: &[&str]) -> String {
    git.run(
        GitCommand::new(subcommand)
            .cwd(repo)
            .args(args.iter().copied()),
    )
    .await
    .unwrap_or_else(|err| {
        panic!(
            "git {subcommand} {args:?} failed: {err} (stderr={:?})",
            err.technical.stderr_tail
        )
    })
    .stdout_str()
}

async fn init_repo_with_commit(git: &GitRunner, branch: &str) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path();
    git_ok(git, repo, "init", &["-b", branch]).await;
    git_ok(git, repo, "config", &["--local", "user.name", "GitQuay Test"]).await;
    git_ok(git, repo, "config", &["--local", "user.email", "test@gitquay.local"]).await;
    git_ok(git, repo, "config", &["--local", "core.autocrlf", "false"]).await;

    fs::write(repo.join("README.md"), "# Initial\n").expect("write README");
    git_ok(git, repo, "add", &["README.md"]).await;
    git_ok(git, repo, "commit", &["-m", "Initial commit"]).await;
    dir
}

async fn open_test_handle(
    manager: &ProjectManager,
    project_id: &str,
    repo_path: &Path,
    git: GitRunner,
) -> ProjectHandle {
    manager
        .open_project(ProjectActorConfig {
            project_id: project_id.to_string(),
            repo_path: repo_path.to_path_buf(),
            git_dirs: None,
            git_runner: git,
            watcher: FsWatcherConfig {
                enabled: false,
                ..FsWatcherConfig::default()
            },
            poller: RemotePollConfig {
                interval: Duration::ZERO,
                ..RemotePollConfig::default()
            },
        })
        .await
        .expect("open project handle")
}

async fn assert_zero_stash(git: &GitRunner, repo: &Path, git_dir: &Path) {
    let stash_refs = git
        .for_each_ref(repo, &["refs/stash"], None)
        .await
        .expect("for-each-ref refs/stash");
    assert!(
        stash_refs.is_empty(),
        "refs/stash must remain empty (zero-stash invariant), found: {stash_refs:?}"
    );
    assert!(
        !git_dir.join("logs").join("refs").join("stash").exists(),
        "stash reflog must never exist"
    );
}

#[derive(Debug, Clone)]
struct RecordedLaunch {
    program: PathBuf,
    args: Vec<String>,
}

#[derive(Default)]
struct MockShellLauncher {
    launches: Mutex<Vec<RecordedLaunch>>,
}

impl MockShellLauncher {
    fn launches(&self) -> Vec<RecordedLaunch> {
        self.launches.lock().unwrap().clone()
    }
}

impl ShellLauncher for MockShellLauncher {
    fn open_folder(&self, _path: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_file(&self, _path: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_terminal(&self, _dir: &Path) -> Result<(), AppError> {
        Ok(())
    }
    fn open_in_ide(&self, _path: &Path, _configured_editor: Option<&str>) -> Result<(), AppError> {
        Ok(())
    }
    fn launch_detached(
        &self,
        program: &Path,
        args: &[OsString],
        _cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        self.launches.lock().unwrap().push(RecordedLaunch {
            program: program.to_path_buf(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        });
        Ok(4242)
    }
}

struct RunningEditorAdapter {
    editor_name: String,
    editor_pid: u32,
}

#[async_trait]
impl EngineAdapter for RunningEditorAdapter {
    fn id(&self) -> &'static str {
        "running-editor"
    }
    fn display_name(&self) -> &'static str {
        "Running Editor Test Adapter"
    }
    fn detect(&self, _repo_path: &Path) -> Option<DetectedProject> {
        None
    }
    async fn is_editor_running(
        &self,
        _project: &ProjectContext,
    ) -> Result<Option<EditorProcess>, AppError> {
        Ok(Some(EditorProcess {
            pid: self.editor_pid,
            name: self.editor_name.clone(),
            exe_path: None,
            project_file: None,
        }))
    }
    fn toolbar_actions(&self, _project: &ProjectContext) -> Vec<EngineAction> {
        Vec::new()
    }
    async fn execute_action(
        &self,
        _project: &ProjectContext,
        _action_id: &str,
    ) -> Result<(), AppError> {
        Ok(())
    }
    fn resolve_diff_merge_tool(&self, project: &ProjectContext, file_path: &Path) -> DiffMergeTool {
        GenericGitAdapter::new().resolve_diff_merge_tool(project, file_path)
    }
    async fn on_after_update(
        &self,
        _project: &ProjectContext,
        _changed_files: &[ChangedFile],
    ) -> Result<(), AppError> {
        Ok(())
    }
    fn script_env(&self, project: &ProjectContext) -> HashMap<String, String> {
        GenericGitAdapter::new().script_env(project)
    }
}

// ---------------------------------------------------------------------------
// 1. Commit History (`--first-parent`), Code Review & Safe Reset Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_first_parent_pagination_and_commit_details_cover_root_and_merge() {
    let git = test_git().await;
    let dir = init_repo_with_commit(&git, "main").await;
    let repo = dir.path();

    // Commit 2 on main
    fs::create_dir_all(repo.join("Source")).unwrap();
    fs::write(repo.join("Source/app.cpp"), "int main() { return 0; }\n").unwrap();
    git_ok(&git, repo, "add", &["Source/app.cpp"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add app.cpp\n\nBody line 1"]).await;

    // Create side branch with 2 commits, then merge --no-ff into main
    git_ok(&git, repo, "checkout", &["-b", "side"]).await;
    fs::write(repo.join("side.txt"), "side 1\n").unwrap();
    git_ok(&git, repo, "add", &["side.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Side commit 1"]).await;
    fs::write(repo.join("side.txt"), "side 2\n").unwrap();
    git_ok(&git, repo, "add", &["side.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Side commit 2"]).await;

    git_ok(&git, repo, "checkout", &["main"]).await;
    git_ok(
        &git,
        repo,
        "merge",
        &["--no-ff", "-m", "Merge side into main", "side"],
    )
    .await;

    // Commit 4 on main (after merge)
    fs::create_dir_all(repo.join("Content")).unwrap();
    fs::write(repo.join("Content/Hero.uasset"), b"\x00\x01\x02UASSET").unwrap();
    git_ok(&git, repo, "add", &["Content/Hero.uasset"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add hero asset"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-hist", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Reject limit == 0
    let zero_err = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-hist".to_string(),
            branch: None,
            limit: Some(0),
            skip: None,
        },
    )
    .await
    .expect_err("limit 0 must fail");
    assert_eq!(zero_err.category, ErrorCategory::InvalidInput);

    // Page 1 (limit 2): must show ONLY first-parent commits (4 total on main: Hero, Merge, Add app.cpp, Initial)
    let page1 = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-hist".to_string(),
            branch: None,
            limit: Some(2),
            skip: Some(0),
        },
    )
    .await
    .expect("page 1");
    assert_eq!(page1.commits.len(), 2);
    assert!(page1.has_more);
    assert_eq!(page1.commits[0].subject, "Add hero asset");
    assert_eq!(page1.commits[1].subject, "Merge side into main");

    // Page 2 (skip 2, limit 2): remaining 2 first-parent commits, no side-branch commits!
    let page2 = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-hist".to_string(),
            branch: None,
            limit: Some(2),
            skip: Some(2),
        },
    )
    .await
    .expect("page 2");
    assert_eq!(page2.commits.len(), 2);
    assert!(!page2.has_more);
    assert_eq!(page2.commits[0].subject, "Add app.cpp");
    assert_eq!(page2.commits[0].body, "Body line 1");
    assert_eq!(page2.commits[1].subject, "Initial commit");

    // History for non-HEAD branch `side`
    let side_hist = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-hist".to_string(),
            branch: Some("side".to_string()),
            limit: Some(10),
            skip: None,
        },
    )
    .await
    .expect("side history");
    assert_eq!(side_hist.commits[0].subject, "Side commit 2");
    assert_eq!(side_hist.commits[1].subject, "Side commit 1");

    // Commit details: root commit
    let root_details = get_commit_details(
        &ctx,
        &CommitDetailsRequest {
            project_id: "p-hist".to_string(),
            commit: page2.commits[1].hash.clone(),
        },
    )
    .await
    .expect("root details");
    assert!(root_details.is_root_commit);
    assert!(!root_details.is_merge_commit);
    assert_eq!(root_details.base_oid, None);
    assert_eq!(root_details.files.len(), 1);
    assert_eq!(root_details.files[0].path, "README.md");
    assert_eq!(root_details.files[0].status, DiffStatus::Added);

    // Commit details: merge commit
    let merge_details = get_commit_details(
        &ctx,
        &CommitDetailsRequest {
            project_id: "p-hist".to_string(),
            commit: page1.commits[1].hash.clone(),
        },
    )
    .await
    .expect("merge details");
    assert!(!merge_details.is_root_commit);
    assert!(merge_details.is_merge_commit);
    assert_eq!(merge_details.parents.len(), 2);
    assert!(merge_details.files.iter().any(|f| f.path == "side.txt"));

    // Commit details: Unreal binary asset classification
    let asset_details = get_commit_details(
        &ctx,
        &CommitDetailsRequest {
            project_id: "p-hist".to_string(),
            commit: page1.commits[0].hash.clone(),
        },
    )
    .await
    .expect("asset commit details");
    assert_eq!(asset_details.files.len(), 1);
    assert_eq!(asset_details.files[0].path, "Content/Hero.uasset");
    assert!(asset_details.files[0].is_binary_asset);
    assert_eq!(asset_details.files[0].category, ChangeCategory::Content);

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;

    // Unborn repository (zero commits) returns empty history cleanly without error.
    let unborn_dir = TempDir::new().unwrap();
    git_ok(&git, unborn_dir.path(), "init", &["-b", "main"]).await;
    let unborn_mgr = ProjectManager::new();
    let unborn_handle = open_test_handle(&unborn_mgr, "p-unborn", unborn_dir.path(), git.clone()).await;
    let unborn_ctx = WorkflowContext::new(
        unborn_handle,
        ProjectContext::new(unborn_dir.path()),
        Arc::new(AdapterRegistry::with_defaults()),
    );
    let unborn_hist = list_commit_history(
        &unborn_ctx,
        &CommitHistoryRequest {
            project_id: "p-unborn".to_string(),
            branch: None,
            limit: None,
            skip: None,
        },
    )
    .await
    .expect("unborn repo history should succeed");
    assert!(unborn_hist.commits.is_empty());
    assert!(!unborn_hist.has_more);
    assert_eq!(unborn_hist.resolved_oid, None);
    unborn_mgr.shutdown_all().await;
}

#[tokio::test]
async fn code_review_aggregated_range_inline_diff_and_external_or_unreal_launch() {
    let git = test_git().await;
    let dir = init_repo_with_commit(&git, "main").await;
    let repo = dir.path();

    // Create a minimal .uproject so UnrealAdapter activates for .uasset diff routing.
    fs::write(
        repo.join("Demo.uproject"),
        r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#,
    )
    .unwrap();
    fs::create_dir_all(repo.join("Source")).unwrap();
    fs::create_dir_all(repo.join("Content")).unwrap();
    fs::write(repo.join("Source/player.cpp"), "int hp = 100;\n").unwrap();
    fs::write(repo.join("Content/Player.uasset"), b"UE_ASSET_V1").unwrap();
    git_ok(&git, repo, "add", &["Demo.uproject", "Source/player.cpp", "Content/Player.uasset"])
        .await;
    git_ok(&git, repo, "commit", &["-m", "C2: base game files"]).await;
    let c2 = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

    // C3: modify player.cpp, add temp.txt, modify Player.uasset
    fs::write(repo.join("Source/player.cpp"), "int hp = 150;\nint mp = 50;\n").unwrap();
    fs::write(repo.join("temp.txt"), "transient\n").unwrap();
    fs::write(repo.join("Content/Player.uasset"), b"UE_ASSET_V2").unwrap();
    git_ok(&git, repo, "add", &["Source/player.cpp", "temp.txt", "Content/Player.uasset"]).await;
    git_ok(&git, repo, "commit", &["-m", "C3: tweak stats and add temp"]).await;
    let c3 = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

    // C4: further modify player.cpp, delete temp.txt (net change for temp.txt across C3..=C4 is zero!)
    fs::write(repo.join("Source/player.cpp"), "int hp = 200;\nint mp = 50;\n").unwrap();
    fs::remove_file(repo.join("temp.txt")).unwrap();
    git_ok(&git, repo, "add", &["-A"]).await;
    git_ok(&git, repo, "commit", &["-m", "C4: boost hp and remove temp"]).await;
    let c4 = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

    // Also create a separate branch commit to test branch containment validation
    git_ok(&git, repo, "checkout", &["-b", "other-branch", &c2]).await;
    fs::write(repo.join("other.txt"), "diverged\n").unwrap();
    git_ok(&git, repo, "add", &["other.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Other branch commit"]).await;
    let other_oid = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();
    git_ok(&git, repo, "checkout", &["main"]).await;

    // Prepare fake editor binary & external diff tool in temp dir.
    let tools_dir = TempDir::new().unwrap();
    let fake_engine_root = tools_dir.path().join("UE_5.4");
    #[cfg(target_os = "windows")]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Win64/UnrealEditor.exe");
    #[cfg(target_os = "macos")]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Mac/UnrealEditor.app/Contents/MacOS/UnrealEditor");
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Linux/UnrealEditor");
    fs::create_dir_all(fake_editor.parent().unwrap()).unwrap();
    fs::write(&fake_editor, b"fake-editor").unwrap();

    let fake_diff = tools_dir.path().join("fake-diff");
    fs::write(&fake_diff, b"fake-diff").unwrap();
    let fake_proxy = tools_dir.path().join("gitquay-test-proxy");
    fs::write(&fake_proxy, b"fake-proxy").unwrap();

    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some(format!("\"{}\" $REMOTE $LOCAL", fake_diff.display()));

    let mut plugin_cfg = UePluginServiceConfig::ephemeral(false);
    plugin_cfg.tcp.ipc_file_path = Some(tools_dir.path().join("ipc.json"));
    let plugin_service = Arc::new(UePluginService::start(plugin_cfg).await.unwrap());
    let adapter_registry = Arc::new(AdapterRegistry::with_plugin_service(Arc::clone(
        &plugin_service,
    )));
    let launcher = Arc::new(MockShellLauncher::default());

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-review", repo, git.clone()).await;
    let project_ctx = ProjectContext::new(repo)
        .with_adapter_id(UNREAL_ADAPTER_ID)
        .with_project_file(repo.join("Demo.uproject"))
        .with_engine_path_override(&fake_engine_root)
        .with_settings(settings);
    let ctx = WorkflowContext::new(handle.clone(), project_ctx, adapter_registry)
        .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>)
        .with_merge_proxy_executable(&fake_proxy);

    // 1. Aggregated range C3..=C4 on branch `main`:
    //    - `temp.txt` added in C3 and deleted in C4 must NOT appear in aggregated net diff.
    //    - `Source/player.cpp` and `Content/Player.uasset` must appear.
    let review = get_code_review_diff(
        &ctx,
        &CodeReviewRangeRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3.clone(),
            newest_commit: c4.clone(),
        },
    )
    .await
    .expect("code review range should succeed");
    assert_eq!(review.commits.len(), 2);
    assert_eq!(review.commits[0].hash, c4);
    assert_eq!(review.commits[1].hash, c3);
    assert_eq!(review.base_oid.as_deref(), Some(c2.as_str()));
    assert!(!review.files.iter().any(|f| f.path == "temp.txt"));
    assert!(review.files.iter().any(|f| f.path == "Source/player.cpp"));
    assert!(review.files.iter().any(|f| f.path == "Content/Player.uasset"));

    // 1b. Range starting at the root commit (`c1..=c4`) aggregates from the empty tree
    let c1 = git_ok(&git, repo, "rev-list", &["--max-parents=0", "HEAD"])
        .await
        .trim()
        .to_string();
    let from_root = get_code_review_diff(
        &ctx,
        &CodeReviewRangeRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c1.clone(),
            newest_commit: c4.clone(),
        },
    )
    .await
    .expect("range starting at root commit should succeed");
    assert_eq!(from_root.base_oid, None);
    assert_eq!(from_root.commits.len(), 4);
    assert!(from_root.files.iter().any(|f| f.path == "README.md"));
    assert!(from_root.files.iter().any(|f| f.path == "Source/player.cpp"));

    // 2. Reject invalid order (newest before oldest) & commit not on specified branch
    let reversed_err = get_code_review_diff(
        &ctx,
        &CodeReviewRangeRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c4.clone(),
            newest_commit: c3.clone(),
        },
    )
    .await
    .expect_err("reversed order must fail");
    assert_eq!(reversed_err.category, ErrorCategory::InvalidInput);

    let wrong_branch_err = get_code_review_diff(
        &ctx,
        &CodeReviewRangeRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: other_oid.clone(),
            newest_commit: other_oid.clone(),
        },
    )
    .await
    .expect_err("commit from another branch must fail branch validation");
    assert_eq!(wrong_branch_err.category, ErrorCategory::InvalidInput);

    // 3. Inline text diff preview across C3..=C4 shows net change 100 -> 200
    let text_diff = get_code_review_file_diff(
        &ctx,
        &CodeReviewFileDiffRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3.clone(),
            newest_commit: c4.clone(),
            path: "Source/player.cpp".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("inline diff");
    assert!(!text_diff.is_binary);
    assert!(text_diff.patch.contains("-int hp = 100;"));
    assert!(text_diff.patch.contains("+int hp = 200;"));

    // 4. Inline preview for Unreal asset returns binary + UnrealAsset tool metadata
    let uasset_preview = get_code_review_file_diff(
        &ctx,
        &CodeReviewFileDiffRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3.clone(),
            newest_commit: c4.clone(),
            path: "Content/Player.uasset".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("uasset preview");
    assert!(uasset_preview.is_binary);
    assert!(uasset_preview.patch.is_empty());

    // 5. Launch external text diff tool for Source/player.cpp
    let launch_text = launch_code_review_file_diff(
        &ctx,
        &LaunchCodeReviewFileDiffRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3.clone(),
            newest_commit: c4.clone(),
            path: "Source/player.cpp".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("external text diff launch");
    assert_eq!(launch_text.method, LaunchDiffMethod::ExternalDiffTool);
    let launches = launcher.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].args.len(), 2);
    assert_eq!(
        fs::read_to_string(&launches[0].args[0]).unwrap(),
        "int hp = 100;\n"
    );
    assert_eq!(
        fs::read_to_string(&launches[0].args[1]).unwrap(),
        "int hp = 200;\nint mp = 50;\n"
    );

    // 6. Launch Unreal asset diff via merge-proxy when editor plugin is disconnected
    let launch_proxy = launch_code_review_file_diff(
        &ctx,
        &LaunchCodeReviewFileDiffRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3.clone(),
            newest_commit: c4.clone(),
            path: "Content/Player.uasset".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("merge-proxy launch");
    assert_eq!(launch_proxy.method, LaunchDiffMethod::UnrealMergeProxy);
    let launches = launcher.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].program, fake_proxy);
    assert!(launches[1].args.contains(&"merge-proxy".to_string()));

    // 7. Connect simulated live GitQuayEditorPlugin over TCP JSON-RPC and verify LiveUnrealEditorPlugin path
    let tcp_port = plugin_service.tcp_port();
    let stream = TcpStream::connect(("127.0.0.1", tcp_port))
        .await
        .expect("connect plugin tcp");
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let hello = json!({
        "jsonrpc": "2.0",
        "method": "hello",
        "params": {
            "protocolVersion": 1,
            "projectName": "Demo",
            "projectPath": repo.display().to_string(),
            "ueVersion": "5.4",
            "pid": 8888
        }
    });
    write_half
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();

    // Wait briefly for server to register hello
    tokio::time::sleep(Duration::from_millis(80)).await;

    let responder = tokio::spawn(async move {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg.get("method").and_then(Value::as_str) == Some("diffAssets") {
                let id = msg.get("id").cloned().unwrap();
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "opened": true }
                });
                write_half
                    .write_all(format!("{resp}\n").as_bytes())
                    .await
                    .unwrap();
                break;
            }
        }
    });

    let launch_live = launch_code_review_file_diff(
        &ctx,
        &LaunchCodeReviewFileDiffRequest {
            project_id: "p-review".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: c3,
            newest_commit: c4,
            path: "Content/Player.uasset".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("live editor plugin launch");
    assert_eq!(launch_live.method, LaunchDiffMethod::LiveUnrealEditorPlugin);
    responder.await.unwrap();

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
    plugin_service.shutdown().await;
}

#[tokio::test]
async fn reset_to_commit_enforces_guards_and_preserves_working_tree_files() {
    let git = test_git().await;
    let dir = init_repo_with_commit(&git, "main").await;
    let repo = dir.path();

    let c1 = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

    fs::write(repo.join("feature.txt"), "committed v2\n").unwrap();
    git_ok(&git, repo, "add", &["feature.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add feature.txt"]).await;
    let c2 = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

    // Create an uncommitted working-tree edit to verify `--mixed` never discards working tree.
    fs::write(repo.join("README.md"), "# Local Uncommitted Edit\n").unwrap();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-reset", repo, git.clone()).await;

    let running_adapter: Arc<dyn EngineAdapter> = Arc::new(RunningEditorAdapter {
        editor_name: "UnrealEditor.exe".to_string(),
        editor_pid: 9001,
    });
    let registry = Arc::new(AdapterRegistry::new(vec![running_adapter]));
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo).with_adapter_id("running-editor"),
        registry,
    );

    // 1. Confirmation required
    let unconfirmed = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: false,
            allow_while_editor_running: true,
            expected_branch: None,
            expected_head: None,
        },
    )
    .await
    .expect_err("must require confirmation");
    assert_eq!(unconfirmed.category, ErrorCategory::InvalidInput);

    // 2. Editor running guard blocks reset unless overridden
    let editor_err = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: true,
            allow_while_editor_running: false,
            expected_branch: None,
            expected_head: None,
        },
    )
    .await
    .expect_err("must block when editor is running");
    assert_eq!(editor_err.category, ErrorCategory::EditorRunning);
    assert!(editor_err
        .recovery_actions
        .iter()
        .any(|a| matches!(a, RecoveryAction::FocusEditor { pid: Some(9001), .. })));

    // 3. Index lock blocks reset
    let index_lock = handle.git_dir().join("index.lock");
    fs::write(&index_lock, b"locked").unwrap();
    let lock_err = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: true,
            allow_while_editor_running: true,
            expected_branch: None,
            expected_head: None,
        },
    )
    .await
    .expect_err("index.lock must block reset");
    assert_eq!(lock_err.category, ErrorCategory::FsFileLocked);
    fs::remove_file(&index_lock).unwrap();

    // 3b. Expected branch mismatch blocks reset without moving HEAD
    let branch_mismatch_err = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: true,
            allow_while_editor_running: true,
            expected_branch: Some("feature/other".to_string()),
            expected_head: Some(c2.clone()),
        },
    )
    .await
    .expect_err("mismatched expected_branch must block reset");
    assert_eq!(branch_mismatch_err.stage, "history.reset.branch_changed");
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        c2
    );

    // 3c. Expected HEAD OID mismatch blocks reset without moving HEAD
    let head_mismatch_err = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: true,
            allow_while_editor_running: true,
            expected_branch: Some("main".to_string()),
            expected_head: Some(c1.clone()),
        },
    )
    .await
    .expect_err("mismatched expected_head must block reset");
    assert_eq!(head_mismatch_err.stage, "history.reset.head_changed");
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        c2
    );

    // 4. Execute safe `git reset --mixed <c1>` with matching expected_branch & expected_head
    let res = reset_to_commit(
        &ctx,
        &ResetToCommitRequest {
            project_id: "p-reset".to_string(),
            target_commit: c1.clone(),
            confirmed: true,
            allow_while_editor_running: true,
            expected_branch: Some("main".to_string()),
            expected_head: Some(c2.clone()),
        },
    )
    .await
    .expect("mixed reset should succeed");

    assert_eq!(res.previous_head, c2);
    assert_eq!(res.new_head, c1);
    assert_eq!(res.mode, "mixed");
    assert_eq!(res.branch.as_deref(), Some("main"));

    // HEAD moved to c1, while BOTH `feature.txt` (from reset commit) AND local edit in `README.md`
    // remain safely intact in the working tree!
    let head_after = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();
    assert_eq!(head_after, c1);
    assert_eq!(
        fs::read_to_string(repo.join("feature.txt")).unwrap(),
        "committed v2\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Local Uncommitted Edit\n"
    );

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}


// ---------------------------------------------------------------------------
// 2. Clone Project Wizard Tests (SSH, ls-remote, ls-tree roots, clone + cancel)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ssh_key_generation_discovery_and_non_destructive_config_setup() {
    let temp_ssh = TempDir::new().expect("temp ssh dir");
    let ssh_dir = temp_ssh.path();

    // Seed an existing ~/.ssh/config with comments, custom host, and wildcard `Host *`.
    let existing_config = "\
# Personal SSH config
Host corp.internal
    HostName corp.internal
    User dev
    IdentityFile ~/.ssh/id_corp

Host *
    ServerAliveInterval 30
";
    fs::write(ssh_dir.join("config"), existing_config).unwrap();

    // Initially no keys exist and github.com is not configured.
    let initial = list_ssh_keys_in_dir(ssh_dir, Some("github.com")).expect("initial discovery");
    assert!(initial.keys.is_empty());
    assert!(!initial.host_configured_in_ssh_config);

    // Generate real ed25519 keypair via ssh-keygen and auto-configure github.com.
    let generated = generate_ssh_key_in_dir(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("id_ed25519".to_string()),
            comment: Some("tester@gitquay.local".to_string()),
            overwrite: false,
            configure_host: Some("github.com".to_string()),
            port: None,
            user: Some("git".to_string()),
        },
    )
    .await
    .expect("ssh-keygen should generate ed25519 keypair");

    assert_eq!(generated.key.name, "id_ed25519");
    assert_eq!(generated.key.key_type, "ed25519");
    assert!(generated.key.has_public_key);
    let pub_text = generated
        .key
        .public_key_text
        .as_deref()
        .expect("public key text must be returned for copying");
    assert!(pub_text.starts_with("ssh-ed25519 "));
    assert!(pub_text.contains("tester@gitquay.local"));
    assert!(generated.ssh_config_updated);
    assert_eq!(
        generated.host_entry_status,
        Some(SshConfigUpdateStatus::Created)
    );

    // Existing key must NOT be overwritten unless overwrite == true.
    let dup_err = generate_ssh_key_in_dir(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("id_ed25519".to_string()),
            comment: None,
            overwrite: false,
            configure_host: None,
            port: None,
            user: None,
        },
    )
    .await
    .expect_err("duplicate key without overwrite must fail");
    assert_eq!(dup_err.category, ErrorCategory::InvalidInput);

    // Discovery now finds `id_ed25519` and reports github.com configured in ~/.ssh/config.
    let discovered = list_ssh_keys_in_dir(ssh_dir, Some("github.com")).expect("discovery");
    assert_eq!(discovered.keys.len(), 1);
    assert_eq!(discovered.keys[0].name, "id_ed25519");
    assert!(discovered.host_configured_in_ssh_config);
    assert_eq!(
        discovered.configured_identity_file.as_deref(),
        Some("~/.ssh/id_ed25519")
    );

    // Verify ~/.ssh/config preserved all original entries and placed `Host github.com` before `Host *`.
    let final_cfg = fs::read_to_string(ssh_dir.join("config")).unwrap();
    assert!(final_cfg.contains("# Personal SSH config"));
    assert!(final_cfg.contains("Host corp.internal"));
    assert!(final_cfg.contains("IdentityFile ~/.ssh/id_corp"));
    assert!(final_cfg.contains("ServerAliveInterval 30"));
    assert!(final_cfg.find("Host github.com").unwrap() < final_cfg.find("Host *").unwrap());
}

#[tokio::test]
async fn clone_wizard_ls_remote_smart_root_detection_and_clone_with_progress() {
    let git = test_git().await;

    // 1. Build a source repo containing a nested Unreal .uproject + a second branch, then push to bare remote.
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;

    let work_dir = init_repo_with_commit(&git, "main").await;
    let work = work_dir.path();
    fs::create_dir_all(work.join("Game/Content")).unwrap();
    fs::create_dir_all(work.join("Intermediate")).unwrap();
    fs::write(
        work.join("Game/StarShip.uproject"),
        r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#,
    )
    .unwrap();
    // Should be ignored by UnrealAdapter::detect_from_tree because it's under Intermediate/
    fs::write(work.join("Intermediate/Scratch.uproject"), "{}").unwrap();
    git_ok(&git, work, "add", &["-A"]).await;
    git_ok(&git, work, "commit", &["-m", "Add StarShip Unreal project"]).await;

    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work, "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work, "push", &["-u", "origin", "main"]).await;

    // Add a second branch `develop`
    git_ok(&git, work, "checkout", &["-b", "develop"]).await;
    fs::write(work.join("develop.txt"), "dev branch\n").unwrap();
    git_ok(&git, work, "add", &["develop.txt"]).await;
    git_ok(&git, work, "commit", &["-m", "Develop commit"]).await;
    git_ok(&git, work, "push", &["-u", "origin", "develop"]).await;

    // 2. Test `list_remote_branches`
    let remote_branches = list_remote_branches(
        &git,
        &ListRemoteBranchesRequest {
            url: bare_url.clone(),
            ssh_key_path: None,
        },
        None,
    )
    .await
    .expect("ls-remote branches");
    assert_eq!(remote_branches.default_branch.as_deref(), Some("main"));
    assert_eq!(remote_branches.branches.len(), 2);
    assert_eq!(remote_branches.branches[0].name, "main");
    assert!(remote_branches.branches[0].is_default);
    assert_eq!(remote_branches.branches[1].name, "develop");

    // 3. Test `detect_clone_project_roots` via `git ls-tree` + registered EngineAdapters
    let adapter_registry = AdapterRegistry::with_defaults();
    let roots = detect_clone_project_roots(
        &git,
        &adapter_registry,
        &DetectProjectRootsRequest {
            url: bare_url.clone(),
            branch: Some("main".to_string()),
            ssh_key_path: None,
            repo_name: Some("StarShipRepo".to_string()),
        },
        None,
    )
    .await
    .expect("detect project roots");
    assert!(roots.inspected_file_count >= 3);
    assert_eq!(roots.candidates.len(), 2);
    assert_eq!(roots.candidates[0].adapter_id, UNREAL_ADAPTER_ID);
    assert_eq!(roots.candidates[0].project_name, "StarShip");
    assert_eq!(roots.candidates[0].project_root, "Game");
    assert_eq!(
        roots.candidates[0].project_file.as_deref(),
        Some("Game/StarShip.uproject")
    );
    assert!(roots.candidates[0].is_recommended);
    assert_eq!(roots.candidates[1].adapter_id, GENERIC_ADAPTER_ID);
    assert_eq!(roots.candidates[1].project_root, ".");
    assert!(!roots.candidates[1].is_recommended);

    // 3b. Empty bare repository gracefully returns Generic repo root candidate
    let empty_bare = TempDir::new().unwrap();
    git_ok(&git, empty_bare.path(), "init", &["--bare", "-b", "main"]).await;
    let empty_roots = detect_clone_project_roots(
        &git,
        &adapter_registry,
        &DetectProjectRootsRequest {
            url: empty_bare.path().display().to_string(),
            branch: None,
            ssh_key_path: None,
            repo_name: Some("EmptyRepo".to_string()),
        },
        None,
    )
    .await
    .expect("empty bare repo root detection should succeed");
    assert_eq!(empty_roots.branch, None);
    assert_eq!(empty_roots.inspected_file_count, 0);
    assert_eq!(empty_roots.candidates.len(), 1);
    assert_eq!(empty_roots.candidates[0].adapter_id, GENERIC_ADAPTER_ID);
    assert!(empty_roots.candidates[0].is_recommended);

    // 4. Test `clone_repository` with progress events, repo-local identity, and DesktopServices registration
    let dest_parent = TempDir::new().unwrap();
    let dest_dir = dest_parent.path().join("StarShipClone");
    let clone_manager = Arc::new(CloneManager::new());
    let captured_events = Arc::new(Mutex::new(Vec::<CloneProgressEvent>::new()));
    let sink: CloneProgressSink = {
        let cap = Arc::clone(&captured_events);
        Arc::new(move |ev| cap.lock().unwrap().push(ev))
    };

    let clone_res = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: Some("test-clone-1".to_string()),
            url: bare_url.clone(),
            destination_dir: dest_dir.display().to_string(),
            branch: Some("develop".to_string()),
            user_name: Some("Clone Tester".to_string()),
            user_email: Some("clone@gitquay.local".to_string()),
            ssh_key_path: None,
            depth: None,
            adapter_id: Some(UNREAL_ADAPTER_ID.to_string()),
            project_file: Some("Game/StarShip.uproject".to_string()),
            register_project: false,
        },
        Some(sink),
    )
    .await
    .expect("clone should succeed");

    assert_eq!(clone_res.clone_id, "test-clone-1");
    assert_eq!(clone_res.branch.as_deref(), Some("develop"));
    assert!(dest_dir.join("develop.txt").is_file());
    assert_eq!(clone_manager.active_count(), 0);

    // Verify repo-local user.name and user.email were written to `.git/config`
    let local_name = git_ok(&git, &dest_dir, "config", &["--local", "--get", "user.name"]).await;
    let local_email = git_ok(&git, &dest_dir, "config", &["--local", "--get", "user.email"]).await;
    assert_eq!(local_name.trim(), "Clone Tester");
    assert_eq!(local_email.trim(), "clone@gitquay.local");

    // Verify lifecycle progress events were emitted
    let events = captured_events.lock().unwrap().clone();
    assert!(events.iter().any(|e| e.stage == CloneStage::Preparing));
    assert!(events.iter().any(|e| e.stage == CloneStage::Cloning));
    assert!(events.iter().any(|e| e.stage == CloneStage::Completed));

    // Verify non-empty destination directory is refused
    let non_empty_err = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: bare_url.clone(),
            destination_dir: dest_dir.display().to_string(),
            branch: None,
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect_err("non-empty destination must fail");
    assert_eq!(non_empty_err.category, ErrorCategory::InvalidInput);

    // Verify DesktopServices::register_cloned_project registers and opens the cloned project
    let app_cfg_temp = TempDir::new().unwrap();
    let cfg_paths = ConfigPaths::from_base_dir(app_cfg_temp.path());
    let mut plugin_cfg = UePluginServiceConfig::ephemeral(false);
    plugin_cfg.tcp.ipc_file_path = Some(cfg_paths.ipc_file());
    let services = DesktopServices::start_with_config(cfg_paths.clone(), plugin_cfg)
        .await
        .expect("start desktop services");
    let project_id = services
        .register_cloned_project(&dest_dir, clone_res.detected_project.as_ref())
        .await
        .expect("register cloned project");
    let reg = load_projects_registry(cfg_paths.app_dir()).expect("load registry");
    let entry = reg.get(&project_id).expect("project must be registered");
    assert_eq!(entry.adapter_id, UNREAL_ADAPTER_ID);
    assert!(services.project_manager.get_project(&project_id).await.is_some());
    services.shutdown().await;
}

#[tokio::test]
async fn clone_cancellation_terminates_process_tree_and_cleans_partial_directory() {
    let git = test_git().await;

    // Create a bare remote with enough objects/files or use an upload-pack hook / wrapper to
    // pause long enough to exercise deterministic in-flight cancellation.
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let work_dir = init_repo_with_commit(&git, "main").await;
    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work_dir.path(), "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work_dir.path(), "push", &["-u", "origin", "main"]).await;

    // Create a cross-platform slow Git wrapper that writes a real partial checkout into the
    // last CLI argument (the staging target directory), emits a progress line on stderr, and
    // sleeps so cancellation deterministically tests BOTH process-tree termination and removal
    // of partial checkout artifacts without touching unrelated files.
    let script_dir = TempDir::new().unwrap();
    #[cfg(target_os = "windows")]
    let slow_git = {
        let p = script_dir.path().join("slow-git.cmd");
        let content = concat!(
            "@echo off\r\n",
            "set \"TARGET=\"\r\n",
            ":loop\r\n",
            "if \"%~1\"==\"\" goto done\r\n",
            "set \"TARGET=%~1\"\r\n",
            "shift\r\n",
            "goto loop\r\n",
            ":done\r\n",
            "if not \"%TARGET%\"==\"\" (\r\n",
            "  if not exist \"%TARGET%\\.git\" mkdir \"%TARGET%\\.git\"\r\n",
            "  echo partial>\"%TARGET%\\partial.txt\"\r\n",
            ")\r\n",
            "echo Receiving objects:  25%% (25/100) 1>&2\r\n",
            "ping -n 30 127.0.0.1 >nul\r\n",
            "exit /b 0\r\n",
        );
        fs::write(&p, content).unwrap();
        p
    };
    #[cfg(not(target_os = "windows"))]
    let slow_git = {
        use std::os::unix::fs::PermissionsExt;
        let p = script_dir.path().join("slow-git.sh");
        let content = concat!(
            "#!/bin/sh\n",
            "TARGET=\"\"\n",
            "for arg in \"$@\"; do TARGET=\"$arg\"; done\n",
            "if [ -n \"$TARGET\" ]; then\n",
            "  mkdir -p \"$TARGET/.git\"\n",
            "  echo partial > \"$TARGET/partial.txt\"\n",
            "fi\n",
            "echo 'Receiving objects:  25% (25/100)' >&2\n",
            "sleep 30\n",
            "exit 0\n",
        );
        fs::write(&p, content).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    };

    let slow_runner = GitRunner::new(&slow_git);
    let adapter_registry = AdapterRegistry::with_defaults();
    let clone_manager = Arc::new(CloneManager::new());

    let dest_parent = TempDir::new().unwrap();
    let dest_dir = dest_parent.path().join("CancelledClone");
    let captured_events = Arc::new(Mutex::new(Vec::<CloneProgressEvent>::new()));
    let (progress_seen_tx, progress_seen_rx) = oneshot::channel::<()>();
    let progress_tx = Arc::new(Mutex::new(Some(progress_seen_tx)));

    let sink: CloneProgressSink = {
        let cap = Arc::clone(&captured_events);
        let ptx = Arc::clone(&progress_tx);
        Arc::new(move |ev| {
            let has_progress = ev.progress.is_some();
            cap.lock().unwrap().push(ev);
            if has_progress {
                if let Some(tx) = ptx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        })
    };

    let cm_for_cancel = Arc::clone(&clone_manager);
    let parent_for_check = dest_parent.path().to_path_buf();
    let cancel_task = tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(5), progress_seen_rx).await;
        // Verify the slow wrapper actually created a partial checkout inside the owned staging dir.
        let saw_partial = fs::read_dir(&parent_for_check)
            .unwrap()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".gitquay-clone-")
                    && e.path().join("partial.txt").is_file()
            });
        let cancel_res = cancel_clone(&cm_for_cancel, "cancel-test-id");
        (saw_partial, cancel_res)
    });

    let err = clone_repository(
        &slow_runner,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: Some("cancel-test-id".to_string()),
            url: bare_url,
            destination_dir: dest_dir.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        Some(sink),
    )
    .await
    .expect_err("cancelled clone must return Cancelled error");

    let (saw_partial, cancel_res) = cancel_task.await.unwrap();
    assert!(
        saw_partial,
        "partial checkout files must have been created before cancellation"
    );
    assert!(cancel_res.cancelled);
    assert_eq!(err.category, ErrorCategory::Cancelled);
    assert_eq!(clone_manager.active_count(), 0);
    assert!(
        !dest_dir.exists(),
        "destination directory must not exist after cancellation"
    );
    let remaining_staging: Vec<_> = fs::read_dir(dest_parent.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".gitquay-clone-")
        })
        .collect();
    assert!(
        remaining_staging.is_empty(),
        "partial staging checkout must be completely cleaned up after cancellation"
    );

    let events = captured_events.lock().unwrap().clone();
    assert!(events
        .iter()
        .any(|e| e.progress.as_ref().and_then(|p| p.percent) == Some(25)));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e.stage,
                CloneStage::Completed | CloneStage::Cancelled | CloneStage::Failed
            ))
            .count(),
        1
    );
    assert!(events.iter().any(|e| e.stage == CloneStage::Cancelled));
}

// ---------------------------------------------------------------------------
// 3. Standard Git LFS Locks & Auto-Unlock Integration Tests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MockLockRecord {
    id: String,
    path: String,
    owner: String,
    locked_at: String,
    is_ours: bool,
}

#[derive(Default)]
struct MockLfsState {
    next_id: u64,
    locks: Vec<MockLockRecord>,
}

struct MockLfsServer {
    base_url: String,
    state: Arc<Mutex<MockLfsState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockLfsServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock lfs server");
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(MockLfsState {
            next_id: 1,
            locks: Vec::new(),
        }));
        let state_bg = Arc::clone(&state);
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((stream, _)) = accept_res else { break };
                        let st = Arc::clone(&state_bg);
                        tokio::spawn(async move {
                            handle_lfs_http_connection(stream, st).await;
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            state,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    fn seed_foreign_lock(&self, path: &str, owner: &str) -> String {
        let mut st = self.state.lock().unwrap();
        let id = st.next_id.to_string();
        st.next_id += 1;
        st.locks.push(MockLockRecord {
            id: id.clone(),
            path: path.to_string(),
            owner: owner.to_string(),
            locked_at: "2026-12-08T12:00:00Z".to_string(),
            is_ours: false,
        });
        id
    }

    fn current_locked_paths(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .locks
            .iter()
            .map(|l| l.path.clone())
            .collect()
    }
}

impl Drop for MockLfsServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_lfs_http_connection(mut stream: TcpStream, state: Arc<Mutex<MockLfsState>>) {
    // Read HTTP headers + body cleanly (supports Content-Length).
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let Ok(n) = stream.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut header_lines = header_str.lines();
    let request_line = header_lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let (path_only, query_str) = raw_target
        .split_once('?')
        .map(|(p, q)| (p, Some(q)))
        .unwrap_or((raw_target, None));

    let mut content_length: usize = 0;
    for line in header_lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    while buf.len() < header_end + content_length {
        let Ok(n) = stream.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_bytes = &buf[header_end..(header_end + content_length).min(buf.len())];
    let body_json: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);

    let (status_line, resp_body) = match (method, path_only) {
        ("GET", "/locks") => {
            let mut filter_path: Option<String> = None;
            let mut filter_id: Option<String> = None;
            if let Some(q) = query_str {
                for pair in q.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        let decoded = percent_decode(v);
                        if k == "path" {
                            filter_path = Some(decoded);
                        } else if k == "id" {
                            filter_id = Some(decoded);
                        }
                    }
                }
            }
            let st = state.lock().unwrap();
            let locks: Vec<Value> = st
                .locks
                .iter()
                .filter(|l| {
                    filter_path.as_deref().is_none_or(|p| l.path == p)
                        && filter_id.as_deref().is_none_or(|id| l.id == id)
                })
                .map(lock_record_to_json)
                .collect();
            ("200 OK", json!({ "locks": locks }))
        }
        ("POST", "/locks/verify") => {
            let st = state.lock().unwrap();
            let ours: Vec<Value> = st
                .locks
                .iter()
                .filter(|l| l.is_ours)
                .map(lock_record_to_json)
                .collect();
            let theirs: Vec<Value> = st
                .locks
                .iter()
                .filter(|l| !l.is_ours)
                .map(lock_record_to_json)
                .collect();
            ("200 OK", json!({ "ours": ours, "theirs": theirs }))
        }
        ("POST", "/locks") => {
            let req_path = body_json
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut st = state.lock().unwrap();
            if let Some(existing) = st.locks.iter().find(|l| l.path == req_path) {
                (
                    "409 Conflict",
                    json!({
                        "lock": lock_record_to_json(existing),
                        "message": "lock already created"
                    }),
                )
            } else {
                let id = st.next_id.to_string();
                st.next_id += 1;
                let rec = MockLockRecord {
                    id,
                    path: req_path,
                    owner: "GitQuay Test".to_string(),
                    locked_at: "2026-12-08T12:05:00Z".to_string(),
                    is_ours: true,
                };
                let lock_val = lock_record_to_json(&rec);
                st.locks.push(rec);
                ("201 Created", json!({ "lock": lock_val }))
            }
        }
        ("POST", p) if p.starts_with("/locks/") && p.ends_with("/unlock") => {
            let id = p
                .trim_start_matches("/locks/")
                .trim_end_matches("/unlock");
            let force = body_json
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut st = state.lock().unwrap();
            if let Some(idx) = st.locks.iter().position(|l| l.id == id) {
                if !st.locks[idx].is_ours && !force {
                    (
                        "403 Forbidden",
                        json!({ "message": "cannot unlock file locked by another user without force" }),
                    )
                } else {
                    let removed = st.locks.remove(idx);
                    ("200 OK", json!({ "lock": lock_record_to_json(&removed) }))
                }
            } else {
                ("404 Not Found", json!({ "message": "lock not found" }))
            }
        }
        _ => ("404 Not Found", json!({ "message": "not found" })),
    };

    let payload = serde_json::to_vec(&resp_body).unwrap();
    let header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/vnd.git-lfs+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(&payload).await;
    let _ = stream.shutdown().await;
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn lock_record_to_json(rec: &MockLockRecord) -> Value {
    json!({
        "id": rec.id,
        "path": rec.path,
        "owner": { "name": rec.owner },
        "locked_at": rec.locked_at
    })
}

async fn has_git_lfs(git: &GitRunner) -> bool {
    git.run(GitCommand::new("lfs").arg("version")).await.is_ok()
}

#[tokio::test]
async fn standard_git_lfs_locks_list_lock_unlock_and_auto_unlock_on_commit_push_revert() {
    let git = test_git().await;
    if !has_git_lfs(&git).await {
        eprintln!("Skipping real git-lfs integration test: git-lfs is not installed");
        return;
    }

    let server = MockLfsServer::start().await;

    // Set up bare remote + local clone configured with repo-local `lfs.url` -> mock HTTP server.
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let bare_url = bare_dir.path().display().to_string();

    let work_dir = init_repo_with_commit(&git, "main").await;
    let repo = work_dir.path();
    fs::create_dir_all(repo.join("Content")).unwrap();
    fs::write(repo.join("Content/Hero.uasset"), b"HERO_V1").unwrap();
    fs::write(repo.join("Content/Map.umap"), b"MAP_V1").unwrap();
    fs::write(repo.join("Content/Other.uasset"), b"OTHER_V1").unwrap();
    fs::write(
        repo.join("gitquay.json"),
        r#"{
            "version": 1,
            "lfsLocks": {
                "enabled": true,
                "unlockOnCommit": true,
                "unlockOnRevert": true
            }
        }"#,
    )
    .unwrap();
    git_ok(&git, repo, "add", &["-A"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add assets and gitquay.json"]).await;
    git_ok(&git, repo, "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, repo, "push", &["-u", "origin", "main"]).await;

    // Point ONLY this temp repo's `lfs.url` to our local HTTP mock server.
    git_ok(&git, repo, "config", &["--local", "lfs.url", &server.base_url]).await;

    // Seed one foreign lock owned by another user (`Bob`)
    let bob_lock_id = server.seed_foreign_lock("Content/Other.uasset", "Bob");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-lfs", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Lock two files via `lock_lfs_files`
    let lock_res = lock_lfs_files(
        &ctx,
        &LfsLockFilesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec![
                "Content/Hero.uasset".to_string(),
                "Content/Map.umap".to_string(),
            ],
            remote: None,
        },
    )
    .await
    .expect("lock_lfs_files should succeed");
    assert_eq!(lock_res.locked.len(), 2);
    assert!(lock_res.failed.is_empty());

    // 2. List locks via `list_lfs_locks` (`verify: false` and `verify: true`)
    let listed = list_lfs_locks(
        &ctx,
        &ListLfsLocksRequest {
            project_id: "p-lfs".to_string(),
            remote: None,
            verify: false,
            local_only: false,
            cached_only: false,
        },
    )
    .await
    .expect("list_lfs_locks plain");
    assert_eq!(listed.total_count, 3);
    assert!(listed.policy.enabled);
    assert!(listed.policy.auto_unlock_on_commit);
    assert!(listed.policy.auto_unlock_on_revert);

    let verified = list_lfs_locks(
        &ctx,
        &ListLfsLocksRequest {
            project_id: "p-lfs".to_string(),
            remote: None,
            verify: true,
            local_only: false,
            cached_only: false,
        },
    )
    .await
    .expect("list_lfs_locks verify");
    assert!(verified.verified);
    let hero_lock = verified
        .locks
        .iter()
        .find(|l| l.path == "Content/Hero.uasset")
        .unwrap();
    let bob_lock = verified
        .locks
        .iter()
        .find(|l| l.path == "Content/Other.uasset")
        .unwrap();
    assert_eq!(hero_lock.is_mine, Some(true));
    assert_eq!(bob_lock.is_mine, Some(false));
    assert_eq!(bob_lock.owner.as_deref(), Some("Bob"));

    // 3. Auto-unlock on `commit_only`: modify & commit Hero.uasset -> automatically unlocked;
    //    Map.umap (not committed) stays locked!
    fs::write(repo.join("Content/Hero.uasset"), b"HERO_V2").unwrap();
    let commit_res = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-lfs".to_string(),
            message: "Update Hero asset".to_string(),
            paths: Some(vec!["Content/Hero.uasset".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None, // driven by gitquay.json `unlockOnCommit: true`
        },
    )
    .await
    .expect("commit_only should succeed and auto-unlock Hero.uasset");
    assert!(
        commit_res.lfs_unlock_warnings.is_empty(),
        "unexpected lfs unlock warnings: {:?}",
        commit_res.lfs_unlock_warnings
    );
    assert_eq!(
        commit_res.unlocked_lfs_paths,
        vec!["Content/Hero.uasset".to_string()]
    );
    assert!(!server
        .current_locked_paths()
        .contains(&"Content/Hero.uasset".to_string()));
    assert!(server
        .current_locked_paths()
        .contains(&"Content/Map.umap".to_string()));

    // 4. Auto-unlock on `revert_local_changes`: modify Map.umap, then safe-revert it -> restored & unlocked!
    fs::write(repo.join("Content/Map.umap"), b"MAP_DIRTY").unwrap();
    let revert_res = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec!["Content/Map.umap".to_string()],
            confirmed: true,
            allow_while_editor_running: true,
            auto_unlock_lfs: None, // driven by gitquay.json `unlockOnRevert: true`
        },
    )
    .await
    .expect("revert should succeed and auto-unlock Map.umap");
    assert_eq!(
        revert_res.unlocked_lfs_paths,
        vec!["Content/Map.umap".to_string()]
    );
    assert_eq!(fs::read(repo.join("Content/Map.umap")).unwrap(), b"MAP_V1");
    assert!(!server
        .current_locked_paths()
        .contains(&"Content/Map.umap".to_string()));

    // 5. Re-lock Hero.uasset, test `commit_and_push` succeeding auto-unlocks Hero.uasset.
    lock_lfs_files(
        &ctx,
        &LfsLockFilesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec!["Content/Hero.uasset".to_string()],
            remote: None,
        },
    )
    .await
    .expect("re-lock Hero.uasset for commit_and_push");

    fs::write(repo.join("Content/Hero.uasset"), b"HERO_V2_5").unwrap();
    let cap_ok = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-lfs".to_string(),
            message: "Hero v2.5".to_string(),
            paths: Some(vec!["Content/Hero.uasset".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None, // driven by gitquay.json `unlockOnCommit: true`
        },
    )
    .await
    .expect("commit_and_push should succeed and auto-unlock Hero.uasset");
    assert_eq!(
        cap_ok.commit.unlocked_lfs_paths,
        vec!["Content/Hero.uasset".to_string()]
    );
    assert!(!server
        .current_locked_paths()
        .contains(&"Content/Hero.uasset".to_string()));

    // 5b. Re-lock Hero.uasset, advance remote so push is rejected (non-FF) -> lock must stay held!
    lock_lfs_files(
        &ctx,
        &LfsLockFilesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec!["Content/Hero.uasset".to_string()],
            remote: None,
        },
    )
    .await
    .expect("re-lock Hero.uasset");

    // Advance remote via a second clone so our push is rejected (non-FF) -> lock must stay held!
    let other_clone_dir = TempDir::new().unwrap();
    git_ok(
        &git,
        other_clone_dir.path(),
        "clone",
        &["--branch", "main", &bare_url, "."],
    )
    .await;
    git_ok(
        &git,
        other_clone_dir.path(),
        "config",
        &["--local", "user.name", "Bob"],
    )
    .await;
    git_ok(
        &git,
        other_clone_dir.path(),
        "config",
        &["--local", "user.email", "bob@gitquay.local"],
    )
    .await;
    fs::write(other_clone_dir.path().join("remote_change.txt"), "remote\n").unwrap();
    git_ok(&git, other_clone_dir.path(), "add", &["remote_change.txt"]).await;
    git_ok(&git, other_clone_dir.path(), "commit", &["-m", "Remote advance"]).await;
    git_ok(&git, other_clone_dir.path(), "push", &["origin", "main"]).await;

    fs::write(repo.join("Content/Hero.uasset"), b"HERO_V3").unwrap();
    let rejected = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-lfs".to_string(),
            message: "Hero v3".to_string(),
            paths: Some(vec!["Content/Hero.uasset".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: Some(true),
        },
    )
    .await
    .expect_err("non-FF push should fail");
    assert_eq!(rejected.category, ErrorCategory::GitPushRejected);
    assert!(
        server
            .current_locked_paths()
            .contains(&"Content/Hero.uasset".to_string()),
        "LFS lock must remain held when commit_and_push fails during push"
    );

    // 6. Test explicit `unlock_lfs_files`:
    //    - Dirty file without force fails with structured InvalidInput error; force succeeds.
    //    - Foreign lock by ID without force fails; force succeeds.
    fs::write(repo.join("Content/Hero.uasset"), b"HERO_DIRTY_AFTER_COMMIT").unwrap();
    let dirty_unlock_err = unlock_lfs_files(
        &ctx,
        &LfsUnlockFilesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec!["Content/Hero.uasset".to_string()],
            ids: Vec::new(),
            force: false,
            remote: None,
        },
    )
    .await
    .expect_err("dirty file unlock without force must fail");
    assert_eq!(dirty_unlock_err.category, ErrorCategory::InvalidInput);

    let force_unlock = unlock_lfs_files(
        &ctx,
        &LfsUnlockFilesRequest {
            project_id: "p-lfs".to_string(),
            paths: vec!["Content/Hero.uasset".to_string()],
            ids: vec![bob_lock_id.clone()],
            force: true,
            remote: None,
        },
    )
    .await
    .expect("force unlock should succeed for both dirty path and foreign ID");
    assert_eq!(
        force_unlock.unlocked_paths,
        vec!["Content/Hero.uasset".to_string()]
    );
    assert_eq!(force_unlock.unlocked_ids, vec![bob_lock_id]);
    assert!(force_unlock.forced);
    assert!(server.current_locked_paths().is_empty());

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}


// ---------------------------------------------------------------------------
// 4. Review-Driven Regression Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn clone_same_destination_concurrency_explicit_adapter_and_registration_recovery() {
    let git = test_git().await;

    // Build a bare Unreal repository.
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let work_dir = init_repo_with_commit(&git, "main").await;
    fs::write(
        work_dir.path().join("Galaxy.uproject"),
        r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#,
    )
    .unwrap();
    git_ok(&git, work_dir.path(), "add", &["Galaxy.uproject"]).await;
    git_ok(&git, work_dir.path(), "commit", &["-m", "Add Galaxy.uproject"]).await;
    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work_dir.path(), "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work_dir.path(), "push", &["-u", "origin", "main"]).await;

    let adapter_registry = AdapterRegistry::with_defaults();
    let clone_manager = Arc::new(CloneManager::new());
    let dest_root = TempDir::new().unwrap();

    // 1. Embedded credentials in HTTPS URL are rejected before invoking Git and never echoed.
    let cred_err = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: "https://alice:TopSecret99@github.com/org/repo.git".to_string(),
            destination_dir: dest_root.path().join("cred-test").display().to_string(),
            branch: None,
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect_err("embedded password URL must be rejected");
    assert_eq!(cred_err.category, ErrorCategory::InvalidInput);
    assert!(!cred_err.message.contains("TopSecret99"));

    // 2. Pre-clone identity validation rejects control chars before creating any directory.
    let bad_id_dest = dest_root.path().join("bad-identity");
    let bad_id_err = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: bare_url.clone(),
            destination_dir: bad_id_dest.display().to_string(),
            branch: None,
            user_name: Some("Bad\nName".to_string()),
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect_err("control char in user_name must fail upfront");
    assert_eq!(bad_id_err.category, ErrorCategory::InvalidInput);
    assert!(!bad_id_dest.exists());

    // 3. Same-destination concurrency: reserve the destination via CloneManager, assert a second
    //    concurrent clone to the same folder is immediately rejected without touching files.
    let shared_dest = dest_root.path().join("SharedTarget");
    fs::create_dir_all(&shared_dest).unwrap();
    let (_held_id, _held_tok, held_guard) = clone_manager
        .register(Some("holder-1"), &shared_dest)
        .expect("initial reservation");
    let dup_dest_err = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: Some("loser-2".to_string()),
            url: bare_url.clone(),
            destination_dir: shared_dest.display().to_string(),
            branch: None,
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect_err("concurrent clone to reserved destination must be rejected");
    assert_eq!(dup_dest_err.stage, "clone.destination_in_use");
    drop(held_guard);

    // 4. Selecting Generic repo-root candidate in an Unreal repository honors `adapter_id: "generic"`
    //    instead of hijacking it with UnrealAdapter.
    let generic_dest = dest_root.path().join("GenericChoice");
    let generic_res = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: bare_url.clone(),
            destination_dir: generic_dest.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: Some(GENERIC_ADAPTER_ID.to_string()),
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect("explicit generic adapter selection should succeed");
    let detected_generic = generic_res
        .detected_project
        .as_ref()
        .expect("detected project");
    assert_eq!(detected_generic.adapter_id, GENERIC_ADAPTER_ID);
    assert_eq!(detected_generic.project_file, None);

    // 5. Missing explicit descriptor returns structured error AND emits terminal Failed event
    //    (never silently falls back to auto-detection and never leaves destination populated).
    let missing_pf_dest = dest_root.path().join("MissingDescriptor");
    let missing_events = Arc::new(Mutex::new(Vec::<CloneProgressEvent>::new()));
    let missing_sink: CloneProgressSink = {
        let evs = Arc::clone(&missing_events);
        Arc::new(move |ev| evs.lock().unwrap().push(ev))
    };
    let missing_pf_err = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: bare_url.clone(),
            destination_dir: missing_pf_dest.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: Some(UNREAL_ADAPTER_ID.to_string()),
            project_file: Some("DoesNotExist.uproject".to_string()),
            register_project: false,
        },
        Some(missing_sink),
    )
    .await
    .expect_err("missing explicit descriptor must fail");
    assert_eq!(missing_pf_err.stage, "clone.project_file_missing");
    assert!(!missing_pf_dest.exists());
    let miss_evs = missing_events.lock().unwrap().clone();
    assert!(!miss_evs.iter().any(|e| e.stage == CloneStage::Completed));
    assert_eq!(
        miss_evs
            .iter()
            .filter(|e| e.stage == CloneStage::Failed)
            .count(),
        1
    );

    // 6. Registration failure after publish emits ONE terminal Failed event (never Completed),
    //    preserves the cloned checkout on disk, and surfaces its path in the error for recovery.
    let app_cfg_temp = TempDir::new().unwrap();
    let cfg_paths = ConfigPaths::from_base_dir(app_cfg_temp.path());
    let mut plugin_cfg = UePluginServiceConfig::ephemeral(false);
    plugin_cfg.tcp.ipc_file_path = Some(cfg_paths.ipc_file());
    let services = Arc::new(
        DesktopServices::start_with_config(cfg_paths.clone(), plugin_cfg)
            .await
            .expect("start desktop services"),
    );
    // Corrupt `projects.json` so registration fails AFTER the clone is published.
    fs::create_dir_all(cfg_paths.app_dir()).unwrap();
    fs::write(cfg_paths.projects_file(), b"{ corrupt json !!!").unwrap();

    let reg_fail_dest = dest_root.path().join("RegFailClone");
    let reg_events = Arc::new(Mutex::new(Vec::<CloneProgressEvent>::new()));
    let reg_sink: CloneProgressSink = {
        let evs = Arc::clone(&reg_events);
        Arc::new(move |ev| evs.lock().unwrap().push(ev))
    };
    let reg_err = services
        .clone_repository_with_registration(
            &CloneRepositoryRequest {
                clone_id: None,
                url: bare_url,
                destination_dir: reg_fail_dest.display().to_string(),
                branch: Some("main".to_string()),
                user_name: None,
                user_email: None,
                ssh_key_path: None,
                depth: None,
                adapter_id: None,
                project_file: None,
                register_project: true,
            },
            Some(reg_sink),
        )
        .await
        .expect_err("corrupt projects.json must fail registration");
    assert_eq!(reg_err.stage, "clone.register_project");
    assert!(reg_err.message.contains(&reg_fail_dest.display().to_string()));
    assert_eq!(
        reg_err.technical.file_path.as_deref(),
        Some(reg_fail_dest.display().to_string().as_str())
    );
    assert!(
        reg_fail_dest.join("Galaxy.uproject").is_file(),
        "cloned checkout must remain intact so the user can recover without recloning"
    );
    let r_evs = reg_events.lock().unwrap().clone();
    assert!(!r_evs.iter().any(|e| e.stage == CloneStage::Completed));
    assert_eq!(
        r_evs
            .iter()
            .filter(|e| e.stage == CloneStage::Failed)
            .count(),
        1
    );
    services.shutdown().await;
}

#[tokio::test]
async fn ssh_key_overwrite_safety_metadata_rejection_and_concurrent_ssh_config_updates() {
    use crate::workflows::clone_wizard::generate_ssh_key_in_dir_with_keygen;

    let temp_ssh = TempDir::new().expect("temp ssh dir");
    let ssh_dir = temp_ssh.path();

    // 1. Metadata filenames (`config`, `authorized_keys`, `known_hosts`) must be rejected.
    for forbidden in ["config", "authorized_keys", "known_hosts", "id_ed25519.pub"] {
        let err = generate_ssh_key_in_dir(
            ssh_dir,
            &GenerateSshKeyRequest {
                key_name: Some(forbidden.to_string()),
                comment: None,
                overwrite: true,
                configure_host: None,
                port: None,
                user: None,
            },
        )
        .await
        .expect_err("metadata filename must be rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    // 2. Overwrite failure (missing or failing ssh-keygen) MUST preserve existing keypair intact!
    let priv_path = ssh_dir.join("id_ed25519");
    let pub_path = ssh_dir.join("id_ed25519.pub");
    fs::write(&priv_path, "ORIGINAL_PRIVATE_KEY").unwrap();
    fs::write(&pub_path, "ssh-ed25519 AAAAC3ORIGINAL orig@host").unwrap();

    let missing_bin = ssh_dir.join("nonexistent-ssh-keygen");
    let missing_err = generate_ssh_key_in_dir_with_keygen(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("id_ed25519".to_string()),
            comment: None,
            overwrite: true,
            configure_host: None,
            port: None,
            user: None,
        },
        Some(&missing_bin),
    )
    .await
    .expect_err("missing ssh-keygen must fail");
    assert_eq!(missing_err.category, ErrorCategory::Platform);
    assert_eq!(fs::read_to_string(&priv_path).unwrap(), "ORIGINAL_PRIVATE_KEY");
    assert_eq!(
        fs::read_to_string(&pub_path).unwrap(),
        "ssh-ed25519 AAAAC3ORIGINAL orig@host"
    );

    // 3. Non-destructive IdentityFile preservation vs explicit replacement.
    let r1 = setup_ssh_config_host_in_dir(
        ssh_dir,
        &SetupSshConfigRequest {
            host: "github.com".to_string(),
            identity_file: ssh_dir.join("id_first").display().to_string(),
            user: Some("git".to_string()),
            port: None,
            host_alias: None,
            identities_only: true,
            replace_existing_identity: false,
        },
    )
    .expect("first host setup");
    assert_eq!(r1.status, SshConfigUpdateStatus::Created);

    let r2 = setup_ssh_config_host_in_dir(
        ssh_dir,
        &SetupSshConfigRequest {
            host: "github.com".to_string(),
            identity_file: ssh_dir.join("id_second").display().to_string(),
            user: Some("git".to_string()),
            port: None,
            host_alias: None,
            identities_only: true,
            replace_existing_identity: false,
        },
    )
    .expect("second identity appended non-destructively");
    assert_eq!(r2.status, SshConfigUpdateStatus::Updated);
    let cfg_both = fs::read_to_string(ssh_dir.join("config")).unwrap();
    assert!(cfg_both.contains("IdentityFile ~/.ssh/id_first"));
    assert!(cfg_both.contains("IdentityFile ~/.ssh/id_second"));

    // 4. Concurrent ~/.ssh/config updates must serialize and preserve EVERY host entry.
    let mut handles = Vec::new();
    for i in 0..8 {
        let dir_owned = ssh_dir.to_path_buf();
        handles.push(tokio::task::spawn_blocking(move || {
            setup_ssh_config_host_in_dir(
                &dir_owned,
                &SetupSshConfigRequest {
                    host: format!("git-{i}.example.com"),
                    identity_file: dir_owned.join(format!("id_key_{i}")).display().to_string(),
                    user: Some("git".to_string()),
                    port: None,
                    host_alias: None,
                    identities_only: true,
                    replace_existing_identity: false,
                },
            )
            .expect("concurrent ssh config setup should succeed")
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let final_cfg = fs::read_to_string(ssh_dir.join("config")).unwrap();
    assert!(final_cfg.contains("Host github.com"));
    for i in 0..8 {
        assert!(
            final_cfg.contains(&format!("Host git-{i}.example.com")),
            "concurrent host entry git-{i}.example.com must not be lost"
        );
    }
}

#[tokio::test]
async fn history_and_review_reject_shallow_clone_boundaries_accurately() {
    let git = test_git().await;

    // Create a 3-commit repository and push to a bare remote.
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let work_dir = init_repo_with_commit(&git, "main").await;
    let work = work_dir.path();

    fs::write(work.join("c2.txt"), "commit 2\n").unwrap();
    git_ok(&git, work, "add", &["c2.txt"]).await;
    git_ok(&git, work, "commit", &["-m", "Commit 2"]).await;

    fs::write(work.join("c3.txt"), "commit 3\n").unwrap();
    git_ok(&git, work, "add", &["c3.txt"]).await;
    git_ok(&git, work, "commit", &["-m", "Commit 3"]).await;

    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work, "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work, "push", &["-u", "origin", "main"]).await;

    // Use `file://` URL so Git honors `--depth=1` and `--depth=2` for local clones.
    let file_url = format!(
        "file:///{}",
        bare_dir
            .path()
            .display()
            .to_string()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    let adapter_registry = AdapterRegistry::with_defaults();
    let clone_manager = Arc::new(CloneManager::new());

    // 1. Shallow clone with depth=1: tip commit is a shallow boundary, NOT a root commit!
    let d1_parent = TempDir::new().unwrap();
    let d1_dir = d1_parent.path().join("shallow1");
    clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: file_url.clone(),
            destination_dir: d1_dir.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: Some(1),
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect("depth=1 clone should succeed");

    let d1_head = git_ok(&git, &d1_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    let mgr1 = ProjectManager::new();
    let h1 = open_test_handle(&mgr1, "p-sh1", &d1_dir, git.clone()).await;
    let ctx1 = WorkflowContext::new(
        h1,
        ProjectContext::new(&d1_dir),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    let details_err = get_commit_details(
        &ctx1,
        &CommitDetailsRequest {
            project_id: "p-sh1".to_string(),
            commit: d1_head.clone(),
        },
    )
    .await
    .expect_err("depth=1 shallow tip must not be falsely treated as root commit");
    assert_eq!(details_err.stage, "history.commit.shallow_boundary");

    let review_err = get_code_review_diff(
        &ctx1,
        &CodeReviewRangeRequest {
            project_id: "p-sh1".to_string(),
            branch: Some("main".to_string()),
            oldest_commit: d1_head.clone(),
            newest_commit: d1_head,
        },
    )
    .await
    .expect_err("depth=1 shallow tip review must report shallow boundary");
    assert_eq!(review_err.stage, "review.range.shallow_boundary");
    mgr1.shutdown_all().await;

    // 2. Shallow clone with depth=2: tip commit C3 succeeds (parent C2 is present), while boundary C2 fails.
    let d2_parent = TempDir::new().unwrap();
    let d2_dir = d2_parent.path().join("shallow2");
    clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: file_url,
            destination_dir: d2_dir.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: Some(2),
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect("depth=2 clone should succeed");

    let mgr2 = ProjectManager::new();
    let h2 = open_test_handle(&mgr2, "p-sh2", &d2_dir, git.clone()).await;
    let ctx2 = WorkflowContext::new(
        h2,
        ProjectContext::new(&d2_dir),
        Arc::new(AdapterRegistry::with_defaults()),
    );
    let hist2 = list_commit_history(
        &ctx2,
        &CommitHistoryRequest {
            project_id: "p-sh2".to_string(),
            branch: Some("main".to_string()),
            limit: Some(10),
            skip: None,
        },
    )
    .await
    .expect("depth=2 history");
    assert_eq!(hist2.commits.len(), 2);

    // Tip commit C3 has its parent C2 locally -> details succeed and show ONLY `c3.txt`.
    let c3_details = get_commit_details(
        &ctx2,
        &CommitDetailsRequest {
            project_id: "p-sh2".to_string(),
            commit: hist2.commits[0].hash.clone(),
        },
    )
    .await
    .expect("C3 details should succeed in depth=2 clone");
    assert!(!c3_details.is_root_commit);
    assert_eq!(c3_details.files.len(), 1);
    assert_eq!(c3_details.files[0].path, "c3.txt");

    // Boundary commit C2 has missing parent C1 -> rejected cleanly as shallow boundary.
    let c2_err = get_commit_details(
        &ctx2,
        &CommitDetailsRequest {
            project_id: "p-sh2".to_string(),
            commit: hist2.commits[1].hash.clone(),
        },
    )
    .await
    .expect_err("boundary commit C2 must report shallow boundary");
    assert_eq!(c2_err.stage, "history.commit.shallow_boundary");
    mgr2.shutdown_all().await;
}

#[tokio::test]
async fn code_review_materializes_lfs_asset_when_checked_out_branch_lacks_lfs_attributes() {
    let git = test_git().await;
    if !has_git_lfs(&git).await {
        eprintln!("Skipping cross-branch LFS review test: git-lfs is not installed");
        return;
    }

    let dir = init_repo_with_commit(&git, "main").await;
    let repo = dir.path();

    // Commit TankGame.uproject on `main` WITHOUT any `.gitattributes` / LFS rules.
    fs::write(
        repo.join("TankGame.uproject"),
        r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#,
    )
    .unwrap();
    git_ok(&git, repo, "add", &["TankGame.uproject"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add TankGame.uproject on main"]).await;

    // Branch `feature-lfs` introduces `.gitattributes` (`*.uasset filter=lfs`) and two LFS-backed
    // revisions of `Content/Tank.uasset`. Branch `main` still has NO `.gitattributes` at all!
    git_ok(&git, repo, "checkout", &["-b", "feature-lfs"]).await;
    git_ok(&git, repo, "lfs", &["install", "--local"]).await;
    fs::write(
        repo.join(".gitattributes"),
        "*.uasset filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    fs::create_dir_all(repo.join("Content")).unwrap();
    fs::write(repo.join("Content/Tank.uasset"), b"TANK_BINARY_V1_DATA").unwrap();
    git_ok(&git, repo, "add", &[".gitattributes", "Content/Tank.uasset"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add LFS-tracked Tank v1"]).await;

    fs::write(repo.join("Content/Tank.uasset"), b"TANK_BINARY_V2_DATA").unwrap();
    git_ok(&git, repo, "add", &["Content/Tank.uasset"]).await;
    git_ok(&git, repo, "commit", &["-m", "Update Tank v2"]).await;
    let tank_v2 = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Switch back to `main` (NO `.gitattributes` in working tree!) and review `feature-lfs` commit!
    git_ok(&git, repo, "checkout", &["main"]).await;
    assert!(!repo.join(".gitattributes").exists());

    // Set up fake Unreal editor + merge-proxy launcher to inspect the materialized files.
    let tools_dir = TempDir::new().unwrap();
    let fake_engine_root = tools_dir.path().join("UE_5.4");
    #[cfg(target_os = "windows")]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Win64/UnrealEditor.exe");
    #[cfg(target_os = "macos")]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Mac/UnrealEditor.app/Contents/MacOS/UnrealEditor");
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let fake_editor = fake_engine_root.join("Engine/Binaries/Linux/UnrealEditor");
    fs::create_dir_all(fake_editor.parent().unwrap()).unwrap();
    fs::write(&fake_editor, b"fake-editor").unwrap();
    let fake_proxy = tools_dir.path().join("gitquay-test-proxy");
    fs::write(&fake_proxy, b"fake-proxy").unwrap();

    let launcher = Arc::new(MockShellLauncher::default());
    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-lfs-rev", repo, git.clone()).await;
    let project_ctx = ProjectContext::new(repo)
        .with_adapter_id(UNREAL_ADAPTER_ID)
        .with_project_file(repo.join("TankGame.uproject"))
        .with_engine_path_override(&fake_engine_root);
    let ctx = WorkflowContext::new(
        handle.clone(),
        project_ctx,
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>)
    .with_merge_proxy_executable(&fake_proxy);

    let launch = launch_code_review_file_diff(
        &ctx,
        &LaunchCodeReviewFileDiffRequest {
            project_id: "p-lfs-rev".to_string(),
            branch: Some("feature-lfs".to_string()),
            oldest_commit: tank_v2.clone(),
            newest_commit: tank_v2,
            path: "Content/Tank.uasset".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("reviewing LFS asset on another branch should smudge both revisions");

    assert_eq!(launch.method, LaunchDiffMethod::UnrealMergeProxy);
    let launches = launcher.launches();
    assert_eq!(launches.len(), 1);
    let remote_idx = launches[0]
        .args
        .iter()
        .position(|a| a == "--remote")
        .expect("--remote arg");
    let local_idx = launches[0]
        .args
        .iter()
        .position(|a| a == "--local")
        .expect("--local arg");
    let old_bytes = fs::read(&launches[0].args[remote_idx + 1]).unwrap();
    let new_bytes = fs::read(&launches[0].args[local_idx + 1]).unwrap();
    assert_eq!(old_bytes, b"TANK_BINARY_V1_DATA");
    assert_eq!(new_bytes, b"TANK_BINARY_V2_DATA");

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}


#[tokio::test]
async fn commit_only_and_commit_and_push_auto_unlock_renamed_locked_assets() {
    let git = test_git().await;
    if !has_git_lfs(&git).await {
        eprintln!("Skipping locked rename auto-unlock test: git-lfs is not installed");
        return;
    }

    let server = MockLfsServer::start().await;
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let bare_url = bare_dir.path().display().to_string();

    let work_dir = init_repo_with_commit(&git, "main").await;
    let repo = work_dir.path();
    fs::create_dir_all(repo.join("Content")).unwrap();
    fs::write(repo.join("Content/ShipOld.uasset"), b"SHIP_ASSET_CONTENT").unwrap();
    fs::write(
        repo.join("gitquay.json"),
        r#"{ "version": 1, "lfsLocks": { "enabled": true, "unlockOnCommit": true } }"#,
    )
    .unwrap();
    git_ok(&git, repo, "add", &["-A"]).await;
    git_ok(&git, repo, "commit", &["-m", "Initial ship asset"]).await;
    git_ok(&git, repo, "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, repo, "push", &["-u", "origin", "main"]).await;
    git_ok(&git, repo, "config", &["--local", "lfs.url", &server.base_url]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-ren-lfs", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Lock `Content/ShipOld.uasset`, stage rename -> `Content/ShipMid.uasset`, commit via `commit_only`.
    lock_lfs_files(
        &ctx,
        &LfsLockFilesRequest {
            project_id: "p-ren-lfs".to_string(),
            paths: vec!["Content/ShipOld.uasset".to_string()],
            remote: None,
        },
    )
    .await
    .expect("lock ShipOld");

    git_ok(
        &git,
        repo,
        "mv",
        &["Content/ShipOld.uasset", "Content/ShipMid.uasset"],
    )
    .await;

    let commit_res = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-ren-lfs".to_string(),
            message: "Rename ShipOld -> ShipMid".to_string(),
            paths: Some(vec!["Content/ShipMid.uasset".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit_only rename should succeed");
    assert!(
        commit_res.lfs_unlock_warnings.is_empty(),
        "unexpected unlock warnings on rename commit_only: {:?}",
        commit_res.lfs_unlock_warnings
    );
    assert!(commit_res
        .unlocked_lfs_paths
        .contains(&"Content/ShipOld.uasset".to_string()));
    assert!(server.current_locked_paths().is_empty());

    // 2. Lock `Content/ShipMid.uasset`, stage rename -> `Content/ShipFinal.uasset`, commit & push!
    lock_lfs_files(
        &ctx,
        &LfsLockFilesRequest {
            project_id: "p-ren-lfs".to_string(),
            paths: vec!["Content/ShipMid.uasset".to_string()],
            remote: None,
        },
    )
    .await
    .expect("lock ShipMid");

    git_ok(
        &git,
        repo,
        "mv",
        &["Content/ShipMid.uasset", "Content/ShipFinal.uasset"],
    )
    .await;

    let cap_res = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-ren-lfs".to_string(),
            message: "Rename ShipMid -> ShipFinal".to_string(),
            paths: Some(vec!["Content/ShipFinal.uasset".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit_and_push rename should succeed");
    assert!(
        cap_res.commit.lfs_unlock_warnings.is_empty(),
        "unexpected unlock warnings on rename commit_and_push: {:?}",
        cap_res.commit.lfs_unlock_warnings
    );
    assert!(cap_res
        .commit
        .unlocked_lfs_paths
        .contains(&"Content/ShipMid.uasset".to_string()));
    assert!(server.current_locked_paths().is_empty());

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}


#[tokio::test]
async fn ssh_overwrite_rejects_directories_windows_aliases_and_retains_backup_on_rollback_failure() {
    use crate::workflows::clone_wizard::install_staged_keypair;

    let temp_ssh = TempDir::new().expect("temp ssh dir");
    let ssh_dir = temp_ssh.path();

    // 1. Reject Windows trailing-dot aliases, `config.d`, and reserved device names.
    for forbidden in ["config.", "authorized_keys.", "known_hosts..", "config.d", "CON", "NUL.key"]
    {
        let err = generate_ssh_key_in_dir(
            ssh_dir,
            &GenerateSshKeyRequest {
                key_name: Some(forbidden.to_string()),
                comment: None,
                overwrite: true,
                configure_host: None,
                port: None,
                user: None,
            },
        )
        .await
        .expect_err("forbidden/alias SSH key name must be rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    // 2. Existing directory at key target path must be refused and left completely intact.
    let dir_target = ssh_dir.join("my_custom_dir");
    fs::create_dir_all(&dir_target).unwrap();
    fs::write(dir_target.join("important.conf"), "keep-me").unwrap();
    let dir_err = generate_ssh_key_in_dir(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("my_custom_dir".to_string()),
            comment: None,
            overwrite: true,
            configure_host: None,
            port: None,
            user: None,
        },
    )
    .await
    .expect_err("directory target must be refused even with overwrite=true");
    assert_eq!(dir_err.stage, "clone.ssh.keygen.not_regular_file");
    assert_eq!(
        fs::read_to_string(dir_target.join("important.conf")).unwrap(),
        "keep-me"
    );

    // 3. When installation fails AND rollback fails, the temporary backup directory is retained
    //    on disk and surfaced in a structured recovery error (never deleted by TempDir::drop).
    let target_priv = ssh_dir.join("id_rollback_test");
    let target_pub = ssh_dir.join("id_rollback_test.pub");
    fs::write(&target_priv, "WORKING_PRIVATE_KEY").unwrap();
    fs::write(&target_pub, "ssh-ed25519 AAAAC3WORKING orig@host").unwrap();

    let staging_dir = tempfile::Builder::new()
        .prefix(".gitquay-keygen-test-")
        .tempdir_in(ssh_dir)
        .unwrap();
    // Place a non-empty directory at `staged_private` and omit `staged_public`:
    // moving `staged_private` -> `target_priv` succeeds, moving missing `staged_public` fails,
    // and rollback cannot remove/replace the non-empty directory at `target_priv` -> retains backup!
    let staged_priv_dir = staging_dir.path().join("id_rollback_test");
    fs::create_dir_all(&staged_priv_dir).unwrap();
    fs::write(staged_priv_dir.join("blocker"), "block").unwrap();
    let missing_staged_pub = staging_dir.path().join("id_rollback_test.pub");

    let rb_err = install_staged_keypair(
        &staged_priv_dir,
        &missing_staged_pub,
        &target_priv,
        &target_pub,
        staging_dir,
        true,
    )
    .expect_err("failed rollback must return structured backup-retained error");
    assert_eq!(rb_err.stage, "clone.ssh.keygen.rollback_failed");
    let retained_dir = PathBuf::from(
        rb_err
            .technical
            .file_path
            .as_deref()
            .expect("retained backup dir path must be reported"),
    );
    assert!(retained_dir.is_dir());
    assert_eq!(
        fs::read_to_string(retained_dir.join("backup.private")).unwrap(),
        "WORKING_PRIVATE_KEY"
    );
    // Public key backup was not blocked, so it was restored back to `target_pub`.
    assert_eq!(
        fs::read_to_string(&target_pub).unwrap(),
        "ssh-ed25519 AAAAC3WORKING orig@host"
    );
}

#[tokio::test]
async fn clone_publish_rollback_no_clobber_cancel_during_registration_and_credential_free_https() {
    use crate::workflows::clone_wizard::{publish_entries_with_rollback, publish_staged_clone};

    let git = test_git().await;
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let work_dir = init_repo_with_commit(&git, "main").await;
    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work_dir.path(), "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work_dir.path(), "push", &["-u", "origin", "main"]).await;

    // 1. Interrupted publication into a pre-existing empty folder rolls back earlier moves so the
    //    destination remains completely empty and ready for retry.
    let pub_root = TempDir::new().unwrap();
    let pre_empty = pub_root.path().join("ExistingEmpty");
    fs::create_dir_all(&pre_empty).unwrap();
    let inner_staging = pre_empty.join(".gitquay-clone-inner");
    fs::create_dir_all(&inner_staging).unwrap();
    fs::write(inner_staging.join("a.txt"), "file a").unwrap();
    fs::write(inner_staging.join("b.txt"), "file b").unwrap();

    let inter_err = publish_entries_with_rollback(&inner_staging, &pre_empty, Some(1))
        .expect_err("interrupted publication must fail");
    assert_eq!(inter_err.stage, "clone.publish");
    assert!(!pre_empty.join("a.txt").exists(), "rolled-back entry a.txt must not remain in destination");
    assert!(!pre_empty.join("b.txt").exists());
    assert!(inner_staging.join("a.txt").is_file(), "rolled-back entry a.txt should be back in staging");

    // 2. Sibling atomic publication refuses to clobber a concurrently added file in pre-existing dir.
    let race_dest = pub_root.path().join("RaceDest");
    fs::create_dir_all(&race_dest).unwrap();
    fs::write(race_dest.join("user_file.txt"), "do not clobber").unwrap();
    let sibling_staging = pub_root.path().join(".gitquay-clone-sib");
    fs::create_dir_all(&sibling_staging).unwrap();
    fs::write(sibling_staging.join("README.md"), "cloned").unwrap();

    let race_err = publish_staged_clone(&sibling_staging, &race_dest, true)
        .expect_err("concurrent file in destination must block publication");
    assert_eq!(race_err.stage, "clone.destination_modified");
    assert_eq!(
        fs::read_to_string(race_dest.join("user_file.txt")).unwrap(),
        "do not clobber"
    );

    // 3. Cancellation called while project registration hook is pending MUST return `cancelled: false`
    //    and let the published clone finish cleanly with `Completed`.
    let adapter_registry = AdapterRegistry::with_defaults();
    let clone_manager = Arc::new(CloneManager::new());
    let reg_dest = pub_root.path().join("CancelDuringReg");
    let (hook_entered_tx, hook_entered_rx) = oneshot::channel::<()>();
    let (allow_hook_finish_tx, allow_hook_finish_rx) = oneshot::channel::<()>();
    let events = Arc::new(Mutex::new(Vec::<CloneProgressEvent>::new()));
    let sink: CloneProgressSink = {
        let evs = Arc::clone(&events);
        Arc::new(move |ev| evs.lock().unwrap().push(ev))
    };

    let cm_cancel = Arc::clone(&clone_manager);
    let cancel_handle = tokio::spawn(async move {
        hook_entered_rx.await.unwrap();
        let res = cancel_clone(&cm_cancel, "reg-phase-id");
        let _ = allow_hook_finish_tx.send(());
        res
    });

    let clone_res = clone_repository_with_post_hook(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: Some("reg-phase-id".to_string()),
            url: bare_url,
            destination_dir: reg_dest.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: true,
        },
        Some(sink),
        move |_repo_path, _detected| async move {
            let _ = hook_entered_tx.send(());
            let _ = allow_hook_finish_rx.await;
            Ok(Some("registered-id".to_string()))
        },
    )
    .await
    .expect("clone in non-cancellable registration phase should complete");

    let cancel_res = cancel_handle.await.unwrap();
    assert!(
        !cancel_res.cancelled,
        "cancel_clone must return cancelled=false once non-cancellable publication/registration has begun"
    );
    assert_eq!(
        clone_res.registered_project_id.as_deref(),
        Some("registered-id")
    );
    let ev_list = events.lock().unwrap().clone();
    assert!(ev_list.iter().any(|e| e.stage == CloneStage::Completed));
    assert!(!ev_list.iter().any(|e| e.stage == CloneStage::Cancelled));

    // 4. Credential-free HTTPS URL policy enforced across parsing, ls-remote, detect_roots, and clone
    //    with zero secret leakage into serialized AppError responses.
    for (bad_url, secret_needle) in [
        (
            "https://opaqueUserSecret777@git.example.com/team/repo.git",
            "opaqueUserSecret777",
        ),
        (
            "https://git.example.com/team/repo.git?access_token=QuerySecret888",
            "QuerySecret888",
        ),
        (
            "https://alice:PassSecret999@github.com/org/repo.git",
            "PassSecret999",
        ),
    ] {
        let e1 = parse_clone_url(bad_url).expect_err("parse_clone_url must reject secret URL");
        let e2 = list_remote_branches(
            &git,
            &ListRemoteBranchesRequest {
                url: bad_url.to_string(),
                ssh_key_path: None,
            },
            None,
        )
        .await
        .expect_err("list_remote_branches must reject secret URL");
        let e3 = detect_clone_project_roots(
            &git,
            &adapter_registry,
            &DetectProjectRootsRequest {
                url: bad_url.to_string(),
                branch: None,
                ssh_key_path: None,
                repo_name: None,
            },
            None,
        )
        .await
        .expect_err("detect_clone_project_roots must reject secret URL");
        let e4 = clone_repository(
            &git,
            &adapter_registry,
            &clone_manager,
            &CloneRepositoryRequest {
                clone_id: None,
                url: bad_url.to_string(),
                destination_dir: pub_root.path().join("never-created").display().to_string(),
                branch: None,
                user_name: None,
                user_email: None,
                ssh_key_path: None,
                depth: None,
                adapter_id: None,
                project_file: None,
                register_project: false,
            },
            None,
        )
        .await
        .expect_err("clone_repository must reject secret URL");

        for err in [e1, e2, e3, e4] {
            let wire = serde_json::to_string(&err).unwrap();
            assert!(
                !wire.contains(secret_needle),
                "rejected secret '{secret_needle}' must never appear in AppError payload: {wire}"
            );
        }
    }
}

#[tokio::test]
async fn branch_and_review_external_diff_preserves_working_tree_encoding_for_non_lfs_files() {
    let git = test_git().await;
    let dir = init_repo_with_commit(&git, "main").await;
    let repo = dir.path();

    // Configure UTF-16LE with BOM + deterministic LF checkout conversion via `.gitattributes` (NO `filter=lfs`).
    fs::write(
        repo.join(".gitattributes"),
        "*.u16 text eol=lf working-tree-encoding=UTF-16LE-BOM\n",
    )
    .unwrap();
    fs::create_dir_all(repo.join("Localized")).unwrap();

    let encode_utf16le_bom = |s: &str| -> Vec<u8> {
        let mut out = vec![0xFFu8, 0xFEu8];
        for unit in s.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    };

    let v1_bytes = encode_utf16le_bom("Hello V1\n");
    let v2_bytes = encode_utf16le_bom("Hello V2\n");

    fs::write(repo.join("Localized/Strings.u16"), &v1_bytes).unwrap();
    git_ok(&git, repo, "add", &[".gitattributes", "Localized/Strings.u16"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add UTF-16LE strings v1"]).await;

    git_ok(&git, repo, "checkout", &["-b", "l10n-update"]).await;
    fs::write(repo.join("Localized/Strings.u16"), &v2_bytes).unwrap();
    git_ok(&git, repo, "add", &["Localized/Strings.u16"]).await;
    git_ok(&git, repo, "commit", &["-m", "Update UTF-16LE strings v2"]).await;
    let v2_oid = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Switch back to `main` and launch both branch diff and Code Review diff for `Localized/Strings.u16`.
    git_ok(&git, repo, "checkout", &["main"]).await;

    let tools_dir = TempDir::new().unwrap();
    let fake_diff = tools_dir.path().join("fake-diff");
    fs::write(&fake_diff, b"fake-diff").unwrap();
    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some(format!("\"{}\" $REMOTE $LOCAL", fake_diff.display()));

    let launcher = Arc::new(MockShellLauncher::default());
    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-wte", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo).with_settings(settings),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>);

    launch_branch_file_diff(
        &ctx,
        &LaunchBranchFileDiffRequest {
            project_id: "p-wte".to_string(),
            base_branch: Some("main".to_string()),
            target_branch: "l10n-update".to_string(),
            three_dot: false,
            path: "Localized/Strings.u16".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("branch external diff launch should preserve working-tree-encoding");

    launch_code_review_file_diff(
        &ctx,
        &LaunchCodeReviewFileDiffRequest {
            project_id: "p-wte".to_string(),
            branch: Some("l10n-update".to_string()),
            oldest_commit: v2_oid.clone(),
            newest_commit: v2_oid,
            path: "Localized/Strings.u16".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("review external diff launch should preserve working-tree-encoding");

    let launches = launcher.launches();
    assert_eq!(launches.len(), 2);
    for launch in &launches {
        let old_materialized = fs::read(&launch.args[0]).unwrap();
        let new_materialized = fs::read(&launch.args[1]).unwrap();
        assert_eq!(
            &old_materialized[..2],
            &[0xFF, 0xFE],
            "old file must preserve UTF-16LE BOM working-tree-encoding"
        );
        assert_eq!(
            &new_materialized[..2],
            &[0xFF, 0xFE],
            "new file must preserve UTF-16LE BOM working-tree-encoding"
        );
        assert_eq!(old_materialized, v1_bytes);
        assert_eq!(new_materialized, v2_bytes);
    }

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn ssh_overwrite_with_backup_private_filename_installs_matching_new_keypair() {
    let temp_ssh = TempDir::new().expect("temp ssh dir");
    let ssh_dir = temp_ssh.path();

    let first = generate_ssh_key_in_dir(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("backup.private".to_string()),
            comment: Some("first@test".to_string()),
            overwrite: false,
            configure_host: None,
            port: None,
            user: None,
        },
    )
    .await
    .expect("initial backup.private keygen should succeed");

    let priv_path = PathBuf::from(&first.key.private_key_path);
    let pub_path = PathBuf::from(
        first
            .key
            .public_key_path
            .as_deref()
            .expect("generated key should have public_key_path"),
    );
    let old_priv = fs::read_to_string(&priv_path).unwrap();
    let old_pub = fs::read_to_string(&pub_path).unwrap();

    let second = generate_ssh_key_in_dir(
        ssh_dir,
        &GenerateSshKeyRequest {
            key_name: Some("backup.private".to_string()),
            comment: Some("second@test".to_string()),
            overwrite: true,
            configure_host: None,
            port: None,
            user: None,
        },
    )
    .await
    .expect("overwrite of backup.private keypair should succeed without colliding with backup");

    let new_priv = fs::read_to_string(&priv_path).unwrap();
    let new_pub = fs::read_to_string(&pub_path).unwrap();
    assert_ne!(
        new_priv, old_priv,
        "installed private key must be the newly generated key, not the backed-up old key"
    );
    assert_ne!(
        new_pub, old_pub,
        "installed public key must be the newly generated key"
    );
    assert_eq!(
        new_pub.trim(),
        second
            .key
            .public_key_text
            .as_deref()
            .expect("generated key should include public_key_text")
            .trim()
    );

    // Cryptographically verify that the installed private key and public key match each other
    // by deriving the public key directly from the installed private key via `ssh-keygen -y`.
    let derived = tokio::process::Command::new("ssh-keygen")
        .args(["-y", "-f"])
        .arg(&priv_path)
        .output()
        .await
        .expect("ssh-keygen -y should run");
    assert!(
        derived.status.success(),
        "ssh-keygen -y failed: {}",
        String::from_utf8_lossy(&derived.stderr)
    );
    let derived_str = String::from_utf8_lossy(&derived.stdout);
    let derived_key_body: Vec<&str> = derived_str.split_whitespace().take(2).collect();
    let installed_key_body: Vec<&str> = new_pub.split_whitespace().take(2).collect();
    assert_eq!(
        derived_key_body, installed_key_body,
        "installed private key and public key must form a matching pair"
    );
}

#[cfg(target_os = "windows")]
fn windows_dir_file_id(path: &Path) -> (u32, u32, u32) {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        );
        assert_ne!(handle, INVALID_HANDLE_VALUE, "CreateFileW failed on dir");
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        let ok = GetFileInformationByHandle(handle, &mut info);
        CloseHandle(handle);
        assert_ne!(ok, 0, "GetFileInformationByHandle failed");
        (
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        )
    }
}

#[tokio::test]
async fn clone_into_restricted_empty_destination_preserves_directory_identity_and_access_controls() {
    let git = test_git().await;
    let bare_dir = TempDir::new().unwrap();
    git_ok(&git, bare_dir.path(), "init", &["--bare", "-b", "main"]).await;
    let work_dir = init_repo_with_commit(&git, "main").await;
    let bare_url = bare_dir.path().display().to_string();
    git_ok(&git, work_dir.path(), "remote", &["add", "origin", &bare_url]).await;
    git_ok(&git, work_dir.path(), "push", &["-u", "origin", "main"]).await;

    let parent_tmp = TempDir::new().unwrap();
    let restricted_dest = parent_tmp.path().join("RestrictedEmpty");
    fs::create_dir(&restricted_dest).unwrap();

    #[cfg(unix)]
    let (ino_before, mode_before) = {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        fs::set_permissions(&restricted_dest, fs::Permissions::from_mode(0o700)).unwrap();
        let meta = fs::metadata(&restricted_dest).unwrap();
        (meta.ino(), meta.mode() & 0o777)
    };

    #[cfg(target_os = "windows")]
    let (win_id_before, acl_before) = {
        let whoami = std::process::Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .expect("whoami /user");
        assert!(whoami.status.success());
        let csv_line = String::from_utf8_lossy(&whoami.stdout);
        let sid = csv_line
            .trim()
            .rsplit(',')
            .next()
            .unwrap()
            .trim_matches('"')
            .to_string();
        let grant_arg = format!("*{sid}:(OI)(CI)F");
        let set_acl = std::process::Command::new("icacls")
            .arg(&restricted_dest)
            .args(["/inheritance:r", "/grant:r", &grant_arg])
            .output()
            .expect("icacls set restricted ACL");
        assert!(
            set_acl.status.success(),
            "icacls failed: {}",
            String::from_utf8_lossy(&set_acl.stderr)
        );
        let read_acl = std::process::Command::new("icacls")
            .arg(&restricted_dest)
            .output()
            .expect("icacls read before");
        assert!(read_acl.status.success());
        (
            windows_dir_file_id(&restricted_dest),
            String::from_utf8_lossy(&read_acl.stdout).to_string(),
        )
    };

    let adapter_registry = AdapterRegistry::with_defaults();
    let clone_manager = Arc::new(CloneManager::new());
    let res = clone_repository(
        &git,
        &adapter_registry,
        &clone_manager,
        &CloneRepositoryRequest {
            clone_id: None,
            url: bare_url,
            destination_dir: restricted_dest.display().to_string(),
            branch: Some("main".to_string()),
            user_name: None,
            user_email: None,
            ssh_key_path: None,
            depth: None,
            adapter_id: None,
            project_file: None,
            register_project: false,
        },
        None,
    )
    .await
    .expect("clone into restricted pre-existing empty directory should succeed");

    assert_eq!(res.branch.as_deref(), Some("main"));
    assert!(restricted_dest.join(".git").is_dir());
    assert!(restricted_dest.join("README.md").is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta_after = fs::metadata(&restricted_dest).unwrap();
        assert_eq!(
            meta_after.ino(),
            ino_before,
            "pre-existing destination directory must not be deleted and recreated"
        );
        assert_eq!(
            meta_after.mode() & 0o777,
            mode_before,
            "pre-existing destination mode 0700 must be preserved after clone"
        );
    }

    #[cfg(target_os = "windows")]
    {
        let win_id_after = windows_dir_file_id(&restricted_dest);
        assert_eq!(
            win_id_after, win_id_before,
            "pre-existing Windows destination directory must keep its exact file identity (never deleted/replaced)"
        );
        let read_acl_after = std::process::Command::new("icacls")
            .arg(&restricted_dest)
            .output()
            .expect("icacls read after");
        assert!(read_acl_after.status.success());
        let acl_after = String::from_utf8_lossy(&read_acl_after.stdout).to_string();
        assert_eq!(
            acl_after, acl_before,
            "pre-existing Windows explicit restricted DACL must be preserved after clone"
        );
    }
}

#[test]
fn clone_publish_atomic_no_clobber_collision_and_rollback_failure_retention() {
    use crate::workflows::clone_wizard::publish_entries_with_rollback_with_hook;

    // 1. Mid-publication concurrent file collision fails atomically via OS no-clobber move,
    //    never clobbers the concurrent file, and cleanly rolls back earlier moved entries.
    let tmp = TempDir::new().unwrap();
    let dest_clean = tmp.path().join("DestCollisionCleanRollback");
    fs::create_dir(&dest_clean).unwrap();
    let staging_clean = dest_clean.join(".gitquay-clone-1");
    fs::create_dir(&staging_clean).unwrap();
    fs::write(staging_clean.join("a_first.txt"), "staged a").unwrap();
    fs::write(staging_clean.join("b_second.txt"), "staged b").unwrap();

    let dest_for_hook = dest_clean.clone();
    let collision_err = publish_entries_with_rollback_with_hook(
        &staging_clean,
        &dest_clean,
        None,
        move |idx, _src, _dst| {
            if idx == 0 {
                // Simulate a concurrent process creating `b_second.txt` right before entry 1 moves.
                fs::write(dest_for_hook.join("b_second.txt"), "CONCURRENT_USER_DATA").unwrap();
            }
        },
    )
    .expect_err("mid-publication collision must fail atomically");

    assert_eq!(collision_err.stage, "clone.destination_modified");
    assert_eq!(
        fs::read_to_string(dest_clean.join("b_second.txt")).unwrap(),
        "CONCURRENT_USER_DATA",
        "existing concurrent file must never be clobbered"
    );
    assert!(
        !dest_clean.join("a_first.txt").exists(),
        "previously moved entry a_first.txt must be rolled back out of destination"
    );
    assert_eq!(
        fs::read_to_string(staging_clean.join("a_first.txt")).unwrap(),
        "staged a"
    );
    assert_eq!(
        fs::read_to_string(staging_clean.join("b_second.txt")).unwrap(),
        "staged b"
    );

    // 2. When rollback itself fails, staging directory is RETAINED on disk and AppError
    //    explicitly surfaces the rollback failure, retained staging path, and unrestored entries.
    let dest_rb_fail = tmp.path().join("DestRollbackFail");
    fs::create_dir(&dest_rb_fail).unwrap();
    let staging_rb_fail = dest_rb_fail.join(".gitquay-clone-2");
    fs::create_dir(&staging_rb_fail).unwrap();
    fs::write(staging_rb_fail.join("a_first.txt"), "staged a").unwrap();
    fs::write(staging_rb_fail.join("b_second.txt"), "staged b").unwrap();

    let dest_for_rb_hook = dest_rb_fail.clone();
    let staging_for_rb_hook = staging_rb_fail.clone();
    let rb_err = publish_entries_with_rollback_with_hook(
        &staging_rb_fail,
        &dest_rb_fail,
        None,
        move |idx, _src, _dst| {
            if idx == 0 {
                // Block rollback of `a_first.txt` back into staging AND trigger collision on `b_second.txt`.
                fs::write(staging_for_rb_hook.join("a_first.txt"), "ROLLBACK_BLOCKER").unwrap();
                fs::write(dest_for_rb_hook.join("b_second.txt"), "CONCURRENT_USER_DATA").unwrap();
            }
        },
    )
    .expect_err("failed rollback must return structured rollback_failed error");

    assert_eq!(rb_err.stage, "clone.publish.rollback_failed");
    assert!(
        staging_rb_fail.is_dir(),
        "staging directory must be retained on disk when rollback fails"
    );
    assert_eq!(
        fs::read_to_string(staging_rb_fail.join("b_second.txt")).unwrap(),
        "staged b",
        "unmoved staged files must remain intact in retained staging directory"
    );
    assert_eq!(
        fs::read_to_string(dest_rb_fail.join("b_second.txt")).unwrap(),
        "CONCURRENT_USER_DATA"
    );
    let unrestored_entry = dest_rb_fail.join("a_first.txt");
    assert!(unrestored_entry.is_file());
    assert_eq!(
        rb_err.technical.file_path.as_deref(),
        Some(staging_rb_fail.display().to_string().as_str()),
        "AppError technical.file_path must point to the retained staging directory"
    );
    assert!(
        rb_err.message.contains(&staging_rb_fail.display().to_string()),
        "AppError message must surface retained staging path: {}",
        rb_err.message
    );
    assert!(
        rb_err.message.contains(&unrestored_entry.display().to_string()),
        "AppError message must surface unrestored destination entry: {}",
        rb_err.message
    );
    let stderr_details = rb_err
        .technical
        .stderr_tail
        .as_deref()
        .expect("rollback details should be populated");
    assert!(stderr_details.contains(&unrestored_entry.display().to_string()));
}
