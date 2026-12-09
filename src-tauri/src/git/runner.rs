//! Async Git plumbing runner with forced environment/config overrides,
//! literal NUL-delimited stdin pathspecs, progress parsing, process-tree cancellation,
//! and structured error classification.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::Command;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::cancellation::CancellationToken;
use crate::git::parsers::{
    parse_ahead_behind, parse_diff_name_status_z, parse_for_each_ref, parse_lfs_locks_json,
    parse_log_commits, parse_push_porcelain, parse_status_porcelain_v2_z, parse_unmerged_z,
    AheadBehind, CommitInfo, DiffEntry, GitRef, GitStatus, LfsLock, PushResult,
    FOR_EACH_REF_FORMAT, LOG_COMMIT_FORMAT,
};
use crate::git::progress::{parse_progress_line, GitProgress, ProgressStreamSplitter};
use crate::git::resolve::{resolve_git, ResolvedGit};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};

/// Mandatory environment variables enforced on every Git invocation.
pub const MANDATORY_GIT_ENV: [(&str, &str); 3] = [
    ("LC_ALL", "C"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_EDITOR", "true"),
];

/// Mandatory per-invocation `-c key=value` overrides enforced on every Git command.
///
/// Always appended *after* any caller-provided `-c` overrides so they take precedence.
/// GitQuay never mutates global `~/.gitconfig`, never deletes `etc/gitconfig`, and never
/// silently disables `http.sslVerify`.
pub const MANDATORY_GIT_CONFIG: [(&str, &str); 4] = [
    ("core.quotePath", "false"),
    ("color.ui", "never"),
    ("difftool.prompt", "false"),
    ("mergetool.keepBackup", "false"),
];

/// Callback invoked whenever a structured `--progress` event is parsed from Git's `stderr`.
pub type ProgressCallback = Arc<dyn Fn(GitProgress) + Send + Sync>;

/// Encodes a sequence of file paths as NUL-delimited bytes for
/// `--pathspec-from-file=- --pathspec-file-nul`.
pub fn encode_nul_pathspecs<I, S>(paths: I) -> Vec<u8>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut buf = Vec::new();
    for path in paths {
        buf.extend_from_slice(path.as_ref().as_bytes());
        buf.push(0);
    }
    buf
}

/// Shared low-level Git `Command` constructor used by both [`GitRunner`] and version/LFS probes.
///
/// Applies mandatory `-c` flags (after any caller overrides), mandatory environment variables,
/// and OS-specific process creation flags (`CREATE_NO_WINDOW`, plus `CREATE_SUSPENDED` +
/// `kill_on_drop` when `managed_tree` is `true`).
pub(crate) fn build_git_process_command(
    git_exe: &Path,
    full_args: &[String],
    cwd: Option<&Path>,
    extra_env: &[(String, String)],
    has_stdin: bool,
    managed_tree: bool,
) -> Command {
    let mut proc_cmd = Command::new(git_exe);
    proc_cmd.args(full_args);

    if let Some(dir) = cwd {
        proc_cmd.current_dir(dir);
    }

    for (k, v) in extra_env {
        proc_cmd.env(k, v);
    }
    // Apply mandatory env vars last so callers cannot accidentally override them.
    for (k, v) in MANDATORY_GIT_ENV {
        proc_cmd.env(k, v);
    }

    if has_stdin {
        proc_cmd.stdin(Stdio::piped());
    } else {
        proc_cmd.stdin(Stdio::null());
    }
    proc_cmd.stdout(Stdio::piped());
    proc_cmd.stderr(Stdio::piped());
    configure_command(&mut proc_cmd, managed_tree);

    proc_cmd
}

/// Builds a standard Git argument vector with mandatory `-c` flags placed after any
/// caller-provided `-c` overrides (and optional `--literal-pathspecs`) before the subcommand.
pub(crate) fn build_git_argv(
    caller_configs: &[(String, String)],
    literal_pathspecs: bool,
    subcommand: &str,
    args: &[String],
) -> Vec<String> {
    let extra_literal = usize::from(literal_pathspecs);
    let mut argv = Vec::with_capacity(
        (caller_configs.len() + MANDATORY_GIT_CONFIG.len()) * 2 + extra_literal + 1 + args.len(),
    );

    // Caller overrides first so mandatory flags always win if keys collide (case-insensitively).
    for (k, v) in caller_configs {
        argv.push("-c".to_string());
        argv.push(format!("{k}={v}"));
    }

    for (k, v) in MANDATORY_GIT_CONFIG {
        argv.push("-c".to_string());
        argv.push(format!("{k}={v}"));
    }

    if literal_pathspecs {
        argv.push("--literal-pathspecs".to_string());
    }

    argv.push(subcommand.to_string());
    argv.extend(args.iter().cloned());
    argv
}

/// Builder describing a single Git invocation executed by [`GitRunner`].
pub struct GitCommand {
    subcommand: String,
    args: Vec<String>,
    config_overrides: Vec<(String, String)>,
    extra_env: Vec<(String, String)>,
    literal_pathspecs: bool,
    cwd: Option<PathBuf>,
    stdin_bytes: Option<Vec<u8>>,
    stage: String,
    ssh_public_url: Option<String>,
    cancel_token: Option<CancellationToken>,
    on_progress: Option<ProgressCallback>,
}

impl GitCommand {
    /// Creates a new Git command for `subcommand` (e.g. `"status"`, `"diff"`, `"push"`).
    pub fn new(subcommand: impl Into<String>) -> Self {
        let sub = subcommand.into();
        let stage = format!("git.{sub}");
        Self {
            subcommand: sub,
            args: Vec::new(),
            config_overrides: Vec::new(),
            extra_env: Vec::new(),
            literal_pathspecs: false,
            cwd: None,
            stdin_bytes: None,
            stage,
            ssh_public_url: None,
            cancel_token: None,
            on_progress: None,
        }
    }

    /// Sets the working directory for this command.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Appends a single argument after the subcommand.
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends multiple arguments after the subcommand.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Adds a per-invocation `-c key=value` override without touching `~/.gitconfig`.
    ///
    /// Note: [`MANDATORY_GIT_CONFIG`] flags are always placed after caller overrides so they
    /// cannot be weakened by caller arguments.
    pub fn config(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config_overrides.push((key.into(), value.into()));
        self
    }

    /// Adds an extra per-invocation environment variable.
    ///
    /// Note: [`MANDATORY_GIT_ENV`] (`LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`)
    /// is always applied afterwards and cannot be overridden.
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.push((key.into(), value.into()));
        self
    }

    /// Forces Git to treat all pathspecs literally (`--literal-pathspecs`), disabling glob
    /// expansion (`*`, `?`, `[1]`) and pathspec magic (`:(...)`).
    pub fn literal_pathspecs(mut self) -> Self {
        self.literal_pathspecs = true;
        self
    }

    /// Provides raw bytes to write to the child process's `stdin`.
    pub fn stdin_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.stdin_bytes = Some(bytes);
        self
    }

    /// Passes a literal path list via `--literal-pathspecs` + `--pathspec-from-file=-` +
    /// `--pathspec-file-nul` over `stdin`, completely avoiding Windows command-line length
    /// limits, quoting issues, and accidental glob matching (such as `asset[1].txt`).
    pub fn pathspecs_nul<I, S>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.literal_pathspecs = true;
        self.args.push("--pathspec-from-file=-".to_string());
        self.args.push("--pathspec-file-nul".to_string());
        self.stdin_bytes = Some(encode_nul_pathspecs(paths));
        self
    }

    /// Overrides the error reporting stage (e.g. `"push.send"`).
    pub fn stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = stage.into();
        self
    }

    /// Attaches an optional provider SSH settings URL used in auth error recovery actions.
    pub fn ssh_public_url(mut self, url: Option<String>) -> Self {
        self.ssh_public_url = url;
        self
    }

    /// Attaches a [`CancellationToken`] that cleanly terminates the child process tree when cancelled.
    pub fn cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    /// Attaches an optional [`CancellationToken`].
    pub fn maybe_cancel_token(mut self, token: Option<CancellationToken>) -> Self {
        self.cancel_token = token;
        self
    }

    /// Attaches a real-time callback for structured `--progress` events parsed from `stderr`.
    pub fn on_progress(mut self, callback: ProgressCallback) -> Self {
        self.on_progress = Some(callback);
        self
    }

    /// Attaches an optional progress callback.
    pub fn maybe_on_progress(mut self, callback: Option<ProgressCallback>) -> Self {
        self.on_progress = callback;
        self
    }

    /// Builds the full argument vector passed to the Git executable:
    /// caller `-c` flags -> mandatory `-c` flags -> optional `--literal-pathspecs` -> subcommand -> arguments.
    pub fn build_args(&self) -> Vec<String> {
        build_git_argv(
            &self.config_overrides,
            self.literal_pathspecs,
            &self.subcommand,
            &self.args,
        )
    }
}

/// Output captured from a completed Git command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    /// Raw `stdout` bytes (preserving NUL bytes for `-z` plumbing commands).
    pub stdout: Vec<u8>,
    /// Raw `stderr` bytes.
    pub stderr: Vec<u8>,
    /// Non-progress `stderr` lines (progress lines are excluded so they are never treated as errors).
    pub error_stderr: String,
    /// Structured `--progress` events parsed from `stderr`.
    pub progress_events: Vec<GitProgress>,
    /// Process exit code.
    pub exit_code: i32,
}

impl GitOutput {
    /// Returns `stdout` decoded as UTF-8 (lossy).
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Returns `stderr` decoded as UTF-8 (lossy).
    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Test-only callback notified on every [`GitRunner::run`] invocation with `(subcommand, full_args)`.
#[cfg(test)]
pub type CommandObserver = Arc<dyn Fn(&str, &[String]) + Send + Sync>;

/// Test-only callback notified on every [`GitRunner::run`] invocation with `(subcommand, extra_env)`.
#[cfg(test)]
pub type EnvObserver = Arc<dyn Fn(&str, &[(String, String)]) + Send + Sync>;

/// Dedicated async Git plumbing runner.
#[derive(Clone)]
pub struct GitRunner {
    git_exe: PathBuf,
    trusted_directories: Arc<RwLock<Vec<String>>>,
    #[cfg(test)]
    command_observer: Option<CommandObserver>,
    #[cfg(test)]
    env_observer: Option<EnvObserver>,
}

impl std::fmt::Debug for GitRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitRunner")
            .field("git_exe", &self.git_exe)
            .finish()
    }
}

impl GitRunner {
    /// Creates a [`GitRunner`] bound to a specific Git executable path.
    pub fn new(git_exe: impl Into<PathBuf>) -> Self {
        Self {
            git_exe: git_exe.into(),
            trusted_directories: Arc::new(RwLock::new(Vec::new())),
            #[cfg(test)]
            command_observer: None,
            #[cfg(test)]
            env_observer: None,
        }
    }

    /// Creates a [`GitRunner`] from a [`ResolvedGit`] installation.
    pub fn from_resolved(resolved: &ResolvedGit) -> Self {
        Self {
            git_exe: resolved.executable.clone(),
            trusted_directories: Arc::new(RwLock::new(Vec::new())),
            #[cfg(test)]
            command_observer: None,
            #[cfg(test)]
            env_observer: None,
        }
    }

    /// Attaches a shared trusted-directories list applied per invocation via `-c safe.directory=...`
    /// without ever mutating global `~/.gitconfig`.
    pub fn with_trusted_directories(mut self, dirs: Arc<RwLock<Vec<String>>>) -> Self {
        self.trusted_directories = dirs;
        self
    }

    /// Attaches a test-only command observer notified before every Git invocation (including
    /// forbidden subcommands such as `stash`), enabling command-level invariant assertions.
    #[cfg(test)]
    pub fn with_command_observer(mut self, observer: CommandObserver) -> Self {
        self.command_observer = Some(observer);
        self
    }

    /// Attaches a test-only environment observer notified before every Git invocation with the
    /// subcommand and caller-specified extra environment variables.
    #[cfg(test)]
    pub fn with_env_observer(mut self, observer: EnvObserver) -> Self {
        self.env_observer = Some(observer);
        self
    }

    /// Resolves a compatible Git installation on the host and constructs a [`GitRunner`].
    pub async fn resolve_default(user_override: Option<PathBuf>) -> Result<Self, AppError> {
        let resolved = resolve_git(user_override).await.map_err(AppError::from)?;
        Ok(Self::from_resolved(&resolved))
    }

    /// Returns the path to the Git executable used by this runner.
    pub fn executable(&self) -> &Path {
        &self.git_exe
    }

    /// Executes a [`GitCommand`] asynchronously with forced environment variables,
    /// mandatory `-c` overrides, optional literal NUL stdin pathspecs, progress parsing,
    /// and process-tree cancellation support.
    pub async fn run(&self, command: GitCommand) -> Result<GitOutput, AppError> {
        let stage = command.stage.clone();
        let trusted: Vec<String> = self
            .trusted_directories
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut full_args = Vec::with_capacity(trusted.len() * 2 + command.args.len() + 12);
        for dir in trusted {
            full_args.push("-c".to_string());
            full_args.push(format!("safe.directory={dir}"));
        }
        full_args.extend(command.build_args());

        #[cfg(test)]
        if let Some(observer) = &self.command_observer {
            observer(&command.subcommand, &full_args);
        }
        #[cfg(test)]
        if let Some(observer) = &self.env_observer {
            observer(&command.subcommand, &command.extra_env);
        }

        // Hard architectural invariant: GitQuay must never invoke `git stash`.
        if command.subcommand.eq_ignore_ascii_case("stash") {
            return Err(AppError::invalid_input(
                stage,
                "GitQuay forbids invoking 'git stash'; use the Zero-Stash Transaction Engine instead.",
            ));
        }

        let command_preview = format_command_preview(&self.git_exe, &full_args);

        if let Some(ref token) = command.cancel_token {
            if token.is_cancelled() {
                return Err(cancelled_error(&stage, &command_preview));
            }
        }

        let mut proc_cmd = build_git_process_command(
            &self.git_exe,
            &full_args,
            command.cwd.as_deref(),
            &command.extra_env,
            command.stdin_bytes.is_some(),
            true,
        );

        let mut child = proc_cmd.spawn().map_err(|err| {
            AppError::new(
                ErrorCategory::Io,
                &stage,
                "Failed to Start Git",
                format!(
                    "Could not start Git executable '{}': {err}",
                    self.git_exe.display()
                ),
                TechnicalDetails::new()
                    .with_command(&command_preview)
                    .with_file_path(self.git_exe.display().to_string()),
                vec![
                    RecoveryAction::OpenSettings {
                        section: Some("git".to_string()),
                    },
                    RecoveryAction::Retry,
                ],
                true,
            )
        })?;

        let tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|reason| {
            AppError::new(
                ErrorCategory::Platform,
                &stage,
                "Failed to Initialize Git Process Guard",
                format!("Could not attach process-tree guard to Git child process: {reason}"),
                TechnicalDetails::new().with_command(&command_preview),
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            )
        })?;

        // Write stdin payload asynchronously if present.
        let stdin_task = if let Some(payload) = command.stdin_bytes {
            let stdin = child.stdin.take().ok_or_else(|| {
                AppError::internal(&stage, "Git child process stdin pipe was unavailable")
            })?;
            Some(tokio::spawn(async move {
                write_stdin_stream(stdin, &payload).await
            }))
        } else {
            None
        };

        // Drain stdout concurrently to prevent pipe deadlocks.
        let stdout_pipe = child.stdout.take().ok_or_else(|| {
            AppError::internal(&stage, "Git child process stdout pipe was unavailable")
        })?;
        let stdout_task = tokio::spawn(async move { read_stdout_stream(stdout_pipe).await });

        // Drain stderr concurrently, parsing `--progress` lines as they arrive.
        let stderr_pipe = child.stderr.take().ok_or_else(|| {
            AppError::internal(&stage, "Git child process stderr pipe was unavailable")
        })?;
        let progress_cb = command.on_progress.clone();
        let stderr_task =
            tokio::spawn(async move { read_stderr_stream(stderr_pipe, progress_cb).await });

        // RAII guard owns the process-tree guard and all required pipe tasks by construction.
        // Ensures cancellation, early error return, OR dropping this future always terminates
        // the process tree and aborts pipe tasks.
        let mut cleanup = RunCleanupGuard::new(tree_guard, stdin_task, stdout_task, stderr_task);

        let cancel_token = command.cancel_token.clone();

        // Phase 1: Drain all pipes BEFORE reaping `child` via `child.wait()`.
        // Keeping the child unreaped until pipe draining completes guarantees on Unix that
        // the process-group leader remains in the process table and its PGID cannot be reused
        // while descendants may still hold pipes open.
        let (stdin_res, stdout_res, stderr_res) = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(cancelled_error(&stage, &command_preview));
                }
                drained = cleanup.drain_pipes(&stage) => drained?,
            }
        } else {
            cleanup.drain_pipes(&stage).await?
        };

        // Phase 2: Reap the child process while still observing cancellation (in case the child
        // closed stdout/stderr before exiting).
        let exit_status = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(cancelled_error(&stage, &command_preview));
                }
                status_res = child.wait() => {
                    status_res.map_err(|err| process_io_error(&stage, &command_preview, "waiting for Git process", err))?
                }
            }
        } else {
            child
                .wait()
                .await
                .map_err(|err| process_io_error(&stage, &command_preview, "waiting for Git process", err))?
        };

        // All pipes have drained and the child has been reaped; disarm Drop termination.
        cleanup.disarm();

        // Propagate pipe I/O and task join errors rather than silently swallowing them.
        if let Some(join_res) = stdin_res {
            let io_res = join_res.map_err(|err| {
                AppError::internal(
                    &stage,
                    format!("Git stdin writer task failed unexpectedly: {err}"),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_preview))
            })?;
            if let Err(err) = io_res {
                // If Git exited non-zero before consuming stdin (BrokenPipe), let Git's own
                // structured error classification report the root cause. On exit 0, any write
                // error (including BrokenPipe) means stdin was not fully delivered.
                if exit_status.success() || err.kind() != io::ErrorKind::BrokenPipe {
                    return Err(process_io_error(
                        &stage,
                        &command_preview,
                        "writing to Git stdin",
                        err,
                    ));
                }
            }
        }

        let stdout = stdout_res
            .map_err(|err| {
                AppError::internal(
                    &stage,
                    format!("Git stdout reader task failed unexpectedly: {err}"),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_preview))
            })?
            .map_err(|err| {
                process_io_error(&stage, &command_preview, "reading Git stdout", err)
            })?;

        let (stderr, progress_events, error_stderr) = stderr_res
            .map_err(|err| {
                AppError::internal(
                    &stage,
                    format!("Git stderr reader task failed unexpectedly: {err}"),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_preview))
            })?
            .map_err(|err| {
                process_io_error(&stage, &command_preview, "reading Git stderr", err)
            })?;

        let exit_code = exit_status.code().unwrap_or(-1);
        let output = GitOutput {
            stdout,
            stderr,
            error_stderr,
            progress_events,
            exit_code,
        };

        if exit_status.success() {
            Ok(output)
        } else {
            Err(classify_git_error(
                &stage,
                &command_preview,
                command.cwd.as_deref(),
                command.ssh_public_url,
                &output,
            ))
        }
    }

    // -----------------------------------------------------------------------
    // High-level typed plumbing commands (SPEC Section 5)
    // -----------------------------------------------------------------------

    /// Runs `git status --porcelain=v2 -z --branch --untracked-files=all` with
    /// `GIT_OPTIONAL_LOCKS=0` so read-only status queries never refresh `.git/index` or
    /// self-trigger the filesystem watcher.
    pub async fn status(
        &self,
        repo_path: &Path,
        cancel: Option<CancellationToken>,
    ) -> Result<GitStatus, AppError> {
        let output = self
            .run(
                GitCommand::new("status")
                    .cwd(repo_path)
                    .env("GIT_OPTIONAL_LOCKS", "0")
                    .args(["--porcelain=v2", "-z", "--branch", "--untracked-files=all"])
                    .stage("git.status")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_status_porcelain_v2_z(&output.stdout)
    }

    /// Runs `git diff --name-status -z <rev_a> <rev_b>` with `GIT_OPTIONAL_LOCKS=0`.
    pub async fn diff_name_status(
        &self,
        repo_path: &Path,
        rev_a: &str,
        rev_b: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<DiffEntry>, AppError> {
        let output = self
            .run(
                GitCommand::new("diff")
                    .cwd(repo_path)
                    .env("GIT_OPTIONAL_LOCKS", "0")
                    .args(["--name-status", "-z", rev_a, rev_b])
                    .stage("git.diff")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_diff_name_status_z(&output.stdout)
    }

    /// Runs `git diff --name-only --diff-filter=U -z` with `GIT_OPTIONAL_LOCKS=0`.
    pub async fn unmerged_files(
        &self,
        repo_path: &Path,
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<String>, AppError> {
        let output = self
            .run(
                GitCommand::new("diff")
                    .cwd(repo_path)
                    .env("GIT_OPTIONAL_LOCKS", "0")
                    .args(["--name-only", "--diff-filter=U", "-z"])
                    .stage("git.unmerged")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_unmerged_z(&output.stdout)
    }

    /// Runs `git for-each-ref` with [`FOR_EACH_REF_FORMAT`].
    ///
    /// When `patterns` is empty, defaults to `["refs/heads", "refs/remotes/origin"]`.
    pub async fn for_each_ref(
        &self,
        repo_path: &Path,
        patterns: &[&str],
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<GitRef>, AppError> {
        let mut cmd = GitCommand::new("for-each-ref")
            .cwd(repo_path)
            .arg(format!("--format={FOR_EACH_REF_FORMAT}"))
            .stage("git.refs")
            .maybe_cancel_token(cancel);

        if patterns.is_empty() {
            cmd = cmd.args(["refs/heads", "refs/remotes/origin"]);
        } else {
            cmd = cmd.args(patterns.iter().copied());
        }

        let output = self.run(cmd).await?;
        parse_for_each_ref(&output.stdout)
    }

    /// Runs `git log --first-parent -n <limit>` with [`LOG_COMMIT_FORMAT`].
    pub async fn log_first_parent(
        &self,
        repo_path: &Path,
        limit: usize,
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<CommitInfo>, AppError> {
        let output = self
            .run(
                GitCommand::new("log")
                    .cwd(repo_path)
                    .args([
                        "--first-parent",
                        "-n",
                        &limit.to_string(),
                        &format!("--format={LOG_COMMIT_FORMAT}"),
                    ])
                    .stage("git.log")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_log_commits(&output.stdout)
    }

    /// Runs `git rev-list --left-right --count <left_ref>...<right_ref>`.
    pub async fn ahead_behind(
        &self,
        repo_path: &Path,
        left_ref: &str,
        right_ref: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<AheadBehind, AppError> {
        let range = format!("{left_ref}...{right_ref}");
        let output = self
            .run(
                GitCommand::new("rev-list")
                    .cwd(repo_path)
                    .args(["--left-right", "--count", &range])
                    .stage("git.ahead_behind")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_ahead_behind(&output.stdout_str())
    }

    /// Runs `git push --porcelain --progress <remote> <refspec>`.
    pub async fn push_porcelain(
        &self,
        repo_path: &Path,
        remote: &str,
        refspec: &str,
        on_progress: Option<ProgressCallback>,
        cancel: Option<CancellationToken>,
    ) -> Result<PushResult, AppError> {
        let output = self
            .run(
                GitCommand::new("push")
                    .cwd(repo_path)
                    .args(["--porcelain", "--progress", remote, refspec])
                    .stage("push.send")
                    .maybe_on_progress(on_progress)
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_push_porcelain(&output.stdout_str())
    }

    /// Runs `git lfs locks --json`.
    pub async fn lfs_locks(
        &self,
        repo_path: &Path,
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<LfsLock>, AppError> {
        let output = self
            .run(
                GitCommand::new("lfs")
                    .cwd(repo_path)
                    .args(["locks", "--json"])
                    .stage("git.lfs_locks")
                    .maybe_cancel_token(cancel),
            )
            .await?;
        parse_lfs_locks_json(&output.stdout_str())
    }

    /// Stages the given literal file paths via
    /// `git --literal-pathspecs add --pathspec-from-file=- --pathspec-file-nul`.
    pub async fn add_paths<I, S>(
        &self,
        repo_path: &Path,
        paths: I,
        cancel: Option<CancellationToken>,
    ) -> Result<(), AppError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.run(
            GitCommand::new("add")
                .cwd(repo_path)
                .pathspecs_nul(paths)
                .stage("git.add")
                .maybe_cancel_token(cancel),
        )
        .await?;
        Ok(())
    }
}

/// Writes `payload` completely to `writer` and shuts it down so the child sees EOF.
pub(crate) async fn write_stdin_stream<W: AsyncWrite + Unpin>(
    mut writer: W,
    payload: &[u8],
) -> io::Result<()> {
    writer.write_all(payload).await?;
    writer.shutdown().await?;
    Ok(())
}

/// Reads all bytes from `reader`, propagating any I/O error.
pub(crate) async fn read_stdout_stream<R: AsyncRead + Unpin>(mut reader: R) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).await?;
    Ok(buf)
}

/// Reads all bytes from `reader` while incrementally parsing `--progress` lines,
/// propagating any I/O error.
pub(crate) async fn read_stderr_stream<R: AsyncRead + Unpin>(
    mut reader: R,
    progress_cb: Option<ProgressCallback>,
) -> io::Result<(Vec<u8>, Vec<GitProgress>, String)> {
    let mut raw = Vec::new();
    let mut progress_events = Vec::new();
    let mut non_progress_lines = Vec::new();
    let mut splitter = ProgressStreamSplitter::new();

    let mut chunk = [0u8; 4096];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let slice = &chunk[..n];
        raw.extend_from_slice(slice);
        for line in splitter.push_chunk(slice) {
            handle_stderr_line(
                line,
                &progress_cb,
                &mut progress_events,
                &mut non_progress_lines,
            );
        }
    }

    if let Some(tail) = splitter.finish() {
        handle_stderr_line(
            tail,
            &progress_cb,
            &mut progress_events,
            &mut non_progress_lines,
        );
    }

    Ok((raw, progress_events, non_progress_lines.join("\n")))
}

type StderrCapture = (Vec<u8>, Vec<GitProgress>, String);
type StdinJoinResult = Result<io::Result<()>, tokio::task::JoinError>;
type StdoutJoinResult = Result<io::Result<Vec<u8>>, tokio::task::JoinError>;
type StderrJoinResult = Result<io::Result<StderrCapture>, tokio::task::JoinError>;

/// RAII guard owning the child's [`ProcessTreeGuard`] and pipe reader/writer tasks.
///
/// Guarantees a single common cleanup path on cancellation, early error return, or future drop
/// (e.g. `tokio::time::timeout` / `JoinHandle::abort`).
struct RunCleanupGuard {
    tree_guard: ProcessTreeGuard,
    stdin_task: Option<tokio::task::JoinHandle<io::Result<()>>>,
    stdout_task: Option<tokio::task::JoinHandle<io::Result<Vec<u8>>>>,
    stderr_task: Option<tokio::task::JoinHandle<io::Result<StderrCapture>>>,
}

impl RunCleanupGuard {
    fn new(
        tree_guard: ProcessTreeGuard,
        stdin_task: Option<tokio::task::JoinHandle<io::Result<()>>>,
        stdout_task: tokio::task::JoinHandle<io::Result<Vec<u8>>>,
        stderr_task: tokio::task::JoinHandle<io::Result<StderrCapture>>,
    ) -> Self {
        Self {
            tree_guard,
            stdin_task,
            stdout_task: Some(stdout_task),
            stderr_task: Some(stderr_task),
        }
    }

    async fn terminate_and_reap(&mut self, child: &mut tokio::process::Child) {
        self.tree_guard.terminate(child).await;
        self.abort_pipe_tasks();
    }

    fn abort_all(&mut self) {
        self.tree_guard.terminate_descendants();
        self.abort_pipe_tasks();
    }

    fn abort_pipe_tasks(&mut self) {
        if let Some(handle) = self.stdin_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.stdout_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.stderr_task.take() {
            handle.abort();
        }
    }

    async fn drain_pipes(
        &mut self,
        stage: &str,
    ) -> Result<(Option<StdinJoinResult>, StdoutJoinResult, StderrJoinResult), AppError> {
        let stdin_fut = async {
            match self.stdin_task.as_mut() {
                Some(handle) => Some(handle.await),
                None => None,
            }
        };
        let stdout_handle = self.stdout_task.as_mut().ok_or_else(|| {
            AppError::internal(stage, "Git stdout reader task was unexpectedly absent")
        })?;
        let stderr_handle = self.stderr_task.as_mut().ok_or_else(|| {
            AppError::internal(stage, "Git stderr reader task was unexpectedly absent")
        })?;

        let (stdin_res, stdout_res, stderr_res) =
            tokio::join!(stdin_fut, stdout_handle, stderr_handle);

        self.stdin_task = None;
        self.stdout_task = None;
        self.stderr_task = None;
        Ok((stdin_res, stdout_res, stderr_res))
    }

    fn disarm(&mut self) {
        self.tree_guard.disarm();
    }
}

impl Drop for RunCleanupGuard {
    fn drop(&mut self) {
        self.abort_all();
    }
}

fn process_io_error(
    stage: &str,
    command_preview: &str,
    action: &str,
    err: io::Error,
) -> AppError {
    AppError::new(
        ErrorCategory::Io,
        stage,
        "Git Process I/O Error",
        format!("I/O error while {action}: {err}"),
        TechnicalDetails::new().with_command(command_preview),
        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
        true,
    )
}

fn handle_stderr_line(
    line: String,
    callback: &Option<ProgressCallback>,
    progress_events: &mut Vec<GitProgress>,
    non_progress_lines: &mut Vec<String>,
) {
    if let Some(event) = parse_progress_line(&line) {
        if let Some(cb) = callback {
            cb(event.clone());
        }
        progress_events.push(event);
    } else if !line.trim().is_empty() {
        non_progress_lines.push(line);
    }
}

fn format_command_preview(git_exe: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(git_exe.display().to_string());
    parts.extend(args.iter().cloned());
    parts.join(" ")
}

fn cancelled_error(stage: &str, command_preview: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        stage,
        "Operation Cancelled",
        "The Git operation was cancelled by the user.",
        TechnicalDetails::new().with_command(command_preview),
        vec![RecoveryAction::Retry],
        true,
    )
}

/// Maps a non-zero Git process exit into a structured, secret-redacted [`AppError`].
///
/// Classification order ensures auth and network failures are never misclassified as
/// non-fast-forward push rejections, and raw stderr is reserved strictly for sanitized
/// [`TechnicalDetails`] rather than copied into the user-facing message.
pub fn classify_git_error(
    stage: &str,
    command_preview: &str,
    cwd: Option<&Path>,
    ssh_public_url: Option<String>,
    output: &GitOutput,
) -> AppError {
    let stdout_str = output.stdout_str();
    let stderr_for_diag = if output.error_stderr.is_empty() {
        output.stderr_str()
    } else {
        output.error_stderr.clone()
    };

    let mut technical = TechnicalDetails::new()
        .with_command(command_preview)
        .with_exit_code(output.exit_code)
        .with_stdout(&stdout_str)
        .with_stderr(&stderr_for_diag);

    if let Some(dir) = cwd {
        technical = technical.with_file_path(dir.display().to_string());
    }

    let stderr_lower = stderr_for_diag.to_ascii_lowercase();
    let combined_lower = format!("{stderr_lower}\n{}", stdout_str.to_ascii_lowercase());

    // 1. Dubious ownership (`safe.directory`)
    if combined_lower.contains("detected dubious ownership in repository") {
        let repo_path = cwd
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        return AppError::git_repo_ownership(stage, repo_path, technical);
    }

    // 2. SSH authentication errors (checked before push rejection)
    if combined_lower.contains("permission denied (publickey")
        || combined_lower.contains("host key verification failed")
        || (combined_lower.contains("could not read from remote repository")
            && (combined_lower.contains("ssh") || combined_lower.contains("publickey")))
    {
        return AppError::git_auth_ssh(stage, ssh_public_url, technical);
    }

    // 3. HTTPS authentication errors (checked before push rejection)
    if combined_lower.contains("authentication failed for")
        || combined_lower.contains("could not read username")
        || combined_lower.contains("terminal prompts disabled")
        || combined_lower.contains("returned error: 401")
        || combined_lower.contains("returned error: 403")
    {
        return AppError::git_auth_https(stage, ssh_public_url, technical);
    }

    // 4. Network connectivity errors (checked before push rejection)
    if combined_lower.contains("could not resolve host")
        || combined_lower.contains("failed to connect")
        || combined_lower.contains("connection timed out")
        || combined_lower.contains("connection refused")
    {
        return AppError::new(
            ErrorCategory::Network,
            stage,
            "Network Connection Failed",
            "Could not reach the remote Git server. Check your network connection or proxy settings and retry.",
            technical,
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        );
    }

    // 5. Push rejected due to non-fast-forward / remote ahead.
    // Strictly require a recognized Git porcelain rejection reason (`[rejected] (non-fast-forward)`,
    // `[rejected] (fetch first)`, or `[rejected] (stale info)`), never matching arbitrary stderr
    // substrings or `[remote rejected]` policy/hook rejections.
    let porcelain_non_ff = parse_push_porcelain(&stdout_str)
        .map(|p| p.has_non_fast_forward_rejection())
        .unwrap_or(false);

    if porcelain_non_ff {
        return AppError::git_push_rejected(stage, false, technical);
    }

    // 6. Default structured Git command failure (keep raw stderr strictly in TechnicalDetails).
    AppError::new(
        ErrorCategory::GitCommandFailed,
        stage,
        "Git Command Failed",
        format!(
            "The Git command failed with exit code {}. Open technical details for diagnostic output.",
            output.exit_code
        ),
        technical,
        vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    struct FailingReader;
    impl AsyncRead for FailingReader {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "simulated stdout/stderr pipe failure",
            )))
        }
    }

    struct FailingWriter;
    impl AsyncWrite for FailingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated stdin pipe failure",
            )))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn command_builder_enforces_mandatory_config_flags_after_caller_overrides() {
        let cmd = GitCommand::new("status")
            .config("core.QUOTEPATH", "true")
            .config("diff.algorithm", "histogram")
            .args(["--porcelain=v2", "-z"]);

        let argv = cmd.build_args();
        assert_eq!(
            argv,
            vec![
                "-c",
                "core.QUOTEPATH=true",
                "-c",
                "diff.algorithm=histogram",
                "-c",
                "core.quotePath=false",
                "-c",
                "color.ui=never",
                "-c",
                "difftool.prompt=false",
                "-c",
                "mergetool.keepBackup=false",
                "status",
                "--porcelain=v2",
                "-z",
            ]
        );
    }

    #[test]
    fn pathspecs_nul_enables_literal_pathspecs_and_encodes_unicode_and_spaces() {
        let cmd = GitCommand::new("add").pathspecs_nul([
            "dir with spaces/asset[1].txt",
            "Content/привет мир.uasset",
        ]);

        let argv = cmd.build_args();
        assert!(argv.contains(&"--literal-pathspecs".to_string()));
        assert!(argv.contains(&"--pathspec-from-file=-".to_string()));
        assert!(argv.contains(&"--pathspec-file-nul".to_string()));
        assert_eq!(
            cmd.stdin_bytes.as_deref(),
            Some(
                b"dir with spaces/asset[1].txt\0Content/\xD0\xBF\xD1\x80\xD0\xB8\xD0\xB2\xD0\xB5\xD1\x82 \xD0\xBC\xD0\xB8\xD1\x80.uasset\0"
                    .as_slice()
            )
        );
    }

    #[tokio::test]
    async fn runner_rejects_forbidden_stash_subcommand() {
        let runner = GitRunner::new("git");
        let err = runner
            .run(GitCommand::new("stash"))
            .await
            .expect_err("stash must be rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    #[tokio::test]
    async fn pipe_helpers_propagate_io_errors() {
        let stdout_err = read_stdout_stream(FailingReader)
            .await
            .expect_err("stdout read failure must propagate");
        assert_eq!(stdout_err.kind(), io::ErrorKind::BrokenPipe);

        let stderr_err = read_stderr_stream(FailingReader, None)
            .await
            .expect_err("stderr read failure must propagate");
        assert_eq!(stderr_err.kind(), io::ErrorKind::BrokenPipe);

        let stdin_err = write_stdin_stream(FailingWriter, b"data")
            .await
            .expect_err("stdin write failure must propagate");
        assert_eq!(stdin_err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn classify_git_error_prioritizes_auth_and_network_over_push_footer() {
        // SSH auth failure with `failed to push some refs`
        let ssh_out = GitOutput {
            stdout: Vec::new(),
            stderr: b"Permission denied (publickey).\nfatal: Could not read from remote repository.\nerror: failed to push some refs to 'git@example.com:org/repo.git'".to_vec(),
            error_stderr: "Permission denied (publickey).\nfatal: Could not read from remote repository.\nerror: failed to push some refs to 'git@example.com:org/repo.git'".to_string(),
            progress_events: Vec::new(),
            exit_code: 128,
        };
        let ssh_err = classify_git_error("push.send", "git push", None, None, &ssh_out);
        assert_eq!(ssh_err.category, ErrorCategory::GitAuthSsh);

        // Network failure with `failed to push some refs`
        let net_out = GitOutput {
            stdout: Vec::new(),
            stderr: b"fatal: unable to access 'https://example.com/repo.git/': Could not resolve host: example.com\nerror: failed to push some refs".to_vec(),
            error_stderr: "fatal: unable to access 'https://example.com/repo.git/': Could not resolve host: example.com\nerror: failed to push some refs".to_string(),
            progress_events: Vec::new(),
            exit_code: 128,
        };
        let net_err = classify_git_error("push.send", "git push", None, None, &net_out);
        assert_eq!(net_err.category, ErrorCategory::Network);

        // Pre-push / pre-receive hook failure that mentions "non-fast-forward" in its policy
        // message MUST NOT be classified as GitPushRejected (no pull advice).
        let hook_out = GitOutput {
            stdout: b"To origin\n!\trefs/heads/main:refs/heads/main\t[remote rejected] (policy hook: non-fast-forward forbidden)\nDone\n".to_vec(),
            stderr: b"remote: policy hook rejected push: non-fast-forward rewrite not allowed\nerror: failed to push some refs to 'origin'".to_vec(),
            error_stderr: "remote: policy hook rejected push: non-fast-forward rewrite not allowed\nerror: failed to push some refs to 'origin'".to_string(),
            progress_events: Vec::new(),
            exit_code: 1,
        };
        let hook_err = classify_git_error("push.send", "git push", None, None, &hook_out);
        assert_eq!(hook_err.category, ErrorCategory::GitCommandFailed);
        assert!(!hook_err
            .recovery_actions
            .contains(&RecoveryAction::UpdateFromServer));
        // Raw stderr must NOT be copied into user-facing message
        assert!(!hook_err.message.contains("policy hook rejected"));
        assert!(hook_err
            .technical
            .stderr_tail
            .as_deref()
            .unwrap_or("")
            .contains("policy hook rejected"));

        // Actual Git porcelain non-fast-forward rejection MUST be classified as GitPushRejected
        let nff_out = GitOutput {
            stdout: b"To origin\n!\trefs/heads/main:refs/heads/main\t[rejected] (non-fast-forward)\nDone\n".to_vec(),
            stderr: b"error: failed to push some refs to 'origin'".to_vec(),
            error_stderr: "error: failed to push some refs to 'origin'".to_string(),
            progress_events: Vec::new(),
            exit_code: 1,
        };
        let nff_err = classify_git_error("push.send", "git push", None, None, &nff_out);
        assert_eq!(nff_err.category, ErrorCategory::GitPushRejected);
        assert!(nff_err
            .recovery_actions
            .contains(&RecoveryAction::UpdateFromServer));
    }

    #[test]
    fn classify_git_error_redacts_secrets_and_maps_https_auth() {
        let output = GitOutput {
            stdout: Vec::new(),
            stderr: b"fatal: Authentication failed for 'https://alice:supersecret@git.example.com/repo.git/'".to_vec(),
            error_stderr: "fatal: Authentication failed for 'https://alice:supersecret@git.example.com/repo.git/'".to_string(),
            progress_events: Vec::new(),
            exit_code: 128,
        };

        let err = classify_git_error(
            "fetch.remote",
            "git -c http.extraHeader=\"Authorization: Bearer topsecret\" fetch https://alice:supersecret@git.example.com/repo.git/",
            None,
            None,
            &output,
        );

        assert_eq!(err.category, ErrorCategory::GitAuthHttps);
        let serialized = serde_json::to_string(&err).expect("serialize");
        assert!(!serialized.contains("supersecret"));
        assert!(!serialized.contains("topsecret"));
    }

    #[tokio::test]
    async fn read_only_status_and_diff_set_git_optional_locks_and_preserve_index() {
        use std::sync::Mutex;
        use std::time::{Duration, SystemTime};

        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path();

        type ObservedEnvEntry = (String, Vec<(String, String)>);
        let observed_envs: Arc<Mutex<Vec<ObservedEnvEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let observed_clone = Arc::clone(&observed_envs);

        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git required")
            .with_env_observer(Arc::new(move |subcmd, extra_env| {
                observed_clone
                    .lock()
                    .unwrap()
                    .push((subcmd.to_string(), extra_env.to_vec()));
            }));

        git.run(
            GitCommand::new("init")
                .cwd(repo)
                .args(["--initial-branch=main"]),
        )
        .await
        .expect("git init");

        let tracked = repo.join("tracked.txt");
        std::fs::write(&tracked, "initial content\n").expect("write tracked");
        git.add_paths(repo, ["tracked.txt"], None)
            .await
            .expect("add_paths");
        git.run(
            GitCommand::new("commit")
                .cwd(repo)
                .config("user.name", "GitQuay Test")
                .config("user.email", "test@gitquay.local")
                .args(["-m", "Initial commit"]),
        )
        .await
        .expect("commit");

        // Verify mutating `add_paths` did NOT set GIT_OPTIONAL_LOCKS.
        {
            let recorded = observed_envs.lock().unwrap();
            let add_entry = recorded
                .iter()
                .find(|(sub, _)| sub == "add")
                .expect("add must be recorded");
            assert!(
                !add_entry.1.iter().any(|(k, _)| k == "GIT_OPTIONAL_LOCKS"),
                "mutating add_paths must not set GIT_OPTIONAL_LOCKS"
            );
        }
        observed_envs.lock().unwrap().clear();

        // Backdate `.git/index` and make `tracked.txt` stat-dirty (different mtime, identical
        // content) so a `git status` WITHOUT `GIT_OPTIONAL_LOCKS=0` would refresh and rewrite
        // `.git/index`.
        let index_path = repo.join(".git").join("index");
        let past_index_time = SystemTime::now() - Duration::from_secs(120);
        let past_tracked_time = SystemTime::now() - Duration::from_secs(60);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&index_path)
            .expect("open index")
            .set_modified(past_index_time)
            .expect("backdate index mtime");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&tracked)
            .expect("open tracked")
            .set_modified(past_tracked_time)
            .expect("set tracked mtime");

        let mtime_before = std::fs::metadata(&index_path)
            .expect("index metadata before")
            .modified()
            .expect("index mtime before");
        let bytes_before = std::fs::read(&index_path).expect("read index before");

        let status = git.status(repo, None).await.expect("git.status");
        assert!(status.entries.is_empty(), "tracked.txt content is unchanged");
        assert_eq!(status.branch.head.as_deref(), Some("main"));

        let mtime_after = std::fs::metadata(&index_path)
            .expect("index metadata after")
            .modified()
            .expect("index mtime after");
        let bytes_after = std::fs::read(&index_path).expect("read index after");
        assert_eq!(
            mtime_after, mtime_before,
            "GitRunner::status() must not rewrite .git/index mtime"
        );
        assert_eq!(
            bytes_after, bytes_before,
            "GitRunner::status() must not rewrite .git/index bytes"
        );

        let _ = git
            .diff_name_status(repo, "HEAD", "HEAD", None)
            .await
            .expect("diff_name_status");
        let _ = git.unmerged_files(repo, None).await.expect("unmerged_files");

        let recorded = observed_envs.lock().unwrap();
        assert_eq!(recorded.len(), 3);
        for (subcmd, envs) in recorded.iter() {
            assert!(
                envs.iter()
                    .any(|(k, v)| k == "GIT_OPTIONAL_LOCKS" && v == "0"),
                "read-only command '{subcmd}' must set GIT_OPTIONAL_LOCKS=0, got: {envs:?}"
            );
        }
    }
}
