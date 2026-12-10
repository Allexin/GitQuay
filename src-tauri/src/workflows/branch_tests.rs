//! Real temporary-repository integration tests for Branch Management, `branchNaming` rules
//! engine, Diff with Branch, Zero-Stash Switch Branch, and Integrate workflows.
//!
//! Every test uses real temporary Git repositories (`tempfile::TempDir`), verifies command-level
//! invariants via `GitRunner::with_command_observer`, and asserts the zero-stash invariant
//! (neither `git stash` invocation, `refs/stash`, nor stash reflog ever exists).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tempfile::TempDir;
use tokio::sync::Notify;

use crate::adapter::{
    AdapterRegistry, ChangedFile, DetectedProject, DiffMergeTool, EditorProcess, EngineAction,
    EngineAdapter, GenericGitAdapter, ProjectContext, UnrealAdapter, UNREAL_ADAPTER_ID,
};
use crate::config::{load_repo_state, save_repo_state, AppSettings, ExternalToolsConfig, RepoConfigSource};
use crate::error::{AppError, ErrorCategory, RecoveryAction};
use crate::git::{DiffStatus, GitCommand, GitRunner};
use crate::platform::shell::ShellLauncher;
use crate::project::{
    FsWatcherConfig, MutationContentionPolicy, MutationOperation, ProjectActorConfig,
    ProjectHandle, ProjectManager, RemotePollConfig,
};
use crate::tx::{ConflictResolution, RecoveryState, TransactionState};
use crate::workflows::*;

// ---------------------------------------------------------------------------
// Test helpers & mocks
// ---------------------------------------------------------------------------

async fn test_git_with_no_stash_observer() -> (GitRunner, Arc<AtomicBool>) {
    let stash_called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stash_called);
    let git = GitRunner::resolve_default(None)
        .await
        .expect("system git >= 2.30 must be available")
        .with_command_observer(Arc::new(move |subcmd, _args| {
            if subcmd.eq_ignore_ascii_case("stash") {
                flag.store(true, Ordering::SeqCst);
            }
        }));
    (git, stash_called)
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

async fn git_commit_at_time(
    git: &GitRunner,
    repo: &Path,
    message: &str,
    iso_time: &str,
) -> String {
    git.run(
        GitCommand::new("commit")
            .cwd(repo)
            .args(["-m", message])
            .env("GIT_AUTHOR_DATE", iso_time)
            .env("GIT_COMMITTER_DATE", iso_time),
    )
    .await
    .expect("commit with timestamp")
    .stdout_str();
    git_ok(git, repo, "rev-parse", &["HEAD"]).await.trim().to_string()
}

async fn init_repo_with_origin(git: &GitRunner, default_branch: &str) -> (TempDir, TempDir) {
    let bare_dir = TempDir::new().expect("bare remote tempdir");
    git_ok(
        git,
        bare_dir.path(),
        "init",
        &["--bare", "-b", default_branch],
    )
    .await;

    let work_dir = TempDir::new().expect("work repo tempdir");
    let repo = work_dir.path();
    git_ok(git, repo, "init", &["-b", default_branch]).await;
    git_ok(git, repo, "config", &["user.name", "Allex"]).await;
    git_ok(git, repo, "config", &["user.email", "allex@gitquay.local"]).await;
    git_ok(git, repo, "config", &["core.autocrlf", "false"]).await;

    fs::write(repo.join("README.md"), "# GitQuay Branch Test\nline 2\n").expect("write README");
    git_ok(git, repo, "add", &["README.md"]).await;
    git_commit_at_time(git, repo, "Initial commit", "2026-01-01T10:00:00Z").await;

    let bare_url = bare_dir.path().to_string_lossy().replace('\\', "/");
    git_ok(git, repo, "remote", &["add", "origin", &bare_url]).await;
    git_ok(git, repo, "push", &["-u", "origin", default_branch]).await;
    git_ok(git, repo, "remote", &["set-head", "origin", default_branch]).await;

    (work_dir, bare_dir)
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

async fn assert_zero_stash(
    git: &GitRunner,
    repo: &Path,
    git_dir: &Path,
    stash_called: &AtomicBool,
) {
    assert!(
        !stash_called.load(Ordering::SeqCst),
        "git stash must NEVER be invoked"
    );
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
        _cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        self.launches.lock().expect("lock").push(RecordedLaunch {
            program: program.to_path_buf(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        });
        Ok(4321)
    }
}

struct MockEditorAdapter {
    running_editor: Option<EditorProcess>,
}

#[async_trait]
impl EngineAdapter for MockEditorAdapter {
    fn id(&self) -> &'static str {
        "mock_branch_engine"
    }
    fn display_name(&self) -> &'static str {
        "Mock Branch Engine"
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
// 1. branchNaming rules via gitquay.json, dgs.json fallback, strict/soft modes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn branch_naming_rules_work_with_gitquay_json_settings_override_and_strict_vs_soft_modes() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Configure gitquay.json with templates, validationRegex, validationHint, and strict: true.
    fs::write(
        repo.join("gitquay.json"),
        r#"{
  "version": 1,
  "branchNaming": {
    "defaultTemplate": "{user}/{name:PascalCase}",
    "templates": {
      "feature": "feature/{taskKey}",
      "bugfix": "bugfix/{taskKey}",
      "personal": "{user}/{date}-{name:kebab}"
    },
    "validationRegex": "^(feature/[A-Z]+-[0-9]+|bugfix/[A-Z]+-[0-9]+|[A-Za-z0-9_-]+/[A-Za-z0-9-]+)$",
    "validationHint": "Use feature/PROJ-123, bugfix/PROJ-123, or User/PascalCaseName",
    "strict": true
  }
}"#,
    )
    .expect("write gitquay.json");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "naming-proj", repo, git.clone()).await;
    let mut state = crate::config::load_repo_state(handle.git_dir()).unwrap();
    state.preferences.branch_user_handle = Some("AllexOverride".to_string());
    crate::config::save_repo_state(handle.git_dir(), &state).unwrap();
    let project_ctx = ProjectContext::new(repo);
    let ctx = WorkflowContext::new(
        handle.clone(),
        project_ctx,
        Arc::new(AdapterRegistry::default()),
    );

    let rules = get_branch_naming_rules(&ctx)
        .await
        .expect("get_branch_naming_rules");
    assert!(rules.is_configured);
    assert_eq!(rules.config_source, RepoConfigSource::GitQuayJson);
    assert_eq!(rules.resolved_user_handle, "AllexOverride");
    assert!(rules.rules.strict);
    assert_eq!(rules.available_templates.len(), 4);

    // 1. Default template uses settings user handle override + PascalCase transform.
    let preview_default = preview_branch_name(
        &ctx,
        &PreviewBranchNameRequest {
            project_id: "naming-proj".to_string(),
            name: Some("fix vehicle crash".to_string()),
            ..PreviewBranchNameRequest::default()
        },
    )
    .await
    .expect("preview default");
    assert_eq!(preview_default.candidate, "AllexOverride/FixVehicleCrash");
    assert!(preview_default.can_create);
    assert!(preview_default.matches_regex);

    // 2. Auto-select template by tracker taskType ("Bug" -> bugfix/{taskKey}).
    let preview_bug = preview_branch_name(
        &ctx,
        &PreviewBranchNameRequest {
            project_id: "naming-proj".to_string(),
            task_type: Some("Bug".to_string()),
            task_key: Some("PROJ-55".to_string()),
            ..PreviewBranchNameRequest::default()
        },
    )
    .await
    .expect("preview bug");
    assert_eq!(preview_bug.selected_template_key.as_deref(), Some("bugfix"));
    assert_eq!(preview_bug.candidate, "bugfix/PROJ-55");
    assert!(preview_bug.can_create);

    // 3. Strict mode blocks creating a non-matching branch name.
    let err = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "naming-proj".to_string(),
            branch_name: Some("bad_custom_branch".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: None,
            checkout: true,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("strict rule must reject non-matching branch");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "branch.naming.strict_violation");
    assert!(err.message.contains("Use feature/PROJ-123"));

    // 4. Create branch from template works cleanly.
    let created = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "naming-proj".to_string(),
            branch_name: None,
            template_key: None,
            task_type: Some("Bug".to_string()),
            task_key: Some("PROJ-55".to_string()),
            name: None,
            user: None,
            start_point: None,
            checkout: true,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("create branch from bugfix template");
    assert_eq!(created.branch_name, "bugfix/PROJ-55");
    assert!(created.checked_out);
    assert!(created.warnings.is_empty());

    // 5. Switch to soft mode via legacy dgs.json fallback (removing gitquay.json and cache).
    fs::remove_file(repo.join("gitquay.json")).expect("remove gitquay.json");
    let _ = fs::remove_file(handle.git_dir().join("gitquay").join("config.cached.json"));
    fs::write(
        repo.join("dgs.json"),
        r#"{
  "Version": 1,
  "BranchNaming": {
    "DefaultTemplate": "{user}/{name:snake}",
    "ValidationRegex": "^[A-Za-z]+/[a-z0-9_]+$",
    "ValidationHint": "Prefer user/snake_case",
    "Strict": false
  }
}"#,
    )
    .expect("write legacy dgs.json");

    let legacy_rules = get_branch_naming_rules(&ctx)
        .await
        .expect("load legacy dgs.json rules");
    assert_eq!(legacy_rules.config_source, RepoConfigSource::LegacyDgsJson);
    assert!(!legacy_rules.rules.strict);

    // Soft mode allows non-matching branch name while returning a clear warning.
    let soft_created = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "naming-proj".to_string(),
            branch_name: Some("experiment/Soft-Mode".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: None,
            checkout: false,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("soft mode should allow non-matching branch with warning");
    assert_eq!(soft_created.branch_name, "experiment/Soft-Mode");
    assert!(!soft_created.warnings.is_empty());
    assert!(soft_created.warnings[0].contains("Prefer user/snake_case"));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 2. Branch tree (Favorites, Local, Remotes), Create & Push, Delete Local
// ---------------------------------------------------------------------------

#[tokio::test]
async fn branch_tree_favorites_create_push_and_delete_local_lifecycle() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "tree-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Create & push a new branch from origin/main (verifies --no-track before push -u).
    let created = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: Some("feature/GQ-101".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: Some("origin/main".to_string()),
            checkout: true,
            push: true,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("create and push branch");
    assert_eq!(created.branch_name, "feature/GQ-101");
    assert!(created.checked_out);
    assert!(created.pushed);
    assert_eq!(created.remote.as_deref(), Some("origin"));
    assert_eq!(created.upstream.as_deref(), Some("origin/feature/GQ-101"));
    assert!(created.push_result.is_some());

    // Duplicate local branch creation is rejected cleanly.
    let dup_err = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: Some("feature/GQ-101".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: None,
            checkout: false,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("duplicate branch should fail");
    assert_eq!(dup_err.stage, "branch.create.exists");

    // 2. Pin local and remote favorites and inspect branch tree.
    let fav_local = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: "feature/GQ-101".to_string(),
            favorite: Some(true),
        },
    )
    .await
    .expect("favorite local branch");
    assert!(fav_local.is_favorite);

    let fav_remote = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: "origin/main".to_string(),
            favorite: None,
        },
    )
    .await
    .expect("toggle favorite remote branch");
    assert!(fav_remote.is_favorite);

    let tree = list_branch_tree(&ctx).await.expect("list_branch_tree");
    assert_eq!(tree.current_branch.as_deref(), Some("feature/GQ-101"));
    assert!(!tree.detached);
    assert_eq!(tree.local.len(), 2);
    assert_eq!(tree.remotes.len(), 2);
    assert!(
        tree.remotes.iter().all(|r| !r.refname.ends_with("/HEAD")),
        "symbolic remote HEAD must be excluded from branch tree"
    );
    assert_eq!(tree.favorites.len(), 2);
    assert_eq!(tree.favorites[0].name, "feature/GQ-101");
    assert_eq!(tree.favorites[0].task_key.as_deref(), Some("GQ-101"));
    assert!(tree.favorites[0].is_current);
    assert!(tree.favorites[0].is_favorite);
    assert_eq!(tree.favorites[1].name, "origin/main");
    assert_eq!(tree.favorites[1].remote_name.as_deref(), Some("origin"));
    assert_eq!(tree.favorites[1].branch_name, "main");

    // 3. Cannot delete the currently checked-out branch.
    let del_cur_err = delete_local_branch(
        &ctx,
        &DeleteLocalBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: "feature/GQ-101".to_string(),
            force: true,
        },
    )
    .await
    .expect_err("must refuse deleting current branch");
    assert_eq!(del_cur_err.category, ErrorCategory::InvalidInput);
    assert_eq!(del_cur_err.stage, "branch.delete.current_branch");

    // Add an unmerged commit on feature/GQ-101, then switch back to main.
    fs::write(repo.join("feature.txt"), "unmerged work\n").expect("write feature.txt");
    git_ok(&git, repo, "add", &["feature.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Unmerged feature commit"]).await;

    let switched = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "tree-proj".to_string(),
            target_branch: "main".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("switch back to main");
    assert!(switched.finalized);

    // 4. Safe delete refuses unmerged branch with clear structured AppError.
    let unmerged_err = delete_local_branch(
        &ctx,
        &DeleteLocalBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: "feature/GQ-101".to_string(),
            force: false,
        },
    )
    .await
    .expect_err("safe delete must reject unmerged branch");
    assert_eq!(unmerged_err.stage, "branch.delete.unmerged");

    // 5. Force delete removes the branch and prunes its stale favorite entry.
    let deleted = delete_local_branch(
        &ctx,
        &DeleteLocalBranchRequest {
            project_id: "tree-proj".to_string(),
            branch_name: "feature/GQ-101".to_string(),
            force: true,
        },
    )
    .await
    .expect("force delete unmerged branch");
    assert!(deleted.forced);
    assert_eq!(deleted.branch_name, "feature/GQ-101");

    let persisted_state = load_repo_state(handle.git_dir()).expect("load repo state");
    assert!(
        !persisted_state
            .favorite_branches
            .iter()
            .any(|b| b == "feature/GQ-101" || b == "refs/heads/feature/GQ-101"),
        "deleted local branch should be removed from favorites, found: {:?}",
        persisted_state.favorite_branches
    );
    assert!(
        persisted_state
            .favorite_branches
            .contains(&"refs/remotes/origin/main".to_string()),
        "unrelated remote favorite must remain persisted as full ref"
    );

    // Verify bare remote still has origin/feature/GQ-101 intact.
    let remote_refs = git
        .for_each_ref(bare_dir.path(), &["refs/heads"], None)
        .await
        .expect("bare refs");
    assert!(remote_refs
        .iter()
        .any(|r| r.refname == "refs/heads/feature/GQ-101"));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 3. Switch Branch: pre-flight, dirty zero-stash switch, conflict + rollback,
//    remote tracking checkout, and editor guard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switch_branch_preflight_transactional_dirty_switch_conflicts_and_remote_tracking() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create a second branch `feature/alt` that modifies README.md and adds alt.txt.
    git_ok(&git, repo, "switch", &["-c", "feature/alt"]).await;
    fs::write(repo.join("README.md"), "# Alt Branch Title\nline 2\n").expect("write README alt");
    fs::write(repo.join("alt.txt"), "from alt\n").expect("write alt.txt");
    git_ok(&git, repo, "add", &["README.md", "alt.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Alt branch changes"]).await;

    // Also push a remote-only branch `origin/remote-only` by pushing then deleting local.
    git_ok(&git, repo, "switch", &["-c", "remote-only", "main"]).await;
    fs::write(repo.join("remote_only.txt"), "remote only\n").expect("write remote_only");
    git_ok(&git, repo, "add", &["remote_only.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Remote only commit"]).await;
    git_ok(&git, repo, "push", &["origin", "remote-only"]).await;
    git_ok(&git, repo, "switch", &["main"]).await;
    git_ok(&git, repo, "branch", &["-D", "remote-only"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "switch-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Non-conflicting dirty working tree + pre-flight check.
    fs::write(repo.join("scratch.txt"), "local work\n").expect("write scratch");
    let preflight_clean = preflight_switch_branch(
        &ctx,
        &SwitchBranchPreflightRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "origin/remote-only".to_string(),
        },
    )
    .await
    .expect("preflight remote-only");
    assert!(preflight_clean.can_switch);
    assert!(preflight_clean.will_create_tracking_branch);
    assert_eq!(preflight_clean.resolved_local_branch, "remote-only");
    assert!(preflight_clean.potentially_conflicting_paths.is_empty());

    // Switch to remote-only branch: creates tracking branch and preserves untracked scratch.txt!
    let remote_switch = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "origin/remote-only".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("switch to remote-only branch");
    assert!(remote_switch.finalized);
    assert!(remote_switch.created_tracking_branch);
    assert_eq!(remote_switch.resolved_branch, "remote-only");
    assert_eq!(
        fs::read_to_string(repo.join("scratch.txt")).expect("read scratch"),
        "local work\n"
    );
    assert!(repo.join("remote_only.txt").exists());
    fs::remove_file(repo.join("scratch.txt")).expect("clean scratch");

    // Switch back to main.
    switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "main".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("switch back to main");

    // 2. Introduce conflicting tracked edit + colliding untracked file before switching to feature/alt.
    fs::write(repo.join("README.md"), "# Local Uncommitted Title\nline 2\n")
        .expect("modify README locally");
    fs::write(repo.join("alt.txt"), "local untracked colliding\n")
        .expect("write colliding alt.txt");

    let preflight_conflict = preflight_switch_branch(
        &ctx,
        &SwitchBranchPreflightRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "feature/alt".to_string(),
        },
    )
    .await
    .expect("preflight conflict");
    assert!(preflight_conflict.has_local_changes);
    assert_eq!(
        preflight_conflict.potentially_conflicting_paths,
        vec!["README.md".to_string()]
    );
    assert_eq!(
        preflight_conflict.colliding_untracked_paths,
        vec!["alt.txt".to_string()]
    );

    // Execute transactional switch -> pauses in LOCAL_CONFLICTS (never uses git stash).
    let conflicted_switch = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "feature/alt".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("conflicted switch returns transactional pause");
    assert!(!conflicted_switch.finalized);
    assert_eq!(
        conflicted_switch.step.journal.state,
        TransactionState::LocalConflicts
    );
    assert!(!conflicted_switch.step.conflicts.is_empty());

    // Cancel & rollback via command-facing workflow restores exact pre-operation branch
    // and byte-for-byte local edits!
    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "switch-proj".to_string(),
            transaction_id: Some(conflicted_switch.step.journal.id.clone()),
        },
    )
    .await
    .expect("cancel and rollback switch transaction via workflow");
    let status_after = git.status(repo, None).await.expect("status after rollback");
    assert_eq!(status_after.branch.head.as_deref(), Some("main"));
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("README restored"),
        "# Local Uncommitted Title\nline 2\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("alt.txt")).expect("colliding untracked restored"),
        "local untracked colliding\n"
    );

    // 3. Editor-running pre-flight guard blocks switching and creates zero stray tracking branches.
    let registry = AdapterRegistry::new(vec![Arc::new(MockEditorAdapter {
        running_editor: Some(EditorProcess {
            pid: 5555,
            name: "UnrealEditor.exe".to_string(),
            exe_path: None,
            project_file: None,
        }),
    })]);
    let guarded_ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo).with_adapter_id("mock_branch_engine"),
        Arc::new(registry),
    );

    let preflight_editor = preflight_switch_branch(
        &guarded_ctx,
        &SwitchBranchPreflightRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "feature/alt".to_string(),
        },
    )
    .await
    .expect("preflight with running editor");
    assert!(!preflight_editor.can_switch);
    assert!(preflight_editor.editor_running.is_some());
    assert!(preflight_editor
        .blocking_issues
        .iter()
        .any(|e| e.category == ErrorCategory::EditorRunning));

    let switch_err = switch_branch(
        &guarded_ctx,
        &SwitchBranchRequest {
            project_id: "switch-proj".to_string(),
            target_branch: "feature/alt".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("running editor must block switch_branch");
    assert_eq!(switch_err.category, ErrorCategory::EditorRunning);

    let _ = bare_dir;
    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 4. Diff with Branch (name-status -z, inline diff, external & Unreal merge-proxy diff)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn diff_with_branch_lists_changes_inline_and_launches_external_and_unreal_diffs() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Base files on main (including a .uproject and binary .uasset).
    fs::create_dir_all(repo.join("Source/Game")).expect("mkdir Source");
    fs::create_dir_all(repo.join("Content/Maps")).expect("mkdir Content");
    fs::write(
        repo.join("MyGame.uproject"),
        r#"{ "FileVersion": 3, "EngineAssociation": "5.4" }"#,
    )
    .expect("write uproject");
    fs::write(repo.join("Source/Game/Car.cpp"), "int speed = 50;\n").expect("write Car.cpp");
    fs::write(repo.join("Content/Maps/Track.uasset"), b"\x00UASSET_BASE_V1")
        .expect("write Track.uasset");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Add game files"]).await;

    // Create target branch modifying both Source and Content files + adding a doc.
    git_ok(&git, repo, "switch", &["-c", "feature/diff-target"]).await;
    fs::write(repo.join("Source/Game/Car.cpp"), "int speed = 120;\n").expect("update Car.cpp");
    fs::write(repo.join("Content/Maps/Track.uasset"), b"\x00UASSET_TARGET_V2")
        .expect("update Track.uasset");
    fs::write(repo.join("CHANGELOG.md"), "# Changes\n").expect("add CHANGELOG");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Target branch edits"]).await;

    // Advance main independently so two-dot vs three-dot differs.
    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join("main_only.txt"), "main diverged\n").expect("write main_only");
    git_ok(&git, repo, "add", &["main_only.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Main independent commit"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "diff-proj", repo, git.clone()).await;

    // Create a fake Unreal Editor binary inside temp dir for merge-proxy resolution.
    let fake_engine_dir = TempDir::new().expect("fake engine dir");
    let fake_editor_exe = fake_engine_dir
        .path()
        .join("Engine")
        .join("Binaries")
        .join("Win64")
        .join("UnrealEditor.exe");
    fs::create_dir_all(fake_editor_exe.parent().unwrap()).expect("mkdir engine");
    fs::write(&fake_editor_exe, b"stub").expect("write fake editor");

    let launcher = Arc::new(RecordingShellLauncher::default());
    let registry = AdapterRegistry::new(vec![Arc::new(UnrealAdapter::new())]);

    let settings = AppSettings {
        external_tools: ExternalToolsConfig {
            diff_tool: Some("code --diff $REMOTE $LOCAL".to_string()),
            ..ExternalToolsConfig::default()
        },
        ..AppSettings::default()
    };
    let project_ctx = ProjectContext::new(repo)
        .with_adapter_id(UNREAL_ADAPTER_ID)
        .with_project_file(repo.join("MyGame.uproject"))
        .with_engine_path_override(fake_engine_dir.path())
        .with_settings(settings);

    let ctx = WorkflowContext::new(handle.clone(), project_ctx, Arc::new(registry))
        .with_shell_launcher(launcher.clone())
        .with_merge_proxy_executable(PathBuf::from("gitquay-test-bin"));

    // 1. Three-dot diff lists only files changed on feature/diff-target since merge-base.
    let three_dot = diff_with_branch(
        &ctx,
        &BranchDiffRequest {
            project_id: "diff-proj".to_string(),
            target_branch: "feature/diff-target".to_string(),
            base_branch: None,
            three_dot: true,
        },
    )
    .await
    .expect("three-dot diff_with_branch");
    assert_eq!(three_dot.ahead_behind.ahead, 1);
    assert_eq!(three_dot.ahead_behind.behind, 1);
    assert_eq!(three_dot.total_count, 3);
    assert!(three_dot
        .files
        .iter()
        .any(|f| f.path == "Source/Game/Car.cpp"
            && f.status == DiffStatus::Modified
            && f.category == ChangeCategory::Source));
    assert!(three_dot
        .files
        .iter()
        .any(|f| f.path == "Content/Maps/Track.uasset"
            && f.is_binary_asset
            && f.category == ChangeCategory::Content));
    assert!(three_dot
        .files
        .iter()
        .any(|f| f.path == "CHANGELOG.md" && f.status == DiffStatus::Added));

    // 2. Two-dot diff also includes main_only.txt (deleted relative to target).
    let two_dot = diff_with_branch(
        &ctx,
        &BranchDiffRequest {
            project_id: "diff-proj".to_string(),
            target_branch: "feature/diff-target".to_string(),
            base_branch: None,
            three_dot: false,
        },
    )
    .await
    .expect("two-dot diff_with_branch");
    assert_eq!(two_dot.total_count, 4);
    assert!(two_dot
        .files
        .iter()
        .any(|f| f.path == "main_only.txt" && f.status == DiffStatus::Deleted));

    // 3. Inline unified text diff preview for Source/Game/Car.cpp.
    let inline = get_branch_file_diff(
        &ctx,
        &BranchFileDiffRequest {
            project_id: "diff-proj".to_string(),
            target_branch: "feature/diff-target".to_string(),
            base_branch: None,
            three_dot: true,
            path: "Source/Game/Car.cpp".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("get_branch_file_diff text");
    assert!(!inline.is_binary);
    assert!(inline.patch.contains("-int speed = 50;"));
    assert!(inline.patch.contains("+int speed = 120;"));

    // 4. External text diff launch materializes both branch revisions into temp files.
    let text_launch = launch_branch_file_diff(
        &ctx,
        &LaunchBranchFileDiffRequest {
            project_id: "diff-proj".to_string(),
            target_branch: "feature/diff-target".to_string(),
            base_branch: None,
            three_dot: true,
            path: "Source/Game/Car.cpp".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("launch_branch_file_diff text");
    assert_eq!(text_launch.method, LaunchDiffMethod::ExternalDiffTool);

    // 5. External Unreal asset diff launch routes to `merge-proxy --mode diff`.
    let asset_launch = launch_branch_file_diff(
        &ctx,
        &LaunchBranchFileDiffRequest {
            project_id: "diff-proj".to_string(),
            target_branch: "feature/diff-target".to_string(),
            base_branch: None,
            three_dot: true,
            path: "Content/Maps/Track.uasset".to_string(),
            old_path: None,
        },
    )
    .await
    .expect("launch_branch_file_diff uasset");
    assert_eq!(asset_launch.method, LaunchDiffMethod::UnrealMergeProxy);

    let launches = launcher.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].program, PathBuf::from("gitquay-test-bin"));
    assert!(launches[1].args.contains(&"merge-proxy".to_string()));
    assert!(launches[1].args.contains(&"--mode".to_string()));
    assert!(launches[1].args.contains(&"diff".to_string()));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 5. Integrate Branch into Current (Zero-Stash TX + Older File Warnings + Rollback)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn integrate_branch_into_current_detects_older_files_and_supports_zero_stash_review_and_rollback()
{
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    fs::create_dir_all(repo.join("Content")).expect("mkdir Content");
    fs::write(repo.join("Content/Hero.uasset"), b"\x00HERO_V0").expect("write Hero");
    fs::write(repo.join("shared.txt"), "line1\nline2\nline3\nline4\nline5\n")
        .expect("write shared.txt");
    git_ok(&git, repo, "add", &["."]).await;
    git_commit_at_time(&git, repo, "Base assets", "2026-02-01T10:00:00Z").await;

    // Source branch modifies Content/Hero.uasset and shared.txt at an EARLIER timestamp (11:00).
    git_ok(&git, repo, "switch", &["-c", "feature/older-work"]).await;
    fs::write(repo.join("Content/Hero.uasset"), b"\x00HERO_OLDER_BRANCH").expect("write Hero old");
    fs::write(
        repo.join("shared.txt"),
        "line1-from-source\nline2\nline3\nline4\nline5\n",
    )
    .expect("write shared source");
    fs::write(repo.join("new_from_source.txt"), "hello\n").expect("write new file");
    git_ok(&git, repo, "add", &["."]).await;
    git_commit_at_time(&git, repo, "Earlier source edits", "2026-02-01T11:00:00Z").await;

    // Current branch (main) modifies the same files at a NEWER timestamp (15:00).
    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join("Content/Hero.uasset"), b"\x00HERO_NEWER_MAIN").expect("write Hero new");
    fs::write(
        repo.join("shared.txt"),
        "line1\nline2\nline3\nline4\nline5-from-main\n",
    )
    .expect("write shared main");
    git_ok(&git, repo, "add", &["."]).await;
    git_commit_at_time(&git, repo, "Newer main edits", "2026-02-01T15:00:00Z").await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "integrate-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Pre-flight detects both older-file warnings (binary .uasset and text shared.txt).
    let preflight = preflight_integrate_branch(
        &ctx,
        &IntegratePreflightRequest {
            project_id: "integrate-proj".to_string(),
            source_branch: "feature/older-work".to_string(),
            check_older_files: true,
        },
    )
    .await
    .expect("preflight_integrate_branch");
    assert!(preflight.can_integrate);
    assert!(!preflight.already_merged);
    assert_eq!(preflight.older_file_warnings.len(), 2);
    let hero_warn = preflight
        .older_file_warnings
        .iter()
        .find(|w| w.path == "Content/Hero.uasset")
        .expect("Content/Hero.uasset warning");
    assert!(hero_warn.is_binary_asset);
    assert_eq!(hero_warn.age_delta_secs, 4 * 3600);

    // 2. Integrating with binary conflict pauses in MERGE_CONFLICTS and includes older_file_warnings;
    //    local dirty file is safely snapshotted and restored on Cancel & Rollback.
    fs::write(repo.join("README.md"), "# Dirty local note\nline 2\n").expect("dirty README");
    let res = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "integrate-proj".to_string(),
            source_branch: "feature/older-work".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("integrate starts transactional merge");
    assert!(!res.finalized);
    assert_eq!(res.step.journal.state, TransactionState::MergeConflicts);
    assert_eq!(res.older_file_warnings.len(), 2);
    assert!(res
        .step
        .conflicts
        .iter()
        .any(|c| c.path == "Content/Hero.uasset"));

    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "integrate-proj".to_string(),
            transaction_id: Some(res.step.journal.id.clone()),
        },
    )
    .await
    .expect("cancel and rollback integrate via workflow");
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("README restored"),
        "# Dirty local note\nline 2\n"
    );
    assert_eq!(
        fs::read(repo.join("Content/Hero.uasset")).expect("Hero restored"),
        b"\x00HERO_NEWER_MAIN"
    );

    // 3. Clean branch integrate with dirty tree pauses in READY_TO_REVIEW (auto_finalize: false),
    //    then finalizes cleanly while preserving dirty README.md!
    git_ok(&git, repo, "checkout", &["--", "README.md"]).await;
    git_ok(&git, repo, "switch", &["-c", "feature/clean-merge", "main"]).await;
    fs::write(repo.join("clean_feature.txt"), "clean merge\n").expect("write clean_feature");
    git_ok(&git, repo, "add", &["clean_feature.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Clean feature commit"]).await;
    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join("README.md"), "# Keep my dirty edit\nline 2\n").expect("re-dirty README");

    let clean_int = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "integrate-proj".to_string(),
            source_branch: "feature/clean-merge".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("clean integrate pauses for review");
    assert!(!clean_int.finalized);
    assert_eq!(clean_int.step.journal.state, TransactionState::ReadyToReview);
    assert!(clean_int.older_file_warnings.is_empty());

    let finalized = apply_transaction(
        &ctx,
        &ApplyTransactionRequest {
            project_id: "integrate-proj".to_string(),
            transaction_id: clean_int.step.journal.id.clone(),
        },
    )
    .await
    .expect("apply clean integrate via workflow");
    assert!(finalized
        .changed_files
        .iter()
        .any(|f| f.path == "clean_feature.txt"));
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("dirty edit preserved"),
        "# Keep my dirty edit\nline 2\n"
    );
    assert!(repo.join("clean_feature.txt").exists());

    // 4. Integrating current branch into itself is rejected.
    let self_err = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "integrate-proj".to_string(),
            source_branch: "main".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("cannot integrate branch into itself");
    assert_eq!(self_err.stage, "branch.integrate.same_branch");

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 6. Integrate Current into Branch (push with confirmation + non-FF rejection)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn integrate_current_into_branch_requires_confirmation_and_handles_non_ff_rejection() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create and push feature branch tracking origin/feature/GQ-77.
    git_ok(&git, repo, "switch", &["-c", "feature/GQ-77"]).await;
    fs::write(repo.join("feature77.txt"), "ready to ship\n").expect("write feature77");
    git_ok(&git, repo, "add", &["feature77.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Ship GQ-77"]).await;
    git_ok(&git, repo, "push", &["-u", "origin", "feature/GQ-77"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "int-push-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Refused when confirmed == false.
    let unconfirmed_err = integrate_current_into_branch(
        &ctx,
        &IntegrateCurrentIntoBranchRequest {
            project_id: "int-push-proj".to_string(),
            target_branch: "origin/main".to_string(),
            remote: None,
            confirmed: false,
        },
    )
    .await
    .expect_err("must require explicit confirmation");
    assert_eq!(unconfirmed_err.category, ErrorCategory::InvalidInput);
    assert_eq!(
        unconfirmed_err.stage,
        "branch.integrate_push.confirmation_required"
    );

    // 2. Fast-forward integrate push succeeds when confirmed == true and preserves upstream!
    let pushed = integrate_current_into_branch(
        &ctx,
        &IntegrateCurrentIntoBranchRequest {
            project_id: "int-push-proj".to_string(),
            target_branch: "origin/main".to_string(),
            remote: None,
            confirmed: true,
        },
    )
    .await
    .expect("integrate push should succeed on fast-forward");
    assert_eq!(pushed.source_branch, "feature/GQ-77");
    assert_eq!(pushed.remote, "origin");
    assert_eq!(pushed.target_branch, "main");
    assert!(!pushed.up_to_date);

    let status_after = git.status(repo, None).await.expect("status");
    assert_eq!(
        status_after.branch.upstream.as_deref(),
        Some("origin/feature/GQ-77"),
        "integrate push must NOT overwrite current branch's tracking upstream"
    );

    // Verify bare origin/main now equals feature/GQ-77 HEAD.
    let local_head = git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();
    let bare_main = git_ok(&git, bare_dir.path(), "rev-parse", &["refs/heads/main"])
        .await
        .trim()
        .to_string();
    assert_eq!(bare_main, local_head);

    // 3. Diverge origin/main from a second clone, then attempt integrate push -> non-FF rejection!
    let clone2_dir = TempDir::new().expect("clone2");
    let bare_url = bare_dir.path().to_string_lossy().replace('\\', "/");
    git_ok(
        &git,
        clone2_dir.path(),
        "clone",
        &["-b", "main", &bare_url, "."],
    )
    .await;
    git_ok(&git, clone2_dir.path(), "config", &["user.name", "Other Dev"]).await;
    git_ok(
        &git,
        clone2_dir.path(),
        "config",
        &["user.email", "other@gitquay.local"],
    )
    .await;
    fs::write(clone2_dir.path().join("other.txt"), "remote moved\n").expect("write other");
    git_ok(&git, clone2_dir.path(), "add", &["other.txt"]).await;
    git_ok(&git, clone2_dir.path(), "commit", &["-m", "Remote main moved"]).await;
    git_ok(&git, clone2_dir.path(), "push", &["origin", "main"]).await;

    fs::write(repo.join("feature77.txt"), "diverged local commit\n").expect("edit feature77");
    git_ok(&git, repo, "add", &["feature77.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Diverged local commit"]).await;

    let non_ff_err = integrate_current_into_branch(
        &ctx,
        &IntegrateCurrentIntoBranchRequest {
            project_id: "int-push-proj".to_string(),
            target_branch: "main".to_string(),
            remote: Some("origin".to_string()),
            confirmed: true,
        },
    )
    .await
    .expect_err("non-fast-forward integrate push must be rejected");
    assert_eq!(non_ff_err.category, ErrorCategory::GitPushRejected);
    assert!(non_ff_err
        .recovery_actions
        .contains(&RecoveryAction::UpdateFromServer));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 7. Dual-Lane Isolation Enforcement on Branch Commands
// ---------------------------------------------------------------------------

#[tokio::test]
async fn branch_workflows_enforce_dual_lane_isolation() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "lane-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered_tx = Arc::clone(&entered);
    let release_rx = Arc::clone(&release);
    let handle_bg = handle.clone();

    let blocker = tokio::spawn(async move {
        handle_bg
            .run_mutation(
                MutationOperation::Pull,
                MutationContentionPolicy::Reject,
                || async move {
                    entered_tx.notify_one();
                    release_rx.notified().await;
                    Ok(())
                },
            )
            .await
            .expect("blocker mutation succeeds");
    });

    entered.notified().await;

    // Background Read-Only branch query is paused/cancelled while Mutation Lane is active.
    let bg_err = list_branch_tree(&ctx)
        .await
        .expect_err("background branch listing must be paused during active mutation");
    assert_eq!(bg_err.category, ErrorCategory::Cancelled);

    // Concurrent Exclusive Mutation branch & transaction operations are rejected cleanly.
    let mut_err = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "lane-proj".to_string(),
            branch_name: Some("concurrent-branch".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: None,
            checkout: false,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("concurrent mutation must be rejected");
    assert_eq!(mut_err.stage, "project.mutation.busy");

    let fav_err = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "lane-proj".to_string(),
            branch_name: "refs/heads/main".to_string(),
            favorite: Some(true),
        },
    )
    .await
    .expect_err("toggle_favorite_branch must enforce exclusive mutation lane");
    assert_eq!(fav_err.stage, "project.mutation.busy");

    let tx_err = cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "lane-proj".to_string(),
            transaction_id: None,
        },
    )
    .await
    .expect_err("transaction workflow must enforce exclusive mutation lane");
    assert_eq!(tx_err.stage, "project.mutation.busy");

    release.notify_one();
    blocker.await.expect("join blocker");

    // Once idle, branch listing succeeds immediately.
    let tree = list_branch_tree(&ctx).await.expect("tree after idle");
    assert_eq!(tree.local.len(), 1);

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 8. Create Branch Checkout Safety (--no-overwrite-ignore)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_branch_checkout_preserves_ignored_local_file_on_collision() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Commit `ignored.log` on branch `base-with-log`.
    git_ok(&git, repo, "switch", &["-c", "base-with-log"]).await;
    fs::write(repo.join("ignored.log"), "tracked on base\n").expect("write tracked ignored.log");
    git_ok(&git, repo, "add", &["ignored.log"]).await;
    git_ok(&git, repo, "commit", &["-m", "Track ignored.log on base"]).await;

    // On main, ignore `ignored.log` and create a local ignored file with user data.
    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join(".gitignore"), "ignored.log\n").expect("write .gitignore");
    git_ok(&git, repo, "add", &["-f", ".gitignore"]).await;
    git_ok(&git, repo, "commit", &["-m", "Ignore ignored.log on main"]).await;
    fs::write(repo.join("ignored.log"), "precious local ignored data\n")
        .expect("write local ignored.log");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "ignore-safe-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // Creating and checking out a branch from `base-with-log` must refuse rather than clobbering
    // the local ignored file.
    let err = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "ignore-safe-proj".to_string(),
            branch_name: Some("feature/from-base".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: Some("base-with-log".to_string()),
            checkout: true,
            push: false,
            remote: None,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("checkout must not overwrite ignored local file");
    assert_eq!(err.category, ErrorCategory::GitCommandFailed);

    // Local ignored file survives byte-for-byte, HEAD stays on main, and branch was not created.
    assert_eq!(
        fs::read_to_string(repo.join("ignored.log")).expect("read ignored.log"),
        "precious local ignored data\n"
    );
    let status = git.status(repo, None).await.expect("status");
    assert_eq!(status.branch.head.as_deref(), Some("main"));
    let refs = git
        .for_each_ref(repo, &["refs/heads/feature/from-base"], None)
        .await
        .expect("check branch not created");
    assert!(refs.is_empty());

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 9. Command-Facing Transaction Completion (Resolve -> Continue -> Apply / Cancel)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn transaction_workflow_commands_drive_conflict_resolution_continue_apply_and_recovery() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create diverging edits to `conflict.txt` on `feature/conflict` vs `main`.
    fs::write(repo.join("conflict.txt"), "base line\n").expect("write base");
    git_ok(&git, repo, "add", &["conflict.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Add conflict.txt"]).await;

    git_ok(&git, repo, "switch", &["-c", "feature/conflict"]).await;
    fs::write(repo.join("conflict.txt"), "server branch line\n").expect("write feature");
    fs::write(repo.join("extra.txt"), "from feature\n").expect("write extra");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Feature conflict change"]).await;

    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join("conflict.txt"), "local main line\n").expect("write main");
    git_ok(&git, repo, "add", &["conflict.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Main conflict change"]).await;

    // Also add an unrelated dirty local file that must survive the entire transaction.
    fs::write(repo.join("README.md"), "# Dirty README preserved\nline 2\n").expect("dirty README");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "tx-wf-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Start Integrate -> pauses in MERGE_CONFLICTS.
    let started = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "tx-wf-proj".to_string(),
            source_branch: "feature/conflict".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("start conflicted integrate");
    let tx_id = started.step.journal.id.clone();
    assert_eq!(started.step.journal.state, TransactionState::MergeConflicts);

    // 2. Inspect via `get_transaction_state`.
    let inspected = get_transaction_state(&ctx)
        .await
        .expect("get_transaction_state");
    assert!(matches!(
        inspected.recovery,
        RecoveryState::TransactionRecoveryRequired { .. }
    ));
    assert_eq!(inspected.conflicts.len(), 1);
    assert_eq!(inspected.conflicts[0].path, "conflict.txt");

    // 3. Resolve conflict via `resolve_transaction_conflict` (UseServer -> server branch line).
    let resolved = resolve_transaction_conflict(
        &ctx,
        &ResolveTransactionConflictRequest {
            project_id: "tx-wf-proj".to_string(),
            transaction_id: tx_id.clone(),
            paths: vec!["conflict.txt".to_string()],
            resolution: ConflictResolution::UseServer,
        },
    )
    .await
    .expect("resolve conflict via workflow");
    assert!(resolved.conflicts.is_empty());

    // 4. Advance via `continue_transaction` -> commits Phase 1 merge, reapplies dirty README -> READY_TO_REVIEW.
    let continued = continue_transaction(
        &ctx,
        &ContinueTransactionRequest {
            project_id: "tx-wf-proj".to_string(),
            transaction_id: tx_id.clone(),
        },
    )
    .await
    .expect("continue transaction via workflow");
    assert_eq!(continued.journal.state, TransactionState::ReadyToReview);

    // 5. Finalize via `apply_transaction`.
    let applied = apply_transaction(
        &ctx,
        &ApplyTransactionRequest {
            project_id: "tx-wf-proj".to_string(),
            transaction_id: tx_id,
        },
    )
    .await
    .expect("apply transaction via workflow");
    assert!(applied.changed_files.iter().any(|f| f.path == "extra.txt"));
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read conflict.txt"),
        "server branch line\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("dirty README preserved"),
        "# Dirty README preserved\nline 2\n"
    );

    // 6. Transaction state is now Clean and subsequent mutations are unblocked.
    let after = get_transaction_state(&ctx)
        .await
        .expect("get_transaction_state after apply");
    assert_eq!(after.recovery, RecoveryState::Clean);
    assert!(after.active_journal.is_none());

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 10. Transactional Remote Tracking Branch Creation, Cancel, and Crash Recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switch_to_remote_only_branch_cancel_and_recovery_cleans_up_tracking_branch() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create a remote-only branch `origin/remote-tx` that modifies `README.md`.
    git_ok(&git, repo, "switch", &["-c", "remote-tx"]).await;
    fs::write(repo.join("README.md"), "# Remote TX Title\nline 2\n").expect("write README remote");
    fs::write(repo.join("remote_tx.txt"), "remote tx file\n").expect("write remote_tx.txt");
    git_ok(&git, repo, "add", &["."]).await;
    git_ok(&git, repo, "commit", &["-m", "Remote tx commit"]).await;
    git_ok(&git, repo, "push", &["origin", "remote-tx"]).await;
    git_ok(&git, repo, "switch", &["main"]).await;
    git_ok(&git, repo, "branch", &["-D", "remote-tx"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "remote-tx-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Dirty README.md locally -> switch to `origin/remote-tx` pauses in LOCAL_CONFLICTS.
    fs::write(repo.join("README.md"), "# Local Dirty Title\nline 2\n").expect("dirty README");
    let paused = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "remote-tx-proj".to_string(),
            target_branch: "origin/remote-tx".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("conflicted switch to remote-only branch pauses");
    assert!(!paused.finalized);
    assert!(paused.created_tracking_branch);
    assert_eq!(paused.step.journal.state, TransactionState::LocalConflicts);
    assert_eq!(
        paused.step.journal.create_tracking_from_ref.as_deref(),
        Some("refs/remotes/origin/remote-tx")
    );

    // Cancel via workflow -> restores `main`, restores `README.md`, AND deletes the newly
    // created local `remote-tx` branch + its `.git/config` upstream tracking settings!
    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "remote-tx-proj".to_string(),
            transaction_id: Some(paused.step.journal.id.clone()),
        },
    )
    .await
    .expect("cancel remote tracking switch");

    let status = git.status(repo, None).await.expect("status after cancel");
    assert_eq!(status.branch.head.as_deref(), Some("main"));
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("README restored"),
        "# Local Dirty Title\nline 2\n"
    );
    let local_refs = git
        .for_each_ref(repo, &["refs/heads/remote-tx"], None)
        .await
        .expect("for-each-ref remote-tx");
    assert!(
        local_refs.is_empty(),
        "cancelled remote-only switch must remove the newly created local branch"
    );
    let tracked_remote = git
        .run(
            GitCommand::new("config")
                .cwd(repo)
                .args(["--get", "branch.remote-tx.remote"]),
        )
        .await;
    assert!(
        tracked_remote.is_err(),
        "cancelled remote-only switch must also remove branch.remote-tx.remote config"
    );

    // 2. Crash recovery scenario: pause in READY_TO_REVIEW (`auto_finalize: false`), inspect
    //    recovery state, then roll back via `cancel_transaction_workflow(transaction_id: None)`!
    git_ok(&git, repo, "checkout", &["--", "README.md"]).await;
    let paused_clean = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "remote-tx-proj".to_string(),
            target_branch: "origin/remote-tx".to_string(),
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("clean switch paused in READY_TO_REVIEW");
    assert_eq!(
        paused_clean.step.journal.state,
        TransactionState::ReadyToReview
    );

    let recovery_status = get_transaction_state(&ctx)
        .await
        .expect("inspect recovery state");
    assert!(matches!(
        recovery_status.recovery,
        RecoveryState::TransactionRecoveryRequired {
            can_resume: true,
            ..
        }
    ));

    // Verify resume works while paused, then recovery rollback cleans up the tracking branch too.
    let resumed = resume_transaction_workflow(&ctx)
        .await
        .expect("resume paused switch");
    assert_eq!(resumed.journal.state, TransactionState::ReadyToReview);

    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "remote-tx-proj".to_string(),
            transaction_id: None,
        },
    )
    .await
    .expect("recovery rollback removes tracking branch");

    let local_refs_after_recovery = git
        .for_each_ref(repo, &["refs/heads/remote-tx"], None)
        .await
        .expect("for-each-ref after recovery");
    assert!(local_refs_after_recovery.is_empty());
    let status_after_recovery = git.status(repo, None).await.expect("status");
    assert_eq!(status_after_recovery.branch.head.as_deref(), Some("main"));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 11. Favorite Full-Ref Identity Isolation & Legacy Short-Name Backwards Compat
// ---------------------------------------------------------------------------

#[tokio::test]
async fn favorites_preserve_full_ref_identities_and_legacy_short_name_lookup() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create a local branch literally named `origin/main` so both `refs/heads/origin/main`
    // and `refs/remotes/origin/main` exist simultaneously!
    git_ok(&git, repo, "branch", &["--no-track", "origin/main", "main"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "fav-ref-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // Ambiguous short name is rejected when both local and remote exist.
    let ambig = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "fav-ref-proj".to_string(),
            branch_name: "origin/main".to_string(),
            favorite: Some(true),
        },
    )
    .await
    .expect_err("ambiguous short name must be rejected when local and remote share it");
    assert_eq!(ambig.stage, "branch.favorite.ambiguous");

    // Pin the remote branch by full ref identity.
    let pinned = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "fav-ref-proj".to_string(),
            branch_name: "refs/remotes/origin/main".to_string(),
            favorite: Some(true),
        },
    )
    .await
    .expect("pin remote ref");
    assert!(pinned.is_favorite);
    assert_eq!(pinned.branch_name, "refs/remotes/origin/main");

    // Verify branch tree puts ONLY the remote branch in Favorites (NOT local `refs/heads/origin/main`).
    let tree = list_branch_tree(&ctx).await.expect("list_branch_tree");
    assert_eq!(tree.favorites.len(), 1);
    assert_eq!(tree.favorites[0].kind, BranchKind::Remote);
    assert_eq!(tree.favorites[0].refname, "refs/remotes/origin/main");
    let local_shadow = tree
        .local
        .iter()
        .find(|b| b.refname == "refs/heads/origin/main")
        .expect("local origin/main exists");
    assert!(
        !local_shadow.is_favorite,
        "local branch refs/heads/origin/main must NOT be marked favorite"
    );

    // Deleting local `origin/main` must NOT clear remote favorite `refs/remotes/origin/main`.
    delete_local_branch(
        &ctx,
        &DeleteLocalBranchRequest {
            project_id: "fav-ref-proj".to_string(),
            branch_name: "refs/heads/origin/main".to_string(),
            force: false,
        },
    )
    .await
    .expect("delete local origin/main");

    let tree_after_delete = list_branch_tree(&ctx)
        .await
        .expect("list_branch_tree after deleting local shadow");
    assert_eq!(tree_after_delete.favorites.len(), 1);
    assert_eq!(
        tree_after_delete.favorites[0].refname,
        "refs/remotes/origin/main"
    );

    // Legacy short-name entry in state.json (`"main"`) still resolves cleanly to `refs/heads/main`.
    let mut state = load_repo_state(handle.git_dir()).expect("load state");
    state.favorite_branches.push("main".to_string());
    save_repo_state(handle.git_dir(), &state).expect("save legacy short-name state");

    let tree_with_legacy = list_branch_tree(&ctx)
        .await
        .expect("list_branch_tree with legacy short name");
    assert_eq!(tree_with_legacy.favorites.len(), 2);
    assert!(tree_with_legacy
        .favorites
        .iter()
        .any(|f| f.refname == "refs/heads/main"));
    assert!(tree_with_legacy
        .favorites
        .iter()
        .any(|f| f.refname == "refs/remotes/origin/main"));

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 12. Exact Branch Ref Resolution Over Same-Named Git Tag
// ---------------------------------------------------------------------------

#[tokio::test]
async fn integrate_and_diff_resolve_exact_branch_ref_over_same_named_tag() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    let tag_commit = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Create a branch named `release` with a newer commit, AND a tag also named `release` at the older commit.
    git_ok(&git, repo, "switch", &["-c", "release"]).await;
    fs::write(repo.join("branch_release.txt"), "from branch release\n")
        .expect("write branch_release.txt");
    git_ok(&git, repo, "add", &["branch_release.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Release branch commit"]).await;
    let branch_commit = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&git, repo, "switch", &["main"]).await;
    git_ok(&git, repo, "tag", &["release", &tag_commit]).await;
    assert_ne!(tag_commit, branch_commit);

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "tag-shadow-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Diff with branch `release` resolves to `branch_commit`, NOT `tag_commit`.
    let diff = diff_with_branch(
        &ctx,
        &BranchDiffRequest {
            project_id: "tag-shadow-proj".to_string(),
            target_branch: "release".to_string(),
            base_branch: None,
            three_dot: false,
        },
    )
    .await
    .expect("diff_with_branch release");
    assert_eq!(diff.target_oid, branch_commit);
    assert!(diff.files.iter().any(|f| f.path == "branch_release.txt"));

    // 2. Integrate preflight resolves to `branch_commit`, NOT `tag_commit`.
    let preflight = preflight_integrate_branch(
        &ctx,
        &IntegratePreflightRequest {
            project_id: "tag-shadow-proj".to_string(),
            source_branch: "release".to_string(),
            check_older_files: true,
        },
    )
    .await
    .expect("preflight_integrate_branch release");
    assert_eq!(preflight.source_commit, branch_commit);
    assert!(!preflight.already_merged);

    // 3. Integrate execution merges `refs/heads/release` (`branch_commit`) and brings in `branch_release.txt`.
    let integrated = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "tag-shadow-proj".to_string(),
            source_branch: "release".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("integrate release branch");
    assert_eq!(integrated.source_commit, branch_commit);
    assert_eq!(integrated.step.journal.target_ref, "refs/heads/release");

    apply_transaction(
        &ctx,
        &ApplyTransactionRequest {
            project_id: "tag-shadow-proj".to_string(),
            transaction_id: integrated.step.journal.id,
        },
    )
    .await
    .expect("apply release integrate");
    assert!(repo.join("branch_release.txt").exists());

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 13. Push Safety: Configured Remote Alias Validation & --no-follow-tags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn push_workflows_validate_configured_remotes_and_do_not_follow_tags() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Enable `push.followTags = true` and create a local annotated tag on HEAD.
    git_ok(&git, repo, "config", &["push.followTags", "true"]).await;
    fs::write(repo.join("tagged_commit.txt"), "tagged work\n").expect("write tagged_commit");
    git_ok(&git, repo, "add", &["tagged_commit.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Commit with annotated tag"]).await;
    git_ok(
        &git,
        repo,
        "tag",
        &["-a", "v1.0-local-only", "-m", "Local annotated tag"],
    )
    .await;

    // Create a second bare repo on disk that is NOT configured as a Git remote.
    let rogue_bare = TempDir::new().expect("rogue bare repo");
    git_ok(&git, rogue_bare.path(), "init", &["--bare", "-b", "main"]).await;
    let rogue_path = rogue_bare.path().to_string_lossy().replace('\\', "/");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "push-safe-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Create & push rejects unconfigured remote alias and filesystem path BEFORE creating local branch.
    for bad_remote in ["unknown-remote", rogue_path.as_str()] {
        let err = create_branch(
            &ctx,
            &CreateBranchRequest {
                project_id: "push-safe-proj".to_string(),
                branch_name: Some("feature/should-not-exist".to_string()),
                template_key: None,
                task_type: None,
                task_key: None,
                name: None,
                user: None,
                start_point: None,
                checkout: true,
                push: true,
                remote: Some(bad_remote.to_string()),
                allow_while_editor_running: false,
            },
        )
        .await
        .expect_err("unconfigured remote must be rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
        assert_eq!(err.stage, "branch.create.remote");
    }
    let stray_local = git
        .for_each_ref(repo, &["refs/heads/feature/should-not-exist"], None)
        .await
        .expect("check no stray local branch");
    assert!(stray_local.is_empty());

    // 2. Integrate push rejects unconfigured remote path/alias cleanly.
    let rogue_int_err = integrate_current_into_branch(
        &ctx,
        &IntegrateCurrentIntoBranchRequest {
            project_id: "push-safe-proj".to_string(),
            target_branch: "main".to_string(),
            remote: Some(rogue_path.clone()),
            confirmed: true,
        },
    )
    .await
    .expect_err("integrate push to unconfigured remote path must be rejected");
    assert_eq!(rogue_int_err.category, ErrorCategory::InvalidInput);
    assert_eq!(rogue_int_err.stage, "branch.integrate_push.remote");

    let rogue_refs = git
        .for_each_ref(rogue_bare.path(), &["refs"], None)
        .await
        .expect("rogue bare refs");
    assert!(rogue_refs.is_empty(), "rogue repo must receive zero refs");

    // 3. Valid create & push updates ONLY the created branch — local annotated tag is NOT pushed.
    let created = create_branch(
        &ctx,
        &CreateBranchRequest {
            project_id: "push-safe-proj".to_string(),
            branch_name: Some("feature/no-tags".to_string()),
            template_key: None,
            task_type: None,
            task_key: None,
            name: None,
            user: None,
            start_point: None,
            checkout: true,
            push: true,
            remote: Some("origin".to_string()),
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("create & push to configured origin");
    assert!(created.pushed);

    // 4. Valid integrate push updates ONLY `origin/main` — local annotated tag is STILL NOT pushed.
    let integrated = integrate_current_into_branch(
        &ctx,
        &IntegrateCurrentIntoBranchRequest {
            project_id: "push-safe-proj".to_string(),
            target_branch: "origin/main".to_string(),
            remote: None,
            confirmed: true,
        },
    )
    .await
    .expect("integrate push to configured origin/main");
    assert_eq!(integrated.target_branch, "main");

    let origin_tags = git
        .for_each_ref(bare_dir.path(), &["refs/tags"], None)
        .await
        .expect("bare tags");
    assert!(
        origin_tags.is_empty(),
        "push.followTags must be suppressed via --no-follow-tags; unexpected tags: {origin_tags:?}"
    );

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 14. Pinned-Commit Tracking Switch When Remote Advances/Deletes Before Switch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switch_to_remote_only_branch_uses_pinned_commit_when_remote_advances_before_switch() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create a remote-only branch `origin/remote-race` at commit C1, plus a newer commit C2
    // present in the local ODB so the before-switch hook can simulate a concurrent background fetch.
    git_ok(&git, repo, "switch", &["-c", "remote-race"]).await;
    fs::write(repo.join("race.txt"), "commit C1\n").expect("write C1");
    git_ok(&git, repo, "add", &["race.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Remote race C1"]).await;
    let c1_oid = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    git_ok(&git, repo, "push", &["origin", "remote-race"]).await;

    fs::write(repo.join("race.txt"), "commit C2\n").expect("write C2");
    git_ok(&git, repo, "add", &["race.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Remote race C2"]).await;
    let c2_oid = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    assert_ne!(c1_oid, c2_oid);

    git_ok(&git, repo, "switch", &["main"]).await;
    git_ok(&git, repo, "branch", &["-D", "remote-race"]).await;
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["refs/remotes/origin/remote-race"])
            .await
            .trim(),
        c1_oid
    );

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "remote-race-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Simulate a background fetch advancing `refs/remotes/origin/remote-race` from C1 -> C2
    //    right before `git switch` runs. The transaction must check out pinned C1 (not C2),
    //    configure upstream tracking, and cleanly remove both branch + config on cancel!
    let repo_for_hook = repo.to_path_buf();
    let git_exe_for_hook = git.executable().to_path_buf();
    let c2_for_hook = c2_oid.clone();
    crate::tx::engine::set_before_switch_hook(handle.git_dir(), move || {
        let status = std::process::Command::new(&git_exe_for_hook)
            .current_dir(&repo_for_hook)
            .args([
                "update-ref",
                "refs/remotes/origin/remote-race",
                &c2_for_hook,
            ])
            .status()
            .expect("spawn update-ref in before-switch hook");
        assert!(status.success(), "update-ref in before-switch hook failed");
    });

    let switched = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "remote-race-proj".to_string(),
            target_branch: "origin/remote-race".to_string(),
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("switch should succeed at pinned commit C1 despite concurrent remote advance");

    assert!(switched.created_tracking_branch);
    assert_eq!(switched.step.journal.state, TransactionState::ReadyToReview);
    assert_eq!(
        git_ok(&git, repo, "rev-parse", &["HEAD"]).await.trim(),
        c1_oid,
        "created tracking branch must stay pinned to snapshotted commit C1"
    );
    assert_eq!(
        fs::read_to_string(repo.join("race.txt")).expect("read race.txt"),
        "commit C1\n"
    );
    assert_eq!(
        git_ok(&git, repo, "config", &["--get", "branch.remote-race.remote"])
            .await
            .trim(),
        "origin"
    );
    assert_eq!(
        git_ok(&git, repo, "config", &["--get", "branch.remote-race.merge"])
            .await
            .trim(),
        "refs/heads/remote-race"
    );

    // Cancelling must restore `main` and remove `refs/heads/remote-race` + tracking config.
    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "remote-race-proj".to_string(),
            transaction_id: Some(switched.step.journal.id),
        },
    )
    .await
    .expect("cancel pinned tracking switch");

    let status_after = git.status(repo, None).await.expect("status");
    assert_eq!(status_after.branch.head.as_deref(), Some("main"));
    assert!(git
        .for_each_ref(repo, &["refs/heads/remote-race"], None)
        .await
        .expect("check branch removed")
        .is_empty());
    assert!(git
        .run(
            GitCommand::new("config")
                .cwd(repo)
                .args(["--get", "branch.remote-race.remote"]),
        )
        .await
        .is_err());

    // 2. Simulate `refs/remotes/origin/remote-race` being deleted concurrently right before
    //    `git switch` -> upstream setup fails -> automatic rollback deletes the newly created
    //    local branch and leaves zero stray refs or config!
    let repo_for_del = repo.to_path_buf();
    let git_exe_for_del = git.executable().to_path_buf();
    crate::tx::engine::set_before_switch_hook(handle.git_dir(), move || {
        let status = std::process::Command::new(&git_exe_for_del)
            .current_dir(&repo_for_del)
            .args(["update-ref", "-d", "refs/remotes/origin/remote-race"])
            .status()
            .expect("spawn update-ref -d in before-switch hook");
        assert!(status.success(), "update-ref -d failed");
    });

    let err = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "remote-race-proj".to_string(),
            target_branch: "origin/remote-race".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect_err("deleted remote ref during upstream config should trigger rollback");
    assert_eq!(err.category, ErrorCategory::GitCommandFailed);

    let status_after_fail = git.status(repo, None).await.expect("status after rollback");
    assert_eq!(status_after_fail.branch.head.as_deref(), Some("main"));
    assert!(
        git.for_each_ref(repo, &["refs/heads/remote-race"], None)
            .await
            .expect("check branch removed on fatal rollback")
            .is_empty(),
        "fatal rollback after upstream failure must delete newly created local branch"
    );

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 15. Ambiguous Legacy Short-Name Favorites (Consistent List / Toggle / Delete)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ambiguous_legacy_favorite_unpin_and_local_delete_do_not_transfer_to_remote() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Create local `refs/heads/origin/main` alongside remote `refs/remotes/origin/main`.
    git_ok(&git, repo, "branch", &["--no-track", "origin/main", "main"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "legacy-fav-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // 1. Seed a legacy short-name entry `"origin/main"` in state.json.
    let mut state = load_repo_state(handle.git_dir()).expect("load state");
    state.favorite_branches = vec!["origin/main".to_string()];
    save_repo_state(handle.git_dir(), &state).expect("save legacy state");

    // Listing resolves `"origin/main"` to the local branch ONLY.
    let tree1 = list_branch_tree(&ctx).await.expect("list_branch_tree 1");
    assert_eq!(tree1.favorites.len(), 1);
    assert_eq!(tree1.favorites[0].refname, "refs/heads/origin/main");
    assert_eq!(tree1.favorites[0].kind, BranchKind::Local);

    // Unpinning that local row by full ref removes the legacy `"origin/main"` entry cleanly!
    let unpinned = toggle_favorite_branch(
        &ctx,
        &ToggleFavoriteBranchRequest {
            project_id: "legacy-fav-proj".to_string(),
            branch_name: "refs/heads/origin/main".to_string(),
            favorite: Some(false),
        },
    )
    .await
    .expect("unpin local row resolved from legacy favorite");
    assert!(!unpinned.is_favorite);
    assert!(unpinned.favorite_branches.is_empty());

    let tree2 = list_branch_tree(&ctx).await.expect("list_branch_tree 2");
    assert!(
        tree2.favorites.is_empty(),
        "unpinning local row must clear legacy entry rather than leaving it behind"
    );

    // 2. Re-seed legacy `"origin/main"`, then delete local `refs/heads/origin/main`:
    //    must remove the legacy entry instead of silently transferring the favorite to remote!
    state.favorite_branches = vec!["origin/main".to_string()];
    save_repo_state(handle.git_dir(), &state).expect("re-save legacy state");

    delete_local_branch(
        &ctx,
        &DeleteLocalBranchRequest {
            project_id: "legacy-fav-proj".to_string(),
            branch_name: "refs/heads/origin/main".to_string(),
            force: false,
        },
    )
    .await
    .expect("delete local origin/main");

    let persisted_after_del = load_repo_state(handle.git_dir()).expect("load state after delete");
    assert!(
        persisted_after_del.favorite_branches.is_empty(),
        "deleting local branch must remove legacy short-name entry that resolved to it"
    );
    let tree3 = list_branch_tree(&ctx).await.expect("list_branch_tree 3");
    assert!(
        tree3.favorites.is_empty(),
        "favorite must NOT silently transfer to refs/remotes/origin/main"
    );

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 16. Switch Branch Pre-Flight Detects Colliding Ignored Files & Directories
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switch_preflight_reports_colliding_ignored_files_and_ignored_directories() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    // Target branch `feature/tracks-ignored` tracks `build.log` and `cache/data.bin`.
    git_ok(&git, repo, "switch", &["-c", "feature/tracks-ignored"]).await;
    fs::create_dir_all(repo.join("cache")).expect("mkdir cache");
    fs::write(repo.join("build.log"), "tracked build log on target\n").expect("write build.log");
    fs::write(repo.join("cache/data.bin"), "tracked cache on target\n").expect("write cache/data");
    git_ok(&git, repo, "add", &["build.log", "cache/data.bin"]).await;
    git_ok(&git, repo, "commit", &["-m", "Track build.log and cache"]).await;

    // On `main`, ignore `*.log` and `cache/`, and create local ignored files at the exact paths!
    git_ok(&git, repo, "switch", &["main"]).await;
    fs::write(repo.join(".gitignore"), "*.log\ncache/\n").expect("write .gitignore");
    git_ok(&git, repo, "add", &["-f", ".gitignore"]).await;
    git_ok(&git, repo, "commit", &["-m", "Ignore logs and cache"]).await;

    fs::create_dir_all(repo.join("cache")).expect("mkdir local cache");
    fs::write(repo.join("build.log"), "local ignored log\n").expect("write local build.log");
    fs::write(repo.join("cache/data.bin"), "local ignored cache\n").expect("write local cache");

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "preflight-ign-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // Pre-flight must detect BOTH the ignored file and the file inside the ignored directory.
    let preflight = preflight_switch_branch(
        &ctx,
        &SwitchBranchPreflightRequest {
            project_id: "preflight-ign-proj".to_string(),
            target_branch: "feature/tracks-ignored".to_string(),
        },
    )
    .await
    .expect("preflight_switch_branch with colliding ignored files");

    assert!(
        preflight.has_local_changes,
        "colliding ignored files must set has_local_changes = true"
    );
    assert!(
        preflight
            .colliding_untracked_paths
            .contains(&"build.log".to_string()),
        "preflight must report colliding ignored file build.log, got: {:?}",
        preflight.colliding_untracked_paths
    );
    assert!(
        preflight
            .colliding_untracked_paths
            .contains(&"cache/data.bin".to_string()),
        "preflight must expand colliding ignored directory cache/ and report cache/data.bin, got: {:?}",
        preflight.colliding_untracked_paths
    );

    // Switching pauses in LOCAL_CONFLICTS (matching pre-flight prediction), and cancelling
    // restores both ignored local files byte-for-byte.
    let paused = switch_branch(
        &ctx,
        &SwitchBranchRequest {
            project_id: "preflight-ign-proj".to_string(),
            target_branch: "feature/tracks-ignored".to_string(),
            auto_finalize: true,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("switch with colliding ignored files pauses on conflict");
    assert_eq!(paused.step.journal.state, TransactionState::LocalConflicts);

    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "preflight-ign-proj".to_string(),
            transaction_id: Some(paused.step.journal.id),
        },
    )
    .await
    .expect("cancel switch and restore ignored files");

    assert_eq!(
        fs::read_to_string(repo.join("build.log")).expect("read build.log"),
        "local ignored log\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("cache/data.bin")).expect("read cache/data.bin"),
        "local ignored cache\n"
    );

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 17. Cancel Transaction Rejects Blank IDs While Leaving Active TX Intact
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancel_transaction_rejects_blank_transaction_id_without_rolling_back() {
    let (git, stash_called) = test_git_with_no_stash_observer().await;
    let (work_dir, _bare_dir) = init_repo_with_origin(&git, "main").await;
    let repo = work_dir.path();

    git_ok(&git, repo, "switch", &["-c", "feature/cancel-id"]).await;
    fs::write(repo.join("cancel_id.txt"), "feature change\n").expect("write file");
    git_ok(&git, repo, "add", &["cancel_id.txt"]).await;
    git_ok(&git, repo, "commit", &["-m", "Feature change"]).await;
    git_ok(&git, repo, "switch", &["main"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "cancel-id-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    // Pause an Integrate transaction in READY_TO_REVIEW.
    let paused = integrate_branch_into_current(
        &ctx,
        &IntegrateBranchIntoCurrentRequest {
            project_id: "cancel-id-proj".to_string(),
            source_branch: "feature/cancel-id".to_string(),
            check_older_files: true,
            auto_finalize: false,
            allow_while_editor_running: false,
        },
    )
    .await
    .expect("pause integrate");
    let active_tx_id = paused.step.journal.id.clone();

    // Empty and whitespace-only supplied IDs must be rejected and leave the transaction intact.
    for blank in ["", "   ", "\t\n"] {
        let err = cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "cancel-id-proj".to_string(),
                transaction_id: Some(blank.to_string()),
            },
        )
        .await
        .expect_err("blank transaction_id must be rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
        assert_eq!(err.stage, "tx.workflow.cancel.tx_id");
    }

    let still_active = get_transaction_state(&ctx)
        .await
        .expect("get_transaction_state after rejected blank cancel");
    assert_eq!(
        still_active.active_journal.as_ref().map(|j| j.id.as_str()),
        Some(active_tx_id.as_str()),
        "rejected blank cancel must leave the active transaction intact"
    );

    // Explicitly omitted `transaction_id: None` performs recovery rollback cleanly.
    cancel_transaction_workflow(
        &ctx,
        &CancelTransactionRequest {
            project_id: "cancel-id-proj".to_string(),
            transaction_id: None,
        },
    )
    .await
    .expect("explicit None transaction_id rolls back cleanly");

    let cleaned = get_transaction_state(&ctx)
        .await
        .expect("get_transaction_state after rollback");
    assert_eq!(cleaned.recovery, RecoveryState::Clean);

    assert_zero_stash(&git, repo, handle.git_dir(), &stash_called).await;
    manager.shutdown_all().await;
}

// ---------------------------------------------------------------------------
// 18. Lightweight list_branch_tree HEAD Resolution (Normal / Detached / Unborn)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_branch_tree_resolves_head_without_git_status_for_normal_detached_and_unborn_repos() {
    let observed_subcommands: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let obs_clone = Arc::clone(&observed_subcommands);

    let git = GitRunner::resolve_default(None)
        .await
        .expect("system git required")
        .with_command_observer(Arc::new(move |subcmd, _args| {
            obs_clone.lock().unwrap().push(subcmd.to_string());
        }));

    // 1. Unborn / initial repository (zero commits yet).
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    git_ok(&git, repo, "init", &["--initial-branch=main"]).await;
    git_ok(&git, repo, "config", &["user.name", "Allex"]).await;
    git_ok(&git, repo, "config", &["user.email", "allex@gitquay.local"]).await;

    let manager = ProjectManager::new();
    let handle = open_test_handle(&manager, "lightweight-head-proj", repo, git.clone()).await;
    let ctx = WorkflowContext::new(
        handle.clone(),
        ProjectContext::new(repo),
        Arc::new(AdapterRegistry::default()),
    );

    observed_subcommands.lock().unwrap().clear();
    let unborn_tree = list_branch_tree(&ctx)
        .await
        .expect("list_branch_tree on unborn repo");
    assert_eq!(unborn_tree.current_branch.as_deref(), Some("main"));
    assert!(!unborn_tree.detached);
    assert_eq!(unborn_tree.head_oid, None);
    assert!(unborn_tree.local.is_empty());
    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "list_branch_tree on unborn repo must never invoke git status, got: {cmds:?}"
        );
    }

    // 2. Normal branch with commits (plus a same-named tag to verify exact branch resolution).
    fs::write(repo.join("README.md"), "hello\n").expect("write README");
    git_ok(&git, repo, "add", &["README.md"]).await;
    git_ok(&git, repo, "commit", &["-m", "Initial commit"]).await;
    let head_sha = git_ok(&git, repo, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();
    git_ok(&git, repo, "tag", &["main"]).await;

    observed_subcommands.lock().unwrap().clear();
    let normal_tree = list_branch_tree(&ctx)
        .await
        .expect("list_branch_tree on normal branch");
    assert_eq!(normal_tree.current_branch.as_deref(), Some("main"));
    assert!(!normal_tree.detached);
    assert_eq!(normal_tree.head_oid.as_deref(), Some(head_sha.as_str()));
    assert_eq!(normal_tree.local.len(), 1);
    assert_eq!(normal_tree.local[0].name, "main");
    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "list_branch_tree on normal branch must never invoke git status, got: {cmds:?}"
        );
    }

    // 3. Detached HEAD state.
    git_ok(&git, repo, "checkout", &["--detach", "HEAD"]).await;

    observed_subcommands.lock().unwrap().clear();
    let detached_tree = list_branch_tree(&ctx)
        .await
        .expect("list_branch_tree on detached HEAD");
    assert_eq!(detached_tree.current_branch, None);
    assert!(detached_tree.detached);
    assert_eq!(detached_tree.head_oid.as_deref(), Some(head_sha.as_str()));
    {
        let cmds = observed_subcommands.lock().unwrap();
        assert!(
            !cmds.iter().any(|c| c == "status"),
            "list_branch_tree on detached HEAD must never invoke git status, got: {cmds:?}"
        );
    }

    manager.shutdown_all().await;
}
