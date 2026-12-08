//! Unit and real temporary-repository integration tests for the EngineAdapter layer.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tempfile::TempDir;

use crate::adapter::generic::{
    GenericGitAdapter, ACTION_OPEN_FOLDER, ACTION_OPEN_IDE, ACTION_OPEN_TERMINAL,
    GENERIC_ADAPTER_ID,
};
use crate::adapter::registry::AdapterRegistry;
use crate::adapter::unreal::{
    discover_uproject, parse_uproject_file, parse_uproject_str, requires_sln_regeneration,
    ResolvedUnrealEngine, UeHostOs, UnrealAdapter, ACTION_BUILD_PROJECT,
    ACTION_GENERATE_PROJECT_FILES, ACTION_INSTALL_PLUGIN, ACTION_OPEN_EDITOR, ACTION_OPEN_SLN,
    ACTION_START_STANDALONE, OVERRIDE_UE_BUILD_CONFIG, OVERRIDE_UE_BUILD_TARGET, UNREAL_ADAPTER_ID,
};
use crate::adapter::{
    AdapterAfterUpdateHook, AdapterEditorGuard, ChangedFile, CommandOutput, CommandRunner,
    DiffMergeToolKind, EngineAdapter, FileChangeKind, ProcessCommandRunner, ProjectContext,
};
use crate::config::{AppSettings, ExternalToolsConfig, ProjectEntry};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{GitCommand, GitRunner};
use crate::platform::process::{ProcessInfo, ProcessInspector};
use crate::platform::shell::ShellLauncher;
use crate::platform::unreal::{UnrealDiscoverySource, UnrealInstall, UnrealInstallLocator};
use crate::platform::window::WindowFocuser;
use crate::tx::engine::{execute_transaction, finalize_transaction};
use crate::tx::journal::{read_journal, TransactionOperation, TransactionState};
use crate::tx::preflight::{resolve_git_dirs, run_preflight, PreflightOptions};
use crate::tx::snapshot::{list_tx_refs, SnapshotRequest};

// ---------------------------------------------------------------------------
// Deterministic test doubles
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MockProcessInspector {
    processes: Mutex<Vec<ProcessInfo>>,
}

impl MockProcessInspector {
    fn with_processes(list: Vec<ProcessInfo>) -> Arc<Self> {
        Arc::new(Self {
            processes: Mutex::new(list),
        })
    }

    fn set_processes(&self, list: Vec<ProcessInfo>) {
        *self.processes.lock().unwrap() = list;
    }
}

impl ProcessInspector for MockProcessInspector {
    fn list_processes(&self) -> Vec<ProcessInfo> {
        self.processes.lock().unwrap().clone()
    }

    fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo> {
        self.processes
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.pid == pid)
            .cloned()
    }
}

#[derive(Default)]
struct MockUnrealLocator {
    installs: Vec<UnrealInstall>,
}

impl MockUnrealLocator {
    fn with_installs(installs: Vec<UnrealInstall>) -> Arc<Self> {
        Arc::new(Self { installs })
    }
}

impl UnrealInstallLocator for MockUnrealLocator {
    fn find_by_association(&self, association: &str) -> Result<Option<UnrealInstall>, AppError> {
        Ok(self
            .installs
            .iter()
            .find(|i| i.association.eq_ignore_ascii_case(association))
            .cloned())
    }

    fn list_installations(&self) -> Result<Vec<UnrealInstall>, AppError> {
        Ok(self.installs.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellCall {
    OpenFolder(PathBuf),
    OpenFile(PathBuf),
    OpenTerminal(PathBuf),
    OpenIde {
        path: PathBuf,
        configured_editor: Option<String>,
    },
    LaunchDetached {
        program: PathBuf,
        args: Vec<OsString>,
        cwd: Option<PathBuf>,
        env: HashMap<String, String>,
    },
}

#[derive(Default)]
struct RecordingShellLauncher {
    calls: Mutex<Vec<ShellCall>>,
}

impl RecordingShellLauncher {
    fn calls(&self) -> Vec<ShellCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl ShellLauncher for RecordingShellLauncher {
    fn open_folder(&self, path: &Path) -> Result<(), AppError> {
        self.calls
            .lock()
            .unwrap()
            .push(ShellCall::OpenFolder(path.to_path_buf()));
        Ok(())
    }

    fn open_file(&self, path: &Path) -> Result<(), AppError> {
        self.calls
            .lock()
            .unwrap()
            .push(ShellCall::OpenFile(path.to_path_buf()));
        Ok(())
    }

    fn open_terminal(&self, dir: &Path) -> Result<(), AppError> {
        self.calls
            .lock()
            .unwrap()
            .push(ShellCall::OpenTerminal(dir.to_path_buf()));
        Ok(())
    }

    fn open_in_ide(&self, path: &Path, configured_editor: Option<&str>) -> Result<(), AppError> {
        self.calls.lock().unwrap().push(ShellCall::OpenIde {
            path: path.to_path_buf(),
            configured_editor: configured_editor.map(ToOwned::to_owned),
        });
        Ok(())
    }

    fn launch_detached(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        self.calls.lock().unwrap().push(ShellCall::LaunchDetached {
            program: program.to_path_buf(),
            args: args.to_vec(),
            cwd: cwd.map(Path::to_path_buf),
            env: env.clone(),
        });
        Ok(4242)
    }
}

struct RecordingWindowFocuser {
    focused_pids: Mutex<Vec<u32>>,
    result: Mutex<bool>,
}

impl Default for RecordingWindowFocuser {
    fn default() -> Self {
        Self {
            focused_pids: Mutex::new(Vec::new()),
            result: Mutex::new(true),
        }
    }
}

impl RecordingWindowFocuser {
    fn focused_pids(&self) -> Vec<u32> {
        self.focused_pids.lock().unwrap().clone()
    }

    fn set_result(&self, value: bool) {
        *self.result.lock().unwrap() = value;
    }
}

impl WindowFocuser for RecordingWindowFocuser {
    fn focus_process_window(&self, pid: u32) -> Result<bool, AppError> {
        self.focused_pids.lock().unwrap().push(pid);
        Ok(*self.result.lock().unwrap())
    }
}

#[derive(Debug, Clone)]
struct RecordedCommand {
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    env: HashMap<String, String>,
    stage: String,
}

#[derive(Default)]
struct RecordingCommandRunner {
    commands: Mutex<Vec<RecordedCommand>>,
}

impl RecordingCommandRunner {
    fn commands(&self) -> Vec<RecordedCommand> {
        self.commands.lock().unwrap().clone()
    }
}

#[async_trait]
impl CommandRunner for RecordingCommandRunner {
    async fn run_command(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &HashMap<String, String>,
        stage: &str,
    ) -> Result<CommandOutput, AppError> {
        self.commands.lock().unwrap().push(RecordedCommand {
            program: program.to_path_buf(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd: cwd.to_path_buf(),
            env: env.clone(),
            stage: stage.to_string(),
        });
        Ok(CommandOutput {
            exit_code: 0,
            stdout: "ok".to_string(),
            stderr: String::new(),
        })
    }
}

struct FailingCommandRunner {
    exit_code: i32,
}

#[async_trait]
impl CommandRunner for FailingCommandRunner {
    async fn run_command(
        &self,
        program: &Path,
        _args: &[OsString],
        cwd: &Path,
        _env: &HashMap<String, String>,
        stage: &str,
    ) -> Result<CommandOutput, AppError> {
        Err(AppError::new(
            ErrorCategory::Platform,
            stage,
            "External Tool Command Failed",
            format!("Tool exited with code {}.", self.exit_code),
            TechnicalDetails::new()
                .with_command(program.display().to_string())
                .with_exit_code(self.exit_code)
                .with_file_path(cwd.display().to_string()),
            vec![RecoveryAction::Retry],
            true,
        ))
    }
}

/// Creates a fake Unreal Engine directory layout (UE5 or UE4) with native UBT inside a temp dir.
fn create_fake_engine_root(
    parent: &Path,
    name: &str,
    is_ue4: bool,
    installed_build: bool,
) -> PathBuf {
    let root = parent.join(name);
    let binaries = root.join("Engine").join("Binaries");

    #[cfg(target_os = "windows")]
    let editor_path = binaries
        .join("Win64")
        .join(if is_ue4 { "UE4Editor.exe" } else { "UnrealEditor.exe" });
    #[cfg(target_os = "macos")]
    let editor_path = binaries
        .join("Mac")
        .join(if is_ue4 { "UE4Editor" } else { "UnrealEditor" });
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let editor_path = binaries
        .join("Linux")
        .join(if is_ue4 { "UE4Editor" } else { "UnrealEditor" });

    std::fs::create_dir_all(editor_path.parent().unwrap()).expect("create editor dir");
    std::fs::write(&editor_path, b"fake-editor").expect("write fake editor");

    let ubt_path = if is_ue4 {
        binaries.join("DotNET").join("UnrealBuildTool.exe")
    } else {
        #[cfg(target_os = "windows")]
        {
            binaries
                .join("DotNET")
                .join("UnrealBuildTool")
                .join("UnrealBuildTool.exe")
        }
        #[cfg(not(target_os = "windows"))]
        {
            binaries
                .join("DotNET")
                .join("UnrealBuildTool")
                .join("UnrealBuildTool")
        }
    };
    std::fs::create_dir_all(ubt_path.parent().unwrap()).expect("create ubt dir");
    std::fs::write(&ubt_path, b"fake-ubt").expect("write fake ubt");

    if installed_build {
        let marker = root
            .join("Engine")
            .join("Build")
            .join("InstalledBuild.txt");
        std::fs::create_dir_all(marker.parent().unwrap()).expect("create build dir");
        std::fs::write(&marker, b"").expect("write InstalledBuild.txt");
    }

    root
}

/// Creates a DLL-only UE5 engine root layout (no native `UnrealBuildTool` binary, only
/// `UnrealBuildTool.dll`, optional engine launcher scripts, and bundled `.NET` runtime).
fn create_dll_only_engine_root(
    parent: &Path,
    name: &str,
    host_os: UeHostOs,
    with_build_script: bool,
    with_run_ubt_script: bool,
    with_gen_script: bool,
    with_bundled_dotnet: bool,
) -> PathBuf {
    let root = parent.join(name);
    let binaries = root.join("Engine").join("Binaries");
    let batch = root.join("Engine").join("Build").join("BatchFiles");

    let editor_path = match host_os {
        UeHostOs::Windows => binaries.join("Win64").join("UnrealEditor.exe"),
        UeHostOs::MacOs => binaries.join("Mac").join("UnrealEditor"),
        UeHostOs::Linux => binaries.join("Linux").join("UnrealEditor"),
    };
    std::fs::create_dir_all(editor_path.parent().unwrap()).expect("create editor dir");
    std::fs::write(&editor_path, b"fake-editor").expect("write editor");

    let dll_path = binaries
        .join("DotNET")
        .join("UnrealBuildTool")
        .join("UnrealBuildTool.dll");
    std::fs::create_dir_all(dll_path.parent().unwrap()).expect("create ubt dll dir");
    std::fs::write(&dll_path, b"fake-ubt-dll").expect("write ubt dll");

    if with_build_script {
        let script = match host_os {
            UeHostOs::Windows => batch.join("Build.bat"),
            UeHostOs::MacOs => batch.join("Mac").join("Build.sh"),
            UeHostOs::Linux => batch.join("Linux").join("Build.sh"),
        };
        std::fs::create_dir_all(script.parent().unwrap()).expect("create build script dir");
        std::fs::write(&script, b"#!/bin/sh\n").expect("write build script");
    }

    if with_run_ubt_script {
        let script = match host_os {
            UeHostOs::Windows => batch.join("RunUBT.bat"),
            UeHostOs::MacOs | UeHostOs::Linux => batch.join("RunUBT.sh"),
        };
        std::fs::create_dir_all(script.parent().unwrap()).expect("create run_ubt dir");
        std::fs::write(&script, b"#!/bin/sh\n").expect("write run_ubt script");
    }

    if with_gen_script {
        let script = match host_os {
            UeHostOs::Windows => batch.join("GenerateProjectFiles.bat"),
            UeHostOs::MacOs => batch.join("Mac").join("GenerateProjectFiles.sh"),
            UeHostOs::Linux => batch.join("Linux").join("GenerateProjectFiles.sh"),
        };
        std::fs::create_dir_all(script.parent().unwrap()).expect("create gen script dir");
        std::fs::write(&script, b"#!/bin/sh\n").expect("write gen script");
    }

    if with_bundled_dotnet {
        let dotnet = match host_os {
            UeHostOs::Windows => binaries
                .join("ThirdParty")
                .join("DotNet")
                .join("6.0.302")
                .join("win-x64")
                .join("dotnet.exe"),
            UeHostOs::MacOs => binaries
                .join("ThirdParty")
                .join("DotNet")
                .join("8.0.300")
                .join("mac-arm64")
                .join("dotnet"),
            UeHostOs::Linux => binaries
                .join("ThirdParty")
                .join("DotNet")
                .join("6.0.302")
                .join("linux")
                .join("dotnet"),
        };
        std::fs::create_dir_all(dotnet.parent().unwrap()).expect("create dotnet dir");
        std::fs::write(&dotnet, b"fake-dotnet").expect("write fake dotnet");
    }

    root
}

fn write_sample_uproject(dir: &Path, name: &str, engine_assoc: &str, with_modules: bool) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create project dir");
    let modules_json = if with_modules {
        format!(r#"[{{ "Name": "{name}", "Type": "Runtime", "LoadingPhase": "Default" }}]"#)
    } else {
        "[]".to_string()
    };
    let content = format!(
        r#"{{
  "FileVersion": 3,
  "EngineAssociation": "{engine_assoc}",
  "Category": "",
  "Description": "Sample Unreal project",
  "Modules": {modules_json},
  "Plugins": [
    {{ "Name": "ModelingToolsEditorMode", "Enabled": true }}
  ]
}}"#
    );
    let path = dir.join(format!("{name}.uproject"));
    std::fs::write(&path, content).expect("write .uproject");
    path
}

async fn init_temp_git_repo(dir: &Path) -> GitRunner {
    let runner = GitRunner::resolve_default(None)
        .await
        .expect("system git (>= 2.30) must be available for tests");
    runner
        .run(
            GitCommand::new("init")
                .cwd(dir)
                .args(["-b", "main"])
                .stage("test.init"),
        )
        .await
        .expect("git init");
    runner
        .run(
            GitCommand::new("config")
                .cwd(dir)
                .args(["user.email", "test@gitquay.local"])
                .stage("test.config"),
        )
        .await
        .expect("git config email");
    runner
        .run(
            GitCommand::new("config")
                .cwd(dir)
                .args(["user.name", "GitQuay Test"])
                .stage("test.config"),
        )
        .await
        .expect("git config name");
    runner
}

async fn git_ok(runner: &GitRunner, dir: &Path, subcommand: &str, args: &[&str]) -> String {
    runner
        .run(
            GitCommand::new(subcommand)
                .cwd(dir)
                .args(args.iter().copied())
                .stage("test.git"),
        )
        .await
        .unwrap_or_else(|e| panic!("git {subcommand} {args:?} failed: {e}"))
        .stdout_str()
}

// ---------------------------------------------------------------------------
// 1. Adapter Registry & Auto-Detection tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_detects_unreal_before_generic_fallback_in_real_git_repo() {
    let temp = TempDir::new().expect("tempdir");
    let _runner = init_temp_git_repo(temp.path()).await;
    let uproj = write_sample_uproject(temp.path(), "StarShooter", "5.4", true);

    let registry = AdapterRegistry::with_defaults();
    let (adapter, detected) = registry
        .detect(temp.path())
        .expect("should detect Unreal project");

    assert_eq!(adapter.id(), UNREAL_ADAPTER_ID);
    assert_eq!(detected.adapter_id, UNREAL_ADAPTER_ID);
    assert_eq!(detected.project_name, "StarShooter");
    assert_eq!(
        detected.project_file.as_deref(),
        Some(uproj.to_string_lossy().as_ref())
    );
    assert_eq!(detected.engine_association.as_deref(), Some("5.4"));
    assert_eq!(
        detected.metadata.get("hasCpp").map(String::as_str),
        Some("true")
    );

    let all = registry.detect_all(temp.path());
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].adapter_id, UNREAL_ADAPTER_ID);
    assert_eq!(all[1].adapter_id, GENERIC_ADAPTER_ID);
}

#[tokio::test]
async fn registry_detects_unreal_in_depth_one_subdirectory() {
    let temp = TempDir::new().expect("tempdir");
    let _runner = init_temp_git_repo(temp.path()).await;
    let game_dir = temp.path().join("Game");
    let uproj = write_sample_uproject(&game_dir, "SubGame", "{AABB-CCDD}", false);

    let registry = AdapterRegistry::with_defaults();
    let (adapter, detected) = registry
        .detect(temp.path())
        .expect("should detect Unreal project in subfolder");

    assert_eq!(adapter.id(), UNREAL_ADAPTER_ID);
    assert_eq!(detected.project_name, "SubGame");
    assert_eq!(detected.project_root, game_dir.display().to_string());
    assert_eq!(
        detected.project_file.as_deref(),
        Some(uproj.to_string_lossy().as_ref())
    );
    assert_eq!(detected.engine_association.as_deref(), Some("{AABB-CCDD}"));
}

#[tokio::test]
async fn registry_falls_back_to_generic_for_plain_git_repo() {
    let temp = TempDir::new().expect("tempdir");
    let _runner = init_temp_git_repo(temp.path()).await;
    std::fs::write(temp.path().join("README.md"), "# Plain repo\n").expect("write readme");

    let registry = AdapterRegistry::with_defaults();
    let (adapter, detected) = registry
        .detect(temp.path())
        .expect("plain git repo should fall back to generic");

    assert_eq!(adapter.id(), GENERIC_ADAPTER_ID);
    assert_eq!(detected.adapter_id, GENERIC_ADAPTER_ID);
    assert!(detected.project_file.is_none());
    assert!(detected.engine_association.is_none());
}

#[test]
fn registry_resolve_for_project_and_custom_ordering() {
    let temp = TempDir::new().expect("tempdir");
    write_sample_uproject(temp.path(), "OrderingGame", "5.3", false);

    let registry = AdapterRegistry::new(vec![
        Arc::new(GenericGitAdapter::new()),
        Arc::new(UnrealAdapter::new()),
    ]);
    assert_eq!(registry.adapters()[0].id(), UNREAL_ADAPTER_ID);
    assert_eq!(registry.adapters()[1].id(), GENERIC_ADAPTER_ID);

    let forced_generic = registry.resolve_for_project(Some("generic"), temp.path());
    assert_eq!(forced_generic.id(), GENERIC_ADAPTER_ID);

    let auto_unreal = registry.resolve_for_project(Some("unknown_adapter"), temp.path());
    assert_eq!(auto_unreal.id(), UNREAL_ADAPTER_ID);
}

// ---------------------------------------------------------------------------
// 2. GenericGitAdapter tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn generic_adapter_actions_diff_tool_and_script_env() {
    let temp = TempDir::new().expect("tempdir");
    let launcher = Arc::new(RecordingShellLauncher::default());
    let adapter = GenericGitAdapter::with_launcher(launcher.clone());

    let settings = AppSettings {
        external_tools: ExternalToolsConfig {
            diff_tool: Some("bcomp".to_string()),
            merge_tool: Some("kdiff3".to_string()),
            text_editor: Some("code".to_string()),
        },
        ..Default::default()
    };

    let entry = ProjectEntry {
        id: "repo-1".to_string(),
        name: "MyRepo".to_string(),
        path: temp.path().display().to_string(),
        project_file: None,
        adapter_id: GENERIC_ADAPTER_ID.to_string(),
        engine_path_override: None,
        custom_overrides: BTreeMap::new(),
    };
    let ctx = ProjectContext::from_entry(&entry, settings);

    assert_eq!(adapter.id(), GENERIC_ADAPTER_ID);
    assert!(adapter
        .is_editor_running(&ctx)
        .await
        .expect("is_editor_running")
        .is_none());

    let actions = adapter.toolbar_actions(&ctx);
    let ids: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![ACTION_OPEN_FOLDER, ACTION_OPEN_TERMINAL, ACTION_OPEN_IDE]
    );
    assert!(actions.iter().all(|a| a.enabled && !a.requires_mutation_lane));

    adapter
        .execute_action(&ctx, ACTION_OPEN_FOLDER)
        .await
        .expect("open_folder");
    adapter
        .execute_action(&ctx, ACTION_OPEN_TERMINAL)
        .await
        .expect("open_terminal");
    adapter
        .execute_action(&ctx, ACTION_OPEN_IDE)
        .await
        .expect("open_ide");

    assert_eq!(
        launcher.calls(),
        vec![
            ShellCall::OpenFolder(temp.path().to_path_buf()),
            ShellCall::OpenTerminal(temp.path().to_path_buf()),
            ShellCall::OpenIde {
                path: temp.path().to_path_buf(),
                configured_editor: Some("code".to_string()),
            },
        ]
    );

    let err = adapter
        .execute_action(&ctx, "nonexistent_action")
        .await
        .expect_err("unknown action must error");
    assert_eq!(err.category, ErrorCategory::InvalidInput);

    let diff_tool = adapter.resolve_diff_merge_tool(&ctx, Path::new("src/main.rs"));
    assert_eq!(diff_tool.kind, DiffMergeToolKind::Text);
    assert_eq!(diff_tool.diff_command.as_deref(), Some("bcomp"));
    assert_eq!(diff_tool.merge_command.as_deref(), Some("kdiff3"));
    assert!(!diff_tool.supports_live_editor_diff);

    adapter
        .on_after_update(
            &ctx,
            &[ChangedFile::new("src/new.cpp", FileChangeKind::Added)],
        )
        .await
        .expect("generic on_after_update is a no-op");

    let env = adapter.script_env(&ctx);
    assert_eq!(
        env.get("GITQUAY_ADAPTER_ID").map(String::as_str),
        Some(GENERIC_ADAPTER_ID)
    );
    assert_eq!(
        env.get("GITQUAY_REPO_PATH").map(String::as_str),
        Some(temp.path().to_string_lossy().as_ref())
    );
    assert_eq!(
        env.get("GITQUAY_PROJECT_NAME").map(String::as_str),
        Some("MyRepo")
    );
    assert!(!env.contains_key("GITQUAY_PROJECT_FILE"));
}

// ---------------------------------------------------------------------------
// 3. `.uproject` JSON parsing tests
// ---------------------------------------------------------------------------

#[test]
fn uproject_parsing_handles_bom_modules_plugins_and_unknown_fields() {
    let raw = "\u{feff}{
        \"FileVersion\": 3,
        \"EngineAssociation\": \"5.4\",
        \"Category\": \"Games\",
        \"Description\": \"BOM test\",
        \"Enterprise\": false,
        \"Modules\": [
            {
                \"Name\": \"MyGame\",
                \"Type\": \"Runtime\",
                \"LoadingPhase\": \"Default\",
                \"AdditionalDependencies\": [\"Engine\", \"CoreUObject\"]
            }
        ],
        \"Plugins\": [
            {
                \"Name\": \"GitQuayEditorPlugin\",
                \"Enabled\": true,
                \"TargetAllowList\": [\"Editor\"]
            }
        ]
    }";

    let desc = parse_uproject_str(raw, None).expect("valid uproject JSON with BOM should parse");
    assert_eq!(desc.file_version, Some(3));
    assert_eq!(desc.normalized_engine_association(), Some("5.4"));
    assert_eq!(desc.modules.len(), 1);
    assert_eq!(desc.modules[0].name, "MyGame");
    assert_eq!(desc.modules[0].module_type.as_deref(), Some("Runtime"));
    assert_eq!(desc.modules[0].additional_dependencies.len(), 2);
    assert_eq!(desc.plugins.len(), 1);
    assert_eq!(desc.plugins[0].name, "GitQuayEditorPlugin");
    assert!(desc.plugins[0].enabled);
}

#[test]
fn uproject_parsing_rejects_invalid_json_and_non_object_values() {
    let err = parse_uproject_str("{ broken json", Some(Path::new("Broken.uproject")))
        .expect_err("broken JSON must fail");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "adapter.unreal.uproject_parse");
    assert_eq!(err.technical.file_path.as_deref(), Some("Broken.uproject"));

    let err_arr = parse_uproject_str("[1, 2, 3]", None).expect_err("non-object JSON must fail");
    assert_eq!(err_arr.category, ErrorCategory::InvalidInput);

    let temp = TempDir::new().expect("tempdir");
    let missing = temp.path().join("Missing.uproject");
    let err_io = parse_uproject_file(&missing).expect_err("missing file must fail with Io");
    assert_eq!(err_io.category, ErrorCategory::Io);
}

#[test]
fn discover_uproject_skips_ignored_dirs_and_prefers_root() {
    let temp = TempDir::new().expect("tempdir");
    write_sample_uproject(&temp.path().join("Saved"), "Decoy", "5.4", false);
    assert!(discover_uproject(temp.path()).is_none());

    let sub = write_sample_uproject(&temp.path().join("Game"), "Sub", "5.4", false);
    assert_eq!(discover_uproject(temp.path()), Some(sub));

    let root = write_sample_uproject(temp.path(), "Root", "5.4", false);
    assert_eq!(discover_uproject(temp.path()), Some(root));
}

// ---------------------------------------------------------------------------
// 4. EngineAssociation resolution priority & untrusted-path security tests
// ---------------------------------------------------------------------------

#[test]
fn unreal_engine_resolution_priority_override_then_locator_then_fallback() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("Project");
    let uproj = write_sample_uproject(&proj_dir, "PriorityGame", "5.4", true);

    let override_engine = create_fake_engine_root(temp.path(), "CustomUE5", false, false);
    let registry_engine = create_fake_engine_root(temp.path(), "RegistryUE5", false, true);

    let locator = MockUnrealLocator::with_installs(vec![UnrealInstall {
        association: "5.4".to_string(),
        engine_root: registry_engine.clone(),
        source: UnrealDiscoverySource::RegistryLauncher,
    }]);

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        locator,
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    // Priority 1: per-project custom override beats Registry/OS discovery.
    let ctx_override = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_engine_path_override(override_engine.join("Engine"));
    let resolved_override = adapter
        .resolve_engine(&ctx_override)
        .expect("override should resolve");
    assert_eq!(
        resolved_override.source,
        UnrealDiscoverySource::ProjectOverride
    );
    assert_eq!(resolved_override.engine_root, override_engine);
    assert!(resolved_override.editor_exe.is_file());
    assert!(resolved_override.ubt_exe.is_file());

    // Priority 2: without override, OS locator resolves `EngineAssociation: "5.4"`.
    let ctx_locator = ProjectContext::new(&proj_dir).with_project_file(&uproj);
    let resolved_locator = adapter
        .resolve_engine(&ctx_locator)
        .expect("locator should resolve");
    assert_eq!(
        resolved_locator.source,
        UnrealDiscoverySource::RegistryLauncher
    );
    assert_eq!(resolved_locator.engine_root, registry_engine);
    assert!(resolved_locator.is_installed_build());

    // Priority 3: unknown EngineAssociation returns recoverable structured error prompting engine picker.
    let uproj_unknown = write_sample_uproject(
        &temp.path().join("UnknownProj"),
        "UnknownGame",
        "{99999999-AAAA-BBBB-CCCC-DDDDDDDDDDDD}",
        false,
    );
    let ctx_missing =
        ProjectContext::new(uproj_unknown.parent().unwrap()).with_project_file(&uproj_unknown);
    let err = adapter
        .resolve_engine(&ctx_missing)
        .expect_err("unresolved engine must return structured error");
    assert_eq!(err.category, ErrorCategory::Platform);
    assert_eq!(err.stage, "adapter.unreal.engine_resolve");
    assert!(err.recoverable);
    assert!(err.message.contains("{99999999-AAAA-BBBB-CCCC-DDDDDDDDDDDD}"));
    assert!(err.recovery_actions.iter().any(|a| {
        matches!(
            a,
            RecoveryAction::OpenSettings {
                section: Some(s)
            } if s == "engine"
        )
    }));

    // Invalid explicit override returns clear InvalidInput + OpenSettings recovery.
    let ctx_bad_override = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_engine_path_override(temp.path().join("NonExistentEngineDir"));
    let err_bad = adapter
        .resolve_engine(&ctx_bad_override)
        .expect_err("missing override path must fail clearly");
    assert_eq!(err_bad.category, ErrorCategory::InvalidInput);
    assert!(err_bad.recoverable);
}

#[test]
fn unreal_engine_resolution_supports_source_guid_and_ue4_binaries() {
    let temp = TempDir::new().expect("tempdir");

    let ue4_root = create_fake_engine_root(temp.path(), "UE4Source", true, false);
    let guid = "{11223344-5566-7788-99AA-BBCCDDEEFF00}";
    let locator = MockUnrealLocator::with_installs(vec![UnrealInstall {
        association: guid.to_string(),
        engine_root: ue4_root,
        source: UnrealDiscoverySource::RegistrySourceBuild,
    }]);
    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        locator,
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    let ue4_proj_dir = temp.path().join("OldGame");
    let ue4_uproj = write_sample_uproject(&ue4_proj_dir, "OldGame", guid, true);
    let resolved = adapter
        .resolve_engine(&ProjectContext::new(&ue4_proj_dir).with_project_file(&ue4_uproj))
        .expect("source GUID should resolve");
    assert_eq!(resolved.source, UnrealDiscoverySource::RegistrySourceBuild);
    assert!(resolved
        .editor_exe
        .file_name()
        .unwrap()
        .to_string_lossy()
        .contains("UE4Editor"));
}

#[test]
fn unreal_engine_resolution_never_auto_trusts_repository_path_associations() {
    let temp = TempDir::new().expect("tempdir");
    // Place attacker/repo-controlled fake engine directories both relative and as an ancestor Engine/.
    let local_fake = create_fake_engine_root(temp.path(), "RepoLocalEngine", false, false);
    let _in_tree_fake = create_fake_engine_root(temp.path(), "WorkspaceRoot", false, false);

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    // 1. Relative path in EngineAssociation (`../RepoLocalEngine`) MUST NOT resolve automatically.
    let rel_proj_dir = temp.path().join("UntrustedRelGame");
    let rel_uproj = write_sample_uproject(&rel_proj_dir, "UntrustedRelGame", "../RepoLocalEngine", true);
    let rel_ctx = ProjectContext::new(&rel_proj_dir).with_project_file(&rel_uproj);
    let rel_err = adapter
        .resolve_engine(&rel_ctx)
        .expect_err("repo-local relative EngineAssociation must not execute automatically");
    assert_eq!(rel_err.category, ErrorCategory::Platform);
    assert_eq!(rel_err.stage, "adapter.unreal.engine_resolve");
    assert!(rel_err.recoverable);
    assert!(rel_err.recovery_actions.iter().any(|a| matches!(
        a,
        RecoveryAction::OpenSettings { section: Some(s) } if s == "engine"
    )));

    // 2. Absolute path in EngineAssociation MUST NOT resolve automatically.
    let abs_proj_dir = temp.path().join("UntrustedAbsGame");
    let abs_assoc = local_fake.to_string_lossy().replace('\\', "/");
    let abs_uproj = write_sample_uproject(&abs_proj_dir, "UntrustedAbsGame", &abs_assoc, true);
    let abs_ctx = ProjectContext::new(&abs_proj_dir).with_project_file(&abs_uproj);
    assert!(
        adapter.resolve_engine(&abs_ctx).is_err(),
        "absolute path in repo EngineAssociation must require explicit user selection"
    );

    // 3. Empty EngineAssociation sitting under an ancestor `Engine/` MUST NOT resolve automatically.
    let in_tree_proj_dir = temp.path().join("WorkspaceRoot").join("MyInTreeGame");
    let in_tree_uproj = write_sample_uproject(&in_tree_proj_dir, "MyInTreeGame", "", true);
    let in_tree_ctx = ProjectContext::new(&in_tree_proj_dir).with_project_file(&in_tree_uproj);
    assert!(
        adapter.resolve_engine(&in_tree_ctx).is_err(),
        "empty EngineAssociation must not auto-pick repo ancestor Engine/ directory"
    );

    // 4. Once the user explicitly picks an engine via per-project override, it resolves cleanly.
    let approved_ctx = rel_ctx.with_engine_path_override(&local_fake);
    let resolved = adapter
        .resolve_engine(&approved_ctx)
        .expect("explicit user override must succeed");
    assert_eq!(resolved.source, UnrealDiscoverySource::ProjectOverride);
    assert_eq!(resolved.engine_root, local_fake);
}

// ---------------------------------------------------------------------------
// 5. DLL-only UE5 layout, engine launcher scripts, and bundled .NET tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreal_dll_only_layout_builds_and_exports_engine_launcher_and_bundled_dotnet() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("DllBuildGame");
    let uproj = write_sample_uproject(&proj_dir, "DllBuildGame", "5.4", true);
    std::fs::create_dir_all(proj_dir.join("Source")).expect("create Source");

    let host_os = UeHostOs::current();

    // Case A: DLL-only UE5 with engine launcher scripts (`Build.sh`/`Build.bat`, `RunUBT.sh`/`RunUBT.bat`, bundled dotnet).
    let launcher_engine =
        create_dll_only_engine_root(temp.path(), "UE5_DllLauncher", host_os, true, true, true, true);

    let cmd_runner = Arc::new(RecordingCommandRunner::default());
    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root: launcher_engine.clone(),
            source: UnrealDiscoverySource::StandardPath,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        cmd_runner.clone(),
    );

    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    // Build Project uses engine Build script rather than failing on missing native UBT executable.
    adapter
        .execute_action(&ctx, ACTION_BUILD_PROJECT)
        .await
        .expect("DLL-only UE5 with Build script must succeed");
    let cmds = cmd_runner.commands();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].stage, "adapter.unreal.build_project");
    let build_prog_name = cmds[0].program.file_name().unwrap().to_string_lossy();
    assert!(
        build_prog_name.eq_ignore_ascii_case("Build.bat")
            || build_prog_name.eq_ignore_ascii_case("Build.sh"),
        "expected engine Build script, got {}",
        cmds[0].program.display()
    );

    // `script_env()` exports the directly invocable engine launcher (`RunUBT.*`) as `GITQUAY_UBT_EXE`,
    // without `GITQUAY_UBT_ASSEMBLY` (wrapper scripts take UBT flags directly),
    // plus `GITQUAY_UBT_DLL` and `GITQUAY_DOTNET_EXE`.
    let env = adapter.script_env(&ctx);
    let ubt_env = env.get("GITQUAY_UBT_EXE").expect("GITQUAY_UBT_EXE must be set");
    assert!(
        ubt_env.ends_with("RunUBT.bat") || ubt_env.ends_with("RunUBT.sh"),
        "GITQUAY_UBT_EXE should point to executable engine launcher, got '{ubt_env}'"
    );
    assert!(
        !env.contains_key("GITQUAY_UBT_ASSEMBLY"),
        "GITQUAY_UBT_ASSEMBLY must not be set when GITQUAY_UBT_EXE is an engine wrapper"
    );
    assert!(
        env.get("GITQUAY_UBT_DLL")
            .is_some_and(|p| p.ends_with("UnrealBuildTool.dll")),
        "GITQUAY_UBT_DLL should point to UnrealBuildTool.dll"
    );
    assert!(
        env.get("GITQUAY_DOTNET_EXE")
            .is_some_and(|p| p.to_ascii_lowercase().contains("dotnet")),
        "GITQUAY_DOTNET_EXE should point to bundled dotnet runtime"
    );

    // Case B: Pure DLL-only layout (no wrapper scripts, only `UnrealBuildTool.dll` + bundled `dotnet`).
    let dotnet_only_engine = create_dll_only_engine_root(
        temp.path(),
        "UE5_DllDotnetOnly",
        host_os,
        false,
        false,
        false,
        true,
    );
    let ctx_dotnet = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_engine_path_override(&dotnet_only_engine);

    adapter
        .execute_action(&ctx_dotnet, ACTION_BUILD_PROJECT)
        .await
        .expect("DLL-only UE5 with bundled dotnet must succeed");
    adapter
        .execute_action(&ctx_dotnet, ACTION_GENERATE_PROJECT_FILES)
        .await
        .expect("DLL-only UE5 generate_project_files with bundled dotnet must succeed");

    let cmds = cmd_runner.commands();
    assert_eq!(cmds.len(), 3);
    // Build command runs `<bundled dotnet> <UnrealBuildTool.dll> <Target> ...`
    assert!(cmds[1]
        .program
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase()
        .starts_with("dotnet"));
    assert!(cmds[1].args[0].ends_with("UnrealBuildTool.dll"));
    assert_eq!(cmds[1].args[1], "DllBuildGameEditor");

    // Generate Project Files command runs `<bundled dotnet> <UnrealBuildTool.dll> -projectfiles ...`
    assert!(cmds[2]
        .program
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase()
        .starts_with("dotnet"));
    assert!(cmds[2].args[0].ends_with("UnrealBuildTool.dll"));
    assert_eq!(cmds[2].args[1], "-projectfiles");

    // In the bare DLL-only fallback, `GITQUAY_UBT_EXE` MUST stay invocable (pointing to `dotnet`,
    // never to the non-executable `.dll`), AND `GITQUAY_UBT_ASSEMBLY` + `GITQUAY_UBT_DLL` point
    // to `UnrealBuildTool.dll` so scripts know to pass the assembly as arg 1.
    let dotnet_env = adapter.script_env(&ctx_dotnet);
    let ubt_exe_val = dotnet_env
        .get("GITQUAY_UBT_EXE")
        .expect("GITQUAY_UBT_EXE must be set to invocable dotnet runtime");
    assert!(
        !ubt_exe_val.to_ascii_lowercase().ends_with(".dll"),
        "GITQUAY_UBT_EXE must not point to a non-executable .dll: got '{ubt_exe_val}'"
    );
    assert!(
        ubt_exe_val.to_ascii_lowercase().contains("dotnet"),
        "GITQUAY_UBT_EXE should point to dotnet in DLL-only fallback, got '{ubt_exe_val}'"
    );
    assert!(
        dotnet_env
            .get("GITQUAY_UBT_ASSEMBLY")
            .is_some_and(|p| p.ends_with("UnrealBuildTool.dll")),
        "GITQUAY_UBT_ASSEMBLY must point to UnrealBuildTool.dll in dotnet fallback"
    );
    assert!(dotnet_env
        .get("GITQUAY_UBT_DLL")
        .is_some_and(|p| p.ends_with("UnrealBuildTool.dll")));
}

#[test]
fn unreal_unix_dll_only_ue5_layouts_resolve_linux_and_macos_launchers_and_dotnet() {
    let temp = TempDir::new().expect("tempdir");
    let uproj = temp.path().join("UnixGame.uproject");

    for host_os in [UeHostOs::Linux, UeHostOs::MacOs] {
        let dir_name = format!("UE5_{host_os:?}");
        let engine_root =
            create_dll_only_engine_root(temp.path(), &dir_name, host_os, true, true, true, true);
        let resolved = ResolvedUnrealEngine::from_root_for_os(
            engine_root,
            UnrealDiscoverySource::StandardPath,
            Some("5.4".to_string()),
            host_os,
        );

        assert!(
            resolved.ubt_is_dll(),
            "Unix UE5 layout should detect UnrealBuildTool.dll"
        );
        assert!(resolved.bundled_dotnet_exe_for_os(host_os).is_some());
        assert!(resolved
            .ubt_script_tool_path_for_os(host_os)
            .expect("script tool path should resolve")
            .ends_with("RunUBT.sh"));

        let (build_prog, build_args) = resolved
            .resolve_build_command_for_os(vec![OsString::from("UnixGameEditor")], host_os)
            .expect("Unix DLL-only build command should resolve");
        assert!(build_prog.ends_with("Build.sh"));
        assert_eq!(build_args, vec![OsString::from("UnixGameEditor")]);

        let (gen_prog, _) = resolved
            .resolve_generate_project_files_command_for_os(&uproj, host_os)
            .expect("Unix DLL-only generate command should resolve");
        assert!(gen_prog.ends_with("GenerateProjectFiles.sh"));

        // Without Build.sh/RunUBT.sh, falls back directly to bundled `dotnet UnrealBuildTool.dll`
        // AND keeps `ubt_script_tool_path_for_os` pointing to the invocable `dotnet` binary.
        let bare_root = create_dll_only_engine_root(
            temp.path(),
            &format!("UE5_Bare_{host_os:?}"),
            host_os,
            false,
            false,
            false,
            true,
        );
        let bare = ResolvedUnrealEngine::from_root_for_os(
            bare_root,
            UnrealDiscoverySource::StandardPath,
            Some("5.4".to_string()),
            host_os,
        );
        assert!(bare
            .ubt_script_tool_path_for_os(host_os)
            .expect("bare DLL fallback should expose invocable dotnet")
            .ends_with("dotnet"));
        let (dotnet_prog, dotnet_args) = bare
            .resolve_build_command_for_os(vec![OsString::from("UnixGameEditor")], host_os)
            .expect("Unix bare DLL layout should invoke bundled dotnet");
        assert!(dotnet_prog.ends_with("dotnet"));
        assert!(dotnet_args[0]
            .to_string_lossy()
            .ends_with("UnrealBuildTool.dll"));
    }
}

#[test]
fn unreal_unix_ue4_mono_layout_prefers_wrappers_over_managed_exe() {
    let temp = TempDir::new().expect("tempdir");
    let uproj = temp.path().join("Ue4UnixGame.uproject");

    for host_os in [UeHostOs::MacOs, UeHostOs::Linux] {
        // Real Unix UE4 layout: `Engine/Binaries/DotNET/UnrealBuildTool.exe` (Mono assembly)
        // alongside `Engine/Build/BatchFiles/{Mac,Linux}/{Build.sh,GenerateProjectFiles.sh}`.
        let root = temp.path().join(format!("UE4_{host_os:?}"));
        let ubt_exe = root
            .join("Engine")
            .join("Binaries")
            .join("DotNET")
            .join("UnrealBuildTool.exe");
        std::fs::create_dir_all(ubt_exe.parent().unwrap()).expect("create DotNET dir");
        std::fs::write(&ubt_exe, b"mono-pe-assembly").expect("write UnrealBuildTool.exe");

        let os_dir = match host_os {
            UeHostOs::MacOs => "Mac",
            UeHostOs::Linux => "Linux",
            UeHostOs::Windows => unreachable!(),
        };
        let batch_os = root
            .join("Engine")
            .join("Build")
            .join("BatchFiles")
            .join(os_dir);
        std::fs::create_dir_all(&batch_os).expect("create BatchFiles OS dir");
        let build_sh = batch_os.join("Build.sh");
        let gen_sh = batch_os.join("GenerateProjectFiles.sh");
        std::fs::write(&build_sh, b"#!/bin/sh\n").expect("write Build.sh");
        std::fs::write(&gen_sh, b"#!/bin/sh\n").expect("write GenerateProjectFiles.sh");

        let resolved = ResolvedUnrealEngine::from_root_for_os(
            root.clone(),
            UnrealDiscoverySource::StandardPath,
            Some("4.27".to_string()),
            host_os,
        );

        assert!(
            !resolved.ubt_is_native_executable_for_os(host_os),
            "Unix UE4 UnrealBuildTool.exe is a Mono assembly, not a native Unix executable"
        );
        assert!(resolved.ubt_is_unix_mono_exe_for_os(host_os));

        let (build_prog, build_args) = resolved
            .resolve_build_command_for_os(vec![OsString::from("Ue4UnixGameEditor")], host_os)
            .expect("UE4 Unix build should resolve wrapper");
        assert_eq!(build_prog, build_sh);
        assert_eq!(build_args, vec![OsString::from("Ue4UnixGameEditor")]);

        let (gen_prog, _) = resolved
            .resolve_generate_project_files_command_for_os(&uproj, host_os)
            .expect("UE4 Unix generate should resolve wrapper");
        assert_eq!(gen_prog, gen_sh);

        assert_eq!(
            resolved.ubt_script_tool_path_for_os(host_os),
            Some(build_sh.clone()),
            "GITQUAY_UBT_EXE on Unix UE4 must point to the invocable wrapper, not UnrealBuildTool.exe"
        );

        // Bare Unix UE4 without wrapper scripts falls back to bundled `mono UnrealBuildTool.exe`.
        let bare_root = temp.path().join(format!("UE4_Bare_{host_os:?}"));
        let bare_ubt = bare_root
            .join("Engine")
            .join("Binaries")
            .join("DotNET")
            .join("UnrealBuildTool.exe");
        let bundled_mono = bare_root
            .join("Engine")
            .join("Binaries")
            .join("ThirdParty")
            .join("Mono")
            .join(os_dir)
            .join("bin")
            .join("mono");
        std::fs::create_dir_all(bare_ubt.parent().unwrap()).expect("create bare DotNET dir");
        std::fs::create_dir_all(bundled_mono.parent().unwrap()).expect("create mono dir");
        std::fs::write(&bare_ubt, b"mono-pe-assembly").expect("write bare UnrealBuildTool.exe");
        std::fs::write(&bundled_mono, b"fake-mono").expect("write fake mono");

        let bare = ResolvedUnrealEngine::from_root_for_os(
            bare_root,
            UnrealDiscoverySource::StandardPath,
            Some("4.27".to_string()),
            host_os,
        );
        let (mono_prog, mono_args) = bare
            .resolve_build_command_for_os(vec![OsString::from("Ue4UnixGameEditor")], host_os)
            .expect("bare Unix UE4 should fall back to bundled mono");
        assert_eq!(mono_prog, bundled_mono);
        assert_eq!(mono_args[0], bare_ubt.as_os_str());
        assert_eq!(
            bare.ubt_script_tool_path_for_os(host_os),
            Some(bundled_mono.clone()),
            "bare Unix UE4 GITQUAY_UBT_EXE should point to invocable mono runtime"
        );

        // Verify managed UBT script env contract for Unix UE4 wrapper vs bare Mono fallback.
        let mut wrapper_env = HashMap::new();
        resolved.populate_ubt_script_env_for_os(host_os, &mut wrapper_env);
        assert_eq!(
            wrapper_env.get("GITQUAY_UBT_EXE").map(String::as_str),
            Some(build_sh.to_string_lossy().as_ref())
        );
        assert!(
            !wrapper_env.contains_key("GITQUAY_UBT_ASSEMBLY"),
            "wrapper script invocation must not set GITQUAY_UBT_ASSEMBLY"
        );

        let mut bare_env = HashMap::new();
        bare.populate_ubt_script_env_for_os(host_os, &mut bare_env);
        assert_eq!(
            bare_env.get("GITQUAY_UBT_EXE").map(String::as_str),
            Some(bundled_mono.to_string_lossy().as_ref())
        );
        assert_eq!(
            bare_env.get("GITQUAY_UBT_ASSEMBLY").map(String::as_str),
            Some(bare_ubt.to_string_lossy().as_ref()),
            "bare Unix UE4 Mono fallback must export GITQUAY_UBT_ASSEMBLY pointing to UnrealBuildTool.exe"
        );
        assert_eq!(
            bare_env.get("GITQUAY_MONO_EXE").map(String::as_str),
            Some(bundled_mono.to_string_lossy().as_ref())
        );
    }
}

// ---------------------------------------------------------------------------
// 6. UE Editor Running Guard & Transaction Pre-Flight Integration tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreal_editor_guard_handles_deleted_uproject_and_process_cwd_relative_paths_across_checkouts() {
    let temp = TempDir::new().expect("tempdir");
    let branch_a = temp.path().join("CheckoutA");
    let branch_b = temp.path().join("CheckoutB");
    let uproj_a = write_sample_uproject(&branch_a, "SameName", "5.4", false);
    let uproj_b = write_sample_uproject(&branch_b, "SameName", "5.4", false);

    let inspector = MockProcessInspector::with_processes(vec![
        // Editor running CheckoutB via absolute path.
        ProcessInfo {
            pid: 9001,
            name: "UnrealEditor.exe".to_string(),
            exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
            cmd: vec![
                r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string(),
                uproj_b.display().to_string(),
            ],
            cwd: Some(branch_b.display().to_string()),
        },
        // Non-Unreal process referencing CheckoutA must never trigger editor guard.
        ProcessInfo {
            pid: 9002,
            name: "notepad.exe".to_string(),
            exe_path: Some(r"C:\Windows\notepad.exe".to_string()),
            cmd: vec!["notepad.exe".to_string(), uproj_a.display().to_string()],
            cwd: Some(branch_a.display().to_string()),
        },
    ]);

    let adapter = UnrealAdapter::with_dependencies(
        inspector.clone(),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    let ctx_a = ProjectContext::new(&branch_a).with_project_file(&uproj_a);
    let ctx_b = ProjectContext::new(&branch_b).with_project_file(&uproj_b);

    // 1. CheckoutA must NOT falsely match CheckoutB's UnrealEditor or notepad.exe.
    assert!(adapter
        .is_editor_running(&ctx_a)
        .await
        .expect("check A")
        .is_none());
    let running_b = adapter
        .is_editor_running(&ctx_b)
        .await
        .expect("check B")
        .expect("CheckoutB editor should be detected");
    assert_eq!(running_b.pid, 9001);

    // 2. Relative path and bare filename arguments resolve strictly against the editor's `cwd`.
    inspector.set_processes(vec![ProcessInfo {
        pid: 9100,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            "SameName.uproject".to_string(),
        ],
        cwd: Some(branch_b.display().to_string()),
    }]);
    assert!(
        adapter
            .is_editor_running(&ctx_a)
            .await
            .expect("bare filename in CheckoutB must not match CheckoutA")
            .is_none()
    );
    assert_eq!(
        adapter
            .is_editor_running(&ctx_b)
            .await
            .expect("bare filename with CheckoutB cwd must match CheckoutB")
            .expect("CheckoutB matched")
            .pid,
        9100
    );

    // 3. Relative traversal `../CheckoutB/SameName.uproject` from CheckoutA cwd resolves to CheckoutB ONLY.
    inspector.set_processes(vec![ProcessInfo {
        pid: 9101,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            "-project=../CheckoutB/SameName.uproject".to_string(),
        ],
        cwd: Some(branch_a.display().to_string()),
    }]);
    assert!(adapter.is_editor_running(&ctx_a).await.unwrap().is_none());
    assert_eq!(
        adapter.is_editor_running(&ctx_b).await.unwrap().unwrap().pid,
        9101
    );

    // 4. Bare filename with unavailable process `cwd` (`None`) must NOT falsely match either checkout.
    inspector.set_processes(vec![ProcessInfo {
        pid: 9102,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            "SameName.uproject".to_string(),
        ],
        cwd: None,
    }]);
    assert!(adapter.is_editor_running(&ctx_a).await.unwrap().is_none());
    assert!(adapter.is_editor_running(&ctx_b).await.unwrap().is_none());

    // 5. Configured `.uproject` deleted from disk MUST preserve path identity and NOT clear the guard!
    std::fs::remove_file(&uproj_a).expect("delete CheckoutA .uproject on disk");
    assert!(!uproj_a.exists());

    let swapped_path = format!(
        "-project=\"{}\"",
        uproj_a.to_string_lossy().replace('\\', "/")
    );
    inspector.set_processes(vec![ProcessInfo {
        pid: 14220,
        name: "UE4Editor-Li".to_string(),
        exe_path: Some("/opt/UE4/Engine/Binaries/Linux/UE4Editor-Linux-Shipping".to_string()),
        cmd: vec!["UE4Editor-Linux-Shipping".to_string(), swapped_path],
        cwd: None,
    }]);

    let running_deleted = adapter
        .is_editor_running(&ctx_a)
        .await
        .expect("check A after deletion")
        .expect("guard must still detect running editor even when .uproject was deleted");
    assert_eq!(running_deleted.pid, 14220);
    assert_eq!(running_deleted.name, "UE4Editor-Linux-Shipping");
}

#[tokio::test]
async fn adapter_editor_guard_integrates_with_tx_preflight_on_real_git_repo() {
    let temp = TempDir::new().expect("tempdir");
    let runner = init_temp_git_repo(temp.path()).await;
    let uproj = write_sample_uproject(temp.path(), "TxGame", "5.4", false);

    let inspector = MockProcessInspector::with_processes(vec![ProcessInfo {
        pid: 14220,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec!["UnrealEditor.exe".to_string(), uproj.display().to_string()],
        cwd: Some(temp.path().display().to_string()),
    }]);

    let adapter: Arc<dyn EngineAdapter> = Arc::new(UnrealAdapter::with_dependencies(
        inspector.clone(),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    ));
    let ctx = ProjectContext::new(temp.path()).with_project_file(&uproj);
    let guard = AdapterEditorGuard::new(adapter, ctx);

    let err = run_preflight(
        &runner,
        temp.path(),
        PreflightOptions {
            editor_guard: Some(&guard),
            cancel: None,
        },
    )
    .await
    .expect_err("preflight must fail when UE Editor is running");

    assert_eq!(err.category, ErrorCategory::EditorRunning);
    assert_eq!(err.stage, "tx.preflight.editor");
    assert!(err.recovery_actions.iter().any(|a| matches!(
        a,
        RecoveryAction::FocusEditor {
            pid: Some(14220),
            process_name,
        } if process_name == "UnrealEditor.exe"
    )));

    inspector.set_processes(vec![]);
    let report = run_preflight(
        &runner,
        temp.path(),
        PreflightOptions {
            editor_guard: Some(&guard),
            cancel: None,
        },
    )
    .await
    .expect("preflight should pass when UE Editor is closed");
    assert!(report.git_dirs.git_dir.is_dir());
}

// ---------------------------------------------------------------------------
// 7. Unreal Quick Actions, Standalone Filtering, Focus Failure, UBT Build
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreal_quick_actions_open_focus_standalone_sln_regen_and_build() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("MyShooter");
    let uproj = write_sample_uproject(&proj_dir, "MyShooter", "5.4", true);
    let source_dir = proj_dir.join("Source");
    std::fs::create_dir_all(&source_dir).expect("create Source dir");
    std::fs::write(source_dir.join("MyShooterCustomEditor.Target.cs"), "// target")
        .expect("write Editor.Target.cs");
    let sln_path = proj_dir.join("MyShooter.sln");
    std::fs::write(&sln_path, "Microsoft Visual Studio Solution File").expect("write sln");

    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);

    let inspector = MockProcessInspector::with_processes(vec![]);
    let locator = MockUnrealLocator::with_installs(vec![UnrealInstall {
        association: "5.4".to_string(),
        engine_root: engine_root.clone(),
        source: UnrealDiscoverySource::RegistryLauncher,
    }]);
    let launcher = Arc::new(RecordingShellLauncher::default());
    let focuser = Arc::new(RecordingWindowFocuser::default());
    let cmd_runner = Arc::new(RecordingCommandRunner::default());

    let adapter = UnrealAdapter::with_dependencies(
        inspector.clone(),
        locator,
        launcher.clone(),
        focuser.clone(),
        cmd_runner.clone(),
    );

    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    let actions = adapter.toolbar_actions(&ctx);
    let action_ids: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(
        action_ids,
        vec![
            ACTION_OPEN_EDITOR,
            ACTION_START_STANDALONE,
            ACTION_OPEN_SLN,
            ACTION_GENERATE_PROJECT_FILES,
            ACTION_BUILD_PROJECT,
            ACTION_INSTALL_PLUGIN,
        ]
    );
    assert!(actions.iter().all(|a| a.enabled));

    // 1. Open in Unreal Editor when not running -> launches detached.
    adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect("open_editor");
    assert!(focuser.focused_pids().is_empty());
    assert_eq!(launcher.calls().len(), 1);
    match &launcher.calls()[0] {
        ShellCall::LaunchDetached {
            program,
            args,
            cwd,
            env,
        } => {
            assert!(program.ends_with("UnrealEditor.exe") || program.ends_with("UnrealEditor"));
            assert_eq!(args, &vec![uproj.as_os_str().to_os_string()]);
            assert_eq!(cwd.as_deref(), Some(proj_dir.as_path()));
            assert_eq!(
                env.get("GITQUAY_ENGINE_PATH").map(String::as_str),
                Some(engine_root.to_string_lossy().as_ref())
            );
        }
        other => panic!("expected LaunchDetached, got {other:?}"),
    }

    // 2. Open in Unreal Editor when ALREADY running -> focuses existing window, no duplicate spawn.
    inspector.set_processes(vec![ProcessInfo {
        pid: 7777,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec!["UnrealEditor.exe".to_string(), uproj.display().to_string()],
        cwd: Some(proj_dir.display().to_string()),
    }]);
    adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect("open_editor focus");
    assert_eq!(focuser.focused_pids(), vec![7777]);
    assert_eq!(launcher.calls().len(), 1, "must not launch duplicate editor");

    // 3. Start Standalone -> launches editor with `-game`.
    adapter
        .execute_action(&ctx, ACTION_START_STANDALONE)
        .await
        .expect("start_standalone");
    assert_eq!(launcher.calls().len(), 2);
    match &launcher.calls()[1] {
        ShellCall::LaunchDetached { args, .. } => {
            assert_eq!(
                args,
                &vec![uproj.as_os_str().to_os_string(), OsString::from("-game")]
            );
        }
        other => panic!("expected LaunchDetached for standalone, got {other:?}"),
    }

    // 4. Open .sln -> opens solution via OS shell launcher.
    adapter
        .execute_action(&ctx, ACTION_OPEN_SLN)
        .await
        .expect("open_sln");
    assert_eq!(launcher.calls()[2], ShellCall::OpenFile(sln_path));

    // 5. Generate Project Files -> invokes UBT with `-projectfiles`, `-project=...`, `-game`, `-progress`, `-rocket`.
    adapter
        .execute_action(&ctx, ACTION_GENERATE_PROJECT_FILES)
        .await
        .expect("generate_project_files");
    let cmds = cmd_runner.commands();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].stage, "adapter.unreal.generate_project_files");
    assert_eq!(cmds[0].cwd, proj_dir);
    assert_eq!(
        cmds[0].env.get("GITQUAY_ENGINE_PATH").map(String::as_str),
        Some(engine_root.to_string_lossy().as_ref())
    );
    assert!(cmds[0].args.contains(&"-projectfiles".to_string()));
    assert!(cmds[0]
        .args
        .contains(&format!("-project={}", uproj.display())));
    assert!(cmds[0].args.contains(&"-game".to_string()));
    assert!(cmds[0].args.contains(&"-rocket".to_string()));

    // 6. Build Project -> discovers `MyShooterCustomEditor` from Source/*Editor.Target.cs.
    adapter
        .execute_action(&ctx, ACTION_BUILD_PROJECT)
        .await
        .expect("build_project");
    let cmds = cmd_runner.commands();
    assert_eq!(cmds.len(), 2);
    assert_eq!(cmds[1].stage, "adapter.unreal.build_project");
    assert_eq!(cmds[1].args[0], "MyShooterCustomEditor");
    assert_eq!(cmds[1].args[2], "Development");
    assert!(cmds[1]
        .args
        .contains(&format!("-Project={}", uproj.display())));
    assert!(cmds[1].args.contains(&"-WaitMutex".to_string()));

    // 7. Build Project honors custom target/config overrides.
    let ctx_custom = ctx
        .clone()
        .with_custom_override(OVERRIDE_UE_BUILD_TARGET, "CustomServer")
        .with_custom_override(OVERRIDE_UE_BUILD_CONFIG, "DebugGame");
    adapter
        .execute_action(&ctx_custom, ACTION_BUILD_PROJECT)
        .await
        .expect("build_project custom");
    let cmds = cmd_runner.commands();
    assert_eq!(cmds[2].args[0], "CustomServer");
    assert_eq!(cmds[2].args[2], "DebugGame");

    // 8. Unknown action returns structured InvalidInput.
    let err = adapter
        .execute_action(&ctx, "invalid_action")
        .await
        .expect_err("unknown action should fail");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
}

#[tokio::test]
async fn unreal_open_editor_skips_standalone_game_processes_and_reports_failed_focus() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("FocusGame");
    let uproj = write_sample_uproject(&proj_dir, "FocusGame", "5.4", false);
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);

    // Standalone `-game` appears FIRST in the process list, interactive Editor appears SECOND.
    let standalone_proc = ProcessInfo {
        pid: 5001,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            uproj.display().to_string(),
            "-game".to_string(),
        ],
        cwd: Some(proj_dir.display().to_string()),
    };
    let interactive_proc = ProcessInfo {
        pid: 5002,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"C:\UE_5.4\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec!["UnrealEditor.exe".to_string(), uproj.display().to_string()],
        cwd: Some(proj_dir.display().to_string()),
    };

    let inspector = MockProcessInspector::with_processes(vec![
        standalone_proc.clone(),
        interactive_proc.clone(),
    ]);
    let launcher = Arc::new(RecordingShellLauncher::default());
    let focuser = Arc::new(RecordingWindowFocuser::default());

    let adapter = UnrealAdapter::with_dependencies(
        inspector.clone(),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistryLauncher,
        }]),
        launcher.clone(),
        focuser.clone(),
        Arc::new(RecordingCommandRunner::default()),
    );
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    // 1. Standalone-first ordering: `open_editor` MUST focus the interactive Editor (5002), not standalone (5001).
    adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect("open_editor should focus interactive session");
    assert_eq!(focuser.focused_pids(), vec![5002]);
    assert!(launcher.calls().is_empty());

    // `is_editor_running` also prefers the interactive Editor (5002) when both exist.
    assert_eq!(
        adapter.is_editor_running(&ctx).await.unwrap().unwrap().pid,
        5002
    );

    // 2. Failed focus activation (`Ok(false)`) MUST return a structured recoverable AppError (not `Ok(())`).
    focuser.set_result(false);
    let focus_err = adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect_err("failed focus activation must return structured error");
    assert_eq!(focus_err.category, ErrorCategory::Platform);
    assert_eq!(focus_err.stage, "adapter.unreal.open_editor");
    assert!(focus_err.recoverable);
    assert!(focus_err.recovery_actions.iter().any(|a| matches!(
        a,
        RecoveryAction::FocusEditor { pid: Some(5002), .. }
    )));
    assert!(launcher.calls().is_empty());

    // 3. When ONLY a standalone `-game` process is running, `open_editor` launches interactive Editor
    // instead of trying to focus the standalone game window (while `is_editor_running` still guards it).
    focuser.set_result(true);
    inspector.set_processes(vec![standalone_proc]);
    assert_eq!(
        adapter.is_editor_running(&ctx).await.unwrap().unwrap().pid,
        5001
    );
    adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect("open_editor should launch interactive editor when only standalone is running");
    assert_eq!(
        focuser.focused_pids(),
        vec![5002, 5002],
        "must not attempt to focus standalone PID 5001"
    );
    assert_eq!(launcher.calls().len(), 1);
}

#[tokio::test]
async fn unreal_open_editor_toolbar_action_stays_enabled_when_editor_running_without_resolved_engine() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("ExternalSourceBuildGame");
    let uproj = write_sample_uproject(
        &proj_dir,
        "ExternalSourceBuildGame",
        "{UNREGISTERED-SOURCE-BUILD}",
        true,
    );

    let inspector = MockProcessInspector::with_processes(vec![]);
    let focuser = Arc::new(RecordingWindowFocuser::default());
    let adapter = UnrealAdapter::with_dependencies(
        inspector.clone(),
        MockUnrealLocator::with_installs(vec![]), // Engine discovery cannot resolve this build.
        Arc::new(RecordingShellLauncher::default()),
        focuser.clone(),
        Arc::new(RecordingCommandRunner::default()),
    );
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    // 1. No running editor + unresolved engine -> Open in Unreal Editor is disabled.
    let actions_idle = adapter.toolbar_actions(&ctx);
    let open_idle = actions_idle
        .iter()
        .find(|a| a.id == ACTION_OPEN_EDITOR)
        .unwrap();
    assert!(!open_idle.enabled);
    assert!(open_idle.disabled_reason.is_some());

    // 2. Only standalone `-game` running + unresolved engine -> Open in Unreal Editor stays disabled.
    inspector.set_processes(vec![ProcessInfo {
        pid: 6101,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"D:\CustomSourceUE\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            uproj.display().to_string(),
            "-game".to_string(),
        ],
        cwd: Some(proj_dir.display().to_string()),
    }]);
    let actions_standalone = adapter.toolbar_actions(&ctx);
    assert!(!actions_standalone
        .iter()
        .find(|a| a.id == ACTION_OPEN_EDITOR)
        .unwrap()
        .enabled);

    // 3. Matching interactive Unreal Editor running + empty locator -> Open in Unreal Editor is ENABLED
    //    and executing it focuses the running editor without requiring engine discovery.
    inspector.set_processes(vec![ProcessInfo {
        pid: 6102,
        name: "UnrealEditor.exe".to_string(),
        exe_path: Some(r"D:\CustomSourceUE\Engine\Binaries\Win64\UnrealEditor.exe".to_string()),
        cmd: vec!["UnrealEditor.exe".to_string(), uproj.display().to_string()],
        cwd: Some(proj_dir.display().to_string()),
    }]);
    let actions_running = adapter.toolbar_actions(&ctx);
    let open_running = actions_running
        .iter()
        .find(|a| a.id == ACTION_OPEN_EDITOR)
        .unwrap();
    assert!(open_running.enabled);
    assert!(open_running.disabled_reason.is_none());
    // Other engine-spawning actions remain disabled since engine path is unresolved.
    assert!(!actions_running
        .iter()
        .find(|a| a.id == ACTION_BUILD_PROJECT)
        .unwrap()
        .enabled);

    adapter
        .execute_action(&ctx, ACTION_OPEN_EDITOR)
        .await
        .expect("focusing running interactive editor should succeed without resolved engine");
    assert_eq!(focuser.focused_pids(), vec![6102]);
}

#[tokio::test]
async fn unreal_blueprint_only_project_disables_build_and_missing_sln_returns_structured_error() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("BlueprintGame");
    let uproj = write_sample_uproject(&proj_dir, "BlueprintGame", "5.4", false);
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, false);

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistrySourceBuild,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );
    let ctx = ProjectContext::new(&proj_dir).with_project_file(&uproj);

    let actions = adapter.toolbar_actions(&ctx);
    let sln_action = actions.iter().find(|a| a.id == ACTION_OPEN_SLN).unwrap();
    assert!(!sln_action.enabled);
    assert!(sln_action.disabled_reason.is_some());

    let build_action = actions.iter().find(|a| a.id == ACTION_BUILD_PROJECT).unwrap();
    assert!(!build_action.enabled);
    assert!(build_action.disabled_reason.is_some());

    let sln_err = adapter
        .execute_action(&ctx, ACTION_OPEN_SLN)
        .await
        .expect_err("missing sln must error");
    assert_eq!(sln_err.category, ErrorCategory::Io);

    let build_err = adapter
        .execute_action(&ctx, ACTION_BUILD_PROJECT)
        .await
        .expect_err("blueprint-only build must fail with InvalidInput");
    assert_eq!(build_err.category, ErrorCategory::InvalidInput);
}

#[tokio::test]
async fn unreal_generate_project_files_falls_back_to_batch_script_when_ubt_absent() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("ScriptFallbackGame");
    let uproj = write_sample_uproject(&proj_dir, "ScriptFallbackGame", "5.4", true);

    let engine_root = temp.path().join("SourceEngine");
    #[cfg(target_os = "windows")]
    let script_path = engine_root
        .join("Engine")
        .join("Build")
        .join("BatchFiles")
        .join("GenerateProjectFiles.bat");
    #[cfg(not(target_os = "windows"))]
    let script_path = engine_root
        .join("Engine")
        .join("Build")
        .join("BatchFiles")
        .join("GenerateProjectFiles.sh");
    std::fs::create_dir_all(script_path.parent().unwrap()).expect("create batch dir");
    std::fs::write(&script_path, "echo gen").expect("write script");

    let cmd_runner = Arc::new(RecordingCommandRunner::default());
    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        cmd_runner.clone(),
    );
    let ctx = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_engine_path_override(&engine_root);

    adapter
        .execute_action(&ctx, ACTION_GENERATE_PROJECT_FILES)
        .await
        .expect("should fall back to GenerateProjectFiles script");

    let cmds = cmd_runner.commands();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].program, script_path);
}

// ---------------------------------------------------------------------------
// 8. Diff/Merge Tool Routing tests
// ---------------------------------------------------------------------------

#[test]
fn unreal_diff_merge_tool_routes_assets_and_text_correctly() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("DiffGame");
    let uproj = write_sample_uproject(&proj_dir, "DiffGame", "5.4", false);
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistryLauncher,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    let mut settings = AppSettings::default();
    settings.external_tools.diff_tool = Some("winmerge".to_string());
    settings.external_tools.merge_tool = Some("p4merge".to_string());

    let ctx = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_settings(settings);

    for asset in [
        "Content/Characters/Hero.uasset",
        "Content/Maps/MainLevel.UMAP",
    ] {
        let tool = adapter.resolve_diff_merge_tool(&ctx, Path::new(asset));
        assert_eq!(tool.kind, DiffMergeToolKind::UnrealAsset);
        assert!(tool.supports_live_editor_diff);
        assert!(tool
            .diff_command
            .as_deref()
            .is_some_and(|c| c.contains("gitquay merge-proxy")));
        assert!(tool
            .merge_command
            .as_deref()
            .is_some_and(|c| c.contains("gitquay merge-proxy")));
        assert!(tool.editor_exe.is_some());
        assert_eq!(
            tool.project_file.as_deref(),
            Some(uproj.to_string_lossy().as_ref())
        );
        assert!(tool.warning.is_none());
    }

    for text_file in [
        "Source/DiffGame/Hero.cpp",
        "Source/DiffGame/Hero.h",
        "Config/DefaultEngine.ini",
    ] {
        let tool = adapter.resolve_diff_merge_tool(&ctx, Path::new(text_file));
        assert_eq!(tool.kind, DiffMergeToolKind::Text);
        assert!(!tool.supports_live_editor_diff);
        assert_eq!(tool.diff_command.as_deref(), Some("winmerge"));
        assert_eq!(tool.merge_command.as_deref(), Some("p4merge"));
    }

    let unresolved_adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );
    let unresolved_tool =
        unresolved_adapter.resolve_diff_merge_tool(&ctx, Path::new("Content/BP_Test.uasset"));
    assert_eq!(unresolved_tool.kind, DiffMergeToolKind::UnrealAsset);
    assert!(unresolved_tool.editor_exe.is_none());
    assert!(unresolved_tool.warning.is_some());
}

// ---------------------------------------------------------------------------
// 9. Post-Update Hook (`on_after_update` & real-repo Tx Finalizer integration)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreal_on_after_update_triggers_sln_regen_only_when_appropriate() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("HookGame");
    let uproj = write_sample_uproject(&proj_dir, "HookGame", "5.4", true);
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, false);

    let cmd_runner = Arc::new(RecordingCommandRunner::default());
    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistrySourceBuild,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        cmd_runner.clone(),
    );

    let mut settings = AppSettings {
        auto_regen_sln: true,
        ..Default::default()
    };
    let ctx_enabled = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_settings(settings.clone());

    adapter
        .on_after_update(
            &ctx_enabled,
            &[
                ChangedFile::new("Source/HookGame/Actor.cpp", FileChangeKind::Modified),
                ChangedFile::new("Source/HookGame/Actor.h", FileChangeKind::Modified),
                ChangedFile::new("Source/HookGame/HookGame.Build.cs", FileChangeKind::Modified),
                ChangedFile::new("Content/NewAsset.uasset", FileChangeKind::Added),
                ChangedFile::new("README.md", FileChangeKind::Deleted),
            ],
        )
        .await
        .expect("non-trigger changes should succeed");
    assert!(cmd_runner.commands().is_empty());

    adapter
        .on_after_update(
            &ctx_enabled,
            &[ChangedFile::new(
                "Source/HookGame/NewWeapon.CPP",
                FileChangeKind::Added,
            )],
        )
        .await
        .expect("added .cpp should trigger regen");
    assert_eq!(cmd_runner.commands().len(), 1);
    assert!(!cmd_runner.commands()[0].args.contains(&"-rocket".to_string()));

    adapter
        .on_after_update(
            &ctx_enabled,
            &[ChangedFile::new(
                "Source/HookGame/OldWeapon.h",
                FileChangeKind::Deleted,
            )],
        )
        .await
        .expect("deleted .h should trigger regen");
    assert_eq!(cmd_runner.commands().len(), 2);

    assert!(requires_sln_regeneration(&[ChangedFile::renamed(
        "Source/Old.Build.cs",
        "Source/New.Build.cs"
    )]));

    settings.auto_regen_sln = false;
    let ctx_disabled = ProjectContext::new(&proj_dir)
        .with_project_file(&uproj)
        .with_settings(settings);
    adapter
        .on_after_update(
            &ctx_disabled,
            &[ChangedFile::new(
                "Source/HookGame/Another.cpp",
                FileChangeKind::Added,
            )],
        )
        .await
        .expect("disabled setting should skip regen");
    assert_eq!(cmd_runner.commands().len(), 2);
}

#[tokio::test]
async fn adapter_after_update_hook_triggers_sln_regen_on_real_repo_tx_finalization() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("Repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let runner = init_temp_git_repo(&repo_dir).await;

    let uproj = write_sample_uproject(&repo_dir, "TxRegenGame", "5.4", true);
    let source_dir = repo_dir.join("Source").join("TxRegenGame");
    std::fs::create_dir_all(&source_dir).expect("create Source dir");
    std::fs::write(source_dir.join("Existing.cpp"), "// v1\n").expect("write Existing.cpp");

    git_ok(&runner, &repo_dir, "add", &["."]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "initial"]).await;

    // Create branch `modify-only` that only edits Existing.cpp (MUST NOT trigger `.sln` regen).
    git_ok(&runner, &repo_dir, "checkout", &["-b", "modify-only"]).await;
    std::fs::write(source_dir.join("Existing.cpp"), "// v2\n").expect("edit Existing.cpp");
    git_ok(&runner, &repo_dir, "add", &["."]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "modify existing cpp"]).await;
    let modify_commit = git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Create branch `add-cpp` that adds a new `.cpp` file (MUST trigger `.sln` regen).
    git_ok(&runner, &repo_dir, "checkout", &["-b", "add-cpp"]).await;
    std::fs::write(source_dir.join("NewActor.cpp"), "// new actor\n").expect("write NewActor.cpp");
    git_ok(&runner, &repo_dir, "add", &["."]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "add NewActor.cpp"]).await;
    let add_commit = git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Create branch `delete-cpp` that deletes `NewActor.cpp` (MUST trigger `.sln` regen).
    git_ok(&runner, &repo_dir, "checkout", &["-b", "delete-cpp"]).await;
    std::fs::remove_file(source_dir.join("NewActor.cpp")).expect("remove NewActor.cpp");
    git_ok(&runner, &repo_dir, "add", &["-A"]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "delete NewActor.cpp"]).await;
    let delete_commit = git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Return to `main` so we can finalize real Zero-Stash transactions advancing through each commit.
    git_ok(&runner, &repo_dir, "checkout", &["main"]).await;

    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);
    let cmd_runner = Arc::new(RecordingCommandRunner::default());
    let adapter: Arc<dyn EngineAdapter> = Arc::new(UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistryLauncher,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        cmd_runner.clone(),
    ));
    let settings = AppSettings {
        auto_regen_sln: true,
        ..Default::default()
    };
    let ctx = ProjectContext::new(&repo_dir)
        .with_project_file(&uproj)
        .with_settings(settings);
    let after_hook = AdapterAfterUpdateHook::new(Arc::clone(&adapter), ctx);

    // 1. Finalize transaction that only modifies Existing.cpp -> zero `.sln` regen calls.
    let step1 = execute_transaction(
        &runner,
        &repo_dir,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "modify-only".to_string(),
            target_commit: modify_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute modify-only tx");
    assert_eq!(step1.journal.state, TransactionState::ReadyToReview);
    finalize_transaction(
        &runner,
        &repo_dir,
        &step1.journal.id,
        Some(&after_hook),
        None,
    )
    .await
    .expect("finalize modify-only tx");
    assert!(
        cmd_runner.commands().is_empty(),
        "modifying an existing .cpp must not trigger .sln regeneration"
    );

    // 2. Finalize transaction that adds NewActor.cpp -> triggers 1 `.sln` regen call.
    let step2 = execute_transaction(
        &runner,
        &repo_dir,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "add-cpp".to_string(),
            target_commit: add_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute add-cpp tx");
    assert_eq!(step2.journal.state, TransactionState::ReadyToReview);
    finalize_transaction(
        &runner,
        &repo_dir,
        &step2.journal.id,
        Some(&after_hook),
        None,
    )
    .await
    .expect("finalize add-cpp tx");
    assert_eq!(
        cmd_runner.commands().len(),
        1,
        "adding a .cpp file during tx finalization must trigger .sln regeneration"
    );
    assert_eq!(
        cmd_runner.commands()[0].stage,
        "adapter.unreal.generate_project_files"
    );

    // 3. Finalize transaction that deletes NewActor.cpp -> triggers 2nd `.sln` regen call.
    let step3 = execute_transaction(
        &runner,
        &repo_dir,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "delete-cpp".to_string(),
            target_commit: delete_commit,
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute delete-cpp tx");
    assert_eq!(step3.journal.state, TransactionState::ReadyToReview);
    let finalized3 = finalize_transaction(
        &runner,
        &repo_dir,
        &step3.journal.id,
        Some(&after_hook),
        None,
    )
    .await
    .expect("finalize delete-cpp tx");
    assert!(finalized3.after_update_warning.is_none());
    assert_eq!(
        cmd_runner.commands().len(),
        2,
        "deleting a .cpp file during tx finalization must trigger .sln regeneration"
    );
}

#[tokio::test]
async fn adapter_after_update_hook_returns_finalized_tx_with_structured_warning_on_regen_failure() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("Repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let runner = init_temp_git_repo(&repo_dir).await;

    let uproj = write_sample_uproject(&repo_dir, "WarnGame", "5.4", true);
    let source_dir = repo_dir.join("Source").join("WarnGame");
    std::fs::create_dir_all(&source_dir).expect("create Source dir");
    std::fs::write(source_dir.join("Base.cpp"), "// base\n").expect("write Base.cpp");

    git_ok(&runner, &repo_dir, "add", &["."]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "initial"]).await;

    // Commit adding a new `.cpp` file.
    git_ok(&runner, &repo_dir, "checkout", &["-b", "add-src"]).await;
    std::fs::write(source_dir.join("NewFeature.cpp"), "// feature\n")
        .expect("write NewFeature.cpp");
    git_ok(&runner, &repo_dir, "add", &["."]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "add NewFeature.cpp"]).await;
    let add_commit = git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    // Commit deleting that `.cpp` file.
    git_ok(&runner, &repo_dir, "checkout", &["-b", "del-src"]).await;
    std::fs::remove_file(source_dir.join("NewFeature.cpp")).expect("remove NewFeature.cpp");
    git_ok(&runner, &repo_dir, "add", &["-A"]).await;
    git_ok(&runner, &repo_dir, "commit", &["-m", "delete NewFeature.cpp"]).await;
    let del_commit = git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
        .await
        .trim()
        .to_string();

    git_ok(&runner, &repo_dir, "checkout", &["main"]).await;
    let git_dirs = resolve_git_dirs(&runner, &repo_dir, None)
        .await
        .expect("resolve git dirs");
    let settings = AppSettings {
        auto_regen_sln: true,
        ..Default::default()
    };
    let ctx = ProjectContext::new(&repo_dir)
        .with_project_file(&uproj)
        .with_settings(settings);

    // Case 1: Source-adding update with UNRESOLVED engine returns finalized Git result + structured warning.
    let unresolved_adapter: Arc<dyn EngineAdapter> = Arc::new(UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    ));
    let unresolved_hook = AdapterAfterUpdateHook::new(unresolved_adapter, ctx.clone());

    let step1 = execute_transaction(
        &runner,
        &repo_dir,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "add-src".to_string(),
            target_commit: add_commit.clone(),
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute add-src tx");

    let finalized1 = finalize_transaction(
        &runner,
        &repo_dir,
        &step1.journal.id,
        Some(&unresolved_hook),
        None,
    )
    .await
    .expect("finalization must succeed even when post-update .sln regeneration fails");

    assert_eq!(
        git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
            .await
            .trim(),
        add_commit
    );
    assert!(source_dir.join("NewFeature.cpp").is_file());
    assert!(read_journal(&git_dirs.git_dir).unwrap().is_none());
    assert!(list_tx_refs(&runner, &repo_dir, None)
        .await
        .unwrap()
        .is_empty());

    let warn1 = finalized1
        .after_update_warning
        .expect("unresolved engine regeneration failure must surface as structured warning");
    assert_eq!(warn1.stage, "adapter.unreal.engine_resolve");
    assert!(warn1.recoverable);
    assert!(warn1.recovery_actions.iter().any(|a| matches!(
        a,
        RecoveryAction::OpenSettings { section: Some(s) } if s == "engine"
    )));

    // Case 2: Source-deleting update with FAILING UBT run returns finalized Git result + structured warning.
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);
    let failing_adapter: Arc<dyn EngineAdapter> = Arc::new(UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root,
            source: UnrealDiscoverySource::RegistryLauncher,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(FailingCommandRunner { exit_code: 6 }),
    ));
    let failing_hook = AdapterAfterUpdateHook::new(failing_adapter, ctx);

    let step2 = execute_transaction(
        &runner,
        &repo_dir,
        &SnapshotRequest {
            operation: TransactionOperation::Pull,
            target_ref: "del-src".to_string(),
            target_commit: del_commit.clone(),
        },
        PreflightOptions::default(),
    )
    .await
    .expect("execute del-src tx");

    let finalized2 = finalize_transaction(
        &runner,
        &repo_dir,
        &step2.journal.id,
        Some(&failing_hook),
        None,
    )
    .await
    .expect("finalization must succeed even when UBT exits non-zero");

    assert_eq!(
        git_ok(&runner, &repo_dir, "rev-parse", &["HEAD"])
            .await
            .trim(),
        del_commit
    );
    assert!(!source_dir.join("NewFeature.cpp").exists());
    assert!(read_journal(&git_dirs.git_dir).unwrap().is_none());

    let warn2 = finalized2
        .after_update_warning
        .expect("UBT failure must surface as structured warning");
    assert_eq!(warn2.stage, "adapter.unreal.generate_project_files");
    assert_eq!(warn2.technical.exit_code, Some(6));
}

// ---------------------------------------------------------------------------
// 10. Script Environment (`script_env`) tests
// ---------------------------------------------------------------------------

#[test]
fn unreal_script_env_populates_engine_vars_when_resolved_and_degrades_cleanly() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("EnvGame");
    let uproj = write_sample_uproject(&proj_dir, "EnvGame", "5.4", true);
    let engine_root = create_fake_engine_root(temp.path(), "UE_5.4", false, true);

    let adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root: engine_root.clone(),
            source: UnrealDiscoverySource::RegistryLauncher,
        }]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );

    let ctx = ProjectContext::new(&proj_dir);
    let env = adapter.script_env(&ctx);
    assert_eq!(
        env.get("GITQUAY_ADAPTER_ID").map(String::as_str),
        Some(UNREAL_ADAPTER_ID)
    );
    assert_eq!(
        env.get("GITQUAY_PROJECT_FILE").map(String::as_str),
        Some(uproj.to_string_lossy().as_ref())
    );
    assert_eq!(
        env.get("GITQUAY_ENGINE_ASSOCIATION").map(String::as_str),
        Some("5.4")
    );
    assert_eq!(
        env.get("GITQUAY_ENGINE_PATH").map(String::as_str),
        Some(engine_root.to_string_lossy().as_ref())
    );
    assert!(env.contains_key("GITQUAY_EDITOR_EXE"));
    assert!(env.contains_key("GITQUAY_UBT_EXE"));

    let empty_adapter = UnrealAdapter::with_dependencies(
        MockProcessInspector::with_processes(vec![]),
        MockUnrealLocator::with_installs(vec![]),
        Arc::new(RecordingShellLauncher::default()),
        Arc::new(RecordingWindowFocuser::default()),
        Arc::new(RecordingCommandRunner::default()),
    );
    let degraded = empty_adapter.script_env(&ctx);
    assert_eq!(
        degraded.get("GITQUAY_PROJECT_FILE").map(String::as_str),
        Some(uproj.to_string_lossy().as_ref())
    );
    assert!(!degraded.contains_key("GITQUAY_ENGINE_PATH"));
    assert!(!degraded.contains_key("GITQUAY_EDITOR_EXE"));
    assert!(!degraded.contains_key("GITQUAY_UBT_EXE"));
}

// ---------------------------------------------------------------------------
// 11. Real `ProcessCommandRunner` test (non-Git OS command fixture)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn process_command_runner_captures_output_and_structured_failure() {
    let temp = TempDir::new().expect("tempdir");
    let runner = ProcessCommandRunner;

    #[cfg(target_os = "windows")]
    let (shell_exe, ok_args, fail_args) = (
        PathBuf::from("cmd.exe"),
        vec![OsString::from("/C"), OsString::from("echo gitquay-runner-ok")],
        vec![
            OsString::from("/C"),
            OsString::from("echo gitquay-runner-err 1>&2 & exit /B 7"),
        ],
    );

    #[cfg(not(target_os = "windows"))]
    let (shell_exe, ok_args, fail_args) = (
        PathBuf::from("/bin/sh"),
        vec![OsString::from("-c"), OsString::from("echo gitquay-runner-ok")],
        vec![
            OsString::from("-c"),
            OsString::from("echo gitquay-runner-err >&2; exit 7"),
        ],
    );

    let ok = runner
        .run_command(&shell_exe, &ok_args, temp.path(), &HashMap::new(), "test.cmd.ok")
        .await
        .expect("shell echo should succeed");
    assert_eq!(ok.exit_code, 0);
    assert!(ok.stdout.contains("gitquay-runner-ok"));

    let err = runner
        .run_command(
            &shell_exe,
            &fail_args,
            temp.path(),
            &HashMap::new(),
            "test.cmd.fail",
        )
        .await
        .expect_err("non-zero exit code must return structured error");
    assert_eq!(err.category, ErrorCategory::Platform);
    assert_eq!(err.stage, "test.cmd.fail");
    assert_eq!(err.technical.exit_code, Some(7));
    assert!(err
        .technical
        .stderr_tail
        .as_deref()
        .is_some_and(|s| s.contains("gitquay-runner-err")));
}
