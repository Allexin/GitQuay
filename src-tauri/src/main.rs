// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;
use gitquay_lib::cli::{
    needs_console_attachment, run_mcp_stub, run_merge_proxy, Cli, DispatchAction,
};
use gitquay_lib::platform::console::attach_parent_console_if_needed;

fn main() {
    if needs_console_attachment(std::env::args_os()) {
        attach_parent_console_if_needed();
    }

    let cli = Cli::parse();

    match cli.into_action() {
        DispatchAction::LaunchGui => {
            if let Err(err) = gitquay_lib::run() {
                attach_parent_console_if_needed();
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        DispatchAction::RunMergeProxy(args) => {
            if let Err(err) = run_merge_proxy(&args) {
                eprintln!("{}", err.format_cli_stderr());
                std::process::exit(err.exit_code.code());
            }
        }
        DispatchAction::RunMcp => {
            if let Err(err) = run_mcp_stub() {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    }
}
