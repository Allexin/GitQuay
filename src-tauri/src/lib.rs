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
pub mod workflows;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::Manager;
use tokio::sync::Mutex as AsyncMutex;

use crate::adapter::{AdapterRegistry, ProjectContext};
use crate::config::{load_app_settings, load_projects_registry, ConfigPaths};
use crate::error::AppError;
use crate::git::GitRunner;
use crate::project::ProjectManager;
use crate::ue_plugin::{UePluginService, UePluginServiceConfig};
use crate::workflows::WorkflowContext;

/// Shared backend services initialized during desktop startup and torn down on app exit.
///
/// Wires a single [`UePluginService`] (writing `<AppData>/GitQuay/ipc.json`) into the registered
/// [`AdapterRegistry`]'s built-in [`UnrealAdapter`] and owns the shared [`ProjectManager`]
/// supervising per-project dual-lane actors.
pub struct DesktopServices {
    pub config_paths: ConfigPaths,
    pub plugin_service: Arc<UePluginService>,
    pub adapter_registry: Arc<AdapterRegistry>,
    pub project_manager: Arc<ProjectManager>,
    project_open_lock: AsyncMutex<()>,
}

impl DesktopServices {
    /// Starts all shared desktop services using `config_paths` (`config_paths.ipc_file()`,
    /// default TCP `50515` with ephemeral fallback, and isolated legacy UDP `50505` fallback),
    /// and best-effort opens projects registered in `projects.json`.
    pub async fn start_for_paths(config_paths: ConfigPaths) -> Result<Self, AppError> {
        let service_config = UePluginServiceConfig::for_config_paths(&config_paths);
        Self::start_with_config(config_paths, service_config).await
    }

    /// Starts all shared desktop services with an explicit [`UePluginServiceConfig`],
    /// and best-effort opens projects registered in `projects.json`.
    pub async fn start_with_config(
        config_paths: ConfigPaths,
        service_config: UePluginServiceConfig,
    ) -> Result<Self, AppError> {
        let plugin_service = Arc::new(UePluginService::start(service_config).await?);
        let adapter_registry = Arc::new(AdapterRegistry::with_plugin_service(Arc::clone(
            &plugin_service,
        )));
        let project_manager = Arc::new(ProjectManager::new());
        let services = Self {
            config_paths,
            plugin_service,
            adapter_registry,
            project_manager,
            project_open_lock: AsyncMutex::new(()),
        };
        let _ = services.open_registered_projects().await;
        Ok(services)
    }

    /// Opens all currently registered projects from `<config_dir>/GitQuay/projects.json` into
    /// [`Self::project_manager`], skipping already-open or temporarily unreachable repositories
    /// so desktop startup remains resilient.
    pub async fn open_registered_projects(&self) -> Result<Vec<String>, AppError> {
        let registry = load_projects_registry(self.config_paths.app_dir())?;
        if registry.projects.is_empty() {
            return Ok(Vec::new());
        }

        let settings = load_app_settings(self.config_paths.app_dir())?;
        let git_override = settings
            .git_path_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let git_runner = GitRunner::resolve_default(git_override).await?;

        let _guard = self.project_open_lock.lock().await;
        let mut opened = Vec::new();
        for entry in &registry.projects {
            if self.project_manager.get_project(&entry.id).await.is_some() {
                opened.push(entry.id.clone());
                continue;
            }
            if self
                .project_manager
                .open_project_with_settings(&entry.id, &entry.path, git_runner.clone(), &settings)
                .await
                .is_ok()
            {
                opened.push(entry.id.clone());
            }
        }
        Ok(opened)
    }

    /// Returns an open [`crate::project::ProjectHandle`] for `project_id`, opening it on demand
    /// from `<config_dir>/GitQuay/projects.json` if registered and not yet open.
    pub async fn ensure_project_open(
        &self,
        project_id: &str,
    ) -> Result<crate::project::ProjectHandle, AppError> {
        if let Some(handle) = self.project_manager.get_project(project_id).await {
            return Ok(handle);
        }

        let _guard = self.project_open_lock.lock().await;
        if let Some(handle) = self.project_manager.get_project(project_id).await {
            return Ok(handle);
        }

        let registry = load_projects_registry(self.config_paths.app_dir())?;
        let entry = registry.get(project_id).ok_or_else(|| {
            AppError::invalid_input(
                "workflow.project.not_open",
                format!("Project '{project_id}' is not currently open or registered."),
            )
        })?;

        let settings = load_app_settings(self.config_paths.app_dir())?;
        let git_override = settings
            .git_path_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let git_runner = GitRunner::resolve_default(git_override).await?;

        self.project_manager
            .open_project_with_settings(&entry.id, &entry.path, git_runner, &settings)
            .await
    }

    /// Resolves a [`WorkflowContext`] for an open or registered project managed by [`ProjectManager`].
    pub async fn resolve_workflow_context(
        &self,
        project_id: &str,
    ) -> Result<WorkflowContext, AppError> {
        let handle = self.ensure_project_open(project_id).await?;

        let settings = load_app_settings(self.config_paths.app_dir())?;
        let registry = load_projects_registry(self.config_paths.app_dir()).ok();

        let project_ctx = if let Some(entry) = registry.as_ref().and_then(|reg| {
            reg.get(project_id)
                .or_else(|| reg.find_by_path(&handle.repo_path().to_string_lossy()))
        }) {
            let mut ctx = ProjectContext::from_entry(entry, settings);
            ctx.project_id = handle.project_id().to_string();
            ctx.repo_path = handle.repo_path().to_path_buf();
            ctx
        } else {
            let mut ctx = ProjectContext::new(handle.repo_path()).with_settings(settings);
            ctx.project_id = handle.project_id().to_string();
            if let Some((adapter, detected)) = self.adapter_registry.detect(handle.repo_path()) {
                ctx.adapter_id = adapter.id().to_string();
                if let Some(project_file) = detected.project_file {
                    ctx = ctx.with_project_file(project_file);
                }
            }
            ctx
        };

        Ok(WorkflowContext::new(
            handle,
            project_ctx,
            Arc::clone(&self.adapter_registry),
        ))
    }

    /// Gracefully shuts down all open project actors and the shared plugin IPC service.
    pub async fn shutdown(&self) {
        self.project_manager.shutdown_all().await;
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
            app.manage(Arc::clone(&services.project_manager));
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
