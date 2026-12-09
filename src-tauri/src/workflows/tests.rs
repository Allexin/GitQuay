//! Real temporary-repository integration tests for Commit & Push, Local Changes,
//! Local Ignore, Inline/External Diff, and Guarded Safe Revert workflows.
//!
//! Every test uses real temporary Git repositories (`tempfile::TempDir`) and asserts
//! the zero-stash invariant (neither `refs/stash` nor its reflog ever exists).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use crate::adapter::{
    AdapterRegistry, ChangedFile, DetectedProject, DiffMergeTool, DiffMergeToolKind, EditorProcess,
    EngineAction, EngineAdapter, GenericGitAdapter, ProjectContext,
};
use crate::config::{
    save_projects_registry, AppSettings, ConfigPaths, ProjectEntry, ProjectsRegistry,
};
use crate::error::{AppError, ErrorCategory, RecoveryAction};
use crate::git::{GitCommand, GitRunner, StatusKind};
use crate::platform::shell::ShellLauncher;
use crate::project::{
    FsWatcherConfig, MutationContentionPolicy, MutationOperation, ProjectActorConfig,
    ProjectHandle, ProjectManager, RemotePollConfig,
};
use crate::tx::{
    execute_transaction, PreflightOptions, SnapshotRequest, TransactionOperation, TransactionState,
};
use crate::ue_plugin::{UePluginService, UePluginServiceConfig};
use crate::workflows::*;
use crate::DesktopServices;

// ---------------------------------------------------------------------------
// Test helpers & mocks
// ---------------------------------------------------------------------------

async fn test_git() -> GitRunner {
    GitRunner::resolve_default(None)
        .await
        .expect("system git >= 2.30 must be available for workflow integration tests")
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

async fn init_repo(git: &GitRunner, branch: &str) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path();
    git_ok(git, repo, "init", &["-b", branch]).await;
    git_ok(git, repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(git, repo, "config", &["user.email", "test@gitquay.local"]).await;
    git_ok(git, repo, "config", &["core.autocrlf", "false"]).await;

    fs::write(repo.join("README.md"), "# GitQuay Test\nline 2\n").expect("write README");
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
                interval: std::time::Duration::ZERO,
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
    cwd: Option<PathBuf>,
}

#[derive(Default)]
struct RecordingShellLauncher {
    launches: Mutex<Vec<RecordedLaunch>>,
}

impl RecordingShellLauncher {
    fn launches(&self) -> Vec<RecordedLaunch> {
        self.launches.lock().expect("lock").clone()
    }
}

impl ShellLauncher for RecordingShellLauncher {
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
        cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        self.launches.lock().expect("lock").push(RecordedLaunch {
            program: program.to_path_buf(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd: cwd.map(Path::to_path_buf),
        });
        Ok(9876)
    }
}

struct MockEditorAdapter {
    running_editor: Option<EditorProcess>,
}

#[async_trait]
impl EngineAdapter for MockEditorAdapter {
    fn id(&self) -> &'static str {
        "mock_engine"
    }

    fn display_name(&self) -> &'static str {
        "Mock Engine"
    }

    fn detect(&self, _repo_path: &Path) -> Option<DetectedProject> {
        None
    }

    async fn is_editor_running(
        &self,
        _project: &ProjectContext,
    ) -> Result<Option<EditorProcess>, AppError> {
        Ok(self.running_editor.clone())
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

    fn script_env(&self, _project: &ProjectContext) -> HashMap<String, String> {
        HashMap::new()
    }
}

// ---------------------------------------------------------------------------
// 1. Local Changes listing, categorization, and Local Ignore management
// ---------------------------------------------------------------------------

#[tokio::test]
async fn local_changes_categorizes_files_and_manages_local_ignore_without_touching_gitignore() {
    let git = test_git().await;
    let dir = init_repo(&git, "feature/PROJ-42-hud").await;
    let repo = dir.path();

    // Create initial tracked files so we can modify and rename them.
    fs::create_dir_all(repo.join("Source/Game")).expect("mkdir Source");
    fs::create_dir_all(repo.join("Content/Maps")).expect("mkdir Content");
    fs::write(repo.join("Source/Game/Player.cpp"), "int hp = 100;\n").expect("write cpp");
    fs::write(repo.join("Content/Maps/Main.uasset"), b"\x00UASSET_V1").expect("write uasset");
    fs::write(repo.join("old_doc.txt"), "rename me\n").expect("write old_doc");
    fs::write(repo.join(".gitignore"), "*.tmp\n").expect("write .gitignore");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Add project files"]).await;

    // Introduce diverse working-tree changes.
    fs::write(repo.join("Source/Game/Player.cpp"), "int hp = 150;\n").expect("mod cpp");
    fs::write(repo.join("Content/Maps/Main.uasset"), b"\x00UASSET_V2").expect("mod uasset");
    fs::write(repo.join("README.md"), "# Updated README\n").expect("mod README");
    git_ok(&git, repo, "add", &["README.md"]).await;
    git_ok(&git, repo, "mv", &["old_doc.txt", "renamed_doc.txt"]).await;
    fs::create_dir_all(repo.join("Scratch")).expect("mkdir Scratch");
    fs::write(repo.join("Scratch/notes.txt"), "local only\n").expect("write scratch");
    fs::write(repo.join("untracked_script.rs"), "fn main() {}\n").expect("write rs");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p1", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Add `Scratch/notes.txt` to Local Ignore (verify deduplication & `.gitignore` untouched).
    let ignored = add_local_ignore(
        &ctx,
        &LocalIgnoreUpdateRequest {
            project_id: "p1".to_string(),
            paths: vec![
                "Scratch\\notes.txt".to_string(),
                "./Scratch/notes.txt".to_string(),
            ],
        },
    )
    .await
    .expect("add_local_ignore should succeed");
    assert_eq!(ignored, vec!["Scratch/notes.txt".to_string()]);
    assert_eq!(
        fs::read_to_string(repo.join(".gitignore")).expect("read .gitignore"),
        "*.tmp\n",
        ".gitignore must never be modified by Local Ignore"
    );
    assert_eq!(
        list_local_ignore(&ctx).await.expect("list_local_ignore"),
        vec!["Scratch/notes.txt".to_string()]
    );

    let listing = list_local_changes(&ctx)
        .await
        .expect("list_local_changes should succeed");
    assert_eq!(listing.project_id, "p1");
    assert_eq!(
        listing.branch.head.as_deref(),
        Some("feature/PROJ-42-hud")
    );
    assert_eq!(
        listing.suggested_commit_prefix.as_deref(),
        Some("PROJ-42 #comment ")
    );
    assert!(listing.auto_prefix_enabled);
    assert!(!listing.has_unmerged);
    assert_eq!(listing.locally_ignored_count, 1);

    let by_path: HashMap<&str, &LocalChangeItem> =
        listing.items.iter().map(|i| (i.path.as_str(), i)).collect();

    let cpp = by_path["Source/Game/Player.cpp"];
    assert_eq!(cpp.category, ChangeCategory::Source);
    assert!(cpp.unstaged && !cpp.staged && cpp.default_selected);

    let uasset = by_path["Content/Maps/Main.uasset"];
    assert_eq!(uasset.category, ChangeCategory::Content);
    assert!(uasset.is_binary_asset && uasset.default_selected);

    let readme = by_path["README.md"];
    assert_eq!(readme.category, ChangeCategory::Other);
    assert!(readme.staged && !readme.unstaged && readme.default_selected);

    let renamed = by_path["renamed_doc.txt"];
    assert_eq!(renamed.kind, StatusKind::RenamedOrCopied);
    assert_eq!(renamed.orig_path.as_deref(), Some("old_doc.txt"));
    assert!(renamed.staged && renamed.default_selected);

    let scratch = by_path["Scratch/notes.txt"];
    assert_eq!(scratch.category, ChangeCategory::LocalIgnore);
    assert!(scratch.is_locally_ignored);
    assert!(!scratch.default_selected);

    let untracked_rs = by_path["untracked_script.rs"];
    assert_eq!(untracked_rs.category, ChangeCategory::Source);
    assert!(untracked_rs.is_untracked && untracked_rs.default_selected);

    // Suggest commit prefix helper (branch-derived vs explicit task key).
    let suggestion = suggest_commit_prefix(&ctx, None)
        .await
        .expect("suggest_commit_prefix");
    assert_eq!(suggestion.task_key.as_deref(), Some("PROJ-42"));
    assert_eq!(suggestion.prefix.as_deref(), Some("PROJ-42 #comment "));

    let explicit = suggest_commit_prefix(&ctx, Some("CUSTOM-7".to_string()))
        .await
        .expect("suggest_commit_prefix explicit");
    assert_eq!(explicit.task_key.as_deref(), Some("CUSTOM-7"));
    assert_eq!(explicit.prefix.as_deref(), Some("CUSTOM-7 #comment "));

    // Remove from Local Ignore and verify file recategorizes back to `Other` & `default_selected`.
    let remaining = remove_local_ignore(
        &ctx,
        &LocalIgnoreUpdateRequest {
            project_id: "p1".to_string(),
            paths: vec!["Scratch/notes.txt".to_string()],
        },
    )
    .await
    .expect("remove_local_ignore");
    assert!(remaining.is_empty());

    let after_remove = list_local_changes(&ctx).await.expect("list after remove");
    let scratch_after = after_remove
        .items
        .iter()
        .find(|i| i.path == "Scratch/notes.txt")
        .expect("scratch entry");
    assert!(!scratch_after.is_locally_ignored);
    assert_eq!(scratch_after.category, ChangeCategory::Other);
    assert!(scratch_after.default_selected);

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 2. Inline text diff & external/engine diff delegation via EngineAdapter
// ---------------------------------------------------------------------------

#[tokio::test]
async fn inline_diff_and_external_or_engine_diff_launch_work_end_to_end() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Stage one hunk and leave a second hunk unstaged in README.md.
    fs::write(repo.join("README.md"), "# GitQuay Test\nline 2 staged\n").expect("stage edit");
    git_ok(&git, repo, "add", &["README.md"]).await;
    fs::write(
        repo.join("README.md"),
        "# GitQuay Test\nline 2 staged\nline 3 unstaged\n",
    )
    .expect("worktree edit");
    fs::write(repo.join("new_note.txt"), "hello world\nsecond line\n").expect("untracked text");
    fs::write(repo.join("raw.bin"), b"\x00\x01\x02\x03binary").expect("untracked binary");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-diff", repo, git.clone()).await;
    let launcher = Arc::new(RecordingShellLauncher::default());

    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some("bcompare --left=$REMOTE --right=$LOCAL".to_string());

    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo).with_settings(settings),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>);

    // Staged diff shows staged line, not unstaged line.
    let staged_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "README.md".to_string(),
            scope: FileDiffScope::Staged,
        },
    )
    .await
    .expect("staged diff");
    assert!(!staged_diff.is_binary);
    assert!(staged_diff.patch.contains("+line 2 staged"));
    assert!(!staged_diff.patch.contains("+line 3 unstaged"));

    // Unstaged diff shows unstaged line.
    let unstaged_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "README.md".to_string(),
            scope: FileDiffScope::Unstaged,
        },
    )
    .await
    .expect("unstaged diff");
    assert!(unstaged_diff.patch.contains("+line 3 unstaged"));

    // Head diff shows both staged and unstaged changes against HEAD.
    let head_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "README.md".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("head diff");
    assert!(head_diff.patch.contains("+line 2 staged"));
    assert!(head_diff.patch.contains("+line 3 unstaged"));

    // Untracked text file produces synthesized unified diff.
    let untracked_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "new_note.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("untracked text diff");
    assert!(untracked_diff.is_untracked && !untracked_diff.is_binary);
    assert!(untracked_diff.patch.contains("+++ b/new_note.txt"));
    assert!(untracked_diff.patch.contains("+hello world"));

    // Untracked binary file reports is_binary = true.
    let bin_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "raw.bin".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("untracked bin diff");
    assert!(bin_diff.is_binary);
    assert!(bin_diff.patch.is_empty());

    // Launch external text diff tool via ShellLauncher.
    let launched = launch_file_diff(
        &ctx,
        &LaunchFileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "README.md".to_string(),
        },
    )
    .await
    .expect("launch_file_diff external tool");
    assert_eq!(launched.method, LaunchDiffMethod::ExternalDiffTool);
    assert_eq!(launched.pid, Some(9876));
    let recorded = launcher.launches();
    assert_eq!(recorded.len(), 1);
    let expected_cwd = fs::canonicalize(repo).expect("canonicalize repo path");
    let actual_cwd = recorded[0]
        .cwd
        .as_deref()
        .map(|p| fs::canonicalize(p).expect("canonicalize recorded cwd"));
    assert_eq!(actual_cwd, Some(expected_cwd));
    assert!(recorded[0].args[0].starts_with("--left="));
    assert!(recorded[0].args[1].starts_with("--right="));

    // When no external diff tool is configured, return structured error with OpenSettings recovery.
    let ctx_no_tool = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>);
    let err = launch_file_diff(
        &ctx_no_tool,
        &LaunchFileDiffRequest {
            project_id: "p-diff".to_string(),
            path: "README.md".to_string(),
        },
    )
    .await
    .expect_err("missing diff tool should fail cleanly");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert!(err
        .recovery_actions
        .iter()
        .any(|a| matches!(a, RecoveryAction::OpenSettings { .. })));

    manager.shutdown_all().await;
}

#[tokio::test]
async fn launch_file_diff_routes_unreal_assets_to_live_plugin_or_merge_proxy() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Set up a mock Unreal project + engine directory + tracked .uasset.
    let uproject = repo.join("DemoGame.uproject");
    fs::write(&uproject, r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#)
        .expect("write uproject");
    fs::create_dir_all(repo.join("Content/Characters")).expect("mkdir Content");
    fs::write(repo.join("Content/Characters/BP_Hero.uasset"), b"UASSET_HEAD")
        .expect("write uasset v1");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Add UE asset"]).await;
    fs::write(
        repo.join("Content/Characters/BP_Hero.uasset"),
        b"UASSET_LOCAL_MODIFIED",
    )
    .expect("modify uasset");

    let engine_dir = TempDir::new().expect("engine dir");
    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "ue-proj", repo, git.clone()).await;

    // 1. Disconnected plugin -> falls back to headless `gitquay merge-proxy --mode diff`.
    let launcher = Arc::new(RecordingShellLauncher::default());
    let ue_ctx = ProjectContext::new(repo)
        .with_adapter_id("unreal")
        .with_project_file(&uproject)
        .with_engine_path_override(engine_dir.path());
    let ctx_headless = WorkflowContext::new(
        handle.clone(),
        ue_ctx.clone(),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>)
    .with_merge_proxy_executable(PathBuf::from("/mock/gitquay"));

    let headless_res = launch_file_diff(
        &ctx_headless,
        &LaunchFileDiffRequest {
            project_id: "ue-proj".to_string(),
            path: "Content/Characters/BP_Hero.uasset".to_string(),
        },
    )
    .await
    .expect("headless merge-proxy diff launch");
    assert_eq!(headless_res.method, LaunchDiffMethod::UnrealMergeProxy);
    assert_eq!(headless_res.diff_tool.kind, DiffMergeToolKind::UnrealAsset);
    let launches = launcher.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].program, PathBuf::from("/mock/gitquay"));
    assert!(launches[0].args.contains(&"merge-proxy".to_string()));
    assert!(launches[0].args.contains(&"--mode".to_string()));
    assert!(launches[0].args.contains(&"diff".to_string()));
    assert!(launches[0].args.contains(&"--remote".to_string()));
    assert!(launches[0].args.contains(&"--local".to_string()));

    // 2. Live connected GitQuayEditorPlugin -> sends `diffAssets` over localhost TCP JSON-RPC.
    let cfg_dir = TempDir::new().expect("cfg dir");
    let mut svc_cfg = UePluginServiceConfig::ephemeral(false);
    svc_cfg.tcp.ipc_file_path = Some(cfg_dir.path().join("ipc.json"));
    let plugin_service = Arc::new(
        UePluginService::start(svc_cfg)
            .await
            .expect("start plugin service"),
    );
    let port = plugin_service.tcp_port();

    // Connect a mock Unreal Editor plugin peer over TCP.
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect mock plugin");
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let hello = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "hello",
        "params": {
            "protocolVersion": 1,
            "projectName": "DemoGame",
            "projectPath": repo.display().to_string(),
            "ueVersion": "5.4",
            "pid": 55555
        }
    });
    write_half
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .expect("send hello");
    let mut hello_resp = String::new();
    reader.read_line(&mut hello_resp).await.expect("read hello resp");
    assert!(hello_resp.contains("\"accepted\":true"));

    // Spawn mock peer responder for incoming `diffAssets` RPC.
    let peer_task = tokio::spawn(async move {
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read diffAssets req");
        let req: serde_json::Value = serde_json::from_str(&line).expect("parse req");
        assert_eq!(req["method"], "diffAssets");
        assert_eq!(req["params"]["packagePath"], "/Game/Characters/BP_Hero");
        let resp = serde_json::json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": { "opened": true, "unsupported": false }
        });
        write_half
            .write_all(format!("{resp}\n").as_bytes())
            .await
            .expect("send diffAssets resp");
    });

    let live_registry = Arc::new(AdapterRegistry::with_plugin_service(Arc::clone(
        &plugin_service,
    )));
    let ctx_live = WorkflowContext::new(handle.clone(), ue_ctx, live_registry)
        .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>);

    let live_res = launch_file_diff(
        &ctx_live,
        &LaunchFileDiffRequest {
            project_id: "ue-proj".to_string(),
            path: "Content/Characters/BP_Hero.uasset".to_string(),
        },
    )
    .await
    .expect("live editor diff launch");
    assert_eq!(live_res.method, LaunchDiffMethod::LiveUnrealEditorPlugin);
    assert_eq!(live_res.pid, None);

    peer_task.await.expect("peer task completed");
    plugin_service.shutdown().await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 3. Commit Only: selective staging, Local Ignore exclusion, auto-prefixing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn commit_only_supports_selective_pathspecs_local_ignore_and_auto_prefixing() {
    let git = test_git().await;
    let dir = init_repo(&git, "feature/PROJ-123-inventory").await;
    let repo = dir.path();

    // Seed files including tricky characters (spaces, brackets).
    fs::create_dir_all(repo.join("dir with spaces")).expect("mkdir spaces");
    fs::write(repo.join("dir with spaces/asset[1].txt"), "v1\n").expect("write asset");
    fs::write(repo.join("pre_staged.txt"), "base\n").expect("write pre_staged");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Seed files"]).await;

    // 1. Pre-stage `pre_staged.txt` BEFORE running commit_only on other files.
    fs::write(repo.join("pre_staged.txt"), "pre-staged edit\n").expect("edit pre_staged");
    git_ok(&git, repo, "add", &["pre_staged.txt"]).await;

    // 2. Edit `dir with spaces/asset[1].txt`, create unicode untracked file, and create locally ignored file.
    fs::write(repo.join("dir with spaces/asset[1].txt"), "v2\n").expect("edit asset");
    fs::create_dir_all(repo.join("notes")).expect("mkdir notes");
    fs::write(repo.join("notes/привет мир.txt"), "unicode content\n").expect("write unicode");
    fs::write(repo.join("local_scratch.log"), "do not commit by default\n").expect("write scratch");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-commit", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    add_local_ignore(
        &ctx,
        &LocalIgnoreUpdateRequest {
            project_id: "p-commit".to_string(),
            paths: vec!["local_scratch.log".to_string()],
        },
    )
    .await
    .expect("add local ignore");

    // Empty commit message must be rejected BEFORE prefixing.
    let empty_err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-commit".to_string(),
            message: "   ".to_string(),
            paths: None,
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("empty commit message must fail");
    assert_eq!(empty_err.category, ErrorCategory::InvalidInput);

    // Commit ONLY the explicitly selected tricky paths; `pre_staged.txt` must stay staged and uncommitted!
    let c1 = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-commit".to_string(),
            message: "Update inventory assets".to_string(),
            paths: Some(vec![
                "dir with spaces/asset[1].txt".to_string(),
                "notes/привет мир.txt".to_string(),
            ]),
            auto_prefix: None, // Uses AppSettings default (true)
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("selective commit_only");

    assert_eq!(c1.message, "PROJ-123 #comment Update inventory assets");
    assert_eq!(c1.applied_prefix.as_deref(), Some("PROJ-123 #comment "));
    assert_eq!(c1.committed_paths.len(), 2);

    let committed_files = git_ok(
        &git,
        repo,
        "diff-tree",
        &["--no-commit-id", "--name-only", "-r", &c1.commit_hash],
    )
    .await;
    assert!(committed_files.contains("dir with spaces/asset[1].txt"));
    assert!(committed_files.contains("notes/привет мир.txt"));
    assert!(
        !committed_files.contains("pre_staged.txt"),
        "unrelated pre-staged file must not be included in selective commit"
    );
    assert!(
        !committed_files.contains("local_scratch.log"),
        "locally ignored file must not be included"
    );

    // Verify `pre_staged.txt` is STILL staged in the index.
    let status_after_c1 = git.status(repo, None).await.expect("status");
    let pre = status_after_c1
        .entries
        .iter()
        .find(|e| e.path == "pre_staged.txt")
        .expect("pre_staged still present");
    assert_eq!(pre.index_status, 'M');

    // Default commit selection (`paths: None`) commits `pre_staged.txt` while skipping `local_scratch.log`,
    // and avoids duplicating an already-present prefix.
    let c2 = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-commit".to_string(),
            message: "PROJ-123 #comment Commit pre-staged file".to_string(),
            paths: None,
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("default selection commit");
    assert_eq!(c2.message, "PROJ-123 #comment Commit pre-staged file");
    assert_eq!(c2.applied_prefix, None);
    assert_eq!(c2.committed_paths, vec!["pre_staged.txt".to_string()]);

    // Calling default selection again when ONLY locally ignored file remains returns InvalidInput.
    let only_ignored_err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-commit".to_string(),
            message: "Should not commit ignored".to_string(),
            paths: None,
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("default commit must exclude locally ignored files");
    assert_eq!(only_ignored_err.category, ErrorCategory::InvalidInput);
    assert!(only_ignored_err.message.contains("Local Ignore"));

    // Explicitly passing a locally ignored file commits it, and `auto_prefix: Some(false)` omits prefix.
    let c3 = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-commit".to_string(),
            message: "Explicitly commit scratch".to_string(),
            paths: Some(vec!["local_scratch.log".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("explicitly passing locally ignored file should succeed");
    assert_eq!(c3.message, "Explicitly commit scratch");
    assert_eq!(c3.applied_prefix, None);
    assert_eq!(c3.committed_paths, vec!["local_scratch.log".to_string()]);

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 4. Commit & Push, Push Unpushed, and explicit non-fast-forward rejection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn commit_and_push_and_push_unpushed_detect_non_fast_forward_with_update_recovery() {
    let git = test_git().await;
    let workspace = TempDir::new().expect("workspace");
    let bare_remote = workspace.path().join("origin.git");
    let clone_a = workspace.path().join("clone_a");
    let clone_b = workspace.path().join("clone_b");

    fs::create_dir_all(&bare_remote).expect("mkdir bare");
    git_ok(&git, &bare_remote, "init", &["--bare", "-b", "main"]).await;

    // Seed initial commit from clone_a and push to origin.
    fs::create_dir_all(&clone_a).expect("mkdir clone_a");
    git_ok(&git, &clone_a, "init", &["-b", "main"]).await;
    git_ok(&git, &clone_a, "config", &["user.name", "Alice"]).await;
    git_ok(&git, &clone_a, "config", &["user.email", "alice@gitquay.local"]).await;
    git_ok(&git, &clone_a, "config", &["core.autocrlf", "false"]).await;
    git_ok(
        &git,
        &clone_a,
        "remote",
        &["add", "origin", &bare_remote.to_string_lossy()],
    )
    .await;
    fs::write(clone_a.join("app.txt"), "v1\n").expect("write app.txt");
    git_ok(&git, &clone_a, "add", &["app.txt"]).await;
    git_ok(&git, &clone_a, "commit", &["-m", "Initial commit"]).await;
    git_ok(&git, &clone_a, "push", &["-u", "origin", "main"]).await;

    // Clone B from the same bare remote with `core.autocrlf=false` from initial checkout.
    git.run(
        GitCommand::new("clone")
            .cwd(workspace.path())
            .config("core.autocrlf", "false")
            .args([
                bare_remote.to_string_lossy().as_ref(),
                clone_b.to_string_lossy().as_ref(),
            ]),
    )
    .await
    .expect("git clone B");
    git_ok(&git, &clone_b, "config", &["user.name", "Bob"]).await;
    git_ok(&git, &clone_b, "config", &["user.email", "bob@gitquay.local"]).await;
    git_ok(&git, &clone_b, "config", &["core.autocrlf", "false"]).await;

    let manager = ProjectManager::new();
    let handle_a = open_test_handle(&manager, "clone-a", &clone_a, git.clone()).await;
    let ctx_a = WorkflowContext::new(
        handle_a.clone(),
        ProjectContext::new(&clone_a),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Commit & Push succeeds cleanly when fast-forward.
    fs::write(clone_a.join("app.txt"), "v2 from alice\n").expect("write v2");
    let cap = commit_and_push(
        &ctx_a,
        &CommitAndPushRequest {
            project_id: "clone-a".to_string(),
            message: "Update app to v2".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit_and_push should succeed");
    assert_eq!(cap.push.remote, "origin");
    assert_eq!(cap.push.branch, "main");
    assert!(!cap.push.up_to_date);
    assert_eq!(cap.push.pushed_commits, 1);

    let remote_head = git_ok(&git, &bare_remote, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();
    assert_eq!(remote_head, cap.commit.commit_hash);

    // 2. Push Unpushed with 2 local commits, followed by an already-up-to-date push.
    fs::write(clone_a.join("extra1.txt"), "one\n").expect("write extra1");
    commit_only(
        &ctx_a,
        &CommitRequest {
            project_id: "clone-a".to_string(),
            message: "Add extra1".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit extra1");

    fs::write(clone_a.join("extra2.txt"), "two\n").expect("write extra2");
    commit_only(
        &ctx_a,
        &CommitRequest {
            project_id: "clone-a".to_string(),
            message: "Add extra2".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit extra2");

    let pushed = push_unpushed(
        &ctx_a,
        &PushUnpushedRequest {
            project_id: "clone-a".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect("push_unpushed 2 commits");
    assert!(!pushed.up_to_date);
    assert_eq!(pushed.pushed_commits, 2);

    let pushed_noop = push_unpushed(
        &ctx_a,
        &PushUnpushedRequest {
            project_id: "clone-a".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect("push_unpushed when up to date");
    assert!(pushed_noop.up_to_date);
    assert_eq!(pushed_noop.pushed_commits, 0);

    // 3. Advance remote from clone_b so clone_a's next push is rejected as non-fast-forward!
    git_ok(&git, &clone_b, "pull", &["--ff-only", "origin", "main"]).await;
    fs::write(clone_b.join("bob.txt"), "from bob\n").expect("write bob.txt");
    git_ok(&git, &clone_b, "add", &["bob.txt"]).await;
    git_ok(&git, &clone_b, "commit", &["-m", "Bob remote advance"]).await;
    git_ok(&git, &clone_b, "push", &["origin", "main"]).await;

    // Alice makes a local commit and tries `push_unpushed` -> `[rejected] (fetch first)`.
    fs::write(clone_a.join("alice_diverge.txt"), "diverge\n").expect("write diverge");
    commit_only(
        &ctx_a,
        &CommitRequest {
            project_id: "clone-a".to_string(),
            message: "Alice diverging commit".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit diverge");

    let nff_fetch_first = push_unpushed(
        &ctx_a,
        &PushUnpushedRequest {
            project_id: "clone-a".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect_err("non-FF push (fetch first) must return structured error");
    assert_eq!(nff_fetch_first.category, ErrorCategory::GitPushRejected);
    assert!(nff_fetch_first
        .recovery_actions
        .contains(&RecoveryAction::UpdateFromServer));

    // After `git fetch origin`, Git reports `[rejected] (non-fast-forward)` -> must also map to GitPushRejected.
    git_ok(&git, &clone_a, "fetch", &["origin"]).await;
    let nff_after_fetch = push_unpushed(
        &ctx_a,
        &PushUnpushedRequest {
            project_id: "clone-a".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect_err("non-FF push (non-fast-forward) must return structured error");
    assert_eq!(nff_after_fetch.category, ErrorCategory::GitPushRejected);
    assert!(nff_after_fetch
        .recovery_actions
        .contains(&RecoveryAction::UpdateFromServer));

    // 4. Commit & Push on a diverged branch MUST keep the local commit intact AND report it in the error!
    fs::write(clone_a.join("alice_local_safe.txt"), "safe locally\n").expect("write local safe");
    let cap_nff = commit_and_push(
        &ctx_a,
        &CommitAndPushRequest {
            project_id: "clone-a".to_string(),
            message: "Local commit saved before rejected push".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit_and_push must report GitPushRejected when remote is ahead");
    assert_eq!(cap_nff.category, ErrorCategory::GitPushRejected);
    assert!(cap_nff
        .recovery_actions
        .contains(&RecoveryAction::UpdateFromServer));
    assert!(
        cap_nff.message.contains("safely stored locally"),
        "Commit & Push rejection must reassure user that local commit is saved: {}",
        cap_nff.message
    );
    let head_subject = git_ok(&git, &clone_a, "log", &["-1", "--format=%s"])
        .await
        .trim()
        .to_string();
    assert_eq!(head_subject, "Local commit saved before rejected push");

    // 5. Pushing a brand-new local branch automatically sets upstream.
    git_ok(&git, &clone_a, "checkout", &["-b", "feature/GQ-777"]).await;
    fs::write(clone_a.join("branch_file.txt"), "branch work\n").expect("write branch file");
    let new_branch_cap = commit_and_push(
        &ctx_a,
        &CommitAndPushRequest {
            project_id: "clone-a".to_string(),
            message: "Work on feature branch".to_string(),
            paths: None,
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit_and_push on new branch should set upstream");
    assert_eq!(
        new_branch_cap.commit.message,
        "GQ-777 #comment Work on feature branch"
    );
    assert_eq!(
        new_branch_cap.push.upstream.as_deref(),
        Some("origin/feature/GQ-777")
    );

    assert_zero_stash(&git, &clone_a, handle_a.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 5. Guarded Safe Revert (confirmation, editor guard, tracked + untracked, zero-stash)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn guarded_safe_revert_enforces_confirmation_and_editor_guard_and_reverts_cleanly() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Seed tracked files.
    fs::write(repo.join("tracked_mod.txt"), "original mod\n").expect("write tracked_mod");
    fs::write(repo.join("tracked_staged.txt"), "original staged\n").expect("write tracked_staged");
    fs::write(repo.join("tracked_deleted.txt"), "original deleted\n")
        .expect("write tracked_deleted");
    fs::write(repo.join("tracked_keep.txt"), "original keep\n").expect("write tracked_keep");
    fs::write(repo.join("old_rename.txt"), "rename content\n").expect("write old_rename");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Seed tracked files"]).await;

    // Dirty every category of file.
    fs::write(repo.join("tracked_mod.txt"), "dirty unstaged\n").expect("dirty mod");
    fs::write(repo.join("tracked_staged.txt"), "dirty staged\n").expect("dirty staged");
    git_ok(&git, repo, "add", &["tracked_staged.txt"]).await;
    fs::remove_file(repo.join("tracked_deleted.txt")).expect("delete tracked");
    fs::write(repo.join("tracked_keep.txt"), "keep this local edit\n").expect("dirty keep");
    fs::write(repo.join("newly_staged.txt"), "brand new staged\n").expect("write newly_staged");
    git_ok(&git, repo, "add", &["newly_staged.txt"]).await;
    git_ok(&git, repo, "mv", &["old_rename.txt", "renamed_new.txt"]).await;
    fs::write(repo.join("untracked_del.txt"), "delete me\n").expect("write untracked_del");
    fs::write(repo.join("untracked_keep.txt"), "keep me\n").expect("write untracked_keep");

    type ObservedGitCommands = Arc<Mutex<Vec<(String, Vec<String>)>>>;
    let manager = ProjectManager::new();
    let observed_commands: ObservedGitCommands = Arc::new(Mutex::new(Vec::new()));
    let observed_for_cb = Arc::clone(&observed_commands);
    let observed_git = git.clone().with_command_observer(Arc::new(move |sub, args| {
        assert!(
            !sub.eq_ignore_ascii_case("stash")
                && !args.iter().any(|a| a.eq_ignore_ascii_case("stash")),
            "FORBIDDEN: git stash invoked during guarded revert: sub={sub}, args={args:?}"
        );
        observed_for_cb
            .lock()
            .expect("lock observed commands")
            .push((sub.to_string(), args.to_vec()));
    }));
    let handle = open_test_handle(&manager, "p-revert", repo, observed_git).await;

    let running_adapter: Arc<dyn EngineAdapter> = Arc::new(MockEditorAdapter {
        running_editor: Some(EditorProcess {
            pid: 4242,
            name: "UnrealEditor.exe".to_string(),
            exe_path: None,
            project_file: None,
        }),
    });
    let registry_with_running_editor = Arc::new(AdapterRegistry::new(vec![running_adapter]));
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo).with_adapter_id("mock_engine"),
        registry_with_running_editor,
    );

    let target_paths = vec![
        "tracked_mod.txt".to_string(),
        "tracked_staged.txt".to_string(),
        "tracked_deleted.txt".to_string(),
        "newly_staged.txt".to_string(),
        "renamed_new.txt".to_string(),
        "untracked_del.txt".to_string(),
    ];

    // Guard 1: Missing explicit confirmation -> rejected, nothing modified.
    let unconfirmed_err = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-revert".to_string(),
            paths: target_paths.clone(),
            confirmed: false,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("revert without confirmation must be rejected");
    assert_eq!(unconfirmed_err.category, ErrorCategory::InvalidInput);
    assert_eq!(unconfirmed_err.stage, "revert.confirmation_required");
    assert!(repo.join("untracked_del.txt").exists());

    // Guard 2: EngineAdapter reports editor running -> rejected with EditorRunning & FocusEditor.
    let editor_err = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-revert".to_string(),
            paths: target_paths.clone(),
            confirmed: true,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("revert while editor is running must be rejected");
    assert_eq!(editor_err.category, ErrorCategory::EditorRunning);
    assert!(editor_err.recovery_actions.iter().any(|a| matches!(
        a,
        RecoveryAction::FocusEditor {
            pid: Some(4242),
            process_name
        } if process_name == "UnrealEditor.exe"
    )));
    assert!(repo.join("untracked_del.txt").exists());
    assert_eq!(
        fs::read_to_string(repo.join("tracked_mod.txt")).expect("read"),
        "dirty unstaged\n"
    );

    // Guard 3: Unsafe `.git` path is rejected before mutating anything.
    let unsafe_err = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-revert".to_string(),
            paths: vec![".git/config".to_string()],
            confirmed: true,
            allow_while_editor_running: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("reverting .git metadata must be refused");
    assert_eq!(unsafe_err.category, ErrorCategory::InvalidInput);

    // Explicitly confirmed + editor override executes batch revert cleanly.
    let reverted = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-revert".to_string(),
            paths: target_paths,
            confirmed: true,
            allow_while_editor_running: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("guarded safe revert should succeed");

    assert!(reverted
        .reverted_tracked_paths
        .contains(&"tracked_mod.txt".to_string()));
    assert!(reverted
        .reverted_tracked_paths
        .contains(&"tracked_staged.txt".to_string()));
    assert!(reverted
        .reverted_tracked_paths
        .contains(&"tracked_deleted.txt".to_string()));
    assert!(reverted
        .reverted_tracked_paths
        .contains(&"old_rename.txt".to_string()));
    assert!(reverted
        .deleted_untracked_paths
        .contains(&"untracked_del.txt".to_string()));
    assert!(reverted
        .deleted_untracked_paths
        .contains(&"newly_staged.txt".to_string()));
    assert!(reverted
        .deleted_untracked_paths
        .contains(&"renamed_new.txt".to_string()));

    // Verify exact post-revert working-tree and index state.
    assert_eq!(
        fs::read_to_string(repo.join("tracked_mod.txt")).expect("read"),
        "original mod\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("tracked_staged.txt")).expect("read"),
        "original staged\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("tracked_deleted.txt")).expect("read"),
        "original deleted\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("old_rename.txt")).expect("read"),
        "rename content\n"
    );
    assert!(!repo.join("newly_staged.txt").exists());
    assert!(!repo.join("renamed_new.txt").exists());
    assert!(!repo.join("untracked_del.txt").exists());

    // Unselected files MUST remain intact!
    assert_eq!(
        fs::read_to_string(repo.join("tracked_keep.txt")).expect("read"),
        "keep this local edit\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("untracked_keep.txt")).expect("read"),
        "keep me\n"
    );

    let remaining = list_local_changes(&ctx).await.expect("remaining changes");
    let remaining_paths: Vec<&str> = remaining.items.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(remaining_paths, vec!["tracked_keep.txt", "untracked_keep.txt"]);

    // Command-level zero-stash assertion: verify observed Git commands ran restore/rm/status
    // and never invoked `stash`.
    {
        let commands = observed_commands.lock().expect("lock observed commands");
        assert!(
            !commands.is_empty(),
            "command observer must have captured Git invocations"
        );
        assert!(
            commands.iter().any(|(sub, _)| sub == "restore"),
            "safe revert should have invoked git restore"
        );
        assert!(
            commands.iter().any(|(sub, _)| sub == "rm"),
            "safe revert should have invoked git rm --cached for newly added files"
        );
        assert!(
            !commands.iter().any(|(sub, args)| {
                sub.eq_ignore_ascii_case("stash")
                    || args.iter().any(|a| a.eq_ignore_ascii_case("stash"))
            }),
            "git stash must never be invoked during guarded revert"
        );
    }

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 6. DesktopServices wiring & Exclusive Mutation Lane contention
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_services_resolves_project_context_and_enforces_mutation_lane() {
    let git = test_git().await;
    let dir = init_repo(&git, "feature/GQ-500").await;
    let repo = dir.path();

    let cfg_root = TempDir::new().expect("cfg root");
    let config_paths = ConfigPaths::from_base_dir(cfg_root.path());
    let mut svc_cfg = UePluginServiceConfig::ephemeral(false);
    svc_cfg.tcp.ipc_file_path = Some(config_paths.ipc_file());
    let services = DesktopServices::start_with_config(config_paths, svc_cfg)
        .await
        .expect("start DesktopServices");

    // Unopened project returns structured InvalidInput.
    let missing = services
        .resolve_workflow_context("unknown-id")
        .await
        .err()
        .expect("unknown project should fail");
    assert_eq!(missing.category, ErrorCategory::InvalidInput);
    assert_eq!(missing.stage, "workflow.project.not_open");

    let handle = open_test_handle(&services.project_manager, "proj-desktop", repo, git.clone()).await;

    fs::write(repo.join("hello.rs"), "pub fn hi() {}\n").expect("write hello.rs");
    let ctx = services
        .resolve_workflow_context("proj-desktop")
        .await
        .expect("resolve open project");
    let changes = list_local_changes(&ctx).await.expect("list changes");
    assert_eq!(changes.total_count, 1);
    assert_eq!(changes.suggested_commit_prefix.as_deref(), Some("GQ-500 #comment "));

    // Verify Exclusive Mutation Lane rejects a concurrent commit while another mutation holds the lane.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered_c = Arc::clone(&entered);
    let release_c = Arc::clone(&release);
    let handle_c = handle.clone();
    let blocker = tokio::spawn(async move {
        handle_c
            .run_mutation(
                MutationOperation::Pull,
                MutationContentionPolicy::Reject,
                move || async move {
                    entered_c.notify_one();
                    release_c.notified().await;
                    Ok(())
                },
            )
            .await
    });

    entered.notified().await;

    let busy_err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "proj-desktop".to_string(),
            message: "Blocked while pull runs".to_string(),
            paths: None,
            auto_prefix: None,
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit must be rejected while Pull holds Exclusive Mutation Lane");
    assert_eq!(busy_err.stage, "project.mutation.busy");

    // Background read-only listing is also paused while mutation holds the lane.
    let paused_err = list_local_changes(&ctx)
        .await
        .expect_err("background listing must be paused while mutation is active");
    assert_eq!(paused_err.category, ErrorCategory::Cancelled);

    release.notify_one();
    blocker.await.expect("join").expect("blocker ok");

    // Once released, commit succeeds cleanly.
    let committed = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "proj-desktop".to_string(),
            message: "Add hello module".to_string(),
            paths: None,
            auto_prefix: None,
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit after lane release");
    assert_eq!(committed.message, "GQ-500 #comment Add hello module");

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    services.shutdown().await;
}

// ---------------------------------------------------------------------------
// 7. Unmerged conflict state blocks commit & surfaces in local changes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn local_changes_surfaces_unmerged_files_and_commit_rejects_conflicted_tree() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    fs::write(repo.join("conflict.txt"), "base\n").expect("write base");
    git_ok(&git, repo, "add", &["conflict.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add conflict.txt"]).await;

    git_ok(&git, repo, "checkout", &["-b", "other"]).await;
    fs::write(repo.join("conflict.txt"), "other side\n").expect("write other");
    git_ok(&git, repo, "add", &["conflict.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Other edit"]).await;

    git_ok(&git, repo, "checkout", &["main"]).await;
    fs::write(repo.join("conflict.txt"), "main side\n").expect("write main");
    git_ok(&git, repo, "add", &["conflict.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Main edit"]).await;

    // Trigger a merge conflict (expected non-zero exit).
    let merge_res = git
        .run(GitCommand::new("merge").cwd(repo).arg("other"))
        .await;
    assert!(merge_res.is_err(), "merge should conflict");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-conflict", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    let changes = list_local_changes(&ctx).await.expect("list changes");
    assert!(changes.has_unmerged);
    let item = changes
        .items
        .iter()
        .find(|i| i.path == "conflict.txt")
        .expect("conflict entry");
    assert_eq!(item.kind, StatusKind::Unmerged);
    assert!(item.is_unmerged);
    assert!(!item.default_selected);

    let err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-conflict".to_string(),
            message: "Attempt commit during conflict".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit must fail during unresolved merge conflict");
    assert!(matches!(
        err.category,
        ErrorCategory::TransactionFailed | ErrorCategory::InvalidInput
    ));

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 8. Edge cases: unborn branch, renamed/deleted commits, detached HEAD push
// ---------------------------------------------------------------------------

#[tokio::test]
async fn handles_unborn_branch_commits_renames_deletions_and_detached_head_push() {
    let git = test_git().await;
    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path();

    // Unborn repository (no commits yet).
    git_ok(&git, repo, "init", &["-b", "feature/GQ-10"]).await;
    git_ok(&git, repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&git, repo, "config", &["user.email", "test@gitquay.local"]).await;
    git_ok(&git, repo, "config", &["core.autocrlf", "false"]).await;

    fs::write(repo.join("first.txt"), "first\n").expect("write first");
    fs::write(repo.join("second.txt"), "second\n").expect("write second");
    fs::write(repo.join("revert_me.txt"), "discard\n").expect("write revert_me");
    git_ok(&git, repo, "add", &["second.txt", "revert_me.txt"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-edge", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Push on unborn branch must fail cleanly.
    let unborn_push = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-edge".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect_err("push on unborn branch must fail");
    assert_eq!(unborn_push.category, ErrorCategory::InvalidInput);
    assert_eq!(unborn_push.stage, "push.unborn_branch");

    // Safe revert of a staged `A.` file on an unborn branch unstages & deletes it cleanly.
    let rev = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-edge".to_string(),
            paths: vec!["revert_me.txt".to_string()],
            confirmed: true,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("revert A. file on unborn branch");
    assert_eq!(rev.deleted_untracked_paths, vec!["revert_me.txt".to_string()]);
    assert!(!repo.join("revert_me.txt").exists());

    // Selective commit on unborn branch commits ONLY `first.txt`, leaving `second.txt` staged!
    let c1 = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-edge".to_string(),
            message: "Initial selective commit".to_string(),
            paths: Some(vec!["first.txt".to_string()]),
            auto_prefix: Some(true),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("selective commit on unborn branch");
    assert_eq!(c1.message, "GQ-10 #comment Initial selective commit");

    let first_files = git_ok(
        &git,
        repo,
        "diff-tree",
        &["--no-commit-id", "--name-only", "-r", "--root", &c1.commit_hash],
    )
    .await;
    assert!(first_files.contains("first.txt"));
    assert!(!first_files.contains("second.txt"));

    // Commit `second.txt`, then test committing a rename + a deletion together.
    commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-edge".to_string(),
            message: "Add second".to_string(),
            paths: Some(vec!["second.txt".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit second");

    git_ok(&git, repo, "mv", &["first.txt", "first_renamed.txt"]).await;
    fs::remove_file(repo.join("second.txt")).expect("delete second.txt");
    let c3 = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-edge".to_string(),
            message: "Rename first and delete second".to_string(),
            paths: Some(vec![
                "first_renamed.txt".to_string(),
                "second.txt".to_string(),
            ]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit rename and deletion");
    assert_eq!(c3.committed_paths.len(), 2);
    let clean = list_local_changes(&ctx).await.expect("clean status");
    assert_eq!(clean.total_count, 0);

    // Detached HEAD push must fail cleanly with InvalidInput.
    git_ok(&git, repo, "checkout", &["--detach", "HEAD"]).await;
    let detached_err = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-edge".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect_err("detached HEAD push must fail");
    assert_eq!(detached_err.category, ErrorCategory::InvalidInput);
    assert_eq!(detached_err.stage, "push.detached_head");

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 9. Review regression tests: production open path, unborn index fidelity,
//    Safe Revert collisions, symlink diff safety, Local Ignore rename/concurrency,
//    Commit & Push preflight/error notice, active-tx push guard, rename diff base
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_services_opens_registered_projects_and_runs_workflows_through_production_path() {
    let git = test_git().await;
    let startup_dir = init_repo(&git, "feature/GQ-801").await;
    let lazy_dir = init_repo(&git, "feature/GQ-802").await;

    fs::write(startup_dir.path().join("startup.rs"), "pub fn a() {}\n").expect("write startup.rs");
    fs::write(lazy_dir.path().join("lazy.rs"), "pub fn b() {}\n").expect("write lazy.rs");

    let cfg_root = TempDir::new().expect("cfg root");
    let config_paths = ConfigPaths::from_base_dir(cfg_root.path());

    // Register `proj-startup` in `projects.json` BEFORE starting DesktopServices.
    let mut registry = ProjectsRegistry::default();
    registry
        .add(ProjectEntry {
            id: "proj-startup".to_string(),
            name: "Startup Repo".to_string(),
            path: startup_dir.path().to_string_lossy().into_owned(),
            project_file: None,
            adapter_id: "generic".to_string(),
            engine_path_override: None,
            custom_overrides: Default::default(),
        })
        .expect("add startup project");
    save_projects_registry(config_paths.app_dir(), &registry).expect("save registry");

    let mut svc_cfg = UePluginServiceConfig::ephemeral(false);
    svc_cfg.tcp.ipc_file_path = Some(config_paths.ipc_file());
    let services = DesktopServices::start_with_config(config_paths.clone(), svc_cfg)
        .await
        .expect("start DesktopServices");

    // `proj-startup` must already be open in ProjectManager via production startup path.
    assert!(
        services
            .project_manager
            .get_project("proj-startup")
            .await
            .is_some(),
        "registered project must be opened during DesktopServices startup"
    );
    let startup_ctx = services
        .resolve_workflow_context("proj-startup")
        .await
        .expect("resolve startup project");
    let startup_changes = list_local_changes(&startup_ctx)
        .await
        .expect("list_local_changes via startup path");
    assert_eq!(startup_changes.total_count, 1);
    assert_eq!(
        startup_changes.suggested_commit_prefix.as_deref(),
        Some("GQ-801 #comment ")
    );

    // Register a second project AFTER startup and invoke workflow through production lazy-open path.
    registry
        .add(ProjectEntry {
            id: "proj-lazy".to_string(),
            name: "Lazy Repo".to_string(),
            path: lazy_dir.path().to_string_lossy().into_owned(),
            project_file: None,
            adapter_id: "generic".to_string(),
            engine_path_override: None,
            custom_overrides: Default::default(),
        })
        .expect("add lazy project");
    save_projects_registry(config_paths.app_dir(), &registry).expect("save updated registry");

    let lazy_ctx = services
        .resolve_workflow_context("proj-lazy")
        .await
        .expect("resolve lazily opened project");
    let committed = commit_only(
        &lazy_ctx,
        &CommitRequest {
            project_id: "proj-lazy".to_string(),
            message: "Commit through production path".to_string(),
            paths: None,
            auto_prefix: None,
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("commit through production path");
    assert_eq!(
        committed.message,
        "GQ-802 #comment Commit through production path"
    );

    services.shutdown().await;
}

#[tokio::test]
async fn unborn_selective_commit_preserves_exact_staged_blobs_on_success_and_failure() {
    let git = test_git().await;
    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path();

    git_ok(&git, repo, "init", &["-b", "main"]).await;
    git_ok(&git, repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&git, repo, "config", &["user.email", "test@gitquay.local"]).await;
    git_ok(&git, repo, "config", &["core.autocrlf", "false"]).await;

    // Stage two unselected files, then edit one and delete the other in the working tree.
    fs::write(repo.join("unselected_edited.txt"), "staged-v1\n").expect("write staged v1");
    fs::write(repo.join("unselected_deleted.txt"), "staged-del-v1\n").expect("write del v1");
    git_ok(
        &git,
        repo,
        "add",
        &["unselected_edited.txt", "unselected_deleted.txt"],
    )
    .await;
    fs::write(repo.join("unselected_edited.txt"), "worktree-v2\n").expect("edit worktree v2");
    fs::remove_file(repo.join("unselected_deleted.txt")).expect("delete from worktree");

    // Add the selected untracked file to commit.
    fs::write(repo.join("selected.txt"), "selected-initial\n").expect("write selected");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-unborn", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Install a rejecting pre-commit hook and verify a rejected initial commit leaves
    //    the live `.git/index` completely untouched.
    let hooks_dir = handle.git_dir().join("hooks");
    fs::create_dir_all(&hooks_dir).expect("mkdir hooks");
    let hook_path = hooks_dir.join("pre-commit");
    fs::write(&hook_path, "#!/bin/sh\necho rejected >&2\nexit 1\n").expect("write pre-commit");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&hook_path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hook_path, perms).expect("chmod +x pre-commit");
    }

    let rejected = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-unborn".to_string(),
            message: "Should be rejected by hook".to_string(),
            paths: Some(vec!["selected.txt".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("pre-commit hook must reject initial commit");
    assert_eq!(rejected.category, ErrorCategory::GitCommandFailed);

    assert_eq!(
        git_ok(&git, repo, "show", &[":unselected_edited.txt"]).await,
        "staged-v1\n",
        "rejected initial commit must preserve exact staged blob of unselected edited file"
    );
    assert_eq!(
        git_ok(&git, repo, "show", &[":unselected_deleted.txt"]).await,
        "staged-del-v1\n",
        "rejected initial commit must preserve exact staged blob of unselected deleted file"
    );
    let status_after_reject = git.status(repo, None).await.expect("status after reject");
    assert!(
        status_after_reject
            .entries
            .iter()
            .any(|e| e.path == "selected.txt" && e.kind == StatusKind::Untracked),
        "selected.txt must remain untracked in live index after rejected initial commit"
    );

    // 2. Remove the rejecting hook and perform the selective initial commit.
    fs::remove_file(&hook_path).expect("remove pre-commit hook");
    let committed = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-unborn".to_string(),
            message: "Initial commit of selected only".to_string(),
            paths: Some(vec!["selected.txt".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("selective initial commit should succeed");

    let head_files = git_ok(
        &git,
        repo,
        "diff-tree",
        &[
            "--no-commit-id",
            "--name-only",
            "-r",
            "--root",
            &committed.commit_hash,
        ],
    )
    .await;
    assert_eq!(head_files.trim(), "selected.txt");

    // Exact original staged blobs MUST be preserved in live index (NOT reconstructed from worktree!).
    assert_eq!(
        git_ok(&git, repo, "show", &[":unselected_edited.txt"]).await,
        "staged-v1\n",
        "unselected staged file must retain its exact pre-edit staged blob"
    );
    assert_eq!(
        fs::read_to_string(repo.join("unselected_edited.txt")).expect("read worktree"),
        "worktree-v2\n"
    );
    assert_eq!(
        git_ok(&git, repo, "show", &[":unselected_deleted.txt"]).await,
        "staged-del-v1\n",
        "unselected staged-then-deleted file must retain its exact staged blob"
    );
    assert!(!repo.join("unselected_deleted.txt").exists());

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn safe_revert_resolves_restore_delete_collisions_for_recreated_renamed_and_deleted_files() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    fs::write(repo.join("a.txt"), "original-a\n").expect("write a.txt");
    fs::write(repo.join("c.txt"), "original-c\n").expect("write c.txt");
    git_ok(&git, repo, "add", &["a.txt", "c.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add a and c"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-collide", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Case 1: Staged rename `a.txt -> b.txt` PLUS recreated untracked `a.txt`, selecting BOTH rows.
    git_ok(&git, repo, "mv", &["a.txt", "b.txt"]).await;
    fs::write(repo.join("a.txt"), "recreated-untracked-a\n").expect("recreate a.txt");

    let rev1 = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-collide".to_string(),
            paths: vec!["a.txt".to_string(), "b.txt".to_string()],
            confirmed: true,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("revert rename + recreated untracked collision");

    assert!(rev1.reverted_tracked_paths.contains(&"a.txt".to_string()));
    assert!(!rev1.deleted_untracked_paths.contains(&"a.txt".to_string()));
    assert!(rev1.deleted_untracked_paths.contains(&"b.txt".to_string()));
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("a.txt must be restored"),
        "original-a\n"
    );
    assert!(!repo.join("b.txt").exists(), "b.txt must be deleted");

    // Case 2: Staged deletion `git rm c.txt` PLUS recreated untracked `c.txt`.
    git_ok(&git, repo, "rm", &["c.txt"]).await;
    fs::write(repo.join("c.txt"), "recreated-untracked-c\n").expect("recreate c.txt");

    let rev2 = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-collide".to_string(),
            paths: vec!["c.txt".to_string()],
            confirmed: true,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("revert staged delete + recreated untracked file");

    assert!(rev2.reverted_tracked_paths.contains(&"c.txt".to_string()));
    assert!(rev2.deleted_untracked_paths.is_empty());
    assert_eq!(
        fs::read_to_string(repo.join("c.txt")).expect("c.txt must be restored"),
        "original-c\n"
    );

    let after = list_local_changes(&ctx).await.expect("status clean");
    assert_eq!(after.total_count, 0);

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn inline_diff_and_launch_diff_never_follow_untracked_symlink_outside_repo() {
    let git = test_git().await;
    let outer = TempDir::new().expect("outer tempdir");
    let repo = outer.path().join("repo");
    fs::create_dir_all(&repo).expect("mkdir repo");
    git_ok(&git, &repo, "init", &["-b", "main"]).await;
    git_ok(&git, &repo, "config", &["user.name", "GitQuay Test"]).await;
    git_ok(&git, &repo, "config", &["user.email", "test@gitquay.local"]).await;
    git_ok(&git, &repo, "config", &["core.autocrlf", "false"]).await;
    fs::write(repo.join("README.md"), "hi\n").expect("write README");
    git_ok(&git, &repo, "add", &["README.md"]).await;
    git_ok(&git, &repo, "commit", &["-m", "Init"]).await;

    let outside_dir = outer.path().join("outside_dir");
    fs::create_dir_all(&outside_dir).expect("mkdir outside_dir");
    let outside_secret = outside_dir.join("outside_secret.txt");
    fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_REPO_CONTENT\n").expect("write secret");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-symlink", &repo, git.clone()).await;
    let launcher = Arc::new(RecordingShellLauncher::default());
    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some("bcompare $REMOTE $LOCAL".to_string());
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(&repo).with_settings(settings),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>);

    // 1. Direct file symlink pointing outside the repository (always runs on Unix and Dev-Mode Windows).
    let link_path = repo.join("leak_link.txt");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&outside_secret, &link_path);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(&outside_secret, &link_path);

    if link_res.is_ok() {
        let diff = get_file_diff(
            &ctx,
            &FileDiffRequest {
                project_id: "p-symlink".to_string(),
                path: "leak_link.txt".to_string(),
                scope: FileDiffScope::Head,
            },
        )
        .await
        .expect("inline diff on untracked symlink should render link itself");
        assert!(diff.is_untracked);
        assert!(diff.patch.contains("new file mode 120000"));
        assert!(
            !diff.patch.contains("TOP_SECRET_OUTSIDE_REPO_CONTENT"),
            "inline diff must NEVER follow symlink and return outside file contents"
        );

        let launch_err = launch_file_diff(
            &ctx,
            &LaunchFileDiffRequest {
                project_id: "p-symlink".to_string(),
                path: "leak_link.txt".to_string(),
            },
        )
        .await
        .expect_err("external diff launch must reject symlink");
        assert_eq!(launch_err.category, ErrorCategory::InvalidInput);
        assert_eq!(launch_err.stage, "diff.launch.symlink_unsupported");
        assert!(launcher.launches().is_empty());
    }

    // 2. Directory symlink / NTFS junction pointing outside the repository (runs unprivileged on
    //    Windows via `mklink /J` as well as on Unix via `symlink`).
    let dir_link = repo.join("ext_dir");
    #[cfg(unix)]
    let dir_link_ok = std::os::unix::fs::symlink(&outside_dir, &dir_link).is_ok();
    #[cfg(windows)]
    let dir_link_ok = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &dir_link.to_string_lossy(),
            &outside_dir.to_string_lossy(),
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    assert!(
        dir_link_ok,
        "directory symlink or Windows NTFS junction creation must succeed"
    );

    let ancestor_diff_err = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-symlink".to_string(),
            path: "ext_dir/outside_secret.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect_err("inline diff must refuse path traversing outside repo via dir symlink/junction");
    assert_eq!(ancestor_diff_err.category, ErrorCategory::InvalidInput);

    let ancestor_launch_err = launch_file_diff(
        &ctx,
        &LaunchFileDiffRequest {
            project_id: "p-symlink".to_string(),
            path: "ext_dir/outside_secret.txt".to_string(),
        },
    )
    .await
    .expect_err("launch_file_diff must refuse path traversing outside repo via dir symlink/junction");
    assert_eq!(ancestor_launch_err.category, ErrorCategory::InvalidInput);
    assert!(launcher.launches().is_empty());

    // Clean up junction before TempDir drop on Windows.
    let _ = fs::remove_dir(&dir_link);
    manager.shutdown_all().await;
}

#[tokio::test]
async fn local_ignore_blocks_default_commit_when_renaming_out_of_ignored_directory() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    fs::create_dir_all(repo.join("Scratch")).expect("mkdir Scratch");
    fs::create_dir_all(repo.join("public")).expect("mkdir public");
    fs::write(repo.join("Scratch/secret.txt"), "local secret\n").expect("write secret");
    git_ok(&git, repo, "add", &["Scratch/secret.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Track Scratch/secret.txt"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-ren-ign", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    add_local_ignore(
        &ctx,
        &LocalIgnoreUpdateRequest {
            project_id: "p-ren-ign".to_string(),
            paths: vec!["Scratch".to_string()],
        },
    )
    .await
    .expect("ignore Scratch dir");

    // Rename tracked file OUT of ignored directory into a non-ignored directory.
    git_ok(&git, repo, "mv", &["Scratch/secret.txt", "public/secret.txt"]).await;

    let listing = list_local_changes(&ctx).await.expect("list changes");
    let item = listing
        .items
        .iter()
        .find(|i| i.path == "public/secret.txt")
        .expect("renamed entry present");
    assert_eq!(item.orig_path.as_deref(), Some("Scratch/secret.txt"));
    assert!(
        item.is_locally_ignored,
        "rename originating in locally ignored dir must be marked locally ignored"
    );
    assert_eq!(item.category, ChangeCategory::LocalIgnore);
    assert!(!item.default_selected);

    // Default commit selection must exclude the rename.
    let err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-ren-ign".to_string(),
            message: "Must not commit ignored rename by default".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("default commit must exclude rename whose source is locally ignored");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "commit.nothing_to_commit");

    // Explicit opt-in still succeeds.
    let explicit = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-ren-ign".to_string(),
            message: "Explicitly opt-in rename".to_string(),
            paths: Some(vec!["public/secret.txt".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect("explicit opt-in commit should succeed");
    assert_eq!(
        explicit.committed_paths,
        vec!["public/secret.txt".to_string()]
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn local_ignore_serializes_concurrent_add_and_remove_updates() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-conc-ign", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Fire 12 concurrent `add_local_ignore` calls and ensure zero lost updates.
    let mut add_tasks = Vec::new();
    for i in 0..12 {
        let ctx_c = ctx.clone();
        add_tasks.push(tokio::spawn(async move {
            add_local_ignore(
                &ctx_c,
                &LocalIgnoreUpdateRequest {
                    project_id: "p-conc-ign".to_string(),
                    paths: vec![format!("scratch/item_{i}.log")],
                },
            )
            .await
        }));
    }
    for task in add_tasks {
        task.await.expect("join add").expect("add_local_ignore ok");
    }

    let after_adds = list_local_ignore(&ctx).await.expect("list after adds");
    assert_eq!(after_adds.len(), 12, "all 12 concurrent adds must survive");
    for i in 0..12 {
        assert!(after_adds.contains(&format!("scratch/item_{i}.log")));
    }

    // Overlap 6 concurrent removes (even indices) with 4 concurrent adds (`extra_0..4`).
    let mut mixed_tasks = Vec::new();
    for i in (0..12).step_by(2) {
        let ctx_c = ctx.clone();
        mixed_tasks.push(tokio::spawn(async move {
            remove_local_ignore(
                &ctx_c,
                &LocalIgnoreUpdateRequest {
                    project_id: "p-conc-ign".to_string(),
                    paths: vec![format!("scratch/item_{i}.log")],
                },
            )
            .await
        }));
    }
    for j in 0..4 {
        let ctx_c = ctx.clone();
        mixed_tasks.push(tokio::spawn(async move {
            add_local_ignore(
                &ctx_c,
                &LocalIgnoreUpdateRequest {
                    project_id: "p-conc-ign".to_string(),
                    paths: vec![format!("scratch/extra_{j}.log")],
                },
            )
            .await
        }));
    }
    for task in mixed_tasks {
        task.await.expect("join mixed").expect("mixed update ok");
    }

    let final_list = list_local_ignore(&ctx).await.expect("final list");
    assert_eq!(final_list.len(), 10);
    for i in (1..12).step_by(2) {
        assert!(final_list.contains(&format!("scratch/item_{i}.log")));
    }
    for i in (0..12).step_by(2) {
        assert!(!final_list.contains(&format!("scratch/item_{i}.log")));
    }
    for j in 0..4 {
        assert!(final_list.contains(&format!("scratch/extra_{j}.log")));
    }

    manager.shutdown_all().await;
}

#[tokio::test]
async fn commit_and_push_validates_push_target_before_commit_and_reports_local_commit_on_failure() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-cap-guard", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    let head_before = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // 1. No remote configured -> fails BEFORE committing so HEAD does NOT move!
    fs::write(repo.join("pending.txt"), "hello\n").expect("write pending");
    let no_remote_err = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-cap-guard".to_string(),
            message: "Should not commit without remote".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit_and_push without remote must fail upfront");
    assert_eq!(no_remote_err.stage, "push.no_remote");
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        head_before,
        "HEAD must not advance when push target validation fails upfront"
    );

    // 2. Detached HEAD -> fails BEFORE committing so HEAD does NOT move!
    git_ok(&git, repo, "checkout", &["--detach", "HEAD"]).await;
    let detached_err = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-cap-guard".to_string(),
            message: "Should not commit on detached HEAD".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit_and_push on detached HEAD must fail upfront");
    assert_eq!(detached_err.stage, "push.detached_head");
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        head_before
    );

    // 3. Remote configured but unreachable -> commit succeeds, push fails, error MUST state
    //    that the commit is safely stored locally!
    git_ok(&git, repo, "checkout", &["main"]).await;
    let missing_remote = dir.path().join("does-not-exist-remote.git");
    git_ok(
        &git,
        repo,
        "remote",
        &["add", "origin", &missing_remote.to_string_lossy()],
    )
    .await;

    let post_commit_err = commit_and_push(
        &ctx,
        &CommitAndPushRequest {
            project_id: "p-cap-guard".to_string(),
            message: "Commit preserved despite unreachable remote".to_string(),
            paths: None,
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            remote: None,
            set_upstream_if_missing: true,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("push to missing remote must fail");
    assert!(
        post_commit_err.message.contains("safely stored locally"),
        "post-commit push failure must inform user their commit is safely stored locally: {}",
        post_commit_err.message
    );
    let head_after = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    assert_ne!(head_after, head_before, "local commit must remain stored");
    assert_eq!(
        post_commit_err.stage, "commit_and_push.push",
        "post-commit push failure must carry structured commit_and_push.push stage"
    );
    assert_eq!(
        post_commit_err.technical.committed_hash.as_deref(),
        Some(head_after.as_str()),
        "post-commit push failure must expose created commit OID in structured technical details"
    );
    assert_eq!(
        post_commit_err.technical.committed_branch.as_deref(),
        Some("main"),
        "post-commit push failure must expose the committed branch name in structured technical details"
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn push_unpushed_refuses_to_publish_provisional_commit_during_active_transaction() {
    let git = test_git().await;
    let workspace = TempDir::new().expect("workspace");
    let bare_remote = workspace.path().join("origin.git");
    let clone_a = workspace.path().join("clone_a");
    let clone_b = workspace.path().join("clone_b");

    fs::create_dir_all(&bare_remote).expect("mkdir bare");
    git_ok(&git, &bare_remote, "init", &["--bare", "-b", "main"]).await;

    fs::create_dir_all(&clone_a).expect("mkdir clone_a");
    git_ok(&git, &clone_a, "init", &["-b", "main"]).await;
    git_ok(&git, &clone_a, "config", &["user.name", "Alice"]).await;
    git_ok(&git, &clone_a, "config", &["user.email", "alice@gitquay.local"]).await;
    git_ok(&git, &clone_a, "config", &["core.autocrlf", "false"]).await;
    git_ok(
        &git,
        &clone_a,
        "remote",
        &["add", "origin", &bare_remote.to_string_lossy()],
    )
    .await;
    fs::write(clone_a.join("base.txt"), "v1\n").expect("write base");
    git_ok(&git, &clone_a, "add", &["base.txt"]).await;
    git_ok(&git, &clone_a, "commit", &["-m", "Initial"]).await;
    git_ok(&git, &clone_a, "push", &["-u", "origin", "main"]).await;

    git.run(
        GitCommand::new("clone")
            .cwd(workspace.path())
            .config("core.autocrlf", "false")
            .args([
                bare_remote.to_string_lossy().as_ref(),
                clone_b.to_string_lossy().as_ref(),
            ]),
    )
    .await
    .expect("clone B");
    git_ok(&git, &clone_b, "config", &["user.name", "Bob"]).await;
    git_ok(&git, &clone_b, "config", &["user.email", "bob@gitquay.local"]).await;

    // Remote advances with `remote_only.txt`; local advances with `local_only.txt`.
    fs::write(clone_b.join("remote_only.txt"), "remote\n").expect("write remote");
    git_ok(&git, &clone_b, "add", &["remote_only.txt"]).await;
    git_ok(&git, &clone_b, "commit", &["-m", "Remote advance"]).await;
    git_ok(&git, &clone_b, "push", &["origin", "main"]).await;

    fs::write(clone_a.join("local_only.txt"), "local\n").expect("write local");
    git_ok(&git, &clone_a, "add", &["local_only.txt"]).await;
    git_ok(&git, &clone_a, "commit", &["-m", "Local advance"]).await;

    git_ok(&git, &clone_a, "fetch", &["origin"]).await;
    let target_commit = git_ok(&git, &clone_a, "rev-parse", &["origin/main"])
        .await
        .trim()
        .to_string();

    // Start a real Zero-Stash Pull transaction and leave it in `ReadyToReview` (provisional merge!).
    let step = execute_transaction(
        &git,
        &clone_a,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "origin/main".to_string(),
            target_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute_transaction should reach ReadyToReview");
    assert_eq!(
        step.journal.state,
        TransactionState::ReadyToReview,
        "expected ReadyToReview transaction state, got {step:?}"
    );

    let remote_head_before = git_ok(&git, &bare_remote, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-tx-push", &clone_a, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(&clone_a),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    let err = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-tx-push".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect_err("push_unpushed must refuse to publish while a transaction is active");
    assert_eq!(err.category, ErrorCategory::TransactionFailed);
    assert!(err
        .recovery_actions
        .contains(&RecoveryAction::RollbackTransaction));

    let remote_head_after = git_ok(&git, &bare_remote, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();
    assert_eq!(
        remote_head_after, remote_head_before,
        "remote branch must remain completely unchanged"
    );

    manager.shutdown_all().await;
}

#[tokio::test]
async fn launch_file_diff_resolves_head_baseline_from_rename_source_for_text_and_unreal_assets() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    let uproject = repo.join("RenameGame.uproject");
    fs::write(&uproject, r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#)
        .expect("write uproject");
    fs::create_dir_all(repo.join("Content/Props")).expect("mkdir Content/Props");
    fs::write(repo.join("old_notes.txt"), "baseline-text-from-old-name\n")
        .expect("write old_notes");
    fs::write(
        repo.join("Content/Props/SM_OldCrate.uasset"),
        b"UASSET_OLD_CRATE_BYTES",
    )
    .expect("write old uasset");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Add text and uasset"]).await;

    // Rename both files and edit their contents.
    git_ok(&git, repo, "mv", &["old_notes.txt", "new_notes.txt"]).await;
    fs::write(repo.join("new_notes.txt"), "edited-text-at-new-name\n").expect("edit new_notes");
    git_ok(
        &git,
        repo,
        "mv",
        &[
            "Content/Props/SM_OldCrate.uasset",
            "Content/Props/SM_NewCrate.uasset",
        ],
    )
    .await;
    fs::write(
        repo.join("Content/Props/SM_NewCrate.uasset"),
        b"UASSET_NEW_CRATE_BYTES",
    )
    .expect("edit new uasset");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-ren-diff", repo, git.clone()).await;

    // 1. Renamed text file uses `HEAD:old_notes.txt` as the baseline temp file.
    let text_launcher = Arc::new(RecordingShellLauncher::default());
    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some("bcompare $REMOTE $LOCAL".to_string());
    let text_ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo)
            .with_adapter_id("generic")
            .with_settings(settings),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&text_launcher) as Arc<dyn ShellLauncher>);

    let text_res = launch_file_diff(
        &text_ctx,
        &LaunchFileDiffRequest {
            project_id: "p-ren-diff".to_string(),
            path: "new_notes.txt".to_string(),
        },
    )
    .await
    .expect("launch external text diff for renamed file");
    assert_eq!(text_res.method, LaunchDiffMethod::ExternalDiffTool);
    let text_launches = text_launcher.launches();
    assert_eq!(text_launches.len(), 1);
    let old_text_path = PathBuf::from(&text_launches[0].args[0]);
    assert_eq!(
        fs::read_to_string(&old_text_path).expect("read baseline text temp file"),
        "baseline-text-from-old-name\n",
        "renamed text file external diff must use rename source's HEAD baseline"
    );

    // 2. Renamed Unreal `.uasset` resolves `HEAD:Content/Props/SM_OldCrate.uasset` instead of failing with `unreal_no_base`.
    let engine_dir = TempDir::new().expect("engine dir");
    let ue_launcher = Arc::new(RecordingShellLauncher::default());
    let ue_ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo)
            .with_adapter_id("unreal")
            .with_project_file(&uproject)
            .with_engine_path_override(engine_dir.path()),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&ue_launcher) as Arc<dyn ShellLauncher>)
    .with_merge_proxy_executable(PathBuf::from("/mock/gitquay"));

    let ue_res = launch_file_diff(
        &ue_ctx,
        &LaunchFileDiffRequest {
            project_id: "p-ren-diff".to_string(),
            path: "Content/Props/SM_NewCrate.uasset".to_string(),
        },
    )
    .await
    .expect("launch Unreal diff for renamed .uasset");
    assert_eq!(ue_res.method, LaunchDiffMethod::UnrealMergeProxy);
    let ue_launches = ue_launcher.launches();
    assert_eq!(ue_launches.len(), 1);
    let remote_flag_idx = ue_launches[0]
        .args
        .iter()
        .position(|a| a == "--remote")
        .expect("--remote flag present");
    let old_uasset_path = PathBuf::from(&ue_launches[0].args[remote_flag_idx + 1]);
    assert_eq!(
        fs::read(&old_uasset_path).expect("read baseline uasset temp file"),
        b"UASSET_OLD_CRATE_BYTES",
        "renamed Unreal asset diff must materialize rename source's HEAD bytes"
    );

    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 10. Iteration-3 review regression tests: rename-only collision guard,
//     two-remote explicit push target, Git LFS asset materialization,
//     and bounded untracked inline diff reads
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rename_destination_only_rejects_unselected_replacement_in_commit_and_revert() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    fs::write(repo.join("a.txt"), "original-a\n").expect("write a.txt");
    git_ok(&git, repo, "add", &["a.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add a.txt"]).await;
    let head_before = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Stage rename `a.txt -> b.txt`, then recreate `a.txt` as an untracked replacement.
    git_ok(&git, repo, "mv", &["a.txt", "b.txt"]).await;
    fs::write(repo.join("a.txt"), "unselected-replacement-a\n").expect("recreate a.txt");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-ren-only", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Commit Only selecting ONLY `b.txt` must refuse rather than silently including `a.txt`.
    let commit_err = commit_only(
        &ctx,
        &CommitRequest {
            project_id: "p-ren-only".to_string(),
            message: "Commit rename destination only".to_string(),
            paths: Some(vec!["b.txt".to_string()]),
            auto_prefix: Some(false),
            task_key: None,
            commit_prefix: None,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("commit_only with only rename destination must reject unselected replacement");
    assert_eq!(commit_err.category, ErrorCategory::InvalidInput);
    assert_eq!(commit_err.stage, "commit.rename_source_collision");
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        head_before,
        "HEAD must remain unchanged when rename collision is rejected"
    );
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read a.txt"),
        "unselected-replacement-a\n"
    );

    // 2. Safe Revert selecting ONLY `b.txt` must refuse rather than overwriting untracked `a.txt`.
    let revert_err = revert_local_changes(
        &ctx,
        &RevertLocalChangesRequest {
            project_id: "p-ren-only".to_string(),
            paths: vec!["b.txt".to_string()],
            confirmed: true,
            allow_while_editor_running: false,
            auto_unlock_lfs: None,
        },
    )
    .await
    .expect_err("revert with only rename destination must reject unselected replacement");
    assert_eq!(revert_err.category, ErrorCategory::InvalidInput);
    assert_eq!(revert_err.stage, "revert.rename_source_collision");
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read a.txt after refused revert"),
        "unselected-replacement-a\n",
        "unselected replacement file at rename source must NOT be overwritten"
    );
    assert!(
        repo.join("b.txt").exists(),
        "b.txt must remain untouched when revert is refused"
    );

    assert_zero_stash(&git, repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn push_unpushed_explicit_remote_override_uses_local_branch_ref_not_upstream_merge_ref() {
    let git = test_git().await;
    let workspace = TempDir::new().expect("workspace");
    let upstream_bare = workspace.path().join("upstream.git");
    let fork_bare = workspace.path().join("fork.git");
    let local_repo = workspace.path().join("local");

    fs::create_dir_all(&upstream_bare).expect("mkdir upstream");
    fs::create_dir_all(&fork_bare).expect("mkdir fork");
    fs::create_dir_all(&local_repo).expect("mkdir local");

    git_ok(&git, &upstream_bare, "init", &["--bare", "-b", "main"]).await;
    git_ok(&git, &fork_bare, "init", &["--bare", "-b", "main"]).await;

    git_ok(&git, &local_repo, "init", &["-b", "main"]).await;
    git_ok(&git, &local_repo, "config", &["user.name", "Alice"]).await;
    git_ok(&git, &local_repo, "config", &["user.email", "alice@gitquay.local"]).await;
    git_ok(&git, &local_repo, "config", &["core.autocrlf", "false"]).await;
    git_ok(
        &git,
        &local_repo,
        "remote",
        &["add", "upstream", &upstream_bare.to_string_lossy()],
    )
    .await;
    git_ok(
        &git,
        &local_repo,
        "remote",
        &["add", "fork", &fork_bare.to_string_lossy()],
    )
    .await;

    fs::write(local_repo.join("base.txt"), "base\n").expect("write base");
    git_ok(&git, &local_repo, "add", &["base.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Initial main"]).await;
    git_ok(&git, &local_repo, "push", &["-u", "upstream", "main"]).await;
    git_ok(&git, &local_repo, "push", &["fork", "main"]).await;

    let initial_main_oid = git_ok(&git, &fork_bare, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();

    // Create a feature branch explicitly tracking `upstream/main` (different remote branch name!).
    git_ok(
        &git,
        &local_repo,
        "checkout",
        &["-b", "feature/my-fix", "--track", "upstream/main"],
    )
    .await;
    fs::write(local_repo.join("fix.txt"), "feature work\n").expect("write fix");
    git_ok(&git, &local_repo, "add", &["fix.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Feature commit"]).await;
    let feature_oid = git_ok(&git, &local_repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-two-remotes", &local_repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(&local_repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // Push explicitly to `fork` -> MUST update `fork/feature/my-fix`, NOT `fork/main`!
    let pushed = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-two-remotes".to_string(),
            remote: Some("fork".to_string()),
            set_upstream_if_missing: true,
            expected_branch: None,
            expected_commit: None,
        },
    )
    .await
    .expect("push to explicit fork remote should succeed");
    assert_eq!(pushed.remote, "fork");
    assert_eq!(pushed.branch, "feature/my-fix");

    let fork_feature_oid =
        git_ok(&git, &fork_bare, "rev-parse", &["refs/heads/feature/my-fix"])
            .await
            .trim()
            .to_string();
    assert_eq!(
        fork_feature_oid, feature_oid,
        "fork must receive commit on refs/heads/feature/my-fix"
    );

    let fork_main_after = git_ok(&git, &fork_bare, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();
    assert_eq!(
        fork_main_after, initial_main_oid,
        "fork/main must NOT be fast-forwarded when pushing feature branch to fork"
    );

    let upstream_main_after = git_ok(&git, &upstream_bare, "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();
    assert_eq!(
        upstream_main_after, initial_main_oid,
        "upstream/main must remain untouched"
    );

    assert_zero_stash(&git, &local_repo, handle.git_dir()).await;
    manager.shutdown_all().await;
}

#[tokio::test]
async fn launch_file_diff_materializes_git_lfs_tracked_unreal_asset_and_errors_when_filter_unavailable()
{
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Configure Git LFS strictly locally inside this temporary repository (zero host pollution).
    git_ok(&git, repo, "lfs", &["install", "--local"]).await;
    git_ok(&git, repo, "lfs", &["track", "*.uasset"]).await;

    let uproject = repo.join("LfsGame.uproject");
    fs::write(&uproject, r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#)
        .expect("write uproject");
    fs::create_dir_all(repo.join("Content/Actors")).expect("mkdir Content/Actors");

    let head_uasset_bytes: &[u8] = b"\xC1\x83\x2A\x9E_REAL_LFS_UASSET_HEAD_PAYLOAD_V1";
    let local_uasset_bytes: &[u8] = b"\xC1\x83\x2A\x9E_REAL_LFS_UASSET_LOCAL_PAYLOAD_V2";
    fs::write(repo.join("Content/Actors/BP_LfsHero.uasset"), head_uasset_bytes)
        .expect("write head uasset");
    git_ok(&git, repo, "add", &[".gitattributes", "LfsGame.uproject", "Content/Actors/BP_LfsHero.uasset"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add LFS-tracked Unreal asset"]).await;

    // Confirm raw Git blob in HEAD is an LFS pointer (proving LFS clean filter ran).
    let raw_head_blob = git_ok(&git, repo, "show", &["HEAD:Content/Actors/BP_LfsHero.uasset"]).await;
    assert!(
        raw_head_blob.starts_with("version https://git-lfs.github.com/spec/v1"),
        "expected LFS pointer in raw HEAD blob, got: {raw_head_blob}"
    );

    // Edit working-tree asset so we can diff HEAD vs Working Tree.
    fs::write(
        repo.join("Content/Actors/BP_LfsHero.uasset"),
        local_uasset_bytes,
    )
    .expect("edit local uasset");

    let engine_dir = TempDir::new().expect("engine dir");
    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-lfs-diff", repo, git.clone()).await;
    let launcher = Arc::new(RecordingShellLauncher::default());
    let ue_ctx = ProjectContext::new(repo)
        .with_adapter_id("unreal")
        .with_project_file(&uproject)
        .with_engine_path_override(engine_dir.path());
    let ctx = WorkflowContext::new(
        handle.clone(),
        ue_ctx,
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn ShellLauncher>)
    .with_merge_proxy_executable(PathBuf::from("/mock/gitquay"));

    // 1. With local LFS object & filters available, launch_file_diff materializes real asset bytes.
    let res = launch_file_diff(
        &ctx,
        &LaunchFileDiffRequest {
            project_id: "p-lfs-diff".to_string(),
            path: "Content/Actors/BP_LfsHero.uasset".to_string(),
        },
    )
    .await
    .expect("LFS-tracked Unreal asset diff must succeed");
    assert_eq!(res.method, LaunchDiffMethod::UnrealMergeProxy);
    let launches = launcher.launches();
    assert_eq!(launches.len(), 1);
    let remote_idx = launches[0]
        .args
        .iter()
        .position(|a| a == "--remote")
        .expect("--remote flag present");
    let materialized_old = PathBuf::from(&launches[0].args[remote_idx + 1]);
    assert_eq!(
        fs::read(&materialized_old).expect("read materialized LFS baseline"),
        head_uasset_bytes,
        "engine diff baseline MUST contain smudged LFS asset bytes, not the raw LFS pointer"
    );

    // 2. When LFS filters are disabled locally so `cat-file --filters` returns a raw LFS pointer,
    //    launch_file_diff must fail with a structured `diff.launch.lfs_unavailable` error.
    git_ok(&git, repo, "config", &["filter.lfs.required", "false"]).await;
    git_ok(&git, repo, "config", &["filter.lfs.process", ""]).await;
    git_ok(&git, repo, "config", &["filter.lfs.smudge", ""]).await;
    let unsmudged_err = launch_file_diff(
        &ctx,
        &LaunchFileDiffRequest {
            project_id: "p-lfs-diff".to_string(),
            path: "Content/Actors/BP_LfsHero.uasset".to_string(),
        },
    )
    .await
    .expect_err("unsmudged LFS pointer must return structured error");
    assert_eq!(unsmudged_err.stage, "diff.launch.lfs_unavailable");
    assert_eq!(unsmudged_err.category, ErrorCategory::Platform);

    // 3. When a required Git filter fails, launch_file_diff surfaces a structured filter error.
    git_ok(&git, repo, "config", &["filter.lfs.required", "true"]).await;
    git_ok(&git, repo, "config", &["filter.lfs.smudge", "exit 1"]).await;
    let filter_err = launch_file_diff(
        &ctx,
        &LaunchFileDiffRequest {
            project_id: "p-lfs-diff".to_string(),
            path: "Content/Actors/BP_LfsHero.uasset".to_string(),
        },
    )
    .await
    .expect_err("failing required filter must return structured error");
    assert_eq!(filter_err.stage, "diff.launch.materialize_head");

    manager.shutdown_all().await;
}

#[tokio::test]
async fn inline_diff_bounds_oversized_untracked_text_and_binary_files() {
    let git = test_git().await;
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Oversized untracked text file (~700 KiB > MAX_INLINE_DIFF_BYTES = 512 KiB).
    let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n"; // 64 bytes
    let oversized_text = line.repeat(11_200); // ~716 KiB
    assert!(oversized_text.len() > crate::workflows::commit_revert::MAX_INLINE_DIFF_BYTES);
    fs::write(repo.join("huge_export.txt"), &oversized_text).expect("write huge_export.txt");

    // Oversized untracked binary file (~700 KiB with NUL bytes near start).
    let mut oversized_bin = vec![b'B'; 700 * 1024];
    oversized_bin[16] = 0;
    oversized_bin[32] = 0;
    fs::write(repo.join("huge_capture.dat"), &oversized_bin).expect("write huge_capture.dat");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-bounded", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    let text_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-bounded".to_string(),
            path: "huge_export.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("oversized untracked text diff should succeed with truncation");
    assert!(text_diff.is_untracked);
    assert!(!text_diff.is_binary);
    assert!(text_diff.truncated, "oversized text preview must set truncated = true");
    assert!(
        text_diff.patch.len() <= crate::workflows::commit_revert::MAX_INLINE_DIFF_BYTES,
        "patch size {} exceeded MAX_INLINE_DIFF_BYTES",
        text_diff.patch.len()
    );
    assert!(text_diff.patch.starts_with("diff --git a/huge_export.txt b/huge_export.txt\n"));

    let bin_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-bounded".to_string(),
            path: "huge_capture.dat".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("oversized untracked binary diff should return binary result");
    assert!(bin_diff.is_untracked);
    assert!(bin_diff.is_binary);
    assert!(bin_diff.patch.is_empty());

    manager.shutdown_all().await;
}

#[tokio::test]
async fn push_unpushed_validates_expected_branch_and_commit_under_lock() {
    let git = test_git().await;
    let workspace = TempDir::new().expect("workspace");
    let bare_remote = workspace.path().join("origin.git");
    let local_repo = workspace.path().join("local");
    fs::create_dir_all(&bare_remote).expect("mkdir origin");
    fs::create_dir_all(&local_repo).expect("mkdir local");

    git_ok(&git, &bare_remote, "init", &["--bare", "-b", "main"]).await;
    git_ok(&git, &local_repo, "init", &["-b", "main"]).await;
    git_ok(&git, &local_repo, "config", &["user.name", "Alice"]).await;
    git_ok(&git, &local_repo, "config", &["user.email", "alice@gitquay.local"]).await;
    git_ok(&git, &local_repo, "config", &["core.autocrlf", "false"]).await;
    git_ok(
        &git,
        &local_repo,
        "remote",
        &["add", "origin", &bare_remote.to_string_lossy()],
    )
    .await;

    fs::write(local_repo.join("base.txt"), "base\n").expect("write base");
    git_ok(&git, &local_repo, "add", &["base.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Initial"]).await;
    git_ok(&git, &local_repo, "push", &["-u", "origin", "main"]).await;

    // Create feature/a with commit c1.
    git_ok(&git, &local_repo, "checkout", &["-b", "feature/a"]).await;
    fs::write(local_repo.join("a.txt"), "feature a\n").expect("write a");
    git_ok(&git, &local_repo, "add", &["a.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Feature A commit 1"]).await;
    let c1 = git_ok(&git, &local_repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Switch to feature/b and create an unrelated commit c2.
    git_ok(&git, &local_repo, "checkout", &["-b", "feature/b", "main"]).await;
    fs::write(local_repo.join("b.txt"), "feature b\n").expect("write b");
    git_ok(&git, &local_repo, "add", &["b.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Feature B commit"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-push-guard", &local_repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(&local_repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Retrying feature/a's push while on feature/b MUST fail with push.branch_mismatch
    //    and MUST NOT publish feature/b to origin!
    let branch_err = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-push-guard".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: Some("feature/a".to_string()),
            expected_commit: Some(c1.clone()),
        },
    )
    .await
    .expect_err("push retry after branch switch must be rejected");
    assert_eq!(branch_err.category, ErrorCategory::InvalidInput);
    assert_eq!(branch_err.stage, "push.branch_mismatch");

    let remote_refs = git_ok(&git, &bare_remote, "for-each-ref", &["--format=%(refname)"]).await;
    assert!(
        !remote_refs.contains("refs/heads/feature/b"),
        "feature/b must not be pushed when retry was bound to feature/a"
    );

    // 2. Switch back to feature/a and advance HEAD to c3 -> stale expected_commit c1 MUST fail.
    git_ok(&git, &local_repo, "checkout", &["feature/a"]).await;
    fs::write(local_repo.join("a2.txt"), "feature a 2\n").expect("write a2");
    git_ok(&git, &local_repo, "add", &["a2.txt"]).await;
    git_ok(&git, &local_repo, "commit", &["-m", "Feature A commit 2"]).await;
    let c3 = git_ok(&git, &local_repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    let commit_err = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-push-guard".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: Some("feature/a".to_string()),
            expected_commit: Some(c1),
        },
    )
    .await
    .expect_err("push retry after HEAD moved must be rejected");
    assert_eq!(commit_err.category, ErrorCategory::InvalidInput);
    assert_eq!(commit_err.stage, "push.commit_mismatch");

    let remote_refs_after_mismatch =
        git_ok(&git, &bare_remote, "for-each-ref", &["--format=%(refname)"]).await;
    assert!(
        !remote_refs_after_mismatch.contains("refs/heads/feature/a"),
        "feature/a must not be pushed on commit mismatch"
    );

    // 3. Matching expected_branch + expected_commit succeeds and publishes feature/a!
    let pushed = push_unpushed(
        &ctx,
        &PushUnpushedRequest {
            project_id: "p-push-guard".to_string(),
            remote: None,
            set_upstream_if_missing: true,
            expected_branch: Some("feature/a".to_string()),
            expected_commit: Some(c3.clone()),
        },
    )
    .await
    .expect("push with matching branch and commit guard must succeed");
    assert_eq!(pushed.branch, "feature/a");
    let remote_a = git_ok(&git, &bare_remote, "rev-parse", &["refs/heads/feature/a"])
        .await
        .trim()
        .to_string();
    assert_eq!(remote_a, c3);

    manager.shutdown_all().await;
}

#[tokio::test]
async fn diff_preview_and_commit_history_avoid_full_worktree_git_status_scans() {
    use crate::workflows::history_review::{list_commit_history, CommitHistoryRequest};
    use std::sync::Mutex;

    let observed_subcommands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let obs_clone = Arc::clone(&observed_subcommands);

    let git = test_git().await.with_command_observer(Arc::new(move |sub, _args| {
        obs_clone.lock().unwrap().push(sub.to_string());
    }));

    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path();
    git_ok(&git, repo, "init", &["-b", "main"]).await;
    git_ok(&git, repo, "config", &["user.name", "Alice"]).await;
    git_ok(&git, repo, "config", &["user.email", "alice@gitquay.local"]).await;
    git_ok(&git, repo, "config", &["core.autocrlf", "false"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-no-status-scan", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::with_defaults()),
    );

    // 1. Unborn repository: list_commit_history and get_file_diff (untracked + staged) must not run `git status`.
    fs::write(repo.join("unborn_untracked.txt"), "hello unborn\n").expect("write untracked");
    fs::write(repo.join("unborn_staged.txt"), "staged unborn\n").expect("write staged");
    git_ok(&git, repo, "add", &["unborn_staged.txt"]).await;

    observed_subcommands.lock().unwrap().clear();
    let unborn_history = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-no-status-scan".to_string(),
            branch: None,
            limit: Some(10),
            skip: None,
        },
    )
    .await
    .expect("unborn list_commit_history");
    assert_eq!(unborn_history.branch.as_deref(), Some("main"));
    assert_eq!(unborn_history.resolved_oid, None);
    assert!(unborn_history.commits.is_empty());

    let unborn_untracked = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-no-status-scan".to_string(),
            path: "unborn_untracked.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("unborn untracked diff");
    assert!(unborn_untracked.is_untracked);
    assert!(unborn_untracked.patch.contains("+hello unborn"));

    let unborn_staged = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-no-status-scan".to_string(),
            path: "unborn_staged.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("unborn staged diff");
    assert!(!unborn_staged.is_untracked);
    assert!(unborn_staged.patch.contains("+staged unborn"));

    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "unborn DiffPreview/Log entry points must never invoke git status, got: {cmds:?}"
        );
    }

    // 2. Normal repository: modified, untracked (with glob brackets), staged rename, and history.
    fs::write(repo.join("alpha.txt"), "line 1\nline 2\nline 3\n").expect("write alpha");
    fs::write(repo.join("old_name.txt"), "rename body 1\nrename body 2\n").expect("write old");
    git_ok(&git, repo, "add", &["alpha.txt", "old_name.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Initial commit"]).await;
    let head_sha = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    fs::write(repo.join("alpha.txt"), "line 1\nline 2 edited\nline 3\n").expect("edit alpha");
    fs::write(repo.join("asset[1].txt"), "literal untracked\n").expect("write literal untracked");
    git_ok(&git, repo, "mv", &["old_name.txt", "new_name.txt"]).await;

    observed_subcommands.lock().unwrap().clear();

    let mod_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-no-status-scan".to_string(),
            path: "alpha.txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("modified diff");
    assert!(!mod_diff.is_untracked);
    assert!(mod_diff.patch.contains("+line 2 edited"));

    let untracked_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-no-status-scan".to_string(),
            path: "asset[1].txt".to_string(),
            scope: FileDiffScope::Head,
        },
    )
    .await
    .expect("untracked literal diff");
    assert!(untracked_diff.is_untracked);
    assert!(untracked_diff.patch.contains("+literal untracked"));

    let rename_diff = get_file_diff(
        &ctx,
        &FileDiffRequest {
            project_id: "p-no-status-scan".to_string(),
            path: "new_name.txt".to_string(),
            scope: FileDiffScope::Staged,
        },
    )
    .await
    .expect("staged rename diff");
    assert!(!rename_diff.is_untracked);
    assert!(
        rename_diff.patch.contains("rename from old_name.txt")
            && rename_diff.patch.contains("rename to new_name.txt"),
        "expected rename metadata in diff patch, got: {}",
        rename_diff.patch
    );

    let history = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-no-status-scan".to_string(),
            branch: None,
            limit: Some(10),
            skip: None,
        },
    )
    .await
    .expect("normal list_commit_history");
    assert_eq!(history.branch.as_deref(), Some("main"));
    assert_eq!(history.resolved_oid.as_deref(), Some(head_sha.as_str()));
    assert_eq!(history.commits.len(), 1);

    // 3. Detached HEAD history also avoids `git status`.
    git_ok(&git, repo, "checkout", &["--detach", "HEAD"]).await;
    observed_subcommands.lock().unwrap().clear();
    let detached_history = list_commit_history(
        &ctx,
        &CommitHistoryRequest {
            project_id: "p-no-status-scan".to_string(),
            branch: None,
            limit: Some(10),
            skip: None,
        },
    )
    .await
    .expect("detached list_commit_history");
    assert_eq!(detached_history.branch, None);
    assert_eq!(
        detached_history.resolved_oid.as_deref(),
        Some(head_sha.as_str())
    );
    assert_eq!(detached_history.commits.len(), 1);

    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "DiffPreview/Log entry points must never invoke git status, got: {cmds:?}"
        );
    }

    manager.shutdown_all().await;
}

#[tokio::test]
async fn diff_preserves_status_renames_copies_baseline_for_staged_copy_with_modified_source() {
    use std::sync::Mutex;

    let observed_subcommands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let obs_clone = Arc::clone(&observed_subcommands);

    let git = test_git().await.with_command_observer(Arc::new(move |sub, _args| {
        obs_clone.lock().unwrap().push(sub.to_string());
    }));
    let dir = init_repo(&git, "main").await;
    let repo = dir.path();

    // Configure `status.renames=copies` while explicitly setting `diff.renames=false` to verify
    // that DiffPreview honors `status.renames` precedence identically to `git status`.
    git_ok(&git, repo, "config", &["status.renames", "copies"]).await;
    git_ok(&git, repo, "config", &["diff.renames", "false"]).await;

    let uproject = repo.join("CopyGame.uproject");
    fs::write(&uproject, r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#)
        .expect("write uproject");
    fs::create_dir_all(repo.join("Content/Props")).expect("mkdir Content/Props");

    let base_text = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\n";
    fs::write(repo.join("source_notes.txt"), base_text).expect("write source_notes");
    let base_uasset = b"UASSET_BASE_PROP_HEADER_0001_0002_0003_0004_0005_0006_0007_0008";
    fs::write(repo.join("Content/Props/SM_Source.uasset"), base_uasset)
        .expect("write source uasset");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Add copy source files"]).await;

    // Modify both sources AND stage copies of the original baselines so `git status` with
    // `status.renames=copies` classifies the new paths as `Copied` (`C`).
    fs::write(
        repo.join("source_notes.txt"),
        format!("{base_text}source_modified_line\n"),
    )
    .expect("modify source_notes");
    fs::write(repo.join("copied_notes.txt"), base_text).expect("write copied_notes");

    let mut modified_source_uasset = base_uasset.to_vec();
    modified_source_uasset.extend_from_slice(b"_SOURCE_MOD");
    fs::write(
        repo.join("Content/Props/SM_Source.uasset"),
        &modified_source_uasset,
    )
    .expect("modify source uasset");
    fs::write(repo.join("Content/Props/SM_Copy.uasset"), base_uasset)
        .expect("write copied uasset");

    git_ok(
        &git,
        repo,
        "add",
        &[
            "source_notes.txt",
            "copied_notes.txt",
            "Content/Props/SM_Source.uasset",
            "Content/Props/SM_Copy.uasset",
        ],
    )
    .await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "p-copy-diff", repo, git.clone()).await;

    observed_subcommands.lock().unwrap().clear();

    // 1. Inline diff for the copied text file uses the copy source baseline (`copy from`).
    let text_launcher = Arc::new(RecordingShellLauncher::default());
    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some("bcompare $REMOTE $LOCAL".to_string());
    let text_ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo)
            .with_adapter_id("generic")
            .with_settings(settings),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&text_launcher) as Arc<dyn ShellLauncher>);

    let inline_copy_diff = get_file_diff(
        &text_ctx,
        &FileDiffRequest {
            project_id: "p-copy-diff".to_string(),
            path: "copied_notes.txt".to_string(),
            scope: FileDiffScope::Staged,
        },
    )
    .await
    .expect("inline diff for staged copy");
    assert!(!inline_copy_diff.is_untracked);
    assert!(
        inline_copy_diff.patch.contains("copy from source_notes.txt")
            && inline_copy_diff.patch.contains("copy to copied_notes.txt"),
        "expected copy metadata in inline diff patch, got: {}",
        inline_copy_diff.patch
    );

    // 2. External text diff materializes `HEAD:source_notes.txt` as its baseline.
    let text_res = launch_file_diff(
        &text_ctx,
        &LaunchFileDiffRequest {
            project_id: "p-copy-diff".to_string(),
            path: "copied_notes.txt".to_string(),
        },
    )
    .await
    .expect("launch external text diff for staged copy");
    assert_eq!(text_res.method, LaunchDiffMethod::ExternalDiffTool);
    let text_launches = text_launcher.launches();
    assert_eq!(text_launches.len(), 1);
    let old_text_path = PathBuf::from(&text_launches[0].args[0]);
    assert_eq!(
        fs::read_to_string(&old_text_path).expect("read baseline text temp file"),
        base_text,
        "staged copy external diff must materialize copy source's HEAD baseline"
    );

    // 3. Unreal `.uasset` external diff resolves `HEAD:Content/Props/SM_Source.uasset` instead of
    //    failing with `diff.launch.unreal_no_base`.
    let engine_dir = TempDir::new().expect("engine dir");
    let ue_launcher = Arc::new(RecordingShellLauncher::default());
    let ue_ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo)
            .with_adapter_id("unreal")
            .with_project_file(&uproject)
            .with_engine_path_override(engine_dir.path()),
        Arc::new(AdapterRegistry::with_defaults()),
    )
    .with_shell_launcher(Arc::clone(&ue_launcher) as Arc<dyn ShellLauncher>)
    .with_merge_proxy_executable(PathBuf::from("/mock/gitquay"));

    let ue_res = launch_file_diff(
        &ue_ctx,
        &LaunchFileDiffRequest {
            project_id: "p-copy-diff".to_string(),
            path: "Content/Props/SM_Copy.uasset".to_string(),
        },
    )
    .await
    .expect("launch Unreal diff for staged copy .uasset");
    assert_eq!(ue_res.method, LaunchDiffMethod::UnrealMergeProxy);
    let ue_launches = ue_launcher.launches();
    assert_eq!(ue_launches.len(), 1);
    let remote_flag_idx = ue_launches[0]
        .args
        .iter()
        .position(|a| a == "--remote")
        .expect("--remote flag present");
    let old_uasset_path = PathBuf::from(&ue_launches[0].args[remote_flag_idx + 1]);
    assert_eq!(
        fs::read(&old_uasset_path).expect("read baseline uasset temp file"),
        base_uasset,
        "staged copy Unreal asset diff must materialize copy source's HEAD bytes"
    );

    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "copy diff resolution must not invoke git status, got: {cmds:?}"
        );
    }

    manager.shutdown_all().await;
}
