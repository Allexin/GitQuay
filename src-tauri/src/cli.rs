//! Single-binary CLI argument parsing and subcommand dispatch.
//!
//! Per `docs/SPECIFICATION.md` Section 3.3, the `gitquay` executable serves both
//! the desktop GUI (default, when invoked with no subcommand) and helper CLI
//! subcommands (`merge-proxy` and `mcp`).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Top-level CLI interface for the single-binary `gitquay` executable.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = "gitquay",
    version,
    about = "GitQuay — Modern, zero-stash desktop Git client with pluggable engine integration"
)]
pub struct Cli {
    /// Optional subcommand. When omitted, GitQuay launches the desktop GUI.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Supported CLI subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Headless Unreal Engine asset diff/merge trampoline.
    #[command(name = "merge-proxy")]
    MergeProxy(MergeProxyArgs),

    /// Stdio Model Context Protocol (MCP) server bridging AI agents to GitQuay.
    #[command(name = "mcp")]
    Mcp,
}

/// Operation mode for the `merge-proxy` subcommand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MergeProxyMode {
    Diff,
    Merge,
}

/// Arguments accepted by `gitquay merge-proxy`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct MergeProxyArgs {
    /// Path to the engine editor executable (e.g. `UnrealEditor.exe`).
    #[arg(long)]
    pub editor: PathBuf,

    /// Path to the project file (e.g. `MyGame.uproject`).
    #[arg(long)]
    pub project: PathBuf,

    /// Diff or 3-way merge mode.
    #[arg(long, value_enum)]
    pub mode: MergeProxyMode,

    /// Path to the remote (server) version of the asset.
    #[arg(long)]
    pub remote: PathBuf,

    /// Path to the local (user) version of the asset.
    #[arg(long)]
    pub local: PathBuf,

    /// Path to the common ancestor (base) version of the asset (required in merge mode).
    #[arg(long, required_if_eq("mode", "merge"))]
    pub base: Option<PathBuf>,

    /// Path to the output merged file (required in merge mode).
    #[arg(long, required_if_eq("mode", "merge"))]
    pub merged: Option<PathBuf>,
}

/// Outcome of executing a CLI subcommand stub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    LaunchGui,
    RunMergeProxy(MergeProxyArgs),
    RunMcp,
}

impl Cli {
    /// Maps parsed CLI arguments into a concrete [`DispatchAction`].
    pub fn into_action(self) -> DispatchAction {
        match self.command {
            None => DispatchAction::LaunchGui,
            Some(Command::MergeProxy(args)) => DispatchAction::RunMergeProxy(args),
            Some(Command::Mcp) => DispatchAction::RunMcp,
        }
    }
}

/// Returns `true` when the raw OS argument list represents a CLI invocation
/// (subcommand, `--help`, `--version`, or invalid flags) that needs console I/O
/// on Windows GUI-subsystem builds, as opposed to a bare GUI launch.
pub fn needs_console_attachment<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    args.into_iter().nth(1).is_some()
}

/// Executes `gitquay merge-proxy` synchronously and returns its exit code on failure.
pub fn run_merge_proxy(
    args: &MergeProxyArgs,
) -> Result<crate::merge_proxy::MergeProxyOutcome, crate::merge_proxy::MergeProxyError> {
    crate::merge_proxy::run_merge_proxy_blocking(args)
}

/// Runs the built-in stdio Model Context Protocol (MCP) server (`gitquay mcp`),
/// connecting to the running GitQuay GUI instance over authenticated localhost IPC.
pub fn run_mcp() -> Result<(), String> {
    crate::mcp::run_mcp_stdio_blocking()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_gui_when_no_subcommand() {
        let cli = Cli::try_parse_from(["gitquay"]).expect("default invocation should parse");
        assert_eq!(cli.into_action(), DispatchAction::LaunchGui);
    }

    #[test]
    fn parses_merge_proxy_diff_mode() {
        let cli = Cli::try_parse_from([
            "gitquay",
            "merge-proxy",
            "--editor",
            "/path/to/UnrealEditor",
            "--project",
            "/path/to/Game.uproject",
            "--mode",
            "diff",
            "--remote",
            "/tmp/remote.uasset",
            "--local",
            "/tmp/local.uasset",
        ])
        .expect("merge-proxy diff should parse");

        assert_eq!(
            cli.into_action(),
            DispatchAction::RunMergeProxy(MergeProxyArgs {
                editor: PathBuf::from("/path/to/UnrealEditor"),
                project: PathBuf::from("/path/to/Game.uproject"),
                mode: MergeProxyMode::Diff,
                remote: PathBuf::from("/tmp/remote.uasset"),
                local: PathBuf::from("/tmp/local.uasset"),
                base: None,
                merged: None,
            })
        );
    }

    #[test]
    fn parses_merge_proxy_merge_mode_with_base_and_merged() {
        let cli = Cli::try_parse_from([
            "gitquay",
            "merge-proxy",
            "--editor",
            "C:\\UE\\UnrealEditor.exe",
            "--project",
            "E:\\Game\\Game.uproject",
            "--mode",
            "merge",
            "--remote",
            "remote.uasset",
            "--local",
            "local.uasset",
            "--base",
            "base.uasset",
            "--merged",
            "merged.uasset",
        ])
        .expect("merge-proxy merge should parse");

        assert_eq!(
            cli.into_action(),
            DispatchAction::RunMergeProxy(MergeProxyArgs {
                editor: PathBuf::from("C:\\UE\\UnrealEditor.exe"),
                project: PathBuf::from("E:\\Game\\Game.uproject"),
                mode: MergeProxyMode::Merge,
                remote: PathBuf::from("remote.uasset"),
                local: PathBuf::from("local.uasset"),
                base: Some(PathBuf::from("base.uasset")),
                merged: Some(PathBuf::from("merged.uasset")),
            })
        );
    }

    #[test]
    fn rejects_merge_proxy_merge_mode_without_base_or_merged() {
        let err = Cli::try_parse_from([
            "gitquay",
            "merge-proxy",
            "--editor",
            "UnrealEditor.exe",
            "--project",
            "Game.uproject",
            "--mode",
            "merge",
            "--remote",
            "remote.uasset",
            "--local",
            "local.uasset",
        ])
        .expect_err("merge mode without --base and --merged should fail");

        let rendered = err.to_string();
        assert!(rendered.contains("--base") || rendered.contains("--merged"));
    }

    #[test]
    fn rejects_merge_proxy_invalid_mode() {
        let err = Cli::try_parse_from([
            "gitquay",
            "merge-proxy",
            "--editor",
            "UnrealEditor.exe",
            "--project",
            "Game.uproject",
            "--mode",
            "invalid",
            "--remote",
            "r",
            "--local",
            "l",
        ])
        .expect_err("invalid mode should be rejected");

        assert!(err.to_string().contains("invalid"));
    }

    #[test]
    fn parses_mcp_subcommand() {
        let cli = Cli::try_parse_from(["gitquay", "mcp"]).expect("mcp subcommand should parse");
        assert_eq!(cli.into_action(), DispatchAction::RunMcp);
    }

    #[test]
    fn needs_console_attachment_only_when_arguments_present() {
        assert!(!needs_console_attachment(["gitquay"]));
        assert!(needs_console_attachment(["gitquay", "--help"]));
        assert!(needs_console_attachment(["gitquay", "mcp"]));
        assert!(needs_console_attachment(["gitquay", "merge-proxy"]));
    }

    #[test]
    fn mcp_tool_catalog_contains_all_expected_tools() {
        let defs = crate::mcp::list_mcp_tool_definitions();
        assert_eq!(defs.len(), 11);
    }

    #[test]
    fn merge_proxy_rejects_missing_files_with_invalid_arguments_exit_code() {
        let args = MergeProxyArgs {
            editor: PathBuf::from("nonexistent_unreal_editor_xyz"),
            project: PathBuf::from("NonexistentGame.uproject"),
            mode: MergeProxyMode::Diff,
            remote: PathBuf::from("r"),
            local: PathBuf::from("l"),
            base: None,
            merged: None,
        };
        let err = run_merge_proxy(&args).expect_err("missing files should fail validation");
        assert_eq!(
            err.exit_code,
            crate::merge_proxy::MergeProxyExitCode::InvalidArguments
        );
    }
}
