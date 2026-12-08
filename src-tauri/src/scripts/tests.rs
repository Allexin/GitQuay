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
    build_script_env, build_script_invocation, discover_scripts, discover_scripts_for_context,
    discover_scripts_for_platform, ScriptDescriptor, ScriptKind, ScriptOutputLine,
    ScriptOutputStream, ScriptRunRequest, ScriptRunner, ScriptScope,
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
            file_name,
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
            file_name,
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
