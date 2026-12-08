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
pub mod ue_plugin;

use std::sync::Arc;

use tauri::Manager;

use crate::adapter::AdapterRegistry;
use crate::config::ConfigPaths;
use crate::error::AppError;
use crate::ue_plugin::{UePluginService, UePluginServiceConfig};

/// Shared backend services initialized during desktop startup and torn down on app exit.
///
/// Wires a single [`UePluginService`] (writing `<AppData>/GitQuay/ipc.json`) into the registered
/// [`AdapterRegistry`]'s built-in [`UnrealAdapter`] so every desktop session immediately accepts
/// live Unreal Editor connections and cleans up `ipc.json` on shutdown.
pub struct DesktopServices {
    pub config_paths: ConfigPaths,
    pub plugin_service: Arc<UePluginService>,
    pub adapter_registry: Arc<AdapterRegistry>,
}

impl DesktopServices {
    /// Starts all shared desktop services using `config_paths` (`config_paths.ipc_file()`,
    /// default TCP `50515` with ephemeral fallback, and isolated legacy UDP `50505` fallback).
    pub async fn start_for_paths(config_paths: ConfigPaths) -> Result<Self, AppError> {
        let service_config = UePluginServiceConfig::for_config_paths(&config_paths);
        Self::start_with_config(config_paths, service_config).await
    }

    /// Starts all shared desktop services with an explicit [`UePluginServiceConfig`].
    pub async fn start_with_config(
        config_paths: ConfigPaths,
        service_config: UePluginServiceConfig,
    ) -> Result<Self, AppError> {
        let plugin_service = Arc::new(UePluginService::start(service_config).await?);
        let adapter_registry = Arc::new(AdapterRegistry::with_plugin_service(Arc::clone(
            &plugin_service,
        )));
        Ok(Self {
            config_paths,
            plugin_service,
            adapter_registry,
        })
    }

    /// Gracefully shuts down the shared plugin IPC service and removes `ipc.json`.
    pub async fn shutdown(&self) {
        self.plugin_service.shutdown().await;
    }
}

/// Launches the GitQuay Tauri desktop application.
///
/// Startup failures are propagated as structured [`AppError`] values instead of panicking.
/// TypeScript bindings are regenerated explicitly via `cargo test export_bindings_to_frontend -- --ignored`
/// and verified by `committed_frontend_bindings_are_in_sync` so read-only checkouts never fail on launch.
pub fn run() -> Result<(), AppError> {
    platform::display::ensure_gui_environment()?;

    let config_paths = ConfigPaths::resolve_default()?;
    let builder = ipc::build_specta_builder();

    let app = tauri::Builder::default()
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            let services = Arc::new(
                tauri::async_runtime::block_on(DesktopServices::start_for_paths(config_paths))
                    .map_err(|err| std::io::Error::other(err.message))?,
            );
            app.manage(Arc::clone(&services.plugin_service));
            app.manage(Arc::clone(&services.adapter_registry));
            app.manage(services);
            builder.mount_events(app);
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|err| {
            AppError::internal(
                "app.startup",
                format!("Failed to initialize GitQuay desktop runtime: {err}"),
            )
        })?;

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() {
                tauri::async_runtime::block_on(services.shutdown());
            }
        }
    });

    Ok(())
}
