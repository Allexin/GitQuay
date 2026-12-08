//! Headless Unreal Engine asset diff & 3-way merge trampoline (`gitquay merge-proxy`).
//!
//! Implements `docs/SPECIFICATION.md` §2.2, §3.3, and §4.3:
//! - Wraps `<editor> <project> -diff <Remote> <Local> [<Base> <Merged>]`.
//! - Stages all inputs and sets `TMP`/`TEMP`/`TMPDIR` inside an isolated per-invocation
//!   temporary directory (preserving original asset basenames/extensions such as `.uasset`
//!   and `.umap`), guaranteeing automatic RAII cleanup on exit, error, or cancellation.
//! - In `merge` mode, verifies both the editor exit code AND actual content/type/existence
//!   modification + absence of Git conflict markers (reusing
//!   [`crate::tx::conflict::verify_merge_tool_output`]) before atomically committing the
//!   merged output back to `--merged`. Unsaved or failed merges never corrupt `--merged`.

use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use crate::cli::{MergeProxyArgs, MergeProxyMode};
use crate::config::atomic::write_atomic_bytes;
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::CancellationToken;
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::platform::shell::find_executable_on_path;
use crate::tx::conflict::{
    verify_merge_tool_output, FileSnapshot, MergeToolConfig, MergeToolVerificationStatus,
    DEFAULT_CONFLICT_MARKER_SIZE,
};

/// Maximum bytes retained per stdout/stderr stream from the editor subprocess.
const MAX_CAPTURED_OUTPUT_BYTES: usize = 512 * 1024;

/// Chunk size used when staging asset files into the isolated per-invocation temp directory so
/// cancellation/interrupt signals abort large asset copies promptly.
const STAGE_COPY_CHUNK_BYTES: usize = 64 * 1024;

/// Well-defined process exit codes returned by `gitquay merge-proxy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum MergeProxyExitCode {
    /// Diff completed cleanly, or merge completed with verified saved output.
    Success = 0,
    /// Invalid CLI arguments, missing input files, or unsafe target path.
    InvalidArguments = 2,
    /// Failed to prepare isolated workspace or launch/monitor the editor process.
    LaunchFailed = 3,
    /// The editor process exited with a non-zero status code.
    EditorFailed = 4,
    /// In `merge` mode, the editor exited 0 but did not modify the merged output file.
    MergeUnsaved = 5,
    /// In `merge` mode, the merged output still contains unresolved Git conflict markers.
    ConflictMarkersRemain = 6,
    /// Verified merged output could not be written back to the `--merged` path.
    OutputWriteFailed = 7,
    /// Operation was cancelled via cancellation token.
    Cancelled = 130,
}

impl MergeProxyExitCode {
    /// Returns the numeric OS exit code.
    pub const fn code(self) -> i32 {
        self as i32
    }
}

/// Optional configuration for [`run_merge_proxy_with_options`].
#[derive(Debug, Clone)]
pub struct MergeProxyOptions {
    /// Conflict-marker width used when scanning text outputs in `merge` mode (defaults to `7`).
    pub conflict_marker_size: usize,
    /// Optional parent directory for per-invocation isolated temp directories (defaults to OS temp dir).
    pub temp_root: Option<PathBuf>,
    /// Optional base directory used to resolve relative path arguments (`--editor`, `--project`,
    /// `--remote`, `--local`, `--base`, `--merged`). When `None`, relative paths resolve against
    /// the current process working directory.
    pub base_dir: Option<PathBuf>,
    /// Optional cancellation token that terminates the editor process tree cleanly.
    pub cancel_token: Option<CancellationToken>,
}

impl Default for MergeProxyOptions {
    fn default() -> Self {
        Self {
            conflict_marker_size: DEFAULT_CONFLICT_MARKER_SIZE,
            temp_root: None,
            base_dir: None,
            cancel_token: None,
        }
    }
}

/// Successful execution summary returned by `gitquay merge-proxy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeProxyOutcome {
    pub mode: MergeProxyMode,
    pub editor_exit_code: i32,
    pub verification: Option<MergeToolVerificationStatus>,
    pub merged_written: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Structured failure returned by `gitquay merge-proxy`, pairing a deterministic CLI exit code
/// with a sanitized [`AppError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeProxyError {
    pub exit_code: MergeProxyExitCode,
    pub error: AppError,
}

impl MergeProxyError {
    fn new(exit_code: MergeProxyExitCode, error: AppError) -> Self {
        Self { exit_code, error }
    }

    /// Renders concise, sanitized structured diagnostics suitable for CLI `stderr`.
    pub fn format_cli_stderr(&self) -> String {
        let sanitized = self.error.clone().sanitize();
        let mut lines = vec![format!(
            "gitquay merge-proxy failed (exit {}): [{}] {}: {}",
            self.exit_code.code(),
            sanitized.stage,
            sanitized.title,
            sanitized.message
        )];
        if let Some(ref file_path) = sanitized.technical.file_path {
            lines.push(format!("  file: {file_path}"));
        }
        if let Some(ref cmd) = sanitized.technical.command {
            lines.push(format!("  command: {cmd}"));
        }
        if let Some(code) = sanitized.technical.exit_code {
            lines.push(format!("  editor exit code: {code}"));
        }
        if let Some(ref stderr_tail) = sanitized.technical.stderr_tail {
            lines.push(format!("  editor stderr:\n{stderr_tail}"));
        }
        lines.join("\n")
    }
}

impl std::fmt::Display for MergeProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format_cli_stderr())
    }
}

impl std::error::Error for MergeProxyError {}

/// Builds a [`MergeToolConfig`] targeting GitQuay's built-in `merge-proxy` route in `merge`
/// mode with the standard `$REMOTE`, `$LOCAL`, `$BASE`, and `$MERGED` placeholders expected by
/// [`crate::tx::conflict::invoke_merge_tool`].
///
/// Sets [`MergeToolConfig::builtin_merge_proxy`] to `true` so [`crate::tx::conflict::invoke_merge_tool`]
/// explicitly executes the built-in in-process `merge-proxy` with repository-relative path
/// resolution and direct cancellation/cleanup ownership.
pub fn build_merge_proxy_tool_config(
    gitquay_exe: &Path,
    editor: &Path,
    project: &Path,
) -> MergeToolConfig {
    MergeToolConfig {
        executable: gitquay_exe.display().to_string(),
        args: vec![
            "merge-proxy".to_string(),
            "--editor".to_string(),
            editor.display().to_string(),
            "--project".to_string(),
            project.display().to_string(),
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
        builtin_merge_proxy: true,
    }
}

/// Synchronous entry point used by the `gitquay` CLI binary (`main.rs`).
///
/// Installs OS interruption signal handlers (`SIGINT` / `Ctrl+C`, `SIGTERM` / `SIGHUP` on Unix,
/// and `Ctrl+Break` / `Ctrl+Close` on Windows) wired to a [`CancellationToken`] so interrupting
/// the CLI cleanly terminates the editor process tree and removes the isolated temporary directory
/// before exiting with [`MergeProxyExitCode::Cancelled`].
pub fn run_merge_proxy_blocking(args: &MergeProxyArgs) -> Result<MergeProxyOutcome, MergeProxyError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            MergeProxyError::new(
                MergeProxyExitCode::LaunchFailed,
                AppError::platform(
                    "cli.merge_proxy.runtime",
                    format!("Failed to initialize async runtime for merge-proxy: {err}"),
                ),
            )
        })?;

    runtime.block_on(async move {
        let cancel_token = CancellationToken::new();
        // Register OS interrupt/termination handlers SYNCHRONOUSLY before spawning the listener
        // or starting validation/staging so Ctrl+C / SIGTERM during startup or large asset copies
        // is always intercepted for orderly cleanup instead of triggering the OS default kill.
        let handlers = CliInterruptHandlers::register();
        let signal_task = spawn_cli_interrupt_listener(handlers, cancel_token.clone());
        // Yield once so the listener task begins polling the already-registered handlers.
        tokio::task::yield_now().await;

        let result = run_merge_proxy_with_options(
            args,
            MergeProxyOptions {
                cancel_token: Some(cancel_token),
                ..Default::default()
            },
        )
        .await;

        signal_task.abort();
        let _ = signal_task.await;
        result
    })
}

#[cfg(unix)]
struct CliInterruptHandlers {
    sigint: Option<tokio::signal::unix::Signal>,
    sigterm: Option<tokio::signal::unix::Signal>,
    sighup: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl CliInterruptHandlers {
    fn register() -> Self {
        use tokio::signal::unix::{signal, SignalKind};
        Self {
            sigint: signal(SignalKind::interrupt()).ok(),
            sigterm: signal(SignalKind::terminate()).ok(),
            sighup: signal(SignalKind::hangup()).ok(),
        }
    }

    async fn wait(mut self) {
        let wait_int = async {
            match self.sigint.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        };
        let wait_term = async {
            match self.sigterm.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        let wait_hup = async {
            match self.sighup.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = wait_int => {}
            _ = wait_term => {}
            _ = wait_hup => {}
        }
    }
}

#[cfg(windows)]
struct CliInterruptHandlers {
    ctrl_c: Option<tokio::signal::windows::CtrlC>,
    ctrl_break: Option<tokio::signal::windows::CtrlBreak>,
    ctrl_close: Option<tokio::signal::windows::CtrlClose>,
}

#[cfg(windows)]
impl CliInterruptHandlers {
    fn register() -> Self {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
        Self {
            ctrl_c: ctrl_c().ok(),
            ctrl_break: ctrl_break().ok(),
            ctrl_close: ctrl_close().ok(),
        }
    }

    async fn wait(mut self) {
        let wait_c = async {
            match self.ctrl_c.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        };
        let wait_break = async {
            match self.ctrl_break.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        let wait_close = async {
            match self.ctrl_close.as_mut() {
                Some(s) => {
                    let _ = s.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = wait_c => {}
            _ = wait_break => {}
            _ = wait_close => {}
        }
    }
}

#[cfg(not(any(unix, windows)))]
struct CliInterruptHandlers;

#[cfg(not(any(unix, windows)))]
impl CliInterruptHandlers {
    fn register() -> Self {
        Self
    }

    async fn wait(self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Spawns a background task awaiting already-registered OS signal handlers and cancelling
/// `cancel_token` on interrupt so `merge-proxy` tears down its editor and temp directory cleanly.
fn spawn_cli_interrupt_listener(
    handlers: CliInterruptHandlers,
    cancel_token: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        handlers.wait().await;
        cancel_token.cancel();
    })
}

/// Executes `gitquay merge-proxy` with default options.
pub async fn run_merge_proxy(args: &MergeProxyArgs) -> Result<MergeProxyOutcome, MergeProxyError> {
    run_merge_proxy_with_options(args, MergeProxyOptions::default()).await
}

/// Executes `gitquay merge-proxy` with explicit [`MergeProxyOptions`].
pub async fn run_merge_proxy_with_options(
    args: &MergeProxyArgs,
    options: MergeProxyOptions,
) -> Result<MergeProxyOutcome, MergeProxyError> {
    let validated = validate_args(args, options.base_dir.as_deref())?;

    if let Some(ref token) = options.cancel_token {
        if token.is_cancelled() {
            return Err(cancelled_error(None));
        }
    }

    // Create an isolated per-invocation temporary directory (RAII-cleaned on drop).
    let isolated_dir = create_isolated_temp_dir(options.temp_root.as_deref())?;
    let env_tmp_dir = isolated_dir.path().join("tmp");
    create_dir_checked(&env_tmp_dir, "cli.merge_proxy.prepare")?;

    let staged_remote = stage_input_file_cancellable(
        isolated_dir.path(),
        "remote",
        &validated.remote,
        "remote",
        options.cancel_token.as_ref(),
    )
    .await?;
    let staged_local = stage_input_file_cancellable(
        isolated_dir.path(),
        "local",
        &validated.local,
        "local",
        options.cancel_token.as_ref(),
    )
    .await?;

    let (staged_base, staged_merged, before_snapshot) = match validated.mode {
        MergeProxyMode::Diff => (None, None, None),
        MergeProxyMode::Merge => {
            let base_src = validated.base.as_ref().expect("validated merge has base");
            let merged_dst = validated.merged.as_ref().expect("validated merge has merged");

            let staged_base = stage_input_file_cancellable(
                isolated_dir.path(),
                "base",
                base_src,
                "base",
                options.cancel_token.as_ref(),
            )
            .await?;

            if options
                .cancel_token
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                return Err(cancelled_error(None));
            }

            let merged_dst_clone = merged_dst.clone();
            let before = tokio::task::spawn_blocking(move || {
                FileSnapshot::capture_at_stage(&merged_dst_clone, "cli.merge_proxy.snapshot")
            })
            .await
            .map_err(|err| {
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::internal(
                        "cli.merge_proxy.snapshot",
                        format!("Snapshot task failed unexpectedly: {err}"),
                    ),
                )
            })?
            .map_err(|err| MergeProxyError::new(MergeProxyExitCode::LaunchFailed, err))?;

            if matches!(before, FileSnapshot::Symlink(_) | FileSnapshot::Directory) {
                return Err(invalid_arg_error(
                    "cli.merge_proxy.validate",
                    format!(
                        "Merged output path '{}' must be a regular file or non-existent path, not a symlink or directory.",
                        merged_dst.display()
                    ),
                    Some(merged_dst),
                ));
            }

            let merged_stage_dir = isolated_dir.path().join("merged");
            create_dir_checked(&merged_stage_dir, "cli.merge_proxy.prepare")?;
            let staged_merged = merged_stage_dir.join(safe_stage_filename(merged_dst, "merged"));

            if let FileSnapshot::File(ref bytes) = before {
                write_bytes_cancellable(&staged_merged, bytes, options.cancel_token.as_ref())
                    .await?;
            }

            (Some(staged_base), Some(staged_merged), Some(before))
        }
    };

    // Build `<editor> <project> -diff <Remote> <Local> [<Base> <Merged>]`.
    let mut editor_args: Vec<OsString> = Vec::with_capacity(6);
    editor_args.push(validated.project.as_os_str().to_os_string());
    editor_args.push(OsString::from("-diff"));
    editor_args.push(staged_remote.as_os_str().to_os_string());
    editor_args.push(staged_local.as_os_str().to_os_string());
    if let (Some(ref base), Some(ref merged)) = (&staged_base, &staged_merged) {
        editor_args.push(base.as_os_str().to_os_string());
        editor_args.push(merged.as_os_str().to_os_string());
    }

    let working_dir = validated
        .project
        .parent()
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| isolated_dir.path());

    let process_result = spawn_and_wait_editor(
        &validated.editor,
        &editor_args,
        working_dir,
        &env_tmp_dir,
        options.cancel_token.clone(),
    )
    .await?;

    let command_display = format_command_display(&validated.editor, &editor_args);

    match validated.mode {
        MergeProxyMode::Diff => {
            if process_result.exit_code != 0 {
                let mut details = TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_exit_code(process_result.exit_code)
                    .with_file_path(validated.project.display().to_string());
                if !process_result.stdout.trim().is_empty() {
                    details = details.with_stdout(&process_result.stdout);
                }
                if !process_result.stderr.trim().is_empty() {
                    details = details.with_stderr(&process_result.stderr);
                }
                return Err(MergeProxyError::new(
                    MergeProxyExitCode::EditorFailed,
                    AppError::new(
                        ErrorCategory::Platform,
                        "cli.merge_proxy.diff",
                        "Unreal Diff Exited With Error",
                        format!(
                            "Editor exited with non-zero code {} while diffing asset.",
                            process_result.exit_code
                        ),
                        details,
                        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                        true,
                    ),
                ));
            }

            Ok(MergeProxyOutcome {
                mode: MergeProxyMode::Diff,
                editor_exit_code: process_result.exit_code,
                verification: None,
                merged_written: false,
                stdout: process_result.stdout,
                stderr: process_result.stderr,
            })
        }
        MergeProxyMode::Merge => {
            let staged_merged = staged_merged.expect("merge mode has staged_merged");
            let before = before_snapshot.expect("merge mode has before snapshot");
            let target_merged = validated.merged.as_ref().expect("merge mode has target merged");

            let build_details = || {
                let mut details = TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_exit_code(process_result.exit_code)
                    .with_file_path(target_merged.display().to_string());
                if !process_result.stdout.trim().is_empty() {
                    details = details.with_stdout(&process_result.stdout);
                }
                if !process_result.stderr.trim().is_empty() {
                    details = details.with_stderr(&process_result.stderr);
                }
                details
            };

            // Verification 1: Editor exit code must be 0 before inspecting staged output.
            if process_result.exit_code != 0 {
                return Err(MergeProxyError::new(
                    MergeProxyExitCode::EditorFailed,
                    AppError::new(
                        ErrorCategory::Platform,
                        "cli.merge_proxy.verify",
                        "Merge Editor Exited With Error",
                        format!(
                            "Editor exited with non-zero code {}; '{}' was left untouched.",
                            process_result.exit_code,
                            target_merged.display()
                        ),
                        build_details(),
                        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                        true,
                    ),
                ));
            }

            let after = FileSnapshot::capture_at_stage(&staged_merged, "cli.merge_proxy.verify")
                .map_err(|err| MergeProxyError::new(MergeProxyExitCode::LaunchFailed, err))?;

            // Verification 2: Require a regular saved output file. A zero-exit editor that
            // deletes (or never writes) the staged file must NEVER delete the original `--merged`
            // asset in the repository.
            let saved_bytes = match &after {
                FileSnapshot::File(bytes) => bytes.as_slice(),
                FileSnapshot::Missing => {
                    return Err(MergeProxyError::new(
                        MergeProxyExitCode::MergeUnsaved,
                        AppError::new(
                            ErrorCategory::InvalidInput,
                            "cli.merge_proxy.verify",
                            "Merged Asset Was Not Saved",
                            format!(
                                "Editor exited cleanly, but the staged merged output file is missing; '{}' was left untouched.",
                                target_merged.display()
                            ),
                            build_details(),
                            vec![RecoveryAction::Retry],
                            true,
                        ),
                    ));
                }
                FileSnapshot::Symlink(_) | FileSnapshot::Directory => {
                    return Err(MergeProxyError::new(
                        MergeProxyExitCode::OutputWriteFailed,
                        AppError::new(
                            ErrorCategory::InvalidInput,
                            "cli.merge_proxy.verify",
                            "Invalid Merge Output Type",
                            "Editor replaced the merged output with a symlink or directory instead of a regular file.",
                            build_details(),
                            vec![RecoveryAction::Retry],
                            true,
                        ),
                    ));
                }
            };

            let status = verify_merge_tool_output(
                process_result.exit_code,
                &before,
                &after,
                options.conflict_marker_size,
            );

            match status {
                MergeToolVerificationStatus::NonZeroExit => Err(MergeProxyError::new(
                    MergeProxyExitCode::EditorFailed,
                    AppError::new(
                        ErrorCategory::Platform,
                        "cli.merge_proxy.verify",
                        "Merge Editor Exited With Error",
                        format!(
                            "Editor exited with non-zero code {}; '{}' was left untouched.",
                            process_result.exit_code,
                            target_merged.display()
                        ),
                        build_details(),
                        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                        true,
                    ),
                )),
                MergeToolVerificationStatus::Unmodified => Err(MergeProxyError::new(
                    MergeProxyExitCode::MergeUnsaved,
                    AppError::new(
                        ErrorCategory::InvalidInput,
                        "cli.merge_proxy.verify",
                        "Merged Asset Was Not Saved",
                        format!(
                            "Editor exited cleanly, but no content change was saved for '{}'; merge remains unresolved.",
                            target_merged.display()
                        ),
                        build_details(),
                        vec![RecoveryAction::Retry],
                        true,
                    ),
                )),
                MergeToolVerificationStatus::ConflictMarkersRemain => Err(MergeProxyError::new(
                    MergeProxyExitCode::ConflictMarkersRemain,
                    AppError::new(
                        ErrorCategory::InvalidInput,
                        "cli.merge_proxy.verify",
                        "Conflict Markers Remain in Merged Output",
                        format!(
                            "Merged output for '{}' still contains unresolved Git conflict markers (marker size {}); original file was left untouched.",
                            target_merged.display(),
                            options.conflict_marker_size
                        ),
                        build_details(),
                        vec![RecoveryAction::Retry],
                        true,
                    ),
                )),
                MergeToolVerificationStatus::Resolved => {
                    commit_verified_output(target_merged, saved_bytes)?;
                    Ok(MergeProxyOutcome {
                        mode: MergeProxyMode::Merge,
                        editor_exit_code: process_result.exit_code,
                        verification: Some(status),
                        merged_written: true,
                        stdout: process_result.stdout,
                        stderr: process_result.stderr,
                    })
                }
            }
        }
    }
}

#[derive(Debug)]
struct ValidatedArgs {
    editor: PathBuf,
    project: PathBuf,
    mode: MergeProxyMode,
    remote: PathBuf,
    local: PathBuf,
    base: Option<PathBuf>,
    merged: Option<PathBuf>,
}

fn validate_args(
    args: &MergeProxyArgs,
    base_dir: Option<&Path>,
) -> Result<ValidatedArgs, MergeProxyError> {
    let editor = resolve_editor_path(&args.editor, base_dir)?;
    let project = validate_existing_file(&args.project, "--project", base_dir)?;
    let remote = validate_existing_file(&args.remote, "--remote", base_dir)?;
    let local = validate_existing_file(&args.local, "--local", base_dir)?;

    match args.mode {
        MergeProxyMode::Diff => {
            if args.base.is_some() || args.merged.is_some() {
                return Err(invalid_arg_error(
                    "cli.merge_proxy.validate",
                    "--base and --merged are only valid in --mode merge (not --mode diff).",
                    None,
                ));
            }
            Ok(ValidatedArgs {
                editor,
                project,
                mode: MergeProxyMode::Diff,
                remote,
                local,
                base: None,
                merged: None,
            })
        }
        MergeProxyMode::Merge => {
            let raw_base = args.base.as_deref().ok_or_else(|| {
                invalid_arg_error(
                    "cli.merge_proxy.validate",
                    "--base is required when --mode merge is specified.",
                    None,
                )
            })?;
            let raw_merged = args.merged.as_deref().ok_or_else(|| {
                invalid_arg_error(
                    "cli.merge_proxy.validate",
                    "--merged is required when --mode merge is specified.",
                    None,
                )
            })?;

            let base = validate_existing_file(raw_base, "--base", base_dir)?;
            let merged = validate_merged_target_path(raw_merged, base_dir)?;

            Ok(ValidatedArgs {
                editor,
                project,
                mode: MergeProxyMode::Merge,
                remote,
                local,
                base: Some(base),
                merged: Some(merged),
            })
        }
    }
}

fn resolve_against_base(raw: &Path, base_dir: Option<&Path>) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else if let Some(base) = base_dir {
        base.join(raw)
    } else {
        raw.to_path_buf()
    }
}

fn resolve_editor_path(raw: &Path, base_dir: Option<&Path>) -> Result<PathBuf, MergeProxyError> {
    if raw.as_os_str().is_empty() {
        return Err(invalid_arg_error(
            "cli.merge_proxy.validate",
            "--editor path must not be empty.",
            None,
        ));
    }

    let candidate = resolve_against_base(raw, base_dir);
    if candidate.is_file() {
        return to_absolute_path(&candidate, "--editor");
    }

    // If bare executable name (single normal component), allow PATH resolution.
    let mut comps = raw.components();
    if let (Some(Component::Normal(name)), None) = (comps.next(), comps.next()) {
        if let Some(name_str) = name.to_str() {
            if let Some(found) = find_executable_on_path(name_str) {
                return to_absolute_path(&found, "--editor");
            }
        }
    }

    Err(invalid_arg_error(
        "cli.merge_proxy.validate",
        format!(
            "Editor executable '{}' does not exist or is not a file.",
            raw.display()
        ),
        Some(&candidate),
    ))
}

fn validate_existing_file(
    raw: &Path,
    flag: &str,
    base_dir: Option<&Path>,
) -> Result<PathBuf, MergeProxyError> {
    if raw.as_os_str().is_empty() {
        return Err(invalid_arg_error(
            "cli.merge_proxy.validate",
            format!("{flag} path must not be empty."),
            None,
        ));
    }
    let resolved = resolve_against_base(raw, base_dir);
    if !resolved.is_file() {
        return Err(invalid_arg_error(
            "cli.merge_proxy.validate",
            format!(
                "{flag} file '{}' does not exist or is not a regular file.",
                raw.display()
            ),
            Some(&resolved),
        ));
    }
    to_absolute_path(&resolved, flag)
}

fn validate_merged_target_path(
    raw: &Path,
    base_dir: Option<&Path>,
) -> Result<PathBuf, MergeProxyError> {
    if raw.as_os_str().is_empty() {
        return Err(invalid_arg_error(
            "cli.merge_proxy.validate",
            "--merged path must not be empty.",
            None,
        ));
    }

    let resolved = resolve_against_base(raw, base_dir);
    let abs = to_absolute_path(&resolved, "--merged")?;

    match fs::symlink_metadata(&abs) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(invalid_arg_error(
                    "cli.merge_proxy.validate",
                    format!(
                        "Refusing to write merged output through symlink '{}'.",
                        abs.display()
                    ),
                    Some(&abs),
                ));
            }
            if meta.file_type().is_dir() {
                return Err(invalid_arg_error(
                    "cli.merge_proxy.validate",
                    format!(
                        "--merged target '{}' is a directory, expected a file path.",
                        abs.display()
                    ),
                    Some(&abs),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(invalid_arg_error(
                "cli.merge_proxy.validate",
                format!("Failed to inspect --merged target '{}': {err}", abs.display()),
                Some(&abs),
            ));
        }
    }

    if let Some(parent) = abs.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return Err(invalid_arg_error(
                "cli.merge_proxy.validate",
                format!(
                    "Parent directory '{}' for --merged target '{}' does not exist.",
                    parent.display(),
                    abs.display()
                ),
                Some(&abs),
            ));
        }
    }

    Ok(abs)
}

fn to_absolute_path(path: &Path, flag: &str) -> Result<PathBuf, MergeProxyError> {
    std::path::absolute(path).map_err(|err| {
        invalid_arg_error(
            "cli.merge_proxy.validate",
            format!("Failed to resolve absolute path for {flag} '{}': {err}", path.display()),
            Some(path),
        )
    })
}

fn create_isolated_temp_dir(temp_root: Option<&Path>) -> Result<TempDir, MergeProxyError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("gitquay-merge-proxy-");
    let res = match temp_root {
        Some(root) => {
            create_dir_checked(root, "cli.merge_proxy.prepare")?;
            builder.tempdir_in(root)
        }
        None => builder.tempdir(),
    };
    res.map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::io(
                "cli.merge_proxy.prepare",
                format!("Failed to create isolated temporary directory for merge-proxy: {err}"),
                temp_root.map(|p| p.display().to_string()),
            ),
        )
    })
}

fn create_dir_checked(dir: &Path, stage: &str) -> Result<(), MergeProxyError> {
    fs::create_dir_all(dir).map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::io(
                stage,
                format!("Failed to create directory '{}': {err}", dir.display()),
                Some(dir.display().to_string()),
            ),
        )
    })
}

async fn stage_input_file_cancellable(
    isolated_root: &Path,
    subdir: &str,
    source: &Path,
    fallback_name: &str,
    cancel: Option<&CancellationToken>,
) -> Result<PathBuf, MergeProxyError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled_error(None));
    }

    let dir = isolated_root.join(subdir);
    create_dir_checked(&dir, "cli.merge_proxy.prepare")?;
    let dest = dir.join(safe_stage_filename(source, fallback_name));

    let src_owned = source.to_path_buf();
    let dst_owned = dest.clone();
    let cancel_owned = cancel.cloned();

    let copy_res = tokio::task::spawn_blocking(move || {
        let mut reader = fs::File::open(&src_owned)?;
        let mut writer = fs::File::create(&dst_owned)?;
        copy_reader_to_writer_cancellable(&mut reader, &mut writer, cancel_owned.as_ref())
    })
    .await
    .map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::internal(
                "cli.merge_proxy.prepare",
                format!("File staging task failed unexpectedly: {err}"),
            ),
        )
    })?;

    match copy_res {
        Ok(true) => Ok(dest),
        Ok(false) => Err(cancelled_error(None)),
        Err(err) => Err(MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::io(
                "cli.merge_proxy.prepare",
                format!(
                    "Failed to copy '{}' into isolated staging directory '{}': {err}",
                    source.display(),
                    dest.display()
                ),
                Some(source.display().to_string()),
            ),
        )),
    }
}

async fn write_bytes_cancellable(
    dest: &Path,
    bytes: &[u8],
    cancel: Option<&CancellationToken>,
) -> Result<(), MergeProxyError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled_error(None));
    }

    let dst_owned = dest.to_path_buf();
    let data = bytes.to_vec();
    let cancel_owned = cancel.cloned();

    let write_res = tokio::task::spawn_blocking(move || -> io::Result<bool> {
        let mut cursor = io::Cursor::new(data);
        let mut writer = fs::File::create(&dst_owned)?;
        copy_reader_to_writer_cancellable(&mut cursor, &mut writer, cancel_owned.as_ref())
    })
    .await
    .map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::internal(
                "cli.merge_proxy.prepare",
                format!("Merged staging write task failed unexpectedly: {err}"),
            ),
        )
    })?;

    match write_res {
        Ok(true) => Ok(()),
        Ok(false) => Err(cancelled_error(None)),
        Err(err) => Err(MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::io(
                "cli.merge_proxy.prepare",
                format!("Failed to stage initial merged file '{}': {err}", dest.display()),
                Some(dest.display().to_string()),
            ),
        )),
    }
}

/// Copies `reader` into `writer` in [`STAGE_COPY_CHUNK_BYTES`] chunks, returning `Ok(false)`
/// immediately if `cancel` is signalled between chunks so handles close cleanly before cleanup.
fn copy_reader_to_writer_cancellable<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cancel: Option<&CancellationToken>,
) -> io::Result<bool> {
    let mut buf = vec![0u8; STAGE_COPY_CHUNK_BYTES];
    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Ok(false);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            writer.flush()?;
            return Ok(true);
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Ok(false);
        }
        writer.write_all(&buf[..n])?;
    }
}

/// Extracts a safe single-segment filename from `path` (preserving `.uasset`/`.umap` extensions).
fn safe_stage_filename(path: &Path, fallback: &str) -> String {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(name)
            if !name.is_empty()
                && name != "."
                && name != ".."
                && !name.contains('/')
                && !name.contains('\\')
                && !name.contains('\0') =>
        {
            name.to_string()
        }
        _ => fallback.to_string(),
    }
}

fn commit_verified_output(target_merged: &Path, saved_bytes: &[u8]) -> Result<(), MergeProxyError> {
    write_atomic_bytes(target_merged, saved_bytes, "cli.merge_proxy.write_output")
        .map_err(|err| MergeProxyError::new(MergeProxyExitCode::OutputWriteFailed, err))?;
    Ok(())
}

struct EditorProcessOutput {
    exit_code: i32,
    stdout: String,
    stderr: String,
}

/// Drop-safe cleanup guard owning the editor process-tree guard and concurrent pipe tasks.
struct EditorCleanupGuard {
    tree_guard: ProcessTreeGuard,
    stdout_task: Option<JoinHandle<std::io::Result<Vec<u8>>>>,
    stderr_task: Option<JoinHandle<std::io::Result<Vec<u8>>>>,
}

impl EditorCleanupGuard {
    async fn drain_pipes(
        &mut self,
        command_display: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), MergeProxyError> {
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
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::internal(
                        "cli.merge_proxy.io",
                        format!("Editor stdout reader task failed unexpectedly: {err}"),
                    )
                    .with_technical(TechnicalDetails::new().with_command(command_display)),
                )
            })?
            .map_err(|err| {
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::io(
                        "cli.merge_proxy.io",
                        format!("Failed reading editor stdout: {err}"),
                        None,
                    )
                    .with_technical(TechnicalDetails::new().with_command(command_display)),
                )
            })?;

        let stderr = err_join
            .map_err(|err| {
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::internal(
                        "cli.merge_proxy.io",
                        format!("Editor stderr reader task failed unexpectedly: {err}"),
                    )
                    .with_technical(TechnicalDetails::new().with_command(command_display)),
                )
            })?
            .map_err(|err| {
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::io(
                        "cli.merge_proxy.io",
                        format!("Failed reading editor stderr: {err}"),
                        None,
                    )
                    .with_technical(TechnicalDetails::new().with_command(command_display)),
                )
            })?;

        Ok((stdout, stderr))
    }

    async fn terminate_and_reap(&mut self, child: &mut Child) {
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

impl Drop for EditorCleanupGuard {
    fn drop(&mut self) {
        if let Some(h) = self.stdout_task.take() {
            h.abort();
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
        }
        self.tree_guard.terminate_descendants();
    }
}

async fn spawn_and_wait_editor(
    editor: &Path,
    args: &[OsString],
    cwd: &Path,
    env_tmp_dir: &Path,
    cancel: Option<CancellationToken>,
) -> Result<EditorProcessOutput, MergeProxyError> {
    let command_display = format_command_display(editor, args);

    let mut cmd = Command::new(editor);
    cmd.args(args)
        .current_dir(cwd)
        .env("TMP", env_tmp_dir)
        .env("TEMP", env_tmp_dir)
        .env("TMPDIR", env_tmp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    configure_command(&mut cmd, true);

    let mut child = cmd.spawn().map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::new(
                ErrorCategory::Io,
                "cli.merge_proxy.launch",
                "Failed to Launch Merge Editor",
                format!("Could not start editor '{}': {err}", editor.display()),
                TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_file_path(editor.display().to_string()),
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            ),
        )
    })?;

    let tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|err| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::platform(
                "cli.merge_proxy.launch",
                format!("Failed to attach process-tree guard to editor: {err}"),
            )
            .with_technical(TechnicalDetails::new().with_command(&command_display)),
        )
    })?;

    let stdout_pipe = child.stdout.take().ok_or_else(|| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::internal("cli.merge_proxy.launch", "Editor stdout pipe unavailable"),
        )
    })?;
    let stderr_pipe = child.stderr.take().ok_or_else(|| {
        MergeProxyError::new(
            MergeProxyExitCode::LaunchFailed,
            AppError::internal("cli.merge_proxy.launch", "Editor stderr pipe unavailable"),
        )
    })?;

    let stdout_task = tokio::spawn(async move { read_bounded_tail(stdout_pipe).await });
    let stderr_task = tokio::spawn(async move { read_bounded_tail(stderr_pipe).await });

    let mut cleanup = EditorCleanupGuard {
        tree_guard,
        stdout_task: Some(stdout_task),
        stderr_task: Some(stderr_task),
    };

    // Drain pipes before reaping `child` (preserves Unix PGID ownership until pipes close).
    let (stdout_bytes, stderr_bytes) = if let Some(ref token) = cancel {
        tokio::select! {
            biased;
            _ = token.cancelled() => {
                cleanup.terminate_and_reap(&mut child).await;
                return Err(cancelled_error(Some(&command_display)));
            }
            res = cleanup.drain_pipes(&command_display) => res?,
        }
    } else {
        cleanup.drain_pipes(&command_display).await?
    };

    let status = if let Some(ref token) = cancel {
        tokio::select! {
            biased;
            _ = token.cancelled() => {
                cleanup.terminate_and_reap(&mut child).await;
                return Err(cancelled_error(Some(&command_display)));
            }
            res = child.wait() => res.map_err(|err| {
                MergeProxyError::new(
                    MergeProxyExitCode::LaunchFailed,
                    AppError::io(
                        "cli.merge_proxy.wait",
                        format!("Failed waiting for editor '{}': {err}", editor.display()),
                        Some(editor.display().to_string()),
                    )
                    .with_technical(TechnicalDetails::new().with_command(&command_display)),
                )
            })?
        }
    } else {
        child.wait().await.map_err(|err| {
            MergeProxyError::new(
                MergeProxyExitCode::LaunchFailed,
                AppError::io(
                    "cli.merge_proxy.wait",
                    format!("Failed waiting for editor '{}': {err}", editor.display()),
                    Some(editor.display().to_string()),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_display)),
            )
        })?
    };

    cleanup.disarm();

    Ok(EditorProcessOutput {
        exit_code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

/// Reads an async stream to EOF while keeping at most [`MAX_CAPTURED_OUTPUT_BYTES`] of tail bytes.
async fn read_bounded_tail<R: AsyncRead + Unpin>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_CAPTURED_OUTPUT_BYTES {
            let excess = buf.len() - MAX_CAPTURED_OUTPUT_BYTES;
            buf.drain(..excess);
        }
    }
    Ok(buf)
}

fn invalid_arg_error(
    stage: &str,
    message: impl Into<String>,
    file_path: Option<&Path>,
) -> MergeProxyError {
    let mut err = AppError::invalid_input(stage, message);
    if let Some(p) = file_path {
        err = err.with_technical(TechnicalDetails::new().with_file_path(p.display().to_string()));
    }
    MergeProxyError::new(MergeProxyExitCode::InvalidArguments, err)
}

fn cancelled_error(command_display: Option<&str>) -> MergeProxyError {
    let mut details = TechnicalDetails::new();
    if let Some(cmd) = command_display {
        details = details.with_command(cmd);
    }
    MergeProxyError::new(
        MergeProxyExitCode::Cancelled,
        AppError::new(
            ErrorCategory::Cancelled,
            "cli.merge_proxy.cancelled",
            "Merge Proxy Cancelled",
            "gitquay merge-proxy was cancelled before completion.",
            details,
            Vec::new(),
            true,
        ),
    )
}

fn format_command_display(program: &Path, args: &[OsString]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(program.display().to_string());
    for arg in args {
        parts.push(arg.to_string_lossy().into_owned());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    fn write_executable_script(dir: &Path, stem: &str, body_windows: &str, body_unix: &str) -> PathBuf {
        #[cfg(windows)]
        {
            let _ = body_unix;
            let path = dir.join(format!("{stem}.cmd"));
            fs::write(&path, body_windows).expect("write cmd script");
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = body_windows;
            let path = dir.join(format!("{stem}.sh"));
            fs::write(&path, format!("#!/bin/sh\n{body_unix}\n")).expect("write sh script");
            let mut perms = fs::metadata(&path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod +x");
            path
        }
    }

    struct TestFixture {
        _temp: TempDir,
        root: PathBuf,
        temp_root: PathBuf,
        project: PathBuf,
        remote: PathBuf,
        local: PathBuf,
        base: PathBuf,
        merged: PathBuf,
    }

    impl TestFixture {
        fn new() -> Self {
            let temp = TempDir::new().expect("tempdir");
            let root = temp.path().to_path_buf();
            let temp_root = root.join("proxy_temp_root");
            let project = root.join("TestGame.uproject");
            let remote = root.join("src_remote").join("Hero.uasset");
            let local = root.join("src_local").join("Hero.uasset");
            let base = root.join("src_base").join("Hero.uasset");
            let merged = root.join("worktree").join("Hero.uasset");

            fs::create_dir_all(&temp_root).expect("create temp_root");
            fs::create_dir_all(remote.parent().unwrap()).expect("remote dir");
            fs::create_dir_all(local.parent().unwrap()).expect("local dir");
            fs::create_dir_all(base.parent().unwrap()).expect("base dir");
            fs::create_dir_all(merged.parent().unwrap()).expect("merged dir");

            fs::write(&project, r#"{"FileVersion":3,"EngineAssociation":"5.4"}"#)
                .expect("write uproject");
            fs::write(&remote, b"remote-version\n").expect("write remote");
            fs::write(&local, b"local-version\n").expect("write local");
            fs::write(&base, b"base-version\n").expect("write base");
            fs::write(
                &merged,
                b"<<<<<<< HEAD\nlocal-version\n=======\nremote-version\n>>>>>>> origin/main\n",
            )
            .expect("write merged");

            Self {
                _temp: temp,
                root,
                temp_root,
                project,
                remote,
                local,
                base,
                merged,
            }
        }

        fn options(&self) -> MergeProxyOptions {
            MergeProxyOptions {
                temp_root: Some(self.temp_root.clone()),
                ..Default::default()
            }
        }

        fn assert_temp_root_empty(&self) {
            let remaining: Vec<PathBuf> = fs::read_dir(&self.temp_root)
                .expect("read temp_root")
                .flatten()
                .map(|e| e.path())
                .collect();
            assert!(
                remaining.is_empty(),
                "isolated temp directory must be cleaned up reliably on exit; remaining: {remaining:?}"
            );
        }
    }

    #[tokio::test]
    async fn validates_invalid_arguments_and_missing_files() {
        let fx = TestFixture::new();
        let editor = write_executable_script(&fx.root, "noop", "@echo off\r\nexit /B 0\r\n", "exit 0");

        // 1. Diff mode rejects unexpected --base / --merged.
        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: editor.clone(),
                project: fx.project.clone(),
                mode: MergeProxyMode::Diff,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: None,
            },
            fx.options(),
        )
        .await
        .expect_err("diff mode with --base must fail");
        assert_eq!(err.exit_code, MergeProxyExitCode::InvalidArguments);
        assert_eq!(err.error.category, ErrorCategory::InvalidInput);

        // 2. Merge mode rejects missing --base or --merged.
        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: editor.clone(),
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: None,
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("merge mode without --base must fail");
        assert_eq!(err.exit_code, MergeProxyExitCode::InvalidArguments);

        // 3. Missing editor executable.
        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: fx.root.join("MissingEditor.exe"),
                project: fx.project.clone(),
                mode: MergeProxyMode::Diff,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: None,
                merged: None,
            },
            fx.options(),
        )
        .await
        .expect_err("missing editor must fail");
        assert_eq!(err.exit_code, MergeProxyExitCode::InvalidArguments);

        // 4. --merged pointing to an existing directory is rejected.
        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: editor.clone(),
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.parent().unwrap().to_path_buf()),
            },
            fx.options(),
        )
        .await
        .expect_err("directory --merged target must fail");
        assert_eq!(err.exit_code, MergeProxyExitCode::InvalidArguments);

        // 5. --merged with non-existent parent directory is rejected.
        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.root.join("no_such_dir").join("Hero.uasset")),
            },
            fx.options(),
        )
        .await
        .expect_err("missing parent for --merged must fail");
        assert_eq!(err.exit_code, MergeProxyExitCode::InvalidArguments);

        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn diff_mode_stages_isolated_inputs_forwards_unreal_diff_args_and_cleans_up() {
        let fx = TestFixture::new();
        let record_file = fx.root.join("diff_record.txt");

        let win_body = format!(
            "@echo off\r\n\
             >\"{rec}\" (\r\n\
               echo ARG1=%~1\r\n\
               echo ARG2=%~2\r\n\
               echo ARG3=%~3\r\n\
               echo ARG4=%~4\r\n\
               echo TMP=%TMP%\r\n\
               echo TEMP=%TEMP%\r\n\
             )\r\n\
             echo diff-ok\r\n\
             exit /B 0\r\n",
            rec = record_file.display()
        );
        let unix_body = format!(
            "cat >\"{rec}\" <<EOF\n\
             ARG1=$1\n\
             ARG2=$2\n\
             ARG3=$3\n\
             ARG4=$4\n\
             TMP=$TMP\n\
             TEMP=$TEMP\n\
             EOF\n\
             echo diff-ok\n\
             exit 0",
            rec = record_file.display()
        );
        let editor = write_executable_script(&fx.root, "fake_diff_editor", &win_body, &unix_body);

        let outcome = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Diff,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: None,
                merged: None,
            },
            fx.options(),
        )
        .await
        .expect("diff mode should succeed");

        assert_eq!(outcome.mode, MergeProxyMode::Diff);
        assert_eq!(outcome.editor_exit_code, 0);
        assert!(outcome.verification.is_none());
        assert!(!outcome.merged_written);
        assert!(outcome.stdout.contains("diff-ok"));

        let recorded = fs::read_to_string(&record_file).expect("read record");
        let lines: HashMap<String, String> = recorded
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();

        assert_eq!(lines["ARG1"], fx.project.display().to_string());
        assert_eq!(lines["ARG2"], "-diff");
        // Both staged remote and local must live inside temp_root with preserved `Hero.uasset` filename.
        assert!(lines["ARG3"].starts_with(&fx.temp_root.display().to_string()));
        assert!(lines["ARG3"].ends_with("Hero.uasset"));
        assert!(lines["ARG4"].starts_with(&fx.temp_root.display().to_string()));
        assert!(lines["ARG4"].ends_with("Hero.uasset"));
        assert_ne!(
            lines["ARG3"], lines["ARG4"],
            "remote and local copies must live in distinct isolated subdirs"
        );
        assert!(lines["TMP"].starts_with(&fx.temp_root.display().to_string()));
        assert!(lines["TEMP"].starts_with(&fx.temp_root.display().to_string()));

        // Isolated temp dir must be removed after exit.
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn diff_mode_non_zero_exit_returns_editor_failed_and_cleans_up() {
        let fx = TestFixture::new();
        let editor = write_executable_script(
            &fx.root,
            "fail_diff_editor",
            "@echo off\r\necho ue-diff-crash 1>&2\r\nexit /B 9\r\n",
            "echo ue-diff-crash >&2\nexit 9",
        );

        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Diff,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: None,
                merged: None,
            },
            fx.options(),
        )
        .await
        .expect_err("non-zero diff exit must fail");

        assert_eq!(err.exit_code, MergeProxyExitCode::EditorFailed);
        assert_eq!(err.error.technical.exit_code, Some(9));
        assert!(err
            .error
            .technical
            .stderr_tail
            .as_deref()
            .is_some_and(|s| s.contains("ue-diff-crash")));
        assert!(err.format_cli_stderr().contains("exit 4"));

        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn merge_mode_succeeds_for_modified_clean_text_and_binary_uasset() {
        let fx = TestFixture::new();

        // Case 1: Clean resolved text file.
        let resolved_text = fx.root.join("resolved_text.dat");
        fs::write(&resolved_text, b"merged-clean-result\n").expect("write resolved text");

        let win_body = format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = resolved_text.display()
        );
        let unix_body = format!("cp \"{src}\" \"$6\"\nexit 0", src = resolved_text.display());
        let editor = write_executable_script(&fx.root, "merge_ok_text", &win_body, &unix_body);

        let outcome = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect("verified merge should succeed");

        assert_eq!(outcome.mode, MergeProxyMode::Merge);
        assert_eq!(outcome.editor_exit_code, 0);
        assert_eq!(
            outcome.verification,
            Some(MergeToolVerificationStatus::Resolved)
        );
        assert!(outcome.merged_written);
        assert_eq!(
            fs::read(&fx.merged).expect("read merged"),
            b"merged-clean-result\n"
        );
        fx.assert_temp_root_empty();

        // Case 2: Binary `.uasset` containing NUL bytes and marker-like sequences must NOT false-positive.
        let resolved_bin = fx.root.join("resolved_bin.uasset");
        let binary_payload = b"\xC1\x83\x2A\x9E\x00\x00<<<<<<< \x00=======\x00>>>>>>> \x00END";
        fs::write(&resolved_bin, binary_payload).expect("write binary fixture");

        let win_bin = format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = resolved_bin.display()
        );
        let unix_bin = format!("cp \"{src}\" \"$6\"\nexit 0", src = resolved_bin.display());
        let bin_editor = write_executable_script(&fx.root, "merge_ok_bin", &win_bin, &unix_bin);

        let bin_outcome = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: bin_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect("binary uasset merge should succeed");

        assert_eq!(
            bin_outcome.verification,
            Some(MergeToolVerificationStatus::Resolved)
        );
        assert_eq!(fs::read(&fx.merged).expect("read binary merged"), binary_payload);
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn merge_mode_succeeds_when_creating_previously_missing_merged_output() {
        let fx = TestFixture::new();
        let new_merged = fx.root.join("worktree").join("NewlyCreated.uasset");
        assert!(!new_merged.exists());

        let payload_file = fx.root.join("new_payload.uasset");
        fs::write(&payload_file, b"\x00\x01NEW_ASSET").expect("write payload");

        let win_body = format!(
            "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
            src = payload_file.display()
        );
        let unix_body = format!("cp \"{src}\" \"$6\"\nexit 0", src = payload_file.display());
        let editor = write_executable_script(&fx.root, "merge_create", &win_body, &unix_body);

        let outcome = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(new_merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect("creating missing merged file should verify as modified");

        assert_eq!(
            outcome.verification,
            Some(MergeToolVerificationStatus::Resolved)
        );
        assert_eq!(fs::read(&new_merged).expect("read created"), b"\x00\x01NEW_ASSET");
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn merge_mode_rejects_unmodified_timestamp_touch_conflict_markers_and_nonzero_exit() {
        let fx = TestFixture::new();
        let original_bytes = fs::read(&fx.merged).expect("read original merged");

        // 1. Editor exits 0 without modifying staged merged file -> MergeUnsaved.
        let noop_editor = write_executable_script(
            &fx.root,
            "merge_noop",
            "@echo off\r\nexit /B 0\r\n",
            "exit 0",
        );
        let err_noop = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: noop_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("unmodified merge must be rejected");
        assert_eq!(err_noop.exit_code, MergeProxyExitCode::MergeUnsaved);
        assert_eq!(fs::read(&fx.merged).unwrap(), original_bytes);
        fx.assert_temp_root_empty();

        // 2. Editor rewrites identical bytes (timestamp-only touch) -> MergeUnsaved.
        let copy_same_src = fx.root.join("same_copy.dat");
        fs::write(&copy_same_src, &original_bytes).expect("write same copy");
        let touch_editor = write_executable_script(
            &fx.root,
            "merge_touch",
            &format!(
                "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
                src = copy_same_src.display()
            ),
            &format!("cp \"{src}\" \"$6\"\nexit 0", src = copy_same_src.display()),
        );
        let err_touch = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: touch_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("identical-byte touch must be rejected");
        assert_eq!(err_touch.exit_code, MergeProxyExitCode::MergeUnsaved);
        assert_eq!(fs::read(&fx.merged).unwrap(), original_bytes);
        fx.assert_temp_root_empty();

        // 3. Editor modifies staged file but leaves Git conflict markers -> ConflictMarkersRemain.
        let partial_conflict = fx.root.join("still_conflicted.dat");
        fs::write(
            &partial_conflict,
            b"edited header\n<<<<<<< HEAD\nlocal\n=======\nserver\n>>>>>>> remote\n",
        )
        .expect("write conflicted fixture");
        let conflict_editor = write_executable_script(
            &fx.root,
            "merge_conflict",
            &format!(
                "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\nexit /B 0\r\n",
                src = partial_conflict.display()
            ),
            &format!("cp \"{src}\" \"$6\"\nexit 0", src = partial_conflict.display()),
        );
        let err_markers = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: conflict_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("remaining conflict markers must be rejected");
        assert_eq!(err_markers.exit_code, MergeProxyExitCode::ConflictMarkersRemain);
        // Crucial: original `--merged` must NOT have been overwritten with partial conflicted data!
        assert_eq!(fs::read(&fx.merged).unwrap(), original_bytes);
        fx.assert_temp_root_empty();

        // 4. Editor writes clean bytes BUT exits non-zero -> EditorFailed and original untouched!
        let clean_src = fx.root.join("clean_on_fail.dat");
        fs::write(&clean_src, b"clean-but-crashed\n").expect("write clean fixture");
        let crash_editor = write_executable_script(
            &fx.root,
            "merge_crash",
            &format!(
                "@echo off\r\ncopy /Y \"{src}\" \"%~6\" >nul\r\necho fatal-crash 1>&2\r\nexit /B 3\r\n",
                src = clean_src.display()
            ),
            &format!(
                "cp \"{src}\" \"$6\"\necho fatal-crash >&2\nexit 3",
                src = clean_src.display()
            ),
        );
        let err_crash = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: crash_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("non-zero editor exit must be rejected even if staged file changed");
        assert_eq!(err_crash.exit_code, MergeProxyExitCode::EditorFailed);
        assert_eq!(err_crash.error.technical.exit_code, Some(3));
        assert_eq!(fs::read(&fx.merged).unwrap(), original_bytes);
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn cancel_token_terminates_editor_and_cleans_isolated_temp_dir() {
        let fx = TestFixture::new();
        let slow_editor = write_executable_script(
            &fx.root,
            "slow_editor",
            "@echo off\r\npowershell.exe -NoLogo -NoProfile -Command \"Start-Sleep -Seconds 30\"\r\nexit /B 0\r\n",
            "sleep 30\nexit 0",
        );

        let token = CancellationToken::new();
        let cancel_handle = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            cancel_handle.cancel();
        });

        let mut opts = fx.options();
        opts.cancel_token = Some(token);

        let err = tokio::time::timeout(
            Duration::from_secs(10),
            run_merge_proxy_with_options(
                &MergeProxyArgs {
                    editor: slow_editor,
                    project: fx.project.clone(),
                    mode: MergeProxyMode::Diff,
                    remote: fx.remote.clone(),
                    local: fx.local.clone(),
                    base: None,
                    merged: None,
                },
                opts,
            ),
        )
        .await
        .expect("cancelled merge-proxy must exit promptly")
        .expect_err("cancelled merge-proxy must return error");

        assert_eq!(err.exit_code, MergeProxyExitCode::Cancelled);
        assert_eq!(err.error.category, ErrorCategory::Cancelled);
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn merge_mode_rejects_deleted_staged_output_and_preserves_original_file() {
        let fx = TestFixture::new();
        let original_bytes = fs::read(&fx.merged).expect("read original merged");

        // Zero-exit editor deletes the staged merged file instead of saving a valid asset.
        let delete_editor = write_executable_script(
            &fx.root,
            "merge_delete",
            "@echo off\r\ndel /F /Q \"%~6\"\r\nexit /B 0\r\n",
            "rm -f \"$6\"\nexit 0",
        );

        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: delete_editor,
                project: fx.project.clone(),
                mode: MergeProxyMode::Merge,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: Some(fx.base.clone()),
                merged: Some(fx.merged.clone()),
            },
            fx.options(),
        )
        .await
        .expect_err("deleting staged merged output must fail instead of deleting original --merged");

        assert_eq!(err.exit_code, MergeProxyExitCode::MergeUnsaved);
        assert!(fx.merged.is_file(), "original --merged file must remain on disk");
        assert_eq!(
            fs::read(&fx.merged).expect("read original merged"),
            original_bytes,
            "original --merged bytes must be preserved untouched"
        );
        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn overlapping_invocations_receive_distinct_isolated_temp_dirs_and_clean_up() {
        let fx = TestFixture::new();
        let rec1 = fx.root.join("overlap_1.txt");
        let rec2 = fx.root.join("overlap_2.txt");
        let gate = fx.root.join("overlap_release.gate");

        let make_editor = |name: &str, rec: &Path| {
            let win = format!(
                "@echo off\r\n\
                 >\"{rec}\" (\r\n\
                   echo REMOTE=%~3\r\n\
                   echo LOCAL=%~4\r\n\
                   echo TMP=%TMP%\r\n\
                 )\r\n\
                 powershell.exe -NoLogo -NoProfile -Command \"for ($i=0; $i -lt 200; $i++) {{ if (Test-Path '{gate}') {{ break }}; Start-Sleep -Milliseconds 25 }}\"\r\n\
                 exit /B 0\r\n",
                rec = rec.display(),
                gate = gate.display()
            );
            let unix = format!(
                "cat >\"{rec}\" <<EOF\n\
                 REMOTE=$3\n\
                 LOCAL=$4\n\
                 TMP=$TMP\n\
                 EOF\n\
                 i=0\n\
                 while [ ! -f \"{gate}\" ] && [ \"$i\" -lt 200 ]; do\n\
                   sleep 0.025\n\
                   i=$((i + 1))\n\
                 done\n\
                 exit 0",
                rec = rec.display(),
                gate = gate.display()
            );
            write_executable_script(&fx.root, name, &win, &unix)
        };

        let ed1 = make_editor("overlap_ed1", &rec1);
        let ed2 = make_editor("overlap_ed2", &rec2);

        let args1 = MergeProxyArgs {
            editor: ed1,
            project: fx.project.clone(),
            mode: MergeProxyMode::Diff,
            remote: fx.remote.clone(),
            local: fx.local.clone(),
            base: None,
            merged: None,
        };
        let args2 = MergeProxyArgs {
            editor: ed2,
            project: fx.project.clone(),
            mode: MergeProxyMode::Diff,
            remote: fx.remote.clone(),
            local: fx.local.clone(),
            base: None,
            merged: None,
        };

        let opts1 = fx.options();
        let opts2 = fx.options();

        let h1 = tokio::spawn(async move { run_merge_proxy_with_options(&args1, opts1).await });
        let h2 = tokio::spawn(async move { run_merge_proxy_with_options(&args2, opts2).await });

        // Wait until BOTH overlapping editors have written their isolated paths while both are live.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !(rec1.is_file() && rec2.is_file()) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for overlapping editors to start"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // Confirm two distinct per-invocation temp directories exist simultaneously right now.
        let active_dirs: Vec<PathBuf> = fs::read_dir(&fx.temp_root)
            .expect("read temp_root")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        assert_eq!(
            active_dirs.len(),
            2,
            "two overlapping invocations must create two distinct isolated temp directories; got: {active_dirs:?}"
        );

        // Release both editors.
        fs::write(&gate, b"go").expect("write gate");

        h1.await
            .expect("task 1 join")
            .expect("invocation 1 should succeed");
        h2.await
            .expect("task 2 join")
            .expect("invocation 2 should succeed");

        let parse_kv = |p: &Path| -> HashMap<String, String> {
            fs::read_to_string(p)
                .expect("read record")
                .lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect()
        };
        let m1 = parse_kv(&rec1);
        let m2 = parse_kv(&rec2);

        assert_ne!(m1["REMOTE"], m2["REMOTE"]);
        assert_ne!(m1["LOCAL"], m2["LOCAL"]);
        assert_ne!(m1["TMP"], m2["TMP"]);
        assert!(m1["REMOTE"].ends_with("Hero.uasset"));
        assert!(m2["REMOTE"].ends_with("Hero.uasset"));

        fx.assert_temp_root_empty();
    }

    #[tokio::test]
    async fn cancel_after_one_pipe_closes_early_does_not_double_poll_join_handle() {
        // Deterministic test: stdout duplex closes immediately while stderr stays open.
        // `drain_pipes` consumes stdout's JoinHandle, then outer `select!` cancels before
        // stderr finishes; `terminate_and_reap` must NOT re-poll the completed stdout handle.
        let (stdout_tx, stdout_rx) = tokio::io::duplex(64);
        let (_stderr_tx, stderr_rx) = tokio::io::duplex(64);
        drop(stdout_tx); // Close stdout immediately so stdout_task completes right away.

        let stdout_task = tokio::spawn(async move { read_bounded_tail(stdout_rx).await });
        let stderr_task = tokio::spawn(async move { read_bounded_tail(stderr_rx).await });

        // Spawn a real dummy child so `terminate_and_reap` exercises the full cleanup path.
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

        let mut cleanup = EditorCleanupGuard {
            tree_guard,
            stdout_task: Some(stdout_task),
            stderr_task: Some(stderr_task),
        };

        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            // Give `drain_pipes` time to consume the already-finished `stdout_task`.
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel_trigger.cancel();
        });

        let cancelled = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                // `stdout_task` must already have been cleared; `stderr_task` is still owned.
                assert!(cleanup.stdout_task.is_none());
                assert!(cleanup.stderr_task.is_some());
                cleanup.terminate_and_reap(&mut child).await;
                true
            }
            _ = cleanup.drain_pipes("dummy") => false,
        };
        assert!(cancelled, "expected cancellation while stderr remained open");
    }

    #[tokio::test]
    async fn startup_and_staging_interruption_aborts_copy_and_cleans_partial_temp_dir() {
        let fx = TestFixture::new();
        let editor_ran_marker = fx.root.join("editor_should_not_run.txt");
        let editor = write_executable_script(
            &fx.root,
            "never_run_editor",
            &format!(
                "@echo off\r\necho RAN>\"{}\"\r\nexit /B 0\r\n",
                editor_ran_marker.display()
            ),
            &format!("echo RAN > \"{}\"\nexit 0", editor_ran_marker.display()),
        );

        // 1. Synchronous OS interrupt handler registration works before yielding/staging.
        let _handlers = CliInterruptHandlers::register();

        // 2. Pre-cancelled token at startup exits Cancelled without creating temp dirs or launching editor.
        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        let mut pre_opts = fx.options();
        pre_opts.cancel_token = Some(pre_cancel);

        let err = run_merge_proxy_with_options(
            &MergeProxyArgs {
                editor: editor.clone(),
                project: fx.project.clone(),
                mode: MergeProxyMode::Diff,
                remote: fx.remote.clone(),
                local: fx.local.clone(),
                base: None,
                merged: None,
            },
            pre_opts,
        )
        .await
        .expect_err("pre-cancelled startup must return Cancelled");
        assert_eq!(err.exit_code, MergeProxyExitCode::Cancelled);
        assert!(!editor_ran_marker.exists(), "editor must not launch on startup cancel");
        fx.assert_temp_root_empty();

        // 3. Mid-staging cancellation: a reader that cancels after yielding the first chunk aborts
        //    staging cleanly, closes file handles, and leaves zero partial temp files on drop.
        struct CancellingAfterFirstChunkReader {
            chunks_left: usize,
            cancel: CancellationToken,
        }
        impl Read for CancellingAfterFirstChunkReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.chunks_left == 0 {
                    return Ok(0);
                }
                self.chunks_left -= 1;
                let len = buf.len().min(4096);
                buf[..len].fill(0xAB);
                // Cancel right after the first chunk so the next check aborts mid-copy.
                self.cancel.cancel();
                Ok(len)
            }
        }

        let staging_dir = create_isolated_temp_dir(Some(&fx.temp_root)).expect("create staging dir");
        let partial_path = staging_dir.path().join("partial.uasset");
        let mid_cancel = CancellationToken::new();
        {
            let mut reader = CancellingAfterFirstChunkReader {
                chunks_left: 10,
                cancel: mid_cancel.clone(),
            };
            let mut writer = fs::File::create(&partial_path).expect("create partial file");
            let completed = copy_reader_to_writer_cancellable(
                &mut reader,
                &mut writer,
                Some(&mid_cancel),
            )
            .expect("cancellable copy should not fail with IO error");
            assert!(!completed, "copy must abort mid-stream when cancelled");
            assert_eq!(reader.chunks_left, 9, "must stop immediately after cancellation");
        }
        // Dropping `staging_dir` removes the partial file and temp directory cleanly.
        drop(staging_dir);
        fx.assert_temp_root_empty();
    }

    use std::collections::HashMap;
}
