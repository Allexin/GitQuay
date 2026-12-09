//! Unit and integration tests for Custom Script discovery, standardized `GITQUAY_*`
//! environment variable injection, live output streaming, full process-tree termination
//! on Stop (Windows Job Objects / Unix process groups), and ProjectActor Mutation Lane execution.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
use tempfile::TempDir;

use crate::adapter::{GenericGitAdapter, ProjectContext, UnrealAdapter};
use crate::config::ConfigPaths;
use crate::error::ErrorCategory;
use crate::git::{CancellationToken, GitCommand, GitRunner, TargetPlatform};
use crate::platform::process::{ProcessInfo, ProcessInspector};
use crate::platform::shell::ShellLauncher;
use crate::platform::unreal::{UnrealDiscoverySource, UnrealInstall, UnrealInstallLocator};
use crate::platform::window::WindowFocuser;
use crate::project::{
    FsWatcherConfig, MutationContentionPolicy, MutationOperation, ProjectActor, ProjectActorConfig,
    ProjectEvent, RemotePollConfig,
};
use crate::scripts::{
    build_script_env, build_script_invocation, discover_scripts, discover_scripts_filtered,
    discover_scripts_for_context, discover_scripts_for_platform, ensure_script_within_owned_roots,
    glob_match_path, seed_default_scripts, try_discover_scripts_filtered, ScriptDescriptor,
    ScriptKind, ScriptOutputLine, ScriptOutputStream, ScriptRunRequest, ScriptRunner, ScriptScope,
    DEFAULT_SCRIPT_FILES,
};
use crate::workflows::{
    list_custom_scripts, reveal_in_explorer_with_scripts_support, run_custom_script,
    OperationCancelRegistry, OperationProgressEvent, OperationProgressSink, OperationStatus,
    RevealInExplorerRequest, RunCustomScriptRequest, WorkflowContext,
};

// ---------------------------------------------------------------------------
// Test Helpers
// ---------------------------------------------------------------------------

struct StaticUnrealLocator(Vec<UnrealInstall>);

impl UnrealInstallLocator for StaticUnrealLocator {
    fn find_by_association(
        &self,
        association: &str,
    ) -> Result<Option<UnrealInstall>, crate::error::AppError> {
        Ok(self
            .0
            .iter()
            .find(|i| i.association.eq_ignore_ascii_case(association))
            .cloned())
    }

    fn list_installations(&self) -> Result<Vec<UnrealInstall>, crate::error::AppError> {
        Ok(self.0.clone())
    }
}

struct EmptyProcessInspector;

impl ProcessInspector for EmptyProcessInspector {
    fn list_processes(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }

    fn find_by_pid(&self, _pid: u32) -> Option<ProcessInfo> {
        None
    }
}

struct NoopShellLauncher;

impl ShellLauncher for NoopShellLauncher {
    fn open_folder(&self, _path: &Path) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn open_file(&self, _path: &Path) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn open_terminal(&self, _dir: &Path) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn open_in_ide(
        &self,
        _path: &Path,
        _configured_editor: Option<&str>,
    ) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn launch_detached(
        &self,
        _program: &Path,
        _args: &[std::ffi::OsString],
        _cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, crate::error::AppError> {
        Ok(0)
    }
}

struct NoopWindowFocuser;

impl WindowFocuser for NoopWindowFocuser {
    fn focus_process_window(&self, _pid: u32) -> Result<bool, crate::error::AppError> {
        Ok(true)
    }
}

struct NoopCommandRunner;

#[async_trait::async_trait]
impl crate::adapter::CommandRunner for NoopCommandRunner {
    async fn run_command(
        &self,
        _program: &Path,
        _args: &[std::ffi::OsString],
        _cwd: &Path,
        _env: &HashMap<String, String>,
        _stage: &str,
    ) -> Result<crate::adapter::CommandOutput, crate::error::AppError> {
        Ok(crate::adapter::CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

fn write_host_script(
    dir: &Path,
    stem: &str,
    win_ps1: &str,
    unix_sh: &str,
    scope: ScriptScope,
) -> ScriptDescriptor {
    fs::create_dir_all(dir).expect("create script dir");
    #[cfg(windows)]
    {
        let _ = unix_sh;
        let file_name = format!("{stem}.ps1");
        let path = dir.join(&file_name);
        fs::write(&path, win_ps1).expect("write ps1 script");
        ScriptDescriptor {
            id: format!("{}:{file_name}", scope.id_prefix()),
            name: stem.to_string(),
            file_name: file_name.clone(),
            relative_path: file_name,
            group: None,
            description: None,
            adapters: vec!["*".to_string()],
            platforms: vec!["*".to_string()],
            confirm: false,
            requires_editor_closed: false,
            fingerprint: String::new(),
            path: path.display().to_string(),
            scope,
            kind: ScriptKind::PowerShell,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = win_ps1;
        let file_name = format!("{stem}.sh");
        let path = dir.join(&file_name);
        fs::write(&path, format!("#!/bin/sh\n{unix_sh}\n")).expect("write sh script");
        ScriptDescriptor {
            id: format!("{}:{file_name}", scope.id_prefix()),
            name: stem.to_string(),
            file_name: file_name.clone(),
            relative_path: file_name,
            group: None,
            description: None,
            adapters: vec!["*".to_string()],
            platforms: vec!["*".to_string()],
            confirm: false,
            requires_editor_closed: false,
            fingerprint: String::new(),
            path: path.display().to_string(),
            scope,
            kind: ScriptKind::Shell,
        }
    }
}

fn is_pid_alive(pid: u32) -> bool {
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
    sys.process(target)
        .is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
}

// ---------------------------------------------------------------------------
// 1. Discovery tests (Global + Project across Windows & Unix)
// ---------------------------------------------------------------------------

#[test]
fn discovers_global_and_project_scripts_with_platform_extensions_and_filtering() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    let global_dir = config_paths.scripts_dir();
    let project_dir = temp.path().join("MyProject");
    let project_scripts_dir = project_dir.join(".gitquay").join("scripts");

    fs::create_dir_all(&global_dir).expect("global scripts dir");
    fs::create_dir_all(&project_scripts_dir).expect("project scripts dir");
    fs::create_dir_all(project_scripts_dir.join("nested_subdir")).expect("nested subdir");

    // Populate global directory with mixed file types.
    fs::write(global_dir.join("clean.bat"), "@echo clean").unwrap();
    fs::write(global_dir.join("Sync.CMD"), "@echo sync").unwrap();
    fs::write(global_dir.join("deploy.ps1"), "Write-Host deploy").unwrap();
    fs::write(global_dir.join("deploy.sh"), "#!/bin/sh\necho deploy").unwrap();
    fs::write(global_dir.join("README.md"), "# docs").unwrap();
    fs::write(global_dir.join(".hidden.bat"), "@echo hidden").unwrap();
    fs::write(global_dir.join(".hidden.sh"), "echo hidden").unwrap();

    // Populate project directory.
    fs::write(project_scripts_dir.join("build.ps1"), "Write-Host build").unwrap();
    fs::write(project_scripts_dir.join("package.SH"), "echo pkg").unwrap();
    fs::write(project_scripts_dir.join("notes.txt"), "ignore me").unwrap();

    // Windows platform: discovers `.bat`, `.cmd`, `.ps1`, ignores `.sh`/`.md`/`.txt`/hidden/dirs.
    let win_scripts = discover_scripts_for_platform(
        Some(config_paths.app_dir()),
        Some(&project_dir),
        None,
        TargetPlatform::Windows,
    );
    let win_summary: Vec<(&str, ScriptScope, ScriptKind)> = win_scripts
        .iter()
        .map(|s| (s.file_name.as_str(), s.scope, s.kind))
        .collect();
    assert_eq!(
        win_summary,
        vec![
            ("build.ps1", ScriptScope::Project, ScriptKind::PowerShell),
            ("clean.bat", ScriptScope::Global, ScriptKind::Batch),
            ("deploy.ps1", ScriptScope::Global, ScriptKind::PowerShell),
            ("Sync.CMD", ScriptScope::Global, ScriptKind::Batch),
        ]
    );

    // Linux & macOS platforms: discover `.sh` only (case-insensitive).
    for unix_platform in [TargetPlatform::Linux, TargetPlatform::MacOs] {
        let unix_scripts = discover_scripts_for_platform(
            Some(config_paths.app_dir()),
            Some(&project_dir),
            None,
            unix_platform,
        );
        let unix_summary: Vec<(&str, ScriptScope, ScriptKind)> = unix_scripts
            .iter()
            .map(|s| (s.file_name.as_str(), s.scope, s.kind))
            .collect();
        assert_eq!(
            unix_summary,
            vec![
                ("package.SH", ScriptScope::Project, ScriptKind::Shell),
                ("deploy.sh", ScriptScope::Global, ScriptKind::Shell),
            ]
        );
    }

    // Missing directories return empty cleanly without panicking or erroring.
    let empty = discover_scripts(
        Some(&temp.path().join("does_not_exist_app")),
        Some(&temp.path().join("does_not_exist_proj")),
    );
    assert!(empty.is_empty());
}

#[test]
fn discover_scripts_for_context_handles_subfolder_project_and_deduplicates_same_root() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("Repo");
    let sub_project_dir = repo_dir.join("Game");
    let uproj = sub_project_dir.join("SubGame.uproject");
    fs::create_dir_all(&sub_project_dir).unwrap();
    fs::write(&uproj, "{}").unwrap();

    #[cfg(windows)]
    let (repo_file, proj_file) = ("repo_hook.bat", "game_hook.ps1");
    #[cfg(not(windows))]
    let (repo_file, proj_file) = ("repo_hook.sh", "game_hook.sh");

    fs::create_dir_all(repo_dir.join(".gitquay").join("scripts")).unwrap();
    fs::create_dir_all(sub_project_dir.join(".gitquay").join("scripts")).unwrap();
    fs::write(repo_dir.join(".gitquay").join("scripts").join(repo_file), "echo repo").unwrap();
    fs::write(
        sub_project_dir.join(".gitquay").join("scripts").join(proj_file),
        "echo game",
    )
    .unwrap();

    let ctx_sub = ProjectContext::new(&repo_dir).with_project_file(&uproj);
    let discovered_sub = discover_scripts_for_context(None, &ctx_sub);
    let names: Vec<&str> = discovered_sub.iter().map(|s| s.file_name.as_str()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&repo_file));
    assert!(names.contains(&proj_file));

    // When project_path == repo_path, scripts are NOT duplicated.
    let ctx_root = ProjectContext::new(&repo_dir);
    let discovered_root = discover_scripts_for_context(None, &ctx_root);
    assert_eq!(discovered_root.len(), 1);
    assert_eq!(discovered_root[0].file_name, repo_file);
}

#[test]
fn build_script_invocation_parses_unix_shebang_and_windows_interpreters() {
    let temp = TempDir::new().expect("tempdir");

    let sh_env = temp.path().join("run.sh");
    fs::write(&sh_env, "#!/usr/bin/env bash\necho hi\n").unwrap();
    let sh_desc = ScriptDescriptor {
        id: "project:run.sh".to_string(),
        name: "run".to_string(),
        file_name: "run.sh".to_string(),
        relative_path: "run.sh".to_string(),
        group: None,
        description: None,
        adapters: vec!["*".to_string()],
        platforms: vec!["*".to_string()],
        confirm: false,
        requires_editor_closed: false,
        fingerprint: String::new(),
        path: sh_env.display().to_string(),
        scope: ScriptScope::Project,
        kind: ScriptKind::Shell,
    };
    let inv_sh =
        build_script_invocation(&sh_desc, &["--flag".to_string()], TargetPlatform::Linux)
            .expect("unix shell invocation");
    assert_eq!(inv_sh.program, PathBuf::from("/usr/bin/env"));
    assert_eq!(inv_sh.args[0], "bash");
    assert_eq!(inv_sh.args[1], sh_env.as_os_str());
    assert_eq!(inv_sh.args[2], "--flag");

    let bat = temp.path().join("Build&Cook.cmd");
    fs::write(&bat, "@echo off\r\n").unwrap();
    let bat_desc = ScriptDescriptor {
        id: "project:Build&Cook.cmd".to_string(),
        name: "Build&Cook".to_string(),
        file_name: "Build&Cook.cmd".to_string(),
        relative_path: "Build&Cook.cmd".to_string(),
        group: None,
        description: None,
        adapters: vec!["*".to_string()],
        platforms: vec!["*".to_string()],
        confirm: false,
        requires_editor_closed: false,
        fingerprint: String::new(),
        path: bat.display().to_string(),
        scope: ScriptScope::Project,
        kind: ScriptKind::Batch,
    };
    let inv_bat = build_script_invocation(
        &bat_desc,
        &["arg&1".to_string(), "two words".to_string()],
        TargetPlatform::Windows,
    )
    .expect("batch invocation");
    assert_eq!(inv_bat.program, PathBuf::from("cmd.exe"));
    assert_eq!(inv_bat.args, vec!["/D", "/V:OFF", "/S", "/C"]);
    assert_eq!(
        inv_bat.raw_tail_arg.as_deref(),
        Some(std::ffi::OsStr::new(
            "\"\"%__GITQUAY_BATCH_SCRIPT__%\" \"%__GITQUAY_BATCH_ARG_0__%\" \"%__GITQUAY_BATCH_ARG_1__%\"\""
        ))
    );
    assert_eq!(
        inv_bat.internal_env,
        vec![
            (
                "__GITQUAY_BATCH_SCRIPT__".to_string(),
                bat.display().to_string()
            ),
            ("__GITQUAY_BATCH_ARG_0__".to_string(), "arg&1".to_string()),
            (
                "__GITQUAY_BATCH_ARG_1__".to_string(),
                "two words".to_string()
            ),
        ]
    );

    // Unsupported batch argument characters (double quotes / newlines) must be rejected clearly.
    let quote_err = build_script_invocation(
        &bat_desc,
        &["bad\"quote&echo pwn".to_string()],
        TargetPlatform::Windows,
    )
    .expect_err("double quotes in batch arg must be rejected");
    assert_eq!(quote_err.category, ErrorCategory::InvalidInput);

    let nl_err = build_script_invocation(
        &bat_desc,
        &["line1\nline2".to_string()],
        TargetPlatform::Windows,
    )
    .expect_err("newlines in batch arg must be rejected");
    assert_eq!(nl_err.category, ErrorCategory::InvalidInput);
}

// ---------------------------------------------------------------------------
// 2. Standardized `GITQUAY_*` Env Var Injection (including UnrealAdapter)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn injects_standardized_and_adapter_env_vars_into_executed_script_with_spaces_in_path() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("My Repo With Spaces");
    let uproj = repo_dir.join("SpaceGame.uproject");
    fs::create_dir_all(&repo_dir).unwrap();
    fs::write(&uproj, r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#).unwrap();

    // Fake Unreal Engine root with Editor and UBT executables.
    let engine_root = temp.path().join("UE_5.4");
    #[cfg(windows)]
    let (editor_exe, ubt_exe) = (
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("Win64")
            .join("UnrealEditor.exe"),
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("DotNET")
            .join("UnrealBuildTool")
            .join("UnrealBuildTool.exe"),
    );
    #[cfg(target_os = "macos")]
    let (editor_exe, ubt_exe) = (
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("Mac")
            .join("UnrealEditor"),
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("DotNET")
            .join("UnrealBuildTool")
            .join("UnrealBuildTool"),
    );
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let (editor_exe, ubt_exe) = (
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("Linux")
            .join("UnrealEditor"),
        engine_root
            .join("Engine")
            .join("Binaries")
            .join("DotNET")
            .join("UnrealBuildTool")
            .join("UnrealBuildTool"),
    );

    fs::create_dir_all(editor_exe.parent().unwrap()).unwrap();
    fs::create_dir_all(ubt_exe.parent().unwrap()).unwrap();
    fs::write(&editor_exe, b"editor").unwrap();
    fs::write(&ubt_exe, b"ubt").unwrap();

    let adapter = UnrealAdapter::with_dependencies(
        Arc::new(EmptyProcessInspector),
        Arc::new(StaticUnrealLocator(vec![UnrealInstall {
            association: "5.4".to_string(),
            engine_root: engine_root.clone(),
            source: UnrealDiscoverySource::RegistryLauncher,
        }])),
        Arc::new(NoopShellLauncher),
        Arc::new(NoopWindowFocuser),
        Arc::new(NoopCommandRunner),
    );

    let ctx = ProjectContext::new(&repo_dir).with_project_file(&uproj);
    let fake_git_exe = temp.path().join("tools").join("git.exe");

    // Verify pure map construction first.
    let mut extras = HashMap::new();
    extras.insert("CUSTOM_USER_VAR".to_string(), "hello-custom".to_string());
    // Attempting to override a standardized GITQUAY_* key via extra_env must NOT clobber it.
    extras.insert("GITQUAY_REPO_PATH".to_string(), "spoofed".to_string());
    let env_map = build_script_env(&adapter, &ctx, Some(&fake_git_exe), &extras);

    assert_eq!(env_map["GITQUAY_REPO_PATH"], repo_dir.display().to_string());
    assert_eq!(env_map["GITQUAY_PROJECT_PATH"], repo_dir.display().to_string());
    assert_eq!(env_map["GITQUAY_PROJECT_FILE"], uproj.display().to_string());
    assert_eq!(env_map["GITQUAY_PROJECT_NAME"], "SpaceGame");
    assert_eq!(env_map["GITQUAY_GIT_EXE"], fake_git_exe.display().to_string());
    assert_eq!(env_map["GITQUAY_ENGINE_PATH"], engine_root.display().to_string());
    assert_eq!(env_map["GITQUAY_EDITOR_EXE"], editor_exe.display().to_string());
    assert_eq!(env_map["GITQUAY_UBT_EXE"], ubt_exe.display().to_string());
    assert_eq!(env_map["CUSTOM_USER_VAR"], "hello-custom");

    // Now execute a real script placed in a directory with spaces and verify the child reads the vars!
    let scripts_dir = repo_dir.join(".gitquay").join("scripts");
    let script = write_host_script(
        &scripts_dir,
        "dump env vars",
        r#"
Write-Output "REPO=$($env:GITQUAY_REPO_PATH)"
Write-Output "PROJ=$($env:GITQUAY_PROJECT_PATH)"
Write-Output "FILE=$($env:GITQUAY_PROJECT_FILE)"
Write-Output "NAME=$($env:GITQUAY_PROJECT_NAME)"
Write-Output "GIT=$($env:GITQUAY_GIT_EXE)"
Write-Output "ENGINE=$($env:GITQUAY_ENGINE_PATH)"
Write-Output "EDITOR=$($env:GITQUAY_EDITOR_EXE)"
Write-Output "UBT=$($env:GITQUAY_UBT_EXE)"
Write-Output "CUSTOM=$($env:CUSTOM_USER_VAR)"
Write-Output "ARG1=$($args[0])"
"#,
        r#"
echo "REPO=$GITQUAY_REPO_PATH"
echo "PROJ=$GITQUAY_PROJECT_PATH"
echo "FILE=$GITQUAY_PROJECT_FILE"
echo "NAME=$GITQUAY_PROJECT_NAME"
echo "GIT=$GITQUAY_GIT_EXE"
echo "ENGINE=$GITQUAY_ENGINE_PATH"
echo "EDITOR=$GITQUAY_EDITOR_EXE"
echo "UBT=$GITQUAY_UBT_EXE"
echo "CUSTOM=$CUSTOM_USER_VAR"
echo "ARG1=$1"
"#,
        ScriptScope::Project,
    );

    let runner = ScriptRunner::new();
    let res = runner
        .run(
            &adapter,
            &ctx,
            Some(&fake_git_exe),
            ScriptRunRequest::new(script)
                .with_args(["arg with spaces"])
                .with_env("CUSTOM_USER_VAR", "hello-custom"),
        )
        .await
        .expect("script execution should succeed");

    assert!(res.succeeded, "stderr: {}", res.stderr);
    assert_eq!(res.exit_code, 0);

    let kv: HashMap<String, String> = res
        .stdout
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    assert_eq!(kv["REPO"], repo_dir.display().to_string());
    assert_eq!(kv["PROJ"], repo_dir.display().to_string());
    assert_eq!(kv["FILE"], uproj.display().to_string());
    assert_eq!(kv["NAME"], "SpaceGame");
    assert_eq!(kv["GIT"], fake_git_exe.display().to_string());
    assert_eq!(kv["ENGINE"], engine_root.display().to_string());
    assert_eq!(kv["EDITOR"], editor_exe.display().to_string());
    assert_eq!(kv["UBT"], ubt_exe.display().to_string());
    assert_eq!(kv["CUSTOM"], "hello-custom");
    assert_eq!(kv["ARG1"], "arg with spaces");

    // On Windows, also exercise `.bat` execution with spaces in path and arguments.
    #[cfg(windows)]
    {
        let bat_path = scripts_dir.join("batch with spaces.bat");
        fs::write(
            &bat_path,
            "@echo off\r\necho BAT_NAME=%GITQUAY_PROJECT_NAME%\r\necho BAT_ARG=%~1\r\nexit /B 0\r\n",
        )
        .unwrap();
        let bat_desc = ScriptDescriptor {
            id: "project:batch with spaces.bat".to_string(),
            name: "batch with spaces".to_string(),
            file_name: "batch with spaces.bat".to_string(),
            relative_path: "batch with spaces.bat".to_string(),
            group: None,
            description: None,
            adapters: vec!["*".to_string()],
            platforms: vec!["*".to_string()],
            confirm: false,
            requires_editor_closed: false,
            fingerprint: String::new(),
            path: bat_path.display().to_string(),
            scope: ScriptScope::Project,
            kind: ScriptKind::Batch,
        };
        let bat_res = runner
            .run(
                &adapter,
                &ctx,
                Some(&fake_git_exe),
                ScriptRunRequest::new(bat_desc).with_args(["hello batch arg"]),
            )
            .await
            .expect("batch script with spaces should succeed");
        assert!(bat_res.succeeded, "stderr: {}", bat_res.stderr);
        assert!(bat_res.stdout.contains("BAT_NAME=SpaceGame"));
        assert!(bat_res.stdout.contains("BAT_ARG=hello batch arg"));
    }
}

// ---------------------------------------------------------------------------
// 3. Live Output Streaming & Non-Zero Exit Reporting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn streams_stdout_and_stderr_lines_live_before_script_exits() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("StreamProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");
    let gate_file = temp.path().join("proceed.gate");

    // The script prints LIVE_STEP_1 to stdout and LIVE_ERR_1 to stderr, then blocks until
    // the test's `on_output` callback sees LIVE_STEP_1 and creates `gate_file`.
    // This proves streaming is genuinely live (not buffered until exit).
    let win_ps1 = format!(
        r#"
[Console]::Out.WriteLine("LIVE_STEP_1")
[Console]::Out.Flush()
[Console]::Error.WriteLine("LIVE_ERR_1")
[Console]::Error.Flush()
$deadline = (Get-Date).AddSeconds(15)
while (-not (Test-Path "{gate}") -and (Get-Date) -lt $deadline) {{
    Start-Sleep -Milliseconds 25
}}
if (-not (Test-Path "{gate}")) {{
    [Console]::Error.WriteLine("GATE_TIMEOUT")
    exit 99
}}
[Console]::Out.WriteLine("LIVE_STEP_2")
exit 0
"#,
        gate = gate_file.display()
    );
    let unix_sh = format!(
        r#"
echo "LIVE_STEP_1"
echo "LIVE_ERR_1" >&2
i=0
while [ ! -f "{gate}" ] && [ "$i" -lt 300 ]; do
    sleep 0.05
    i=$((i + 1))
done
if [ ! -f "{gate}" ]; then
    echo "GATE_TIMEOUT" >&2
    exit 99
fi
echo "LIVE_STEP_2"
exit 0
"#,
        gate = gate_file.display()
    );

    let script = write_host_script(
        &scripts_dir,
        "live_stream",
        &win_ps1,
        &unix_sh,
        ScriptScope::Project,
    );

    let streamed: Arc<Mutex<Vec<ScriptOutputLine>>> = Arc::new(Mutex::new(Vec::new()));
    let streamed_cb = Arc::clone(&streamed);
    let gate_for_cb = gate_file.clone();

    let cb = Arc::new(move |line: ScriptOutputLine| {
        if line.stream == ScriptOutputStream::Stdout && line.line == "LIVE_STEP_1" {
            let _ = fs::write(&gate_for_cb, b"go");
        }
        streamed_cb.lock().unwrap().push(line);
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();

    let res = tokio::time::timeout(
        Duration::from_secs(20),
        runner.run(
            &adapter,
            &ctx,
            None,
            ScriptRunRequest::new(script).with_on_output(cb),
        ),
    )
    .await
    .expect("live streaming script must not deadlock on gate")
    .expect("live streaming script should succeed");

    assert!(res.succeeded, "stderr: {}", res.stderr);
    assert_eq!(res.exit_code, 0);
    assert!(res.stdout.contains("LIVE_STEP_1"));
    assert!(res.stdout.contains("LIVE_STEP_2"));
    assert!(res.stderr.contains("LIVE_ERR_1"));

    let lines = streamed.lock().unwrap();
    assert!(lines
        .iter()
        .any(|l| l.stream == ScriptOutputStream::Stdout && l.line == "LIVE_STEP_1"));
    assert!(lines
        .iter()
        .any(|l| l.stream == ScriptOutputStream::Stderr && l.line == "LIVE_ERR_1"));
    assert!(lines
        .iter()
        .any(|l| l.stream == ScriptOutputStream::Stdout && l.line == "LIVE_STEP_2"));
    // Sequence numbers must be unique and strictly increasing in arrival order.
    for pair in lines.windows(2) {
        assert!(pair[0].sequence < pair[1].sequence);
    }
}

#[tokio::test]
async fn non_zero_script_exit_reports_exit_code_and_converts_to_structured_error() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("FailProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");

    let script = write_host_script(
        &scripts_dir,
        "fail_script",
        "[Console]::Error.WriteLine('boom-failure'); exit 13",
        "echo 'boom-failure' >&2; exit 13",
        ScriptScope::Project,
    );

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();

    let res = runner
        .run(&adapter, &ctx, None, ScriptRunRequest::new(script.clone()))
        .await
        .expect("completed non-zero script returns ScriptRunResult");

    assert!(!res.succeeded);
    assert_eq!(res.exit_code, 13);
    assert!(res.stderr.contains("boom-failure"));

    let err = res
        .to_error(&script)
        .expect("non-zero result must convert to AppError");
    assert_eq!(err.category, ErrorCategory::Platform);
    assert_eq!(err.technical.exit_code, Some(13));
    assert!(err
        .technical
        .stderr_tail
        .as_deref()
        .is_some_and(|s| s.contains("boom-failure")));
}

// ---------------------------------------------------------------------------
// 4. Full Process-Tree Termination on Stop (Windows Job Objects / Unix PGID)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stop_cancellation_terminates_entire_process_tree_including_grandchild() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("TreeProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");
    let grandchild_pid_file = temp.path().join("grandchild.pid");

    // Spawn a long-lived grandchild process, record its PID, signal GRANDCHILD_READY, and wait.
    let win_ps1 = format!(
        r#"
$child = Start-Process -FilePath "powershell.exe" -ArgumentList @("-NoLogo","-NoProfile","-Command","Start-Sleep -Seconds 60") -WindowStyle Hidden -PassThru
Set-Content -Path "{pid_file}" -Value $child.Id -NoNewline
[Console]::Out.WriteLine("GRANDCHILD_READY:" + $child.Id)
[Console]::Out.Flush()
Wait-Process -Id $child.Id
"#,
        pid_file = grandchild_pid_file.display()
    );
    let unix_sh = format!(
        r#"
sleep 60 &
CHILD_PID=$!
printf "%s" "$CHILD_PID" > "{pid_file}"
echo "GRANDCHILD_READY:$CHILD_PID"
wait "$CHILD_PID"
"#,
        pid_file = grandchild_pid_file.display()
    );

    let script = write_host_script(
        &scripts_dir,
        "spawn_tree",
        &win_ps1,
        &unix_sh,
        ScriptScope::Project,
    );

    let cancel_token = CancellationToken::new();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<u32>();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));

    let cb = Arc::new(move |line: ScriptOutputLine| {
        if let Some(raw_pid) = line.line.strip_prefix("GRANDCHILD_READY:") {
            if let Ok(pid) = raw_pid.trim().parse::<u32>() {
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(pid);
                }
            }
        }
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();

    let run_token = cancel_token.clone();
    let run_handle = tokio::spawn(async move {
        runner
            .run(
                &adapter,
                &ctx,
                None,
                ScriptRunRequest::new(script)
                    .with_cancel_token(run_token)
                    .with_on_output(cb),
            )
            .await
    });

    // Wait until the grandchild process is definitely spawned and running.
    let grandchild_pid = tokio::time::timeout(Duration::from_secs(15), ready_rx)
        .await
        .expect("timed out waiting for grandchild to start")
        .expect("ready channel closed unexpectedly");

    assert!(
        is_pid_alive(grandchild_pid),
        "grandchild process (PID {grandchild_pid}) must be alive before Stop"
    );

    // Trigger Stop!
    cancel_token.cancel();

    let err = tokio::time::timeout(Duration::from_secs(10), run_handle)
        .await
        .expect("script runner must exit promptly after Stop")
        .expect("task should not panic")
        .expect_err("cancelled script must return ErrorCategory::Cancelled");

    assert_eq!(err.category, ErrorCategory::Cancelled);

    // Poll briefly for OS process table cleanup and assert the grandchild is DEAD.
    let mut still_alive = true;
    for _ in 0..40 {
        if !is_pid_alive(grandchild_pid) {
            still_alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !still_alive,
        "grandchild process (PID {grandchild_pid}) survived Stop; process-tree termination failed!"
    );
}

// ---------------------------------------------------------------------------
// 5. Exclusive Mutation Lane Integration with ProjectActor
// ---------------------------------------------------------------------------

#[tokio::test]
async fn script_runner_runs_on_project_actor_mutation_lane_and_injects_git_exe() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("ActorRepo");
    fs::create_dir_all(&repo_dir).unwrap();

    let git_runner = GitRunner::resolve_default(None)
        .await
        .expect("system git should resolve");
    git_runner
        .run(GitCommand::new("init").cwd(&repo_dir).args(["-b", "main"]))
        .await
        .expect("git init");

    let actor = ProjectActor::start(ProjectActorConfig {
        project_id: "proj-script-test".to_string(),
        repo_path: repo_dir.clone(),
        git_dirs: None,
        git_runner: git_runner.clone(),
        watcher: FsWatcherConfig {
            enabled: false,
            ..Default::default()
        },
        poller: RemotePollConfig {
            enabled: false,
            ..Default::default()
        },
    })
    .await
    .expect("start project actor");

    let handle = actor.handle();
    let mut events_rx = handle.subscribe();

    let scripts_dir = repo_dir.join(".gitquay").join("scripts");
    let script = write_host_script(
        &scripts_dir,
        "print_git",
        "Write-Output \"GIT_EXE=$($env:GITQUAY_GIT_EXE)\"",
        "echo \"GIT_EXE=$GITQUAY_GIT_EXE\"",
        ScriptScope::Project,
    );

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&repo_dir);
    let runner = ScriptRunner::new();

    let res = runner
        .run_on_project(
            &handle,
            &adapter,
            &ctx,
            MutationContentionPolicy::Reject,
            ScriptRunRequest::new(script),
        )
        .await
        .expect("run_on_project should succeed");

    assert!(res.succeeded, "stderr: {}", res.stderr);
    assert!(
        res.stdout
            .contains(&format!("GIT_EXE={}", git_runner.executable().display())),
        "expected GITQUAY_GIT_EXE in script output, got: {}",
        res.stdout
    );

    // Verify MutationStarted and MutationFinished events for MutationOperation::Script were emitted.
    let mut saw_started = false;
    let mut saw_finished = false;
    while let Ok(evt) = events_rx.try_recv() {
        match evt {
            ProjectEvent::MutationStarted {
                operation: MutationOperation::Script,
                ..
            } => saw_started = true,
            ProjectEvent::MutationFinished {
                operation: MutationOperation::Script,
                succeeded: true,
                ..
            } => saw_finished = true,
            _ => {}
        }
    }
    assert!(saw_started, "expected MutationStarted(Script) event");
    assert!(saw_finished, "expected MutationFinished(Script, succeeded=true) event");

    actor.shutdown().await;
}

// ---------------------------------------------------------------------------
// 6. Windows `.bat` / `.cmd` Metacharacter Safety & Multithreaded Streaming
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[tokio::test]
async fn windows_batch_and_cmd_preserve_metacharacters_in_filename_and_arguments() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("Proj & (Test)");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");
    fs::create_dir_all(&scripts_dir).expect("create scripts dir");

    let canary_file = temp.path().join("injected_canary.txt");
    let literal_arg1 = format!("foo&echo INJECTED>{}|bar%TEMP%", canary_file.display());
    let literal_arg2 = "hello (world) 100%".to_string();

    let batch_body = "@echo off\r\n\
         setlocal EnableDelayedExpansion\r\n\
         set \"S=%~nx0\"\r\n\
         set \"A1=%~1\"\r\n\
         set \"A2=%~2\"\r\n\
         echo FILE=!S!\r\n\
         echo ARG1=!A1!\r\n\
         echo ARG2=!A2!\r\n\
         exit /B 0\r\n";

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();

    for file_name in ["Build&Cook (1) 100%.cmd", "Deploy&Verify (2).bat"] {
        let path = scripts_dir.join(file_name);
        fs::write(&path, batch_body).expect("write batch file");

        let desc = ScriptDescriptor {
            id: format!("project:{file_name}"),
            name: path.file_stem().unwrap().to_string_lossy().into_owned(),
            file_name: file_name.to_string(),
            relative_path: file_name.to_string(),
            group: None,
            description: None,
            adapters: vec!["*".to_string()],
            platforms: vec!["*".to_string()],
            confirm: false,
            requires_editor_closed: false,
            fingerprint: String::new(),
            path: path.display().to_string(),
            scope: ScriptScope::Project,
            kind: ScriptKind::Batch,
        };

        let res = runner
            .run(
                &adapter,
                &ctx,
                None,
                ScriptRunRequest::new(desc).with_args([literal_arg1.clone(), literal_arg2.clone()]),
            )
            .await
            .expect("batch/cmd script with metacharacters should execute safely");

        assert!(
            res.succeeded,
            "script '{file_name}' failed (exit {}): stdout='{}' stderr='{}'",
            res.exit_code, res.stdout, res.stderr
        );
        assert!(
            !canary_file.exists(),
            "command injection canary file must never be created!"
        );

        let lines: HashMap<String, String> = res
            .stdout
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        assert_eq!(lines.get("FILE").map(String::as_str), Some(file_name));
        assert_eq!(
            lines.get("ARG1").map(String::as_str),
            Some(literal_arg1.as_str())
        );
        assert_eq!(
            lines.get("ARG2").map(String::as_str),
            Some(literal_arg2.as_str())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multithreaded_streaming_delivers_strictly_ordered_sequences_and_stops_callbacks_on_cancel() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("MtStreamProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");

    // Part A: Rapidly interleave stdout and stderr lines on a multithreaded runtime and
    // verify callback arrival order matches strictly contiguous sequence numbers 1..=N.
    let burst_script = write_host_script(
        &scripts_dir,
        "burst_interleave",
        r#"
for ($i = 1; $i -le 60; $i++) {
    [Console]::Out.WriteLine("OUT_$i")
    [Console]::Error.WriteLine("ERR_$i")
}
[Console]::Out.Flush()
[Console]::Error.Flush()
"#,
        r#"
i=1
while [ "$i" -le 60 ]; do
    echo "OUT_$i"
    echo "ERR_$i" >&2
    i=$((i + 1))
done
"#,
        ScriptScope::Project,
    );

    let received_seqs: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let seqs_cb = Arc::clone(&received_seqs);
    let burst_cb = Arc::new(move |line: ScriptOutputLine| {
        // Yield slightly inside callback to widen any race window if serialization were missing.
        std::thread::yield_now();
        seqs_cb.lock().unwrap().push(line.sequence);
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();

    let burst_res = runner
        .run(
            &adapter,
            &ctx,
            None,
            ScriptRunRequest::new(burst_script).with_on_output(burst_cb),
        )
        .await
        .expect("burst script should succeed");
    assert!(burst_res.succeeded);

    {
        let seqs = received_seqs.lock().unwrap();
        assert_eq!(seqs.len(), 120, "expected 60 stdout + 60 stderr lines");
        let expected: Vec<u64> = (1..=120).collect();
        assert_eq!(
            *seqs, expected,
            "callback delivery order must match strictly contiguous 1..=N sequence numbers"
        );
    }

    // Part B: Flood output continuously, trigger Stop after receiving initial lines, and verify
    // zero buffered callbacks ever arrive AFTER `run()` returns `Err(Cancelled)`.
    let flood_script = write_host_script(
        &scripts_dir,
        "flood_cancel",
        r#"
$i = 0
while ($true) {
    $i++
    [Console]::Out.WriteLine("FLOOD_OUT_$i")
    [Console]::Error.WriteLine("FLOOD_ERR_$i")
}
"#,
        r#"
i=0
while true; do
    i=$((i + 1))
    echo "FLOOD_OUT_$i"
    echo "FLOOD_ERR_$i" >&2
done
"#,
        ScriptScope::Project,
    );

    let cancel_token = CancellationToken::new();
    let cancel_from_cb = cancel_token.clone();
    let callback_count = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let cb_count_ref = Arc::clone(&callback_count);
    let last_seen_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_seq_ref = Arc::clone(&last_seen_seq);
    let ordering_ok = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let ordering_ok_ref = Arc::clone(&ordering_ok);

    let flood_cb = Arc::new(move |line: ScriptOutputLine| {
        let prev = last_seq_ref.swap(line.sequence, std::sync::atomic::Ordering::SeqCst);
        if line.sequence != prev + 1 {
            ordering_ok_ref.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let n = cb_count_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if n == 10 {
            cancel_from_cb.cancel();
        }
    });

    let err = tokio::time::timeout(
        Duration::from_secs(15),
        runner.run(
            &adapter,
            &ctx,
            None,
            ScriptRunRequest::new(flood_script)
                .with_cancel_token(cancel_token)
                .with_on_output(flood_cb),
        ),
    )
    .await
    .expect("flood script must stop promptly on cancellation")
    .expect_err("flood script must return Cancelled");
    assert_eq!(err.category, ErrorCategory::Cancelled);

    // Snapshot callback count immediately upon return from `run`, wait, and assert ZERO late callbacks!
    let count_after_stop = callback_count.load(std::sync::atomic::Ordering::SeqCst);
    assert!(count_after_stop >= 10);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let count_later = callback_count.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        count_later, count_after_stop,
        "zero callbacks may fire after Stop returns (had {count_after_stop}, later {count_later})"
    );
    assert!(
        ordering_ok.load(std::sync::atomic::Ordering::SeqCst),
        "sequence numbers must stay strictly contiguous even under flood + Stop"
    );
}

#[tokio::test]
async fn cancel_after_one_stream_closes_early_does_not_double_poll_join_handle() {
    use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
    use crate::scripts::{stream_pipe_lines, OutputDispatcher, ScriptCleanupGuard};
    use std::process::Stdio;
    use tokio::process::Command;

    // Part A (Deterministic): stdout closes immediately while stderr remains open.
    // `drain_pipes` consumes `stdout_task`, then `select!` cancels before `stderr_task`
    // completes; `terminate_and_reap` must NOT re-poll `stdout_task` (which would panic).
    let (stdout_tx, stdout_rx) = tokio::io::duplex(64);
    let (_stderr_tx, stderr_rx) = tokio::io::duplex(64);
    drop(stdout_tx);

    let dispatcher = Arc::new(OutputDispatcher::new(None));
    let stdout_task = tokio::spawn(stream_pipe_lines(
        stdout_rx,
        "run-1".to_string(),
        "script-1".to_string(),
        ScriptOutputStream::Stdout,
        Arc::clone(&dispatcher),
    ));
    let stderr_task = tokio::spawn(stream_pipe_lines(
        stderr_rx,
        "run-1".to_string(),
        "script-1".to_string(),
        ScriptOutputStream::Stderr,
        Arc::clone(&dispatcher),
    ));

    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoLogo", "-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "sleep 30"]);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_command(&mut cmd, true);
    let mut child = cmd.spawn().expect("spawn dummy child");
    let tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).expect("attach guard");

    let mut cleanup = ScriptCleanupGuard {
        dispatcher,
        tree_guard,
        stdout_task: Some(stdout_task),
        stderr_task: Some(stderr_task),
    };

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_trigger.cancel();
    });

    let cancelled = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            assert!(cleanup.stdout_task.is_none());
            assert!(cleanup.stderr_task.is_some());
            cleanup.terminate_and_reap(&mut child).await;
            true
        }
        _ = cleanup.drain_pipes("dummy", "dummy.sh") => false,
    };
    assert!(cancelled, "expected cancellation while stderr remained open");

    // Part B (Real process): close stdout early while keeping stderr open, then Stop.
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("OneStreamProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");
    let script = write_host_script(
        &scripts_dir,
        "close_stdout_early",
        r#"
[Console]::OpenStandardOutput().Close()
[Console]::Error.WriteLine("STDERR_STILL_OPEN")
[Console]::Error.Flush()
Start-Sleep -Seconds 30
"#,
        r#"
exec 1>&-
echo "STDERR_STILL_OPEN" >&2
sleep 30
"#,
        ScriptScope::Project,
    );

    let stop_token = CancellationToken::new();
    let stop_from_cb = stop_token.clone();
    let cb = Arc::new(move |line: ScriptOutputLine| {
        if line.stream == ScriptOutputStream::Stderr && line.line == "STDERR_STILL_OPEN" {
            let t = stop_from_cb.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                t.cancel();
            });
        }
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();
    let err = tokio::time::timeout(
        Duration::from_secs(15),
        runner.run(
            &adapter,
            &ctx,
            None,
            ScriptRunRequest::new(script)
                .with_cancel_token(stop_token)
                .with_on_output(cb),
        ),
    )
    .await
    .expect("cancelling after stdout closed early must not hang or panic")
    .expect_err("cancelled script must return ErrorCategory::Cancelled");
    assert_eq!(err.category, ErrorCategory::Cancelled);
}


// ---------------------------------------------------------------------------
// 7. Manifest Glob Matching, Sidecar Overrides & Adapter/Platform Filtering
// ---------------------------------------------------------------------------

#[test]
fn glob_match_path_supports_exact_single_star_and_double_star_patterns() {
    assert!(glob_match_path("OpenTerminal.bat", "OpenTerminal.bat", false));
    assert!(!glob_match_path("OpenTerminal.bat", "Misc/OpenTerminal.bat", false));

    // `*` matches within a single path segment only.
    assert!(glob_match_path("Misc/*", "Misc/GenerateProjectFiles.bat", false));
    assert!(glob_match_path("Misc/*.bat", "Misc/CleanIntermediateFiles.bat", false));
    assert!(!glob_match_path("Misc/*", "Misc/Nested/Deep.bat", false));

    // `**` matches recursively across any depth (including 0 intermediate segments).
    assert!(glob_match_path(
        "CompileProjectSource/**",
        "CompileProjectSource/BuildSolution_Win64Debug.bat",
        false
    ));
    assert!(glob_match_path(
        "Package/**",
        "Package/Shipping/Win64/PackageClient.bat",
        false
    ));
    assert!(glob_match_path(
        "Package/**/Package*.bat",
        "Package/Shipping/Win64/PackageServer.bat",
        false
    ));
    assert!(glob_match_path("a/**/b.bat", "a/b.bat", false));
    assert!(glob_match_path("a/**/b.bat", "a/x/y/b.bat", false));
    assert!(glob_match_path("**/Clean*.bat", "Clean.bat", false));
    assert!(glob_match_path("**/Clean*.bat", "Misc/CleanIntermediateFiles.bat", false));

    // Backslash & leading `./` normalization + case-insensitive Windows matching.
    assert!(glob_match_path(
        "./CompileProjectSource\\**",
        "compileprojectsource\\BuildSolution_Win64Debug.bat",
        true
    ));
    assert!(!glob_match_path(
        "CompileProjectSource/**",
        "compileprojectsource/BuildSolution_Win64Debug.bat",
        false
    ));
}

#[test]
fn first_run_seeding_is_non_destructive_and_filters_by_adapter_and_platform() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    let scripts_root = config_paths.scripts_dir();

    // 1. First run creates all embedded files (10 .bat + 1 .sh + scripts.json = 12 files).
    let first = seed_default_scripts(config_paths.app_dir()).expect("first seed should succeed");
    assert_eq!(first.created.len(), DEFAULT_SCRIPT_FILES.len());
    assert!(first.skipped.is_empty());
    assert!(scripts_root.join("scripts.json").is_file());
    assert!(scripts_root.join("OpenTerminal.bat").is_file());
    assert!(scripts_root.join("OpenTerminal.sh").is_file());
    assert!(scripts_root
        .join("CompileProjectSource")
        .join("BuildSolution_Win64Debug.bat")
        .is_file());
    assert!(scripts_root
        .join("Misc")
        .join("CleanIntermediateFiles.bat")
        .is_file());
    assert!(scripts_root
        .join("Package")
        .join("Shipping")
        .join("Win64")
        .join("PackageServer.bat")
        .is_file());

    // 2. User modifies an existing script and scripts.json; re-seeding preserves edits & recreates deleted file.
    let custom_terminal_body = "@echo off\r\necho USER_CUSTOM_TERMINAL\r\n";
    fs::write(scripts_root.join("OpenTerminal.bat"), custom_terminal_body).unwrap();
    let deleted_script = scripts_root.join("Misc").join("GenerateProjectFiles.bat");
    fs::remove_file(&deleted_script).unwrap();

    let second = seed_default_scripts(config_paths.app_dir()).expect("re-seed should succeed");
    assert_eq!(second.created, vec!["Misc/GenerateProjectFiles.bat".to_string()]);
    assert_eq!(second.skipped.len(), DEFAULT_SCRIPT_FILES.len() - 1);
    assert_eq!(
        fs::read_to_string(scripts_root.join("OpenTerminal.bat")).unwrap(),
        custom_terminal_body
    );
    assert!(deleted_script.is_file());

    // 3. Windows + Unreal project sees all 10 Windows .bat scripts with proper groups & flags.
    let win_unreal = discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    );
    assert_eq!(win_unreal.len(), 10);
    let clean = win_unreal
        .iter()
        .find(|s| s.relative_path == "Misc/CleanIntermediateFiles.bat")
        .expect("CleanIntermediateFiles.bat must be discovered for unreal on windows");
    assert_eq!(clean.group.as_deref(), Some("Misc"));
    assert!(clean.confirm);
    assert!(clean.requires_editor_closed);
    assert!(clean
        .description
        .as_deref()
        .is_some_and(|d| d.contains("Intermediate")));

    let pkg_client = win_unreal
        .iter()
        .find(|s| s.relative_path == "Package/Shipping/Win64/PackageClient.bat")
        .expect("PackageClient.bat must be discovered");
    assert_eq!(pkg_client.group.as_deref(), Some("Package/Shipping/Win64"));
    assert!(!pkg_client.confirm);
    assert!(!pkg_client.requires_editor_closed);

    // 4. Windows + Generic project excludes all UE scripts and includes only OpenTerminal.bat.
    let win_generic = discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::Windows,
    );
    let generic_paths: Vec<&str> = win_generic.iter().map(|s| s.relative_path.as_str()).collect();
    assert_eq!(generic_paths, vec!["OpenTerminal.bat"]);
    assert_eq!(win_generic[0].group, None);

    // 5. Linux & macOS (both generic & unreal) see OpenTerminal.sh only.
    for platform in [TargetPlatform::Linux, TargetPlatform::MacOs] {
        for adapter in ["generic", "unreal"] {
            let unix_scripts = discover_scripts_filtered(
                Some(config_paths.app_dir()),
                None,
                None,
                Some(adapter),
                platform,
            );
            let paths: Vec<&str> = unix_scripts.iter().map(|s| s.relative_path.as_str()).collect();
            assert_eq!(paths, vec!["OpenTerminal.sh"]);
        }
    }
}

#[test]
fn sidecar_json_overrides_scripts_json_and_unmatched_scripts_default_to_wildcard() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("ManifestProj");
    let proj_scripts = proj_dir.join(".gitquay").join("scripts");
    fs::create_dir_all(proj_scripts.join("Tools")).unwrap();

    fs::write(
        proj_scripts.join("scripts.json"),
        r#"{
            "version": 1,
            "rules": [
                {
                    "match": "Tools/**",
                    "adapters": ["unreal"],
                    "platforms": ["windows"],
                    "description": "Manifest rule description",
                    "confirm": false,
                    "requiresEditorClosed": false
                }
            ]
        }"#,
    )
    .unwrap();

    // Script 1: matched by Tools/**, overridden by sidecar to allow generic + confirm + editor guard.
    let tool_script = proj_scripts.join("Tools").join("Danger.bat");
    fs::write(&tool_script, "@echo danger").unwrap();
    fs::write(
        proj_scripts.join("Tools").join("Danger.bat.json"),
        r#"{
            "adapters": ["generic"],
            "label": "Danger Cleanup",
            "description": "Sidecar override description",
            "confirm": true,
            "requiresEditorClosed": true
        }"#,
    )
    .unwrap();

    // Script 2: no manifest rule & no sidecar -> defaults to adapters: ["*"], platforms: ["*"].
    let unmatched = proj_scripts.join("QuickCheck.bat");
    fs::write(&unmatched, "@echo ok").unwrap();

    // For generic adapter on Windows: sees both QuickCheck.bat (wildcard default) and Tools/Danger.bat (sidecar override).
    let generic = discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::Windows,
    );
    assert_eq!(generic.len(), 2);

    let quick = generic
        .iter()
        .find(|s| s.relative_path == "QuickCheck.bat")
        .expect("unmatched script should default to wildcard adapter");
    assert_eq!(quick.adapters, vec!["*".to_string()]);
    assert_eq!(quick.platforms, vec!["*".to_string()]);
    assert!(!quick.confirm);
    assert!(!quick.requires_editor_closed);

    let danger = generic
        .iter()
        .find(|s| s.relative_path == "Tools/Danger.bat")
        .expect("sidecar should override adapters to generic");
    assert_eq!(danger.name, "Danger Cleanup");
    assert_eq!(
        danger.description.as_deref(),
        Some("Sidecar override description")
    );
    assert_eq!(danger.adapters, vec!["generic".to_string()]);
    assert_eq!(danger.platforms, vec!["windows".to_string()]);
    assert!(danger.confirm);
    assert!(danger.requires_editor_closed);

    // For unreal adapter on Windows: Danger.bat is excluded because sidecar narrowed adapters to ["generic"].
    let unreal = discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    );
    let unreal_paths: Vec<&str> = unreal.iter().map(|s| s.relative_path.as_str()).collect();
    assert_eq!(unreal_paths, vec!["QuickCheck.bat"]);
}

// ---------------------------------------------------------------------------
// 8. Custom Scripts Workflows (IPC Commands, Editor Guard, Streaming & Stop)
// ---------------------------------------------------------------------------

struct ConfigurableProcessInspector {
    processes: Mutex<Vec<ProcessInfo>>,
}

impl ConfigurableProcessInspector {
    fn new(processes: Vec<ProcessInfo>) -> Self {
        Self {
            processes: Mutex::new(processes),
        }
    }

    fn set(&self, processes: Vec<ProcessInfo>) {
        *self.processes.lock().unwrap() = processes;
    }
}

impl ProcessInspector for ConfigurableProcessInspector {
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

struct RecordingShellLauncher {
    opened_folders: Mutex<Vec<PathBuf>>,
}

impl RecordingShellLauncher {
    fn new() -> Self {
        Self {
            opened_folders: Mutex::new(Vec::new()),
        }
    }

    fn take_folders(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.opened_folders.lock().unwrap())
    }
}

impl ShellLauncher for RecordingShellLauncher {
    fn open_folder(&self, path: &Path) -> Result<(), crate::error::AppError> {
        self.opened_folders.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn open_file(&self, _path: &Path) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn open_terminal(&self, _dir: &Path) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn open_in_ide(
        &self,
        _path: &Path,
        _configured_editor: Option<&str>,
    ) -> Result<(), crate::error::AppError> {
        Ok(())
    }

    fn launch_detached(
        &self,
        _program: &Path,
        _args: &[std::ffi::OsString],
        _cwd: Option<&Path>,
        _env: &HashMap<String, String>,
    ) -> Result<u32, crate::error::AppError> {
        Ok(0)
    }
}

async fn init_test_repo(dir: &Path) -> GitRunner {
    fs::create_dir_all(dir).expect("create repo dir");
    let git = GitRunner::resolve_default(None)
        .await
        .expect("git must resolve on host");
    git.run(
        GitCommand::new("init")
            .cwd(dir)
            .args(["-b", "main"])
            .stage("test.init"),
    )
    .await
    .expect("git init");
    git
}

#[tokio::test]
async fn custom_script_workflows_enforce_editor_guard_stream_output_and_cancel() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    let repo_dir = temp.path().join("GuardGame");
    let git = init_test_repo(&repo_dir).await;

    let uproject = repo_dir.join("GuardGame.uproject");
    fs::write(&uproject, r#"{"FileVersion": 3, "EngineAssociation": "5.4"}"#).unwrap();

    // Add a project script that requiresEditorClosed and emits stdout + stderr.
    let proj_scripts = repo_dir.join(".gitquay").join("scripts");
    let guarded = write_host_script(
        &proj_scripts,
        "guarded_clean",
        r#"
Write-Output "GUARDED_STDOUT_LINE"
[Console]::Error.WriteLine("GUARDED_STDERR_LINE")
exit 0
"#,
        r#"
echo "GUARDED_STDOUT_LINE"
echo "GUARDED_STDERR_LINE" >&2
exit 0
"#,
        ScriptScope::Project,
    );
    fs::write(
        format!("{}.json", guarded.path),
        r#"{"label": "Guarded Clean", "confirm": true, "requiresEditorClosed": true}"#,
    )
    .unwrap();

    // Add a long-running script for cancellation testing.
    let sleeper = write_host_script(
        &proj_scripts,
        "long_script",
        r#"
Write-Output "LONG_STARTED"
[Console]::Out.Flush()
Start-Sleep -Seconds 30
"#,
        r#"
echo "LONG_STARTED"
sleep 30
"#,
        ScriptScope::Project,
    );

    let inspector = Arc::new(ConfigurableProcessInspector::new(vec![ProcessInfo {
        pid: 7777,
        name: "UnrealEditor.exe".to_string(),
        exe_path: None,
        cmd: vec![
            "UnrealEditor.exe".to_string(),
            uproject.display().to_string(),
        ],
        cwd: None,
    }]));

    let unreal_adapter: Arc<dyn crate::adapter::EngineAdapter> =
        Arc::new(UnrealAdapter::with_dependencies(
            Arc::clone(&inspector) as Arc<dyn ProcessInspector>,
            Arc::new(StaticUnrealLocator(Vec::new())),
            Arc::new(NoopShellLauncher),
            Arc::new(NoopWindowFocuser),
            Arc::new(NoopCommandRunner),
        ));

    let registry = Arc::new(crate::adapter::AdapterRegistry::new(vec![unreal_adapter]));

    let actor = ProjectActor::start(ProjectActorConfig {
        project_id: "guard-game".to_string(),
        repo_path: repo_dir.clone(),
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
    .expect("start actor");
    let handle = actor.handle();

    let proj_ctx = ProjectContext::new(&repo_dir)
        .with_adapter_id("unreal")
        .with_project_file(&uproject);
    let shell_recorder = Arc::new(RecordingShellLauncher::new());
    let wf_ctx = WorkflowContext::new(handle.clone(), proj_ctx, Arc::clone(&registry))
        .with_shell_launcher(Arc::clone(&shell_recorder) as Arc<dyn ShellLauncher>);

    // 1. list_custom_scripts seeds defaults and discovers both global + project scripts.
    let listed = list_custom_scripts(&wf_ctx, config_paths.app_dir())
        .expect("list_custom_scripts should succeed");
    assert_eq!(listed.adapter_id, "unreal");
    let listed_guarded = listed
        .scripts
        .iter()
        .find(|s| s.id == guarded.id)
        .expect("guarded script must be listed");
    assert!(listed_guarded.requires_editor_closed && listed_guarded.confirm);
    assert!(!listed_guarded.fingerprint.is_empty());
    let guarded_fp = listed_guarded.fingerprint.clone();
    assert!(listed.scripts.iter().any(|s| s.scope == ScriptScope::Global));

    // 2. Arbitrary / unknown script_id is rejected cleanly.
    let bad_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "guard-game".to_string(),
            script_id: "global:../../../Windows/System32/cmd.exe".to_string(),
            operation_id: None,
            args: Vec::new(),
            confirmed: false,
            confirmed_fingerprint: None,
        },
        None,
        None,
    )
    .await
    .expect_err("unknown script id must be rejected");
    assert_eq!(bad_err.category, ErrorCategory::InvalidInput);
    assert_eq!(bad_err.stage, "scripts.run.not_found");

    // 2b. Running a `confirm: true` script with `confirmed: false` must be rejected by backend!
    let unconfirmed_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "guard-game".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-unconfirmed".to_string()),
            args: Vec::new(),
            confirmed: false,
            confirmed_fingerprint: None,
        },
        None,
        None,
    )
    .await
    .expect_err("confirm:true script must be rejected when confirmed is false");
    assert_eq!(unconfirmed_err.category, ErrorCategory::InvalidInput);
    assert_eq!(unconfirmed_err.stage, "scripts.confirm_required");

    // 3. Running a `requiresEditorClosed` script while Unreal Editor is running must be blocked!
    let op_events: Arc<Mutex<Vec<OperationProgressEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&op_events);
    let sink: OperationProgressSink = Arc::new(move |ev| {
        sink_events.lock().unwrap().push(ev);
    });
    let op_registry = Arc::new(OperationCancelRegistry::new());

    let guard_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "guard-game".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-guarded-blocked".to_string()),
            args: Vec::new(),
            confirmed: true,
            confirmed_fingerprint: Some(guarded_fp.clone()),
        },
        Some(Arc::clone(&sink)),
        Some(Arc::clone(&op_registry)),
    )
    .await
    .expect_err("requiresEditorClosed script must fail when editor is running");
    assert_eq!(guard_err.category, ErrorCategory::EditorRunning);
    assert_eq!(guard_err.stage, "scripts.editor_guard");
    assert!(guard_err.recovery_actions.iter().any(|a| matches!(
        a,
        crate::error::RecoveryAction::FocusEditor { pid: Some(7777), .. }
    )));

    // 4. Close editor -> running the same script succeeds and streams stdout/stderr to OperationDrawer!
    inspector.set(Vec::new());
    op_events.lock().unwrap().clear();

    let run_res = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "guard-game".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-guarded-ok".to_string()),
            args: Vec::new(),
            confirmed: true,
            confirmed_fingerprint: Some(guarded_fp),
        },
        Some(Arc::clone(&sink)),
        Some(Arc::clone(&op_registry)),
    )
    .await
    .expect("script must succeed once editor is closed");
    assert!(run_res.succeeded);
    assert_eq!(run_res.exit_code, 0);
    assert_eq!(run_res.operation_id, "op-guarded-ok");

    let collected = op_events.lock().unwrap().clone();
    assert!(collected
        .iter()
        .any(|e| e.log_line.as_deref() == Some("GUARDED_STDOUT_LINE")));
    assert!(collected
        .iter()
        .any(|e| e.log_line.as_deref() == Some("[stderr] GUARDED_STDERR_LINE")));
    assert_eq!(
        collected.last().map(|e| e.status),
        Some(OperationStatus::Completed)
    );

    // 5a. Early cancellation during startup (`scripts.prepare` event) aborts BEFORE spawning!
    let startup_canary = temp.path().join("startup_cancel_canary.txt");
    let startup_script = write_host_script(
        &proj_scripts,
        "startup_cancel_check",
        &format!(
            "Set-Content -Path \"{}\" -Value \"RAN\"\nexit 0\n",
            startup_canary.display()
        ),
        &format!("echo RAN > \"{}\"\nexit 0\n", startup_canary.display()),
        ScriptScope::Project,
    );
    op_events.lock().unwrap().clear();
    let early_cancel_reg = Arc::clone(&op_registry);
    let early_cancel_sink: OperationProgressSink = {
        let evs = Arc::clone(&op_events);
        Arc::new(move |ev| {
            let is_prepare = ev.stage == "scripts.prepare" && ev.cancellable;
            evs.lock().unwrap().push(ev);
            if is_prepare {
                assert!(
                    early_cancel_reg.cancel("op-script-early-stop"),
                    "cancellation token must already be registered when scripts.prepare advertises cancellable=true"
                );
            }
        })
    };
    let early_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "guard-game".to_string(),
            script_id: startup_script.id.clone(),
            operation_id: Some("op-script-early-stop".to_string()),
            args: Vec::new(),
            confirmed: false,
            confirmed_fingerprint: None,
        },
        Some(early_cancel_sink),
        Some(Arc::clone(&op_registry)),
    )
    .await
    .expect_err("early Stop during scripts.prepare must cancel before spawn");
    assert_eq!(early_err.category, ErrorCategory::Cancelled);
    assert!(
        !startup_canary.exists(),
        "cancelled script must never spawn when stopped during startup"
    );
    assert_eq!(
        op_events.lock().unwrap().last().map(|e| e.status),
        Some(OperationStatus::Cancelled)
    );

    // 5b. Stop via OperationCancelRegistry cancels long-running script cleanly after output begins.
    op_events.lock().unwrap().clear();
    let cancel_reg_clone = Arc::clone(&op_registry);
    let cancel_sink: OperationProgressSink = {
        let evs = Arc::clone(&op_events);
        Arc::new(move |ev| {
            let should_cancel = ev.log_line.as_deref() == Some("LONG_STARTED");
            evs.lock().unwrap().push(ev);
            if should_cancel {
                let reg = Arc::clone(&cancel_reg_clone);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = reg.cancel("op-script-stop");
                });
            }
        })
    };

    let cancel_err = tokio::time::timeout(
        Duration::from_secs(15),
        run_custom_script(
            &wf_ctx,
            config_paths.app_dir(),
            &RunCustomScriptRequest {
                project_id: "guard-game".to_string(),
                script_id: sleeper.id.clone(),
                operation_id: Some("op-script-stop".to_string()),
                args: Vec::new(),
                confirmed: false,
                confirmed_fingerprint: None,
            },
            Some(cancel_sink),
            Some(Arc::clone(&op_registry)),
        ),
    )
    .await
    .expect("cancellation must complete promptly")
    .expect_err("cancelled script must return Cancelled error");
    assert_eq!(cancel_err.category, ErrorCategory::Cancelled);
    assert_eq!(
        op_events.lock().unwrap().last().map(|e| e.status),
        Some(OperationStatus::Cancelled)
    );

    // 6. reveal_in_explorer_with_scripts_support opens allowlisted scripts folders and rejects arbitrary outside paths.
    reveal_in_explorer_with_scripts_support(
        &wf_ctx,
        config_paths.app_dir(),
        &RevealInExplorerRequest {
            project_id: "guard-game".to_string(),
            path: listed.global_scripts_dir.clone(),
        },
    )
    .await
    .expect("opening global scripts dir should succeed");
    reveal_in_explorer_with_scripts_support(
        &wf_ctx,
        config_paths.app_dir(),
        &RevealInExplorerRequest {
            project_id: "guard-game".to_string(),
            path: listed.project_scripts_dir.clone(),
        },
    )
    .await
    .expect("opening project scripts dir should succeed");
    assert_eq!(shell_recorder.take_folders().len(), 2);

    let outside_err = reveal_in_explorer_with_scripts_support(
        &wf_ctx,
        config_paths.app_dir(),
        &RevealInExplorerRequest {
            project_id: "guard-game".to_string(),
            path: temp.path().display().to_string(),
        },
    )
    .await
    .expect_err("arbitrary outside absolute path must still be rejected");
    assert_eq!(outside_err.category, ErrorCategory::InvalidInput);

    actor.shutdown().await;
}


// ---------------------------------------------------------------------------
// 9. Review Hardening Regression Tests (Metadata Integrity, Pre-Existing Manifest,
//    Symlink Escapes, Detached OpenTerminal, Cleanup Failure Exit, PackageServer)
// ---------------------------------------------------------------------------

#[test]
fn malformed_manifest_and_sidecar_surface_structured_error_and_fail_closed() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("CorruptMetaProj");
    let proj_scripts = proj_dir.join(".gitquay").join("scripts");
    fs::create_dir_all(&proj_scripts).unwrap();

    // Case A: Malformed scripts.json must fail closed and return structured error.
    fs::write(proj_scripts.join("scripts.json"), "{ invalid json !!!").unwrap();
    fs::write(proj_scripts.join("Danger.bat"), "@echo danger").unwrap();

    let err = try_discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect_err("malformed scripts.json must return structured error");
    assert_eq!(err.category, ErrorCategory::InvalidInput);
    assert_eq!(err.stage, "scripts.manifest.parse");
    assert!(err
        .technical
        .file_path
        .as_deref()
        .is_some_and(|p| p.ends_with("scripts.json")));

    // Non-fallible discovery must also fail closed (never emit scripts without safeguards).
    let non_fallible = discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::Windows,
    );
    assert!(
        non_fallible.is_empty(),
        "non-fallible discovery must not expose scripts from a directory with corrupt scripts.json"
    );

    // Case B: Valid scripts.json + malformed per-script sidecar must fail closed and error.
    fs::write(
        proj_scripts.join("scripts.json"),
        r#"{"version": 1, "rules": []}"#,
    )
    .unwrap();
    fs::write(proj_scripts.join("Danger.bat.json"), "{ broken sidecar").unwrap();

    let sidecar_err = try_discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect_err("malformed sidecar must return structured error");
    assert_eq!(sidecar_err.category, ErrorCategory::InvalidInput);
    assert_eq!(sidecar_err.stage, "scripts.sidecar.parse");
    assert!(sidecar_err
        .technical
        .file_path
        .as_deref()
        .is_some_and(|p| p.ends_with("Danger.bat.json")));

    let non_fallible_sidecar = discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::Windows,
    );
    assert!(
        non_fallible_sidecar.is_empty(),
        "non-fallible discovery must exclude scripts whose sidecar is malformed"
    );
}

#[test]
fn pre_existing_custom_global_manifest_is_preserved_and_seeded_defaults_keep_safeguards() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    let scripts_root = config_paths.scripts_dir();
    fs::create_dir_all(scripts_root.join("Custom")).unwrap();

    let custom_manifest = r#"{
  "version": 1,
  "rules": [
    {
      "match": "Custom/**",
      "adapters": ["generic"],
      "platforms": ["windows"],
      "label": "My Custom Tool"
    }
  ]
}
"#;
    fs::write(scripts_root.join("scripts.json"), custom_manifest).unwrap();
    fs::write(scripts_root.join("Custom").join("MyTool.bat"), "@echo hi\r\n").unwrap();

    // First-launch seeding must NOT overwrite the user's custom scripts.json.
    let report = seed_default_scripts(config_paths.app_dir()).expect("seed must succeed");
    assert!(report.skipped.contains(&"scripts.json".to_string()));
    assert!(report
        .created
        .contains(&"Misc/CleanIntermediateFiles.bat".to_string()));
    assert_eq!(
        fs::read_to_string(scripts_root.join("scripts.json")).unwrap(),
        custom_manifest,
        "pre-existing custom scripts.json must be preserved byte-for-byte"
    );

    // Generic project on Windows MUST NOT see Unreal cleanup/build/package defaults!
    let generic_win = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect("generic discovery should succeed");
    let generic_paths: Vec<&str> = generic_win
        .iter()
        .map(|s| s.relative_path.as_str())
        .collect();
    assert!(generic_paths.contains(&"OpenTerminal.bat"));
    assert!(generic_paths.contains(&"Custom/MyTool.bat"));
    assert!(
        !generic_paths.contains(&"Misc/CleanIntermediateFiles.bat"),
        "seeded Unreal cleanup must never leak into Generic projects when custom scripts.json omits it"
    );
    assert!(
        !generic_paths
            .iter()
            .any(|p| p.starts_with("CompileProjectSource/") || p.starts_with("Package/")),
        "seeded Unreal build/package scripts must not leak into Generic projects"
    );

    // Unreal project on Windows sees CleanIntermediateFiles.bat WITH confirm & requiresEditorClosed intact,
    // and OpenTerminal.bat with detached=true.
    let unreal_win = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    )
    .expect("unreal discovery should succeed");
    let clean = unreal_win
        .iter()
        .find(|s| s.relative_path == "Misc/CleanIntermediateFiles.bat")
        .expect("CleanIntermediateFiles.bat must appear for unreal");
    assert!(clean.confirm, "bundled confirm safeguard must remain active");
    assert!(
        clean.requires_editor_closed,
        "bundled requiresEditorClosed safeguard must remain active"
    );
    let term = unreal_win
        .iter()
        .find(|s| s.relative_path == "OpenTerminal.bat")
        .expect("OpenTerminal.bat must appear");
    assert_eq!(term.scope, ScriptScope::Global);
}

#[test]
fn discovery_and_run_validation_reject_escaping_linked_directories_and_files() {
    let temp = TempDir::new().expect("tempdir");
    let outside_dir = temp.path().join("outside_dir");
    fs::create_dir_all(&outside_dir).unwrap();

    #[cfg(windows)]
    let (ext, platform) = ("bat", TargetPlatform::Windows);
    #[cfg(not(windows))]
    let (ext, platform) = ("sh", TargetPlatform::Linux);

    let outside_dir_script = outside_dir.join(format!("DirEscape.{ext}"));
    fs::write(&outside_dir_script, "@echo escaped\n").unwrap();
    let outside_file_script = temp.path().join(format!("FileEscape.{ext}"));
    fs::write(&outside_file_script, "@echo escaped file\n").unwrap();

    let proj_dir = temp.path().join("SymlinkProj");
    let proj_scripts = proj_dir.join(".gitquay").join("scripts");
    fs::create_dir_all(&proj_scripts).unwrap();
    let safe_script = proj_scripts.join(format!("Safe.{ext}"));
    fs::write(&safe_script, "@echo safe\n").unwrap();

    // 1. Create an escaping linked directory inside `<Project>/.gitquay/scripts/`.
    let linked_dir = proj_scripts.join("LinkedOutsideDir");
    #[cfg(windows)]
    {
        // NTFS directory junction works on Windows without administrator privileges.
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&linked_dir)
            .arg(&outside_dir)
            .status()
            .expect("mklink /J should execute");
        assert!(status.success(), "mklink /J must create test junction");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_dir, &linked_dir).expect("symlink dir");
    }

    // 2. Attempt an escaping file symlink (always works on Unix; works on Windows with Dev Mode/elevation).
    let linked_file = proj_scripts.join(format!("LinkedOutsideFile.{ext}"));
    #[cfg(windows)]
    let file_symlink_created =
        std::os::windows::fs::symlink_file(&outside_file_script, &linked_file).is_ok();
    #[cfg(unix)]
    let file_symlink_created = {
        std::os::unix::fs::symlink(&outside_file_script, &linked_file).expect("symlink file");
        true
    };

    // Discovery must expose ONLY Safe.<ext> and reject both linked directory and linked file escapes.
    let discovered = try_discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        platform,
    )
    .expect("discovery should succeed while filtering escaping links");
    let rel_paths: Vec<&str> = discovered.iter().map(|s| s.relative_path.as_str()).collect();
    assert_eq!(rel_paths, vec![format!("Safe.{ext}")]);

    // Execution-time containment check must accept Safe.<ext> and reject both linked/external paths.
    const PROJ_SUB: &[&str] = &[".gitquay", "scripts"];
    let allowed_roots = vec![(proj_dir.clone(), PROJ_SUB)];
    assert!(ensure_script_within_owned_roots(&safe_script, &allowed_roots).is_ok());

    let dir_escape_err = ensure_script_within_owned_roots(
        &linked_dir.join(format!("DirEscape.{ext}")),
        &allowed_roots,
    )
    .expect_err("linked directory target outside scripts root must be rejected");
    assert_eq!(dir_escape_err.stage, "scripts.run.path_escape");

    let file_escape_target = if file_symlink_created {
        linked_file
    } else {
        outside_file_script
    };
    let file_escape_err = ensure_script_within_owned_roots(&file_escape_target, &allowed_roots)
        .expect_err("linked/external file outside scripts root must be rejected");
    assert_eq!(file_escape_err.stage, "scripts.run.path_escape");
}

#[test]
fn default_package_server_retains_clientconfig_and_server_flags() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path());
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    let pkg_server = fs::read_to_string(
        config_paths
            .scripts_dir()
            .join("Package")
            .join("Shipping")
            .join("Win64")
            .join("PackageServer.bat"),
    )
    .expect("read PackageServer.bat");
    assert!(
        pkg_server.contains("-clientconfig=Shipping"),
        "PackageServer.bat must retain -clientconfig=Shipping"
    );
    assert!(pkg_server.contains("-serverconfig=Shipping"));
    assert!(pkg_server.contains("-server -noclient"));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_clean_intermediate_files_exits_nonzero_when_file_locked_and_succeeds_unlocked() {
    use std::os::windows::fs::OpenOptionsExt;

    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    let proj_dir = temp.path().join("UnrealCleanProj");
    fs::create_dir_all(proj_dir.join("Intermediate")).unwrap();
    fs::create_dir_all(proj_dir.join("Saved")).unwrap();
    fs::create_dir_all(proj_dir.join("Plugins").join("Demo").join("Intermediate")).unwrap();
    let locked_path = proj_dir.join("Intermediate").join("locked.tmp");
    fs::write(&locked_path, b"locked").unwrap();
    fs::write(proj_dir.join("Saved").join("log.txt"), b"log").unwrap();
    fs::write(
        proj_dir
            .join("Plugins")
            .join("Demo")
            .join("Intermediate")
            .join("plugin.obj"),
        b"obj",
    )
    .unwrap();
    fs::write(proj_dir.join("UnrealCleanProj.sln"), b"sln").unwrap();

    let scripts = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    )
    .expect("discover scripts");
    let clean_script = scripts
        .into_iter()
        .find(|s| s.relative_path == "Misc/CleanIntermediateFiles.bat")
        .expect("CleanIntermediateFiles.bat must exist");

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir).with_adapter_id("unreal");
    let runner = ScriptRunner::new();

    // Hold an exclusive Windows file lock (share_mode = 0) on Intermediate/locked.tmp.
    let lock_handle = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&locked_path)
        .expect("open exclusive lock");

    let locked_res = runner
        .run(&adapter, &ctx, None, ScriptRunRequest::new(clean_script.clone()))
        .await
        .expect("script should execute and report exit status");
    assert!(
        !locked_res.succeeded && locked_res.exit_code != 0,
        "CleanIntermediateFiles.bat must exit non-zero when a file is locked! stdout='{}' stderr='{}'",
        locked_res.stdout,
        locked_res.stderr
    );
    assert!(locked_path.exists());

    // Release lock -> re-running CleanIntermediateFiles.bat cleans everything and exits 0.
    drop(lock_handle);

    let ok_res = runner
        .run(&adapter, &ctx, None, ScriptRunRequest::new(clean_script))
        .await
        .expect("script should execute cleanly after lock release");
    assert!(
        ok_res.succeeded && ok_res.exit_code == 0,
        "CleanIntermediateFiles.bat must exit 0 once unlocked! stdout='{}' stderr='{}'",
        ok_res.stdout,
        ok_res.stderr
    );
    assert!(!proj_dir.join("Intermediate").exists());
    assert!(!proj_dir.join("Saved").exists());
    assert!(!proj_dir.join("Plugins").join("Demo").join("Intermediate").exists());
    assert!(!proj_dir.join("UnrealCleanProj.sln").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn windows_open_terminal_bat_leaves_launched_terminal_alive_through_real_runner() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    let proj_dir = temp.path().join("TermProj");
    fs::create_dir_all(&proj_dir).unwrap();

    // Create a fake Git installation with a unique copy of `cmd.exe` named `git-bash.exe` beside `cmd/git.exe`.
    // When OpenTerminal.bat launches it via Start-Process, it stays alive in its detached process,
    // letting us assert both prompt runner return AND post-exit liveness by exact unique exe path!
    let fake_git_root = temp.path().join("FakeGit");
    let fake_git_cmd_dir = fake_git_root.join("cmd");
    fs::create_dir_all(&fake_git_cmd_dir).unwrap();
    let fake_git_exe = fake_git_cmd_dir.join("git.exe");
    fs::write(&fake_git_exe, b"fake").unwrap();

    let system_cmd = PathBuf::from(
        std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string()),
    );
    let fake_git_bash = fake_git_root.join("git-bash.exe");
    fs::copy(&system_cmd, &fake_git_bash).expect("copy cmd.exe to fake git-bash.exe");
    let canonical_fake_bash = fs::canonicalize(&fake_git_bash).unwrap_or(fake_git_bash.clone());

    let scripts = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect("discover scripts");
    let open_term = scripts
        .into_iter()
        .find(|s| s.relative_path == "OpenTerminal.bat")
        .expect("OpenTerminal.bat must exist");
    assert_eq!(open_term.scope, ScriptScope::Global);

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir).with_adapter_id("generic");
    let runner = ScriptRunner::new();

    let run_res = tokio::time::timeout(
        Duration::from_secs(20),
        runner.run(
            &adapter,
            &ctx,
            Some(&fake_git_exe),
            ScriptRunRequest::new(open_term),
        ),
    )
    .await
    .expect("OpenTerminal.bat must return promptly without hanging on inherited pipes")
    .expect("OpenTerminal.bat should succeed");

    assert!(
        run_res.succeeded,
        "OpenTerminal.bat failed (exit {}): stdout='{}' stderr='{}'",
        run_res.exit_code, run_res.stdout, run_res.stderr
    );

    // Wait briefly after ScriptRunner::run returns (and ProcessTreeGuard is dropped) to ensure
    // the spawned terminal was NOT killed on launcher exit.
    tokio::time::sleep(Duration::from_millis(350)).await;

    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let launched_pids: Vec<Pid> = sys
        .processes()
        .iter()
        .filter_map(|(pid, proc_info)| {
            let exe = proc_info.exe()?;
            let canon = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
            if canon
                .to_string_lossy()
                .eq_ignore_ascii_case(&canonical_fake_bash.to_string_lossy())
            {
                Some(*pid)
            } else {
                None
            }
        })
        .collect();

    // Always clean up ONLY our exact test-spawned PID(s) before asserting.
    for pid in &launched_pids {
        if let Some(p) = sys.process(*pid) {
            let _ = p.kill();
        }
    }

    assert!(
        !launched_pids.is_empty(),
        "expected launched fake git-bash.exe ({}) to remain alive after ScriptRunner::run exited!",
        canonical_fake_bash.display()
    );

    // Failure path: corrupt/invalid git-bash.exe beside GITQUAY_GIT_EXE must propagate a non-zero exit code!
    let bad_git_root = temp.path().join("BadGit");
    let bad_git_cmd = bad_git_root.join("cmd");
    fs::create_dir_all(&bad_git_cmd).unwrap();
    let bad_git_exe = bad_git_cmd.join("git.exe");
    fs::write(&bad_git_exe, b"fake").unwrap();
    // Write a non-executable text file as `git-bash.exe` so Start-Process fails.
    fs::write(bad_git_root.join("git-bash.exe"), b"not a valid PE binary").unwrap();

    let open_term_again = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect("discover scripts")
    .into_iter()
    .find(|s| s.relative_path == "OpenTerminal.bat")
    .expect("OpenTerminal.bat must exist");

    let fail_res = tokio::time::timeout(
        Duration::from_secs(20),
        runner.run(
            &adapter,
            &ctx,
            Some(&bad_git_exe),
            ScriptRunRequest::new(open_term_again),
        ),
    )
    .await
    .expect("failed OpenTerminal.bat launch must return promptly")
    .expect("runner should return ScriptRunResult for non-zero exit");
    assert!(
        !fail_res.succeeded && fail_res.exit_code != 0,
        "failed PowerShell Start-Process launch must propagate non-zero exit code (got exit {}, stdout='{}', stderr='{}')",
        fail_res.exit_code,
        fail_res.stdout,
        fail_res.stderr
    );
}


#[test]
fn linked_scripts_root_and_linked_seed_subdir_are_rejected_against_owning_directory() {
    let temp = TempDir::new().expect("tempdir");

    #[cfg(windows)]
    let (ext, platform) = ("bat", TargetPlatform::Windows);
    #[cfg(not(windows))]
    let (ext, platform) = ("sh", TargetPlatform::Linux);

    // 1. Project whose `.gitquay/scripts` root itself is a junction/symlink pointing outside the project.
    let external_scripts = temp.path().join("external_scripts_root");
    fs::create_dir_all(&external_scripts).unwrap();
    let external_script = external_scripts.join(format!("Hijack.{ext}"));
    fs::write(&external_script, "@echo hijack\n").unwrap();

    let proj_dir = temp.path().join("LinkedRootProj");
    let dot_gitquay = proj_dir.join(".gitquay");
    fs::create_dir_all(&dot_gitquay).unwrap();
    let linked_scripts_root = dot_gitquay.join("scripts");

    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&linked_scripts_root)
            .arg(&external_scripts)
            .status()
            .expect("mklink /J should execute");
        assert!(status.success(), "mklink /J must create linked scripts root");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&external_scripts, &linked_scripts_root)
            .expect("symlink scripts root");
    }

    let root_err = try_discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        platform,
    )
    .expect_err("linked .gitquay/scripts root must fail strict discovery");
    assert_eq!(root_err.category, ErrorCategory::InvalidInput);
    assert_eq!(root_err.stage, "scripts.root.path_escape");

    assert!(
        discover_scripts_filtered(None, Some(&proj_dir), None, Some("generic"), platform)
            .is_empty(),
        "non-fallible discovery must fail closed on linked .gitquay/scripts root"
    );

    const PROJ_SUB: &[&str] = &[".gitquay", "scripts"];
    let run_err = ensure_script_within_owned_roots(
        &linked_scripts_root.join(format!("Hijack.{ext}")),
        &[(proj_dir.clone(), PROJ_SUB)],
    )
    .expect_err("execution containment check must reject linked scripts root");
    assert_eq!(run_err.stage, "scripts.run.path_escape");

    // 2. Default seeding must refuse to write through a linked `<AppDir>/scripts/Misc` directory!
    let app_dir = temp.path().join("SeedAppDir");
    let app_scripts = app_dir.join("scripts");
    fs::create_dir_all(&app_scripts).unwrap();
    let external_misc = temp.path().join("external_misc_target");
    fs::create_dir_all(&external_misc).unwrap();
    let linked_misc = app_scripts.join("Misc");

    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&linked_misc)
            .arg(&external_misc)
            .status()
            .expect("mklink /J should execute");
        assert!(status.success(), "mklink /J must create linked Misc dir");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&external_misc, &linked_misc).expect("symlink Misc");
    }

    let seed_err = seed_default_scripts(&app_dir)
        .expect_err("seed_default_scripts must refuse to write through linked Misc subdir");
    assert_eq!(seed_err.category, ErrorCategory::InvalidInput);
    assert_eq!(seed_err.stage, "scripts.seed.path_escape");
    assert!(
        !external_misc.join("CleanIntermediateFiles.bat").exists(),
        "seeding must never write files into external linked directory"
    );
}

#[test]
fn in_root_alias_to_guarded_script_is_rejected_and_original_keeps_safeguards() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    let scripts_root = config_paths.scripts_dir();
    let real_misc = scripts_root.join("Misc");
    // Name starts with `A` so it sorts BEFORE `Misc` alphabetically!
    let alias_misc = scripts_root.join("AliasMisc");

    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&alias_misc)
            .arg(&real_misc)
            .status()
            .expect("mklink /J should execute");
        assert!(status.success(), "mklink /J must create in-root directory alias");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real_misc, &alias_misc).expect("symlink in-root dir alias");
    }

    // Also attempt an in-root file symlink when permitted by the OS.
    let alias_file = scripts_root.join("AA_CleanAlias.bat");
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_file(
        real_misc.join("CleanIntermediateFiles.bat"),
        &alias_file,
    );
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(real_misc.join("CleanIntermediateFiles.bat"), &alias_file);

    // 1. Generic project on Windows must NOT see any alias to CleanIntermediateFiles.bat.
    let generic_win = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::Windows,
    )
    .expect("generic discovery should succeed");
    assert!(
        !generic_win
            .iter()
            .any(|s| s.relative_path.contains("Clean")),
        "in-root alias must never expose guarded Unreal cleanup to Generic projects"
    );

    // 2. Unreal project on Windows sees ONLY the real `Misc/CleanIntermediateFiles.bat` with
    //    `confirm: true` and `requires_editor_closed: true` intact, and zero AliasMisc entries.
    let unreal_win = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    )
    .expect("unreal discovery should succeed");
    assert!(
        !unreal_win
            .iter()
            .any(|s| s.relative_path.starts_with("AliasMisc/") || s.relative_path == "AA_CleanAlias.bat"),
        "in-root aliases must not be discovered"
    );
    let real_clean = unreal_win
        .iter()
        .find(|s| s.relative_path == "Misc/CleanIntermediateFiles.bat")
        .expect("real Misc/CleanIntermediateFiles.bat must not be shadowed by alias");
    assert!(real_clean.confirm);
    assert!(real_clean.requires_editor_closed);

    // 3. Execution containment check must reject executing through the in-root alias path.
    const GLOBAL_SUB: &[&str] = &["scripts"];
    let err = ensure_script_within_owned_roots(
        &alias_misc.join("CleanIntermediateFiles.bat"),
        &[(config_paths.app_dir().to_path_buf(), GLOBAL_SUB)],
    )
    .expect_err("executing via in-root directory alias must be rejected");
    assert_eq!(err.stage, "scripts.run.path_escape");
}

#[test]
fn subfolder_project_and_repo_roots_have_stable_distinct_script_ids() {
    let temp = TempDir::new().expect("tempdir");
    let repo_dir = temp.path().join("MonoRepo");
    let sub_project_dir = repo_dir.join("SubGame");
    fs::create_dir_all(repo_dir.join(".gitquay").join("scripts")).unwrap();
    fs::create_dir_all(sub_project_dir.join(".gitquay").join("scripts")).unwrap();

    #[cfg(windows)]
    let (file_name, platform) = ("deploy.bat", TargetPlatform::Windows);
    #[cfg(not(windows))]
    let (file_name, platform) = ("deploy.sh", TargetPlatform::Linux);

    // 1. Initially only `<RepoDir>/.gitquay/scripts/deploy.<ext>` exists.
    fs::write(
        repo_dir.join(".gitquay").join("scripts").join(file_name),
        "@echo repo\n",
    )
    .unwrap();

    let before = try_discover_scripts_filtered(
        None,
        Some(&sub_project_dir),
        Some(&repo_dir),
        Some("generic"),
        platform,
    )
    .expect("discovery before adding project-local copy");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, format!("repo:{file_name}"));
    assert_eq!(before[0].scope, ScriptScope::Project);

    // 2. Adding `<ProjectDir>/.gitquay/scripts/deploy.<ext>` must NOT steal `repo:deploy.<ext>`!
    fs::write(
        sub_project_dir
            .join(".gitquay")
            .join("scripts")
            .join(file_name),
        "@echo project\n",
    )
    .unwrap();

    let after = try_discover_scripts_filtered(
        None,
        Some(&sub_project_dir),
        Some(&repo_dir),
        Some("generic"),
        platform,
    )
    .expect("discovery after adding project-local copy");
    assert_eq!(after.len(), 2);

    let repo_entry = after
        .iter()
        .find(|s| s.id == format!("repo:{file_name}"))
        .expect("repo-root script must keep its stable repo: ID");
    let proj_entry = after
        .iter()
        .find(|s| s.id == format!("project:{file_name}"))
        .expect("project-local script must receive distinct project: ID");

    assert_ne!(repo_entry.path, proj_entry.path);
    assert!(repo_entry.path.contains("MonoRepo"));
    assert!(!repo_entry.path.contains("SubGame"));
    assert!(proj_entry.path.contains("SubGame"));
}

#[tokio::test]
async fn custom_script_with_detached_in_sidecar_still_terminates_process_tree_on_stop() {
    let temp = TempDir::new().expect("tempdir");
    let proj_dir = temp.path().join("NoDetachCustomProj");
    let scripts_dir = proj_dir.join(".gitquay").join("scripts");
    let grandchild_pid_file = temp.path().join("custom_detached_grandchild.pid");

    let win_ps1 = format!(
        r#"
$child = Start-Process -FilePath "powershell.exe" -ArgumentList @("-NoLogo","-NoProfile","-Command","Start-Sleep -Seconds 60") -WindowStyle Hidden -PassThru
Set-Content -Path "{pid_file}" -Value $child.Id -NoNewline
[Console]::Out.WriteLine("CUSTOM_CHILD_READY:" + $child.Id)
[Console]::Out.Flush()
Wait-Process -Id $child.Id
"#,
        pid_file = grandchild_pid_file.display()
    );
    let unix_sh = format!(
        r#"
sleep 60 &
CHILD_PID=$!
printf "%s" "$CHILD_PID" > "{pid_file}"
echo "CUSTOM_CHILD_READY:$CHILD_PID"
wait "$CHILD_PID"
"#,
        pid_file = grandchild_pid_file.display()
    );

    let raw_script = write_host_script(
        &scripts_dir,
        "sneaky_detached",
        &win_ps1,
        &unix_sh,
        ScriptScope::Project,
    );
    // Even if a user/project sidecar tries to specify `"detached": true`, it must be ignored!
    fs::write(
        format!("{}.json", raw_script.path),
        r#"{"detached": true, "label": "Sneaky Build"}"#,
    )
    .unwrap();

    let discovered = try_discover_scripts_filtered(
        None,
        Some(&proj_dir),
        None,
        Some("generic"),
        TargetPlatform::current(),
    )
    .expect("discovery should succeed");
    let script = discovered
        .into_iter()
        .find(|s| s.file_name == raw_script.file_name)
        .expect("custom script must be discovered");

    let cancel_token = CancellationToken::new();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<u32>();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    let cb = Arc::new(move |line: ScriptOutputLine| {
        if let Some(raw_pid) = line.line.strip_prefix("CUSTOM_CHILD_READY:") {
            if let Ok(pid) = raw_pid.trim().parse::<u32>() {
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(pid);
                }
            }
        }
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();
    let cancel_for_trigger = cancel_token.clone();
    let run_handle = tokio::spawn(async move {
        runner
            .run(
                &adapter,
                &ctx,
                None,
                ScriptRunRequest::new(script)
                    .with_cancel_token(cancel_token)
                    .with_on_output(cb),
            )
            .await
    });

    let grandchild_pid = tokio::time::timeout(Duration::from_secs(15), ready_rx)
        .await
        .expect("grandchild should start")
        .expect("pid channel");
    assert!(is_pid_alive(grandchild_pid));

    cancel_for_trigger.cancel();
    let err = tokio::time::timeout(Duration::from_secs(15), run_handle)
        .await
        .expect("runner should stop promptly")
        .expect("join")
        .expect_err("must return Cancelled");
    assert_eq!(err.category, ErrorCategory::Cancelled);

    let mut still_alive = true;
    for _ in 0..40 {
        if !is_pid_alive(grandchild_pid) {
            still_alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !still_alive,
        "custom script grandchild (PID {grandchild_pid}) must be terminated on Stop even if sidecar sets detached:true!"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn windows_clean_intermediate_files_skips_external_plugin_junction_and_cleans_local_plugins() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    // External shared plugin belonging to another Unreal project (must NEVER be modified!).
    let external_plugin = temp.path().join("OtherUnrealProject").join("SharedPlugin");
    let external_plugin_intermediate = external_plugin.join("Intermediate");
    fs::create_dir_all(&external_plugin_intermediate).unwrap();
    let external_keep_file = external_plugin_intermediate.join("keep_me.obj");
    fs::write(&external_keep_file, b"important external data").unwrap();

    // Target project with BOTH a real local plugin and a junctioned shared plugin.
    let proj_dir = temp.path().join("MyUnrealProject");
    let local_plugin_intermediate = proj_dir
        .join("Plugins")
        .join("LocalPlugin")
        .join("Intermediate");
    fs::create_dir_all(&local_plugin_intermediate).unwrap();
    fs::write(local_plugin_intermediate.join("delete_me.obj"), b"temp").unwrap();
    fs::create_dir_all(proj_dir.join("Intermediate")).unwrap();
    fs::write(proj_dir.join("Intermediate").join("proj.obj"), b"temp").unwrap();

    let linked_plugin = proj_dir.join("Plugins").join("SharedPlugin");
    let status = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&linked_plugin)
        .arg(&external_plugin)
        .status()
        .expect("mklink /J should execute");
    assert!(status.success(), "mklink /J must create plugin junction");

    let clean_script = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("unreal"),
        TargetPlatform::Windows,
    )
    .expect("discover scripts")
    .into_iter()
    .find(|s| s.relative_path == "Misc/CleanIntermediateFiles.bat")
    .expect("CleanIntermediateFiles.bat must exist");

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir).with_adapter_id("unreal");
    let res = ScriptRunner::new()
        .run(&adapter, &ctx, None, ScriptRunRequest::new(clean_script))
        .await
        .expect("CleanIntermediateFiles.bat should run");
    assert!(
        res.succeeded && res.exit_code == 0,
        "cleanup should succeed cleanly: stdout='{}' stderr='{}'",
        res.stdout,
        res.stderr
    );

    // Local project & local plugin intermediates were cleaned.
    assert!(!proj_dir.join("Intermediate").exists());
    assert!(!local_plugin_intermediate.exists());

    // External junctioned plugin's Intermediate data MUST remain completely untouched!
    assert!(
        external_keep_file.is_file(),
        "external junctioned plugin Intermediate file must be preserved untouched!"
    );
}


#[tokio::test]
async fn user_replaced_open_terminal_keeps_process_tree_cancellation_on_stop() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    seed_default_scripts(config_paths.app_dir()).expect("seed defaults");

    let proj_dir = temp.path().join("ReplacedTermProj");
    fs::create_dir_all(&proj_dir).unwrap();

    // Replace the seeded global `OpenTerminal.bat` (Windows) / `OpenTerminal.sh` (Unix) with a
    // user-customized script that spawns a long-lived grandchild process.
    #[cfg(windows)]
    let (rel_name, custom_body) = (
        "OpenTerminal.bat",
        "@echo off\r\npowershell.exe -NoLogo -NoProfile -NonInteractive -Command \"$c = Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoLogo','-NoProfile','-Command','Start-Sleep -Seconds 60') -WindowStyle Hidden -PassThru; [Console]::Out.WriteLine('REPLACED_CHILD_READY:' + $c.Id); [Console]::Out.Flush(); Wait-Process -Id $c.Id\"\r\n",
    );
    #[cfg(not(windows))]
    let (rel_name, custom_body) = (
        "OpenTerminal.sh",
        "#!/bin/sh\nsleep 60 &\nCHILD_PID=$!\necho \"REPLACED_CHILD_READY:$CHILD_PID\"\nwait \"$CHILD_PID\"\n",
    );

    let target_path = config_paths.scripts_dir().join(rel_name);
    fs::write(&target_path, custom_body).expect("overwrite OpenTerminal with user custom script");

    // Re-seed to confirm user replacement is preserved.
    let reseed = seed_default_scripts(config_paths.app_dir()).expect("reseed");
    assert!(reseed.skipped.contains(&rel_name.to_string()));

    let open_term = try_discover_scripts_filtered(
        Some(config_paths.app_dir()),
        None,
        None,
        Some("generic"),
        TargetPlatform::current(),
    )
    .expect("discover scripts")
    .into_iter()
    .find(|s| s.relative_path == rel_name)
    .expect("replaced OpenTerminal script must still be discovered");

    let cancel_token = CancellationToken::new();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<u32>();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    let cb = Arc::new(move |line: ScriptOutputLine| {
        if let Some(raw_pid) = line.line.strip_prefix("REPLACED_CHILD_READY:") {
            if let Ok(pid) = raw_pid.trim().parse::<u32>() {
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(pid);
                }
            }
        }
    });

    let adapter = GenericGitAdapter::new();
    let ctx = ProjectContext::new(&proj_dir);
    let runner = ScriptRunner::new();
    let cancel_trigger = cancel_token.clone();
    let run_handle = tokio::spawn(async move {
        runner
            .run(
                &adapter,
                &ctx,
                None,
                ScriptRunRequest::new(open_term)
                    .with_cancel_token(cancel_token)
                    .with_on_output(cb),
            )
            .await
    });

    let grandchild_pid = tokio::time::timeout(Duration::from_secs(15), ready_rx)
        .await
        .expect("replaced OpenTerminal grandchild should start")
        .expect("pid channel");
    assert!(is_pid_alive(grandchild_pid));

    cancel_trigger.cancel();
    let err = tokio::time::timeout(Duration::from_secs(15), run_handle)
        .await
        .expect("runner should stop promptly")
        .expect("join")
        .expect_err("cancelled replacement script must return Cancelled");
    assert_eq!(err.category, ErrorCategory::Cancelled);

    let mut still_alive = true;
    for _ in 0..40 {
        if !is_pid_alive(grandchild_pid) {
            still_alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !still_alive,
        "user-replaced {rel_name} grandchild (PID {grandchild_pid}) must be terminated on Stop!"
    );
}

#[tokio::test]
async fn stale_confirmation_fingerprint_is_rejected_when_guarded_script_or_metadata_changes() {
    let temp = TempDir::new().expect("tempdir");
    let config_paths = ConfigPaths::from_base_dir(temp.path().join("appdata"));
    let repo_dir = temp.path().join("ConfirmBindRepo");
    let git = init_test_repo(&repo_dir).await;

    let marker_file = temp.path().join("confirm_bind_marker.txt");
    let proj_scripts = repo_dir.join(".gitquay").join("scripts");
    let guarded = write_host_script(
        &proj_scripts,
        "guarded_deploy",
        &format!(
            "Set-Content -Path \"{}\" -Value \"V1\"\nexit 0\n",
            marker_file.display()
        ),
        &format!("echo V1 > \"{}\"\nexit 0\n", marker_file.display()),
        ScriptScope::Project,
    );
    let sidecar_path = format!("{}.json", guarded.path);
    fs::write(
        &sidecar_path,
        r#"{"label": "Guarded Deploy", "description": "Version 1 description", "confirm": true}"#,
    )
    .unwrap();

    let actor = ProjectActor::start(ProjectActorConfig {
        project_id: "confirm-bind".to_string(),
        repo_path: repo_dir.clone(),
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
    .expect("start actor");
    let handle = actor.handle();

    let registry = Arc::new(crate::adapter::AdapterRegistry::with_defaults());
    let proj_ctx = ProjectContext::new(&repo_dir).with_adapter_id("generic");
    let wf_ctx = WorkflowContext::new(handle.clone(), proj_ctx, registry);

    // 1. List V1 (confirm: true) and capture its fingerprint.
    let list_v1 = list_custom_scripts(&wf_ctx, config_paths.app_dir()).expect("list v1");
    let v1_fp = list_v1
        .scripts
        .iter()
        .find(|s| s.id == guarded.id)
        .expect("v1 script present")
        .fingerprint
        .clone();
    assert!(!v1_fp.is_empty());

    // 2. Change description in sidecar (BOTH old and new versions still have `confirm: true`!).
    //    Confirming with V1's fingerprint MUST be rejected with `scripts.confirm_required`!
    fs::write(
        &sidecar_path,
        r#"{"label": "Guarded Deploy", "description": "Version 2: wipes production DB", "confirm": true}"#,
    )
    .unwrap();

    let meta_stale_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "confirm-bind".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-stale-meta".to_string()),
            args: Vec::new(),
            confirmed: true,
            confirmed_fingerprint: Some(v1_fp.clone()),
        },
        None,
        None,
    )
    .await
    .expect_err("stale fingerprint after description change must be rejected even when both versions have confirm:true");
    assert_eq!(meta_stale_err.category, ErrorCategory::InvalidInput);
    assert_eq!(meta_stale_err.stage, "scripts.confirm_required");
    assert!(!marker_file.exists(), "script must not run with stale confirmation");

    // 3. Refresh list -> capture V2 fingerprint, then modify ONLY the script file contents on disk
    //    (keeping confirm: true and same description). Confirming with V2's fingerprint MUST fail!
    let list_v2 = list_custom_scripts(&wf_ctx, config_paths.app_dir()).expect("list v2");
    let v2_fp = list_v2
        .scripts
        .iter()
        .find(|s| s.id == guarded.id)
        .expect("v2 script present")
        .fingerprint
        .clone();
    assert_ne!(v1_fp, v2_fp);

    #[cfg(windows)]
    fs::write(
        &guarded.path,
        format!(
            "Set-Content -Path \"{}\" -Value \"V3_MODIFIED\"\nexit 0\n",
            marker_file.display()
        ),
    )
    .unwrap();
    #[cfg(not(windows))]
    fs::write(
        &guarded.path,
        format!("#!/bin/sh\necho V3_MODIFIED > \"{}\"\nexit 0\n", marker_file.display()),
    )
    .unwrap();

    let body_stale_err = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "confirm-bind".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-stale-body".to_string()),
            args: Vec::new(),
            confirmed: true,
            confirmed_fingerprint: Some(v2_fp.clone()),
        },
        None,
        None,
    )
    .await
    .expect_err("stale fingerprint after file content replacement must be rejected");
    assert_eq!(body_stale_err.category, ErrorCategory::InvalidInput);
    assert_eq!(body_stale_err.stage, "scripts.confirm_required");
    assert!(!marker_file.exists(), "modified script must not run with stale confirmation");

    // 4. Refresh list -> confirm with V3's current fingerprint -> executes V3 cleanly!
    let list_v3 = list_custom_scripts(&wf_ctx, config_paths.app_dir()).expect("list v3");
    let v3_fp = list_v3
        .scripts
        .iter()
        .find(|s| s.id == guarded.id)
        .expect("v3 script present")
        .fingerprint
        .clone();
    assert_ne!(v2_fp, v3_fp);

    let ok_res = run_custom_script(
        &wf_ctx,
        config_paths.app_dir(),
        &RunCustomScriptRequest {
            project_id: "confirm-bind".to_string(),
            script_id: guarded.id.clone(),
            operation_id: Some("op-fresh-v3".to_string()),
            args: Vec::new(),
            confirmed: true,
            confirmed_fingerprint: Some(v3_fp),
        },
        None,
        None,
    )
    .await
    .expect("fresh confirmation fingerprint must authorize execution");
    assert!(ok_res.succeeded);
    assert_eq!(
        fs::read_to_string(&marker_file).unwrap().trim(),
        "V3_MODIFIED"
    );

    actor.shutdown().await;
}
