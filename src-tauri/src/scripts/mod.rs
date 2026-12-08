//! Custom Script discovery and execution runner (`docs/SPECIFICATION.md` §2.3).
//!
//! Features:
//! - Discovers global scripts in `<AppDir>/scripts/` and project scripts in
//!   `<ProjectDir>/.gitquay/scripts/` (`.bat`, `.cmd`, `.ps1` on Windows; `.sh` on macOS/Linux).
//! - Injects standardized `GITQUAY_*` environment variables (`GITQUAY_REPO_PATH`,
//!   `GITQUAY_PROJECT_PATH`, `GITQUAY_PROJECT_FILE`, `GITQUAY_PROJECT_NAME`, `GITQUAY_GIT_EXE`)
//!   alongside all adapter-provided variables (e.g. `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`,
//!   `GITQUAY_UBT_EXE`, and `GITQUAY_UBT_ASSEMBLY` for managed `.NET`/`Mono` UBT fallbacks).
//! - Streams `stdout` and `stderr` lines live via [`ScriptOutputCallback`] with strictly
//!   monotonic sequence numbers.
//! - Terminates the **entire** child process tree on Stop/cancellation or future drop via
//!   [`ProcessTreeGuard`] (Windows Job Objects `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` /
//!   `TerminateJobObject`; Unix process groups `setpgid` + `SIGTERM`/`SIGKILL`).
//! - Integrates cleanly with [`ProjectHandle`] on the Exclusive Mutation Lane
//!   ([`MutationOperation::Script`]).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use crate::adapter::{EngineAdapter, ProjectContext};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, TargetPlatform};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::project::{MutationContentionPolicy, MutationOperation, ProjectHandle};

#[cfg(test)]
mod tests;

/// Subdirectory under `<AppDir>` containing global custom scripts.
pub const GLOBAL_SCRIPTS_SUBDIR: &str = "scripts";

/// Relative directory under `<ProjectDir>` containing project-scoped custom scripts.
pub const PROJECT_SCRIPTS_RELATIVE_DIR: &str = ".gitquay/scripts";

/// Maximum bytes read into a single emitted line before splitting to avoid unbounded memory growth.
const MAX_STREAM_LINE_BYTES: usize = 64 * 1024;

/// Maximum bytes retained in [`ScriptRunResult::stdout`] / [`ScriptRunResult::stderr`].
const MAX_CAPTURED_OUTPUT_BYTES: usize = 512 * 1024;

/// Monotonic generator for script execution run IDs.
static NEXT_SCRIPT_RUN_ID: AtomicU64 = AtomicU64::new(1);

/// Scope where a custom script was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScriptScope {
    /// Discovered in `<ProjectDir>/.gitquay/scripts/`.
    Project,
    /// Discovered in `<AppDir>/scripts/`.
    Global,
}

impl ScriptScope {
    fn id_prefix(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
        }
    }
}

/// Script runtime kind determined from the script's file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScriptKind {
    /// Windows batch script (`.bat`, `.cmd`).
    Batch,
    /// Windows PowerShell script (`.ps1`).
    PowerShell,
    /// POSIX / Unix shell script (`.sh`).
    Shell,
}

impl ScriptKind {
    /// Classifies a file path into a supported [`ScriptKind`] for `platform`.
    pub fn from_path_for_platform(path: &Path, platform: TargetPlatform) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match platform {
            TargetPlatform::Windows => {
                if ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd") {
                    Some(Self::Batch)
                } else if ext.eq_ignore_ascii_case("ps1") {
                    Some(Self::PowerShell)
                } else {
                    None
                }
            }
            TargetPlatform::MacOs | TargetPlatform::Linux => {
                if ext.eq_ignore_ascii_case("sh") {
                    Some(Self::Shell)
                } else {
                    None
                }
            }
        }
    }

    /// Classifies a file path into a supported [`ScriptKind`] for the current host OS.
    pub fn from_path(path: &Path) -> Option<Self> {
        Self::from_path_for_platform(path, TargetPlatform::current())
    }
}

/// Metadata describing a discovered custom script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDescriptor {
    /// Stable unique identifier within the discovered list (e.g. `"project:build.ps1"`).
    pub id: String,
    /// Human-readable script display name derived from the filename stem.
    pub name: String,
    /// Script filename including extension (e.g. `"build.ps1"`).
    pub file_name: String,
    /// Full filesystem path to the script.
    pub path: String,
    /// Whether the script is project-scoped or global.
    pub scope: ScriptScope,
    /// Interpreter kind for this script.
    pub kind: ScriptKind,
}

/// Output stream origin for a streamed script line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ScriptOutputStream {
    Stdout,
    Stderr,
}

/// Single live output line streamed from a running custom script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputLine {
    pub run_id: String,
    pub script_id: String,
    pub stream: ScriptOutputStream,
    pub line: String,
    /// Monotonically increasing sequence number across both `stdout` and `stderr` for this run.
    pub sequence: u64,
}

/// Callback invoked live whenever a script writes a line to `stdout` or `stderr`.
pub type ScriptOutputCallback = Arc<dyn Fn(ScriptOutputLine) + Send + Sync>;

/// Parameters for executing a single custom script via [`ScriptRunner`].
#[derive(Clone)]
pub struct ScriptRunRequest {
    pub script: ScriptDescriptor,
    pub args: Vec<String>,
    /// Optional working directory override (defaults to `project.project_path`, falling back to `project.repo_path`).
    pub working_dir: Option<PathBuf>,
    /// Optional additional environment variables (never override standardized `GITQUAY_*` variables).
    pub extra_env: HashMap<String, String>,
    /// Optional cancellation token; cancelling terminates the entire child process tree.
    pub cancel_token: Option<CancellationToken>,
    /// Optional live output callback invoked per `stdout`/`stderr` line as it arrives.
    pub on_output: Option<ScriptOutputCallback>,
}

impl ScriptRunRequest {
    /// Creates a new [`ScriptRunRequest`] for `script` with default options.
    pub fn new(script: ScriptDescriptor) -> Self {
        Self {
            script,
            args: Vec::new(),
            working_dir: None,
            extra_env: HashMap::new(),
            cancel_token: None,
            on_output: None,
        }
    }

    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.insert(key.into(), value.into());
        self
    }

    pub fn with_cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    pub fn with_on_output(mut self, callback: ScriptOutputCallback) -> Self {
        self.on_output = Some(callback);
        self
    }
}

/// Completed execution result returned by [`ScriptRunner::run`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptRunResult {
    pub run_id: String,
    pub script_id: String,
    pub exit_code: i32,
    pub succeeded: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

impl ScriptRunResult {
    /// Converts a non-zero exit result into a structured [`AppError`] (returns `None` if `succeeded`).
    pub fn to_error(&self, script: &ScriptDescriptor) -> Option<AppError> {
        if self.succeeded {
            return None;
        }
        let mut details = TechnicalDetails::new()
            .with_command(&script.path)
            .with_exit_code(self.exit_code)
            .with_file_path(&script.path);
        if !self.stdout.trim().is_empty() {
            details = details.with_stdout(&self.stdout);
        }
        if !self.stderr.trim().is_empty() {
            details = details.with_stderr(&self.stderr);
        }
        Some(AppError::new(
            ErrorCategory::Platform,
            "scripts.run",
            "Custom Script Failed",
            format!(
                "Custom script '{}' exited with code {}.",
                script.name, self.exit_code
            ),
            details,
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ))
    }
}

/// Discovers global scripts in `<app_dir>/scripts/` and project scripts in
/// `<project_dir>/.gitquay/scripts/` for the current host OS.
pub fn discover_scripts(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
) -> Vec<ScriptDescriptor> {
    discover_scripts_for_platform(app_dir, project_dir, None, TargetPlatform::current())
}

/// Discovers global and project scripts for a [`ProjectContext`] on the current host OS.
///
/// Scans `<app_dir>/scripts/`, `<project.project_path>/.gitquay/scripts/`, and (when the project
/// lives in a repository subfolder) `<project.repo_path>/.gitquay/scripts/`, deduplicated by path.
pub fn discover_scripts_for_context(
    app_dir: Option<&Path>,
    project: &ProjectContext,
) -> Vec<ScriptDescriptor> {
    discover_scripts_for_platform(
        app_dir,
        Some(&project.project_path),
        Some(&project.repo_path),
        TargetPlatform::current(),
    )
}

/// Cross-platform script discovery parameterized by [`TargetPlatform`] for deterministic testing.
pub fn discover_scripts_for_platform(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
    repo_dir: Option<&Path>,
    platform: TargetPlatform,
) -> Vec<ScriptDescriptor> {
    let mut results = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    // 1. Project scripts: `<ProjectDir>/.gitquay/scripts/` (plus `<RepoDir>/.gitquay/scripts/` if distinct).
    if let Some(proj) = project_dir {
        let dir = proj.join(".gitquay").join("scripts");
        collect_scripts_in_dir(
            &dir,
            ScriptScope::Project,
            platform,
            &mut seen_paths,
            &mut seen_ids,
            &mut results,
        );
    }
    if let Some(repo) = repo_dir {
        let dir = repo.join(".gitquay").join("scripts");
        collect_scripts_in_dir(
            &dir,
            ScriptScope::Project,
            platform,
            &mut seen_paths,
            &mut seen_ids,
            &mut results,
        );
    }

    // 2. Global scripts: `<AppDir>/scripts/`.
    if let Some(app) = app_dir {
        let dir = app.join(GLOBAL_SCRIPTS_SUBDIR);
        collect_scripts_in_dir(
            &dir,
            ScriptScope::Global,
            platform,
            &mut seen_paths,
            &mut seen_ids,
            &mut results,
        );
    }

    results.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| {
                a.file_name
                    .to_ascii_lowercase()
                    .cmp(&b.file_name.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    results
}

fn collect_scripts_in_dir(
    dir: &Path,
    scope: ScriptScope,
    platform: TargetPlatform,
    seen_paths: &mut HashSet<String>,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<ScriptDescriptor>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();

    for path in files {
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Skip hidden dotfiles (e.g., `.DS_Store`, `.swap.sh`).
        if file_name.starts_with('.') {
            continue;
        }
        let Some(kind) = ScriptKind::from_path_for_platform(&path, platform) else {
            continue;
        };

        let dedup_key = canonical_path_key(&path);
        if !seen_paths.insert(dedup_key) {
            continue;
        }

        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(file_name)
            .to_string();

        let base_id = format!("{}:{file_name}", scope.id_prefix());
        let id = if seen_ids.insert(base_id.clone()) {
            base_id
        } else {
            let mut suffix = 2usize;
            loop {
                let candidate = format!("{}:{file_name}#{suffix}", scope.id_prefix());
                if seen_ids.insert(candidate.clone()) {
                    break candidate;
                }
                suffix += 1;
            }
        };

        out.push(ScriptDescriptor {
            id,
            name,
            file_name: file_name.to_string(),
            path: path.display().to_string(),
            scope,
            kind,
        });
    }
}

fn canonical_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.display().to_string();
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

/// Builds the complete standardized environment variable map for executing a custom script:
///
/// 1. Caller-supplied `extra_env` (applied first so standardized `GITQUAY_*` keys take precedence).
/// 2. Adapter-provided variables from [`EngineAdapter::script_env`] (including `GITQUAY_ADAPTER_ID`,
///    `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`, `GITQUAY_UBT_EXE`, `GITQUAY_UBT_ASSEMBLY`,
///    `GITQUAY_UBT_DLL`, `GITQUAY_DOTNET_EXE`, `GITQUAY_MONO_EXE`, `GITQUAY_ENGINE_ASSOCIATION`).
/// 3. Guaranteed core variables: `GITQUAY_REPO_PATH`, `GITQUAY_PROJECT_PATH`,
///    `GITQUAY_PROJECT_NAME`, `GITQUAY_PROJECT_FILE` (when present), and `GITQUAY_GIT_EXE`
///    (when provided).
pub fn build_script_env(
    adapter: &dyn EngineAdapter,
    project: &ProjectContext,
    git_exe: Option<&Path>,
    extra_env: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut env = extra_env.clone();

    // Merge adapter-provided variables first.
    for (k, v) in adapter.script_env(project) {
        env.insert(k, v);
    }

    // Guarantee baseline standardized variables are always set even for minimal/mock adapters.
    env.entry("GITQUAY_ADAPTER_ID".to_string())
        .or_insert_with(|| adapter.id().to_string());
    env.insert(
        "GITQUAY_REPO_PATH".to_string(),
        project.repo_path.display().to_string(),
    );
    env.insert(
        "GITQUAY_PROJECT_PATH".to_string(),
        project.project_path.display().to_string(),
    );
    env.insert(
        "GITQUAY_PROJECT_NAME".to_string(),
        project.project_name.clone(),
    );
    if !env.contains_key("GITQUAY_PROJECT_FILE") {
        if let Some(ref project_file) = project.project_file {
            env.insert(
                "GITQUAY_PROJECT_FILE".to_string(),
                project_file.display().to_string(),
            );
        }
    }
    if let Some(git) = git_exe {
        env.insert("GITQUAY_GIT_EXE".to_string(), git.display().to_string());
    }

    env
}

/// Internal environment variable carrying the Windows batch script path for `cmd.exe /S /C`.
const INTERNAL_BATCH_SCRIPT_ENV: &str = "__GITQUAY_BATCH_SCRIPT__";

/// Prefix for internal environment variables carrying literal Windows batch arguments.
const INTERNAL_BATCH_ARG_ENV_PREFIX: &str = "__GITQUAY_BATCH_ARG_";

/// Resolved OS interpreter invocation `(program, args)` for executing a custom script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Optional raw trailing command-line argument passed via `CommandExt::raw_arg` on Windows
    /// (used for `cmd.exe /D /V:OFF /S /C ""%__GITQUAY_BATCH_SCRIPT__%" ..."`).
    pub raw_tail_arg: Option<OsString>,
    /// Internal environment variables required by the launcher (applied after user/adapter env).
    pub internal_env: Vec<(String, String)>,
}

/// Validates that a Windows batch script path or argument does not contain characters that
/// cannot be safely represented inside double-quoted `cmd.exe` environment expansion.
fn validate_windows_batch_value(value: &str, label: &str, file_path: &str) -> Result<(), AppError> {
    if value.contains(['"', '\r', '\n', '\0']) {
        return Err(AppError::invalid_input(
            "scripts.validate",
            format!(
                "Windows batch scripts (.bat/.cmd) do not support {label} containing double quotes, newlines, or NUL characters."
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(file_path)));
    }
    Ok(())
}

/// Builds the OS-appropriate interpreter invocation `(program, args)` for `script`.
pub fn build_script_invocation(
    script: &ScriptDescriptor,
    extra_args: &[String],
    platform: TargetPlatform,
) -> Result<ScriptInvocation, AppError> {
    let script_path = PathBuf::from(&script.path);
    if !script_path.is_file() {
        return Err(AppError::io(
            "scripts.validate",
            format!("Custom script '{}' does not exist.", script_path.display()),
            Some(script.path.clone()),
        ));
    }

    let expected_kind = ScriptKind::from_path_for_platform(&script_path, platform).ok_or_else(|| {
        AppError::invalid_input(
            "scripts.validate",
            format!(
                "Custom script '{}' is not supported on platform '{}'.",
                script.file_name,
                platform.as_str()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(&script.path))
    })?;

    if expected_kind != script.kind {
        return Err(AppError::invalid_input(
            "scripts.validate",
            format!(
                "Custom script '{}' kind mismatch (expected {:?}, got {:?}).",
                script.file_name, expected_kind, script.kind
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(&script.path)));
    }

    let invocation = match expected_kind {
        ScriptKind::Batch => {
            // Pass the script path and every argument via dedicated internal environment variables
            // expanded once inside `"..."` under `cmd.exe /D /V:OFF /S /C ""...""`:
            // - `/D` disables AutoRun registry commands.
            // - `/V:OFF` disables delayed `!var!` expansion so `!` stays literal.
            // - `/S` strips strictly the single outermost quote pair.
            // - Single-pass `%VAR%` expansion inside `"..."` keeps cmd metacharacters
            //   (`&`, `|`, `<`, `>`, `(`, `)`, `^`, `%`, spaces) completely literal without
            //   ever executing secondary commands or expanding `%TEMP%` inside values.
            let script_str = script_path.to_str().ok_or_else(|| {
                AppError::invalid_input(
                    "scripts.validate",
                    format!(
                        "Custom script path '{}' contains non-UTF-8 characters.",
                        script_path.display()
                    ),
                )
            })?;
            validate_windows_batch_value(script_str, "a script path", &script.path)?;

            let mut internal_env = Vec::with_capacity(1 + extra_args.len());
            internal_env.push((INTERNAL_BATCH_SCRIPT_ENV.to_string(), script_str.to_string()));

            let mut cmd_inner = format!("\"%{INTERNAL_BATCH_SCRIPT_ENV}%\"");
            for (idx, arg) in extra_args.iter().enumerate() {
                validate_windows_batch_value(arg, "arguments", &script.path)?;
                let var_name = format!("{INTERNAL_BATCH_ARG_ENV_PREFIX}{idx}__");
                cmd_inner.push_str(&format!(" \"%{var_name}%\""));
                internal_env.push((var_name, arg.clone()));
            }
            let raw_cmd = format!("\"{cmd_inner}\"");

            ScriptInvocation {
                program: PathBuf::from("cmd.exe"),
                args: vec![
                    OsString::from("/D"),
                    OsString::from("/V:OFF"),
                    OsString::from("/S"),
                    OsString::from("/C"),
                ],
                raw_tail_arg: Some(OsString::from(raw_cmd)),
                internal_env,
            }
        }
        ScriptKind::PowerShell => {
            let mut args = Vec::with_capacity(7 + extra_args.len());
            args.push(OsString::from("-NoLogo"));
            args.push(OsString::from("-NoProfile"));
            args.push(OsString::from("-NonInteractive"));
            args.push(OsString::from("-ExecutionPolicy"));
            args.push(OsString::from("Bypass"));
            args.push(OsString::from("-File"));
            args.push(script_path.as_os_str().to_os_string());
            for a in extra_args {
                args.push(OsString::from(a));
            }
            ScriptInvocation {
                program: PathBuf::from("powershell.exe"),
                args,
                raw_tail_arg: None,
                internal_env: Vec::new(),
            }
        }
        ScriptKind::Shell => build_unix_shell_invocation(&script_path, extra_args),
    };

    Ok(invocation)
}

fn build_unix_shell_invocation(script_path: &Path, extra_args: &[String]) -> ScriptInvocation {
    let shebang = read_shebang(script_path);

    // On Unix, if the file is marked executable and specifies a `#!` shebang, invoke it directly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if shebang.is_some() {
            if let Ok(meta) = fs::metadata(script_path) {
                if meta.permissions().mode() & 0o111 != 0 {
                    return ScriptInvocation {
                        program: script_path.to_path_buf(),
                        args: extra_args.iter().map(OsString::from).collect(),
                        raw_tail_arg: None,
                        internal_env: Vec::new(),
                    };
                }
            }
        }
    }

    if let Some((interp, interp_arg)) = shebang {
        let mut args = Vec::with_capacity(2 + extra_args.len());
        if let Some(arg) = interp_arg {
            args.push(OsString::from(arg));
        }
        args.push(script_path.as_os_str().to_os_string());
        for a in extra_args {
            args.push(OsString::from(a));
        }
        return ScriptInvocation {
            program: PathBuf::from(interp),
            args,
            raw_tail_arg: None,
            internal_env: Vec::new(),
        };
    }

    let mut args = Vec::with_capacity(1 + extra_args.len());
    args.push(script_path.as_os_str().to_os_string());
    for a in extra_args {
        args.push(OsString::from(a));
    }
    ScriptInvocation {
        program: PathBuf::from("/bin/sh"),
        args,
        raw_tail_arg: None,
        internal_env: Vec::new(),
    }
}

/// Parses an optional `#!interpreter [optional-arg]` shebang from the first line of `script_path`.
fn read_shebang(script_path: &Path) -> Option<(String, Option<String>)> {
    let bytes = fs::read(script_path).ok()?;
    let first_line_end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let first_line = std::str::from_utf8(&bytes[..first_line_end]).ok()?;
    let rest = first_line
        .trim_start_matches('\u{feff}')
        .strip_prefix("#!")?
        .trim();
    if rest.is_empty() {
        return None;
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let interp = parts.next()?.trim();
    if interp.is_empty() {
        return None;
    }
    let arg = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some((interp.to_string(), arg))
}

/// Async custom script executor with live line streaming and full process-tree cancellation.
#[derive(Debug, Default, Clone, Copy)]
pub struct ScriptRunner;

impl ScriptRunner {
    /// Creates a new [`ScriptRunner`].
    pub const fn new() -> Self {
        Self
    }

    /// Runs a custom script with standardized `GITQUAY_*` environment injection, live `stdout`/`stderr`
    /// streaming, and full process-tree termination on cancellation or drop.
    pub async fn run(
        &self,
        adapter: &dyn EngineAdapter,
        project: &ProjectContext,
        git_exe: Option<&Path>,
        request: ScriptRunRequest,
    ) -> Result<ScriptRunResult, AppError> {
        let invocation = build_script_invocation(
            &request.script,
            &request.args,
            TargetPlatform::current(),
        )?;

        let run_id = format!(
            "script-run-{}",
            NEXT_SCRIPT_RUN_ID.fetch_add(1, Ordering::Relaxed)
        );
        let command_display = format_command_display(
            &invocation.program,
            &invocation.args,
            invocation.raw_tail_arg.as_deref(),
        );

        if let Some(ref token) = request.cancel_token {
            if token.is_cancelled() {
                return Err(script_cancelled_error(&request.script, &command_display));
            }
        }

        let working_dir = resolve_working_dir(request.working_dir.as_deref(), project)?;
        let env = build_script_env(adapter, project, git_exe, &request.extra_env);

        let mut cmd = Command::new(&invocation.program);
        cmd.args(&invocation.args);
        if let Some(ref raw_tail) = invocation.raw_tail_arg {
            #[cfg(windows)]
            cmd.raw_arg(raw_tail);
            #[cfg(not(windows))]
            cmd.arg(raw_tail);
        }
        cmd.current_dir(&working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &env {
            cmd.env(k, v);
        }
        // Apply launcher-internal env vars last so user/adapter env cannot collide with them.
        for (k, v) in &invocation.internal_env {
            cmd.env(k, v);
        }

        configure_command(&mut cmd, true);

        let started_at = Instant::now();
        let mut child = cmd.spawn().map_err(|err| {
            AppError::new(
                ErrorCategory::Io,
                "scripts.spawn",
                "Failed to Start Custom Script",
                format!(
                    "Could not launch custom script '{}' via '{}': {err}",
                    request.script.name,
                    invocation.program.display()
                ),
                TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_file_path(&request.script.path),
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            )
        })?;

        let tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|reason| {
            AppError::new(
                ErrorCategory::Platform,
                "scripts.spawn",
                "Failed to Initialize Script Process Guard",
                format!(
                    "Could not attach process-tree guard for custom script '{}': {reason}",
                    request.script.name
                ),
                TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_file_path(&request.script.path),
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            )
        })?;

        let stdout_pipe = child.stdout.take().ok_or_else(|| {
            AppError::internal("scripts.spawn", "Custom script stdout pipe was unavailable.")
        })?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| {
            AppError::internal("scripts.spawn", "Custom script stderr pipe was unavailable.")
        })?;

        let dispatcher = Arc::new(OutputDispatcher::new(request.on_output.clone()));

        let stdout_task = {
            let run_id = run_id.clone();
            let script_id = request.script.id.clone();
            let dispatcher = Arc::clone(&dispatcher);
            tokio::spawn(async move {
                stream_pipe_lines(
                    stdout_pipe,
                    run_id,
                    script_id,
                    ScriptOutputStream::Stdout,
                    dispatcher,
                )
                .await
            })
        };

        let stderr_task = {
            let run_id = run_id.clone();
            let script_id = request.script.id.clone();
            let dispatcher = Arc::clone(&dispatcher);
            tokio::spawn(async move {
                stream_pipe_lines(
                    stderr_pipe,
                    run_id,
                    script_id,
                    ScriptOutputStream::Stderr,
                    dispatcher,
                )
                .await
            })
        };

        let mut cleanup = ScriptCleanupGuard {
            dispatcher,
            tree_guard,
            stdout_task: Some(stdout_task),
            stderr_task: Some(stderr_task),
        };

        let cancel_token = request.cancel_token.clone();

        // Phase 1: Drain stdout and stderr concurrently BEFORE reaping `child` so Unix PGID
        // ownership stays valid while descendants may still hold pipe write-ends open.
        let (stdout, stderr) = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(script_cancelled_error(&request.script, &command_display));
                }
                res = cleanup.drain_pipes(&command_display, &request.script.path) => res?,
            }
        } else {
            cleanup
                .drain_pipes(&command_display, &request.script.path)
                .await?
        };

        // Phase 2: Reap the child process while still observing cancellation.
        let status = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(script_cancelled_error(&request.script, &command_display));
                }
                res = child.wait() => res.map_err(|err| {
                    AppError::io(
                        "scripts.wait",
                        format!("Failed waiting for custom script '{}': {err}", request.script.name),
                        Some(request.script.path.clone()),
                    )
                    .with_technical(TechnicalDetails::new().with_command(&command_display))
                })?
            }
        } else {
            child.wait().await.map_err(|err| {
                AppError::io(
                    "scripts.wait",
                    format!("Failed waiting for custom script '{}': {err}", request.script.name),
                    Some(request.script.path.clone()),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_display))
            })?
        };

        cleanup.disarm();

        let exit_code = status.code().unwrap_or(-1);
        let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(ScriptRunResult {
            run_id,
            script_id: request.script.id,
            exit_code,
            succeeded: status.success(),
            stdout,
            stderr,
            duration_ms,
        })
    }

    /// Executes a custom script on a [`ProjectHandle`]'s Exclusive Mutation Lane
    /// ([`MutationOperation::Script`]), automatically injecting `GITQUAY_GIT_EXE` from the
    /// project's [`crate::git::GitRunner`] and linking both the caller's cancellation token and
    /// the project actor's shutdown token.
    pub async fn run_on_project(
        &self,
        handle: &ProjectHandle,
        adapter: &dyn EngineAdapter,
        project: &ProjectContext,
        policy: MutationContentionPolicy,
        mut request: ScriptRunRequest,
    ) -> Result<ScriptRunResult, AppError> {
        let git_exe = handle.git_runner().executable().to_path_buf();
        let shutdown_token = handle.core().shutdown_token();

        let (linked_token, _forwarder) =
            link_cancellation_tokens(request.cancel_token.take(), shutdown_token);
        request.cancel_token = Some(linked_token);

        let runner = *self;
        handle
            .run_mutation(MutationOperation::Script, policy, move || async move {
                runner.run(adapter, project, Some(&git_exe), request).await
            })
            .await
    }
}

/// Links an optional caller cancellation token with a project shutdown token into a single
/// combined token, automatically aborting the background forwarder task on drop.
fn link_cancellation_tokens(
    caller: Option<CancellationToken>,
    shutdown: CancellationToken,
) -> (CancellationToken, AbortOnDrop) {
    let combined = CancellationToken::new();
    if caller.as_ref().is_some_and(CancellationToken::is_cancelled) || shutdown.is_cancelled() {
        combined.cancel();
    }
    let combined_clone = combined.clone();

    let handle = tokio::spawn(async move {
        if combined_clone.is_cancelled() {
            return;
        }
        match caller {
            Some(user_token) => {
                tokio::select! {
                    _ = user_token.cancelled() => combined_clone.cancel(),
                    _ = shutdown.cancelled() => combined_clone.cancel(),
                }
            }
            None => {
                shutdown.cancelled().await;
                combined_clone.cancel();
            }
        }
    });

    (combined, AbortOnDrop(handle))
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn resolve_working_dir(
    explicit: Option<&Path>,
    project: &ProjectContext,
) -> Result<PathBuf, AppError> {
    if let Some(dir) = explicit {
        if dir.is_dir() {
            return Ok(dir.to_path_buf());
        }
        return Err(AppError::io(
            "scripts.validate",
            format!("Script working directory '{}' does not exist.", dir.display()),
            Some(dir.display().to_string()),
        ));
    }

    if project.project_path.is_dir() {
        return Ok(project.project_path.clone());
    }
    if project.repo_path.is_dir() {
        return Ok(project.repo_path.clone());
    }

    Err(AppError::io(
        "scripts.validate",
        format!(
            "Neither project directory '{}' nor repository directory '{}' exists.",
            project.project_path.display(),
            project.repo_path.display()
        ),
        Some(project.project_path.display().to_string()),
    ))
}

struct OutputDispatcherState {
    next_sequence: u64,
    stopped: bool,
}

/// Serializes sequence assignment and callback invocation across concurrent `stdout`/`stderr`
/// reader tasks, and guarantees zero callbacks are delivered once [`Self::stop`] is called.
struct OutputDispatcher {
    state: Mutex<OutputDispatcherState>,
    callback: Option<ScriptOutputCallback>,
}

impl OutputDispatcher {
    fn new(callback: Option<ScriptOutputCallback>) -> Self {
        Self {
            state: Mutex::new(OutputDispatcherState {
                next_sequence: 1,
                stopped: false,
            }),
            callback,
        }
    }

    fn emit(&self, run_id: &str, script_id: &str, stream: ScriptOutputStream, line: String) {
        let Some(ref cb) = self.callback else {
            return;
        };
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.stopped {
            return;
        }
        let sequence = guard.next_sequence;
        guard.next_sequence += 1;
        cb(ScriptOutputLine {
            run_id: run_id.to_string(),
            script_id: script_id.to_string(),
            stream,
            line,
            sequence,
        });
    }

    fn stop(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.stopped = true;
    }
}

struct ScriptCleanupGuard {
    dispatcher: Arc<OutputDispatcher>,
    tree_guard: ProcessTreeGuard,
    stdout_task: Option<JoinHandle<std::io::Result<String>>>,
    stderr_task: Option<JoinHandle<std::io::Result<String>>>,
}

impl ScriptCleanupGuard {
    async fn drain_pipes(
        &mut self,
        command_display: &str,
        script_path: &str,
    ) -> Result<(String, String), AppError> {
        // Clear each `JoinHandle` immediately when its result is consumed so cancelling this
        // future inside `tokio::select!` after one stream closes early can never re-poll a
        // completed `JoinHandle` inside `terminate_and_reap` (which would panic in Tokio).
        let mut out_join = None;
        let mut err_join = None;

        while out_join.is_none() || err_join.is_none() {
            tokio::select! {
                res = async { self.stdout_task.as_mut().expect("stdout task present").await }, if out_join.is_none() => {
                    self.stdout_task = None;
                    out_join = Some(res);
                }
                res = async { self.stderr_task.as_mut().expect("stderr task present").await }, if err_join.is_none() => {
                    self.stderr_task = None;
                    err_join = Some(res);
                }
            }
        }

        let out_join = out_join.expect("stdout task completed");
        let err_join = err_join.expect("stderr task completed");

        let stdout = out_join
            .map_err(|err| {
                AppError::internal(
                    "scripts.io",
                    format!("Script stdout reader task failed unexpectedly: {err}"),
                )
                .with_technical(
                    TechnicalDetails::new()
                        .with_command(command_display)
                        .with_file_path(script_path),
                )
            })?
            .map_err(|err| {
                AppError::io(
                    "scripts.io",
                    format!("Failed reading script stdout: {err}"),
                    Some(script_path.to_string()),
                )
                .with_technical(TechnicalDetails::new().with_command(command_display))
            })?;

        let stderr = err_join
            .map_err(|err| {
                AppError::internal(
                    "scripts.io",
                    format!("Script stderr reader task failed unexpectedly: {err}"),
                )
                .with_technical(
                    TechnicalDetails::new()
                        .with_command(command_display)
                        .with_file_path(script_path),
                )
            })?
            .map_err(|err| {
                AppError::io(
                    "scripts.io",
                    format!("Failed reading script stderr: {err}"),
                    Some(script_path.to_string()),
                )
                .with_technical(TechnicalDetails::new().with_command(command_display))
            })?;

        Ok((stdout, stderr))
    }

    async fn terminate_and_reap(&mut self, child: &mut Child) {
        // Stop callback delivery FIRST so buffered pipe lines cannot fire after Stop.
        self.dispatcher.stop();
        self.tree_guard.terminate(child).await;
        if let Some(h) = self.stdout_task.take() {
            h.abort();
            let _ = h.await;
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
            let _ = h.await;
        }
    }

    fn disarm(&mut self) {
        self.tree_guard.disarm();
    }
}

impl Drop for ScriptCleanupGuard {
    fn drop(&mut self) {
        self.dispatcher.stop();
        if let Some(h) = self.stdout_task.take() {
            h.abort();
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
        }
        self.tree_guard.terminate_descendants();
    }
}

/// Streams lines from an async pipe live through `dispatcher` while accumulating a bounded tail string.
async fn stream_pipe_lines<R: AsyncRead + Unpin>(
    pipe: R,
    run_id: String,
    script_id: String,
    stream: ScriptOutputStream,
    dispatcher: Arc<OutputDispatcher>,
) -> std::io::Result<String> {
    let mut reader = BufReader::new(pipe);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut captured = String::new();

    loop {
        line_buf.clear();
        let n = read_line_bounded(&mut reader, &mut line_buf, MAX_STREAM_LINE_BYTES).await?;
        if n == 0 {
            break;
        }

        let ended_with_newline = line_buf.ends_with(b"\n");
        if ended_with_newline {
            line_buf.pop();
        }
        if line_buf.ends_with(b"\r") {
            line_buf.pop();
        }

        let text = String::from_utf8_lossy(&line_buf).into_owned();
        dispatcher.emit(&run_id, &script_id, stream, text.clone());

        append_bounded_tail(&mut captured, &text, ended_with_newline);
    }

    Ok(captured)
}

/// Reads bytes from `reader` up to `\n` or `max_bytes`, avoiding OOM on lines without newlines.
async fn read_line_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    while total < max_bytes {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        let remaining = max_bytes - total;
        let search_len = available.len().min(remaining);
        if let Some(nl_pos) = available[..search_len].iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            out.extend_from_slice(&available[..take]);
            reader.consume(take);
            total += take;
            break;
        } else {
            out.extend_from_slice(&available[..search_len]);
            reader.consume(search_len);
            total += search_len;
        }
    }
    Ok(total)
}

fn append_bounded_tail(captured: &mut String, line: &str, with_newline: bool) {
    captured.push_str(line);
    if with_newline {
        captured.push('\n');
    }
    if captured.len() > MAX_CAPTURED_OUTPUT_BYTES {
        let excess = captured.len() - MAX_CAPTURED_OUTPUT_BYTES;
        let mut cut = excess;
        while cut < captured.len() && !captured.is_char_boundary(cut) {
            cut += 1;
        }
        captured.drain(..cut);
    }
}

fn script_cancelled_error(script: &ScriptDescriptor, command_display: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        "scripts.cancelled",
        "Custom Script Stopped",
        format!("Custom script '{}' was stopped by the user.", script.name),
        TechnicalDetails::new()
            .with_command(command_display)
            .with_file_path(&script.path),
        Vec::new(),
        true,
    )
}

fn format_command_display(
    program: &Path,
    args: &[OsString],
    raw_tail_arg: Option<&std::ffi::OsStr>,
) -> String {
    let mut parts = Vec::with_capacity(args.len() + 2);
    parts.push(program.display().to_string());
    for arg in args {
        parts.push(arg.to_string_lossy().into_owned());
    }
    if let Some(raw) = raw_tail_arg {
        parts.push(raw.to_string_lossy().into_owned());
    }
    parts.join(" ")
}
