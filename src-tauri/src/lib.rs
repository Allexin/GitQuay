//! GitQuay core library: Tauri desktop runtime, typed IPC, CLI dispatch, and platform helpers.

pub mod adapter;
pub mod cli;
pub mod commands;
pub mod config;
pub mod error;
pub mod git;
pub mod ipc;
pub mod merge_proxy;
pub mod migration;
pub mod platform;
pub mod project;
pub mod scripts;
pub mod tx;

use crate::error::AppError;

/// Launches the GitQuay Tauri desktop application.
///
/// Startup failures are propagated as structured [`AppError`] values instead of panicking.
/// TypeScript bindings are regenerated explicitly via `cargo test export_bindings_to_frontend -- --ignored`
/// and verified by `committed_frontend_bindings_are_in_sync` so read-only checkouts never fail on launch.
pub fn run() -> Result<(), AppError> {
    platform::display::ensure_gui_environment()?;

    let builder = ipc::build_specta_builder();

    tauri::Builder::default()
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app);
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(|err| {
            AppError::internal(
                "app.startup",
                format!("Failed to start GitQuay desktop runtime: {err}"),
            )
        })
}
