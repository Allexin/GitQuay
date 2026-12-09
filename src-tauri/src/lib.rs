//! GitQuay core library: Tauri desktop runtime, typed IPC, CLI dispatch, and platform helpers.

pub mod adapter;
pub mod cli;
pub mod commands;
pub mod config;
pub mod error;
pub mod git;
pub mod ipc;
pub mod mcp;
pub mod merge_proxy;
pub mod migration;
pub mod platform;
pub mod project;
pub mod scripts;
pub mod shell;
pub mod tracker;
pub mod tx;
pub mod ue_plugin;
pub mod workflows;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use tauri::Manager;
use tauri_specta::Event;
use tokio::sync::Mutex as AsyncMutex;

use crate::adapter::{AdapterRegistry, DetectedProject, ProjectContext};
use crate::config::{
    load_app_settings, load_projects_registry, save_projects_registry, ConfigPaths, ProjectEntry,
    TraySettings, DEFAULT_ADAPTER_ID,
};
use crate::error::AppError;
use crate::git::GitRunner;
use crate::mcp::{
    DesktopMcpDispatcher, McpIpcServer, McpIpcServerConfig, McpUiBridge, McpUiCancelSink,
    McpUiCancelledEvent, McpUiRequestEvent, McpUiRequestSink, McpWindowFocusHook,
};
use crate::platform::keyring::{OsKeyringStore, SecretStore};
use crate::project::{MutationAdmissionGuard, ProjectEvent, ProjectHandle, ProjectManager};
use crate::shell::{evaluate_exit_guard, ExitGuardController, ExitGuardStatus, UpdaterService};
use crate::tracker::{find_matched_task_for_branch, TaskItem};
use crate::ue_plugin::{UePluginService, UePluginServiceConfig};
use crate::workflows::{
    load_trusted_directories, CloneAdmissionGuard, CloneManager, CloneProgressSink,
    CloneRepositoryRequest, CloneRepositoryResult, OperationCancelRegistry, ProjectUpdateEvent,
    ProjectUpdateKind, ProjectUpdateSink, WorkflowContext,
};

/// RAII guard pausing admission of new project exclusive mutations and new repository clones
/// during sensitive application maintenance (signed update installation / restart).
pub struct MaintenanceAdmissionGuard {
    _mutation_guard: MutationAdmissionGuard,
    _clone_guard: CloneAdmissionGuard,
}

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
    pub clone_manager: Arc<CloneManager>,
    pub operation_registry: Arc<OperationCancelRegistry>,
    pub trusted_directories: Arc<RwLock<Vec<String>>>,
    pub secret_store: Arc<dyn SecretStore>,
    pub cached_tasks: Arc<RwLock<BTreeMap<String, Vec<TaskItem>>>>,
    pub mcp_ui_bridge: Arc<McpUiBridge>,
    pub exit_guard: Arc<ExitGuardController>,
    pub updater_service: Arc<UpdaterService>,
    tray_settings: RwLock<TraySettings>,
    mcp_ipc_server: RwLock<Option<Arc<McpIpcServer>>>,
    project_update_sink: RwLock<Option<ProjectUpdateSink>>,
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
        let clone_manager = Arc::new(CloneManager::new());
        let operation_registry = Arc::new(OperationCancelRegistry::new());
        let initial_trusted = load_trusted_directories(config_paths.app_dir()).unwrap_or_default();
        let trusted_directories = Arc::new(RwLock::new(initial_trusted));
        let initial_tray = load_app_settings(config_paths.app_dir())
            .map(|s| s.tray)
            .unwrap_or_default();
        let services = Self {
            config_paths,
            plugin_service,
            adapter_registry,
            project_manager,
            clone_manager,
            operation_registry,
            trusted_directories,
            secret_store: Arc::new(OsKeyringStore),
            cached_tasks: Arc::new(RwLock::new(BTreeMap::new())),
            mcp_ui_bridge: Arc::new(McpUiBridge::new()),
            exit_guard: Arc::new(ExitGuardController::new()),
            updater_service: Arc::new(UpdaterService::new()),
            tray_settings: RwLock::new(initial_tray),
            mcp_ipc_server: RwLock::new(None),
            project_update_sink: RwLock::new(None),
            project_open_lock: AsyncMutex::new(()),
        };
        let _ = services.open_registered_projects().await;
        Ok(services)
    }

    #[cfg(test)]
    pub(crate) fn with_secret_store(mut self, secret_store: Arc<dyn SecretStore>) -> Self {
        self.secret_store = secret_store;
        self
    }

    /// Installs a sink forwarded live [`ProjectUpdateEvent`]s from opened project actors
    /// (remote polling, filesystem changes, mutation completion) and `GitQuayEditorPlugin`
    /// connection status changes, and attaches bridges to any already-open projects.
    pub async fn install_project_update_sink(&self, sink: ProjectUpdateSink) {
        *self
            .project_update_sink
            .write()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::clone(&sink));

        // Forward TCP & legacy UDP plugin connection lifecycle events.
        let mut tcp_rx = self.plugin_service.subscribe_tcp_events();
        let tcp_sink = Arc::clone(&sink);
        tokio::spawn(async move {
            while let Ok(_ev) = tcp_rx.recv().await {
                tcp_sink(ProjectUpdateEvent {
                    project_id: None,
                    kind: ProjectUpdateKind::PluginStatusChanged,
                    online: None,
                });
            }
        });

        // TODO(remove-2027-12): Remove legacy UDP plugin status event bridge.
        if let Some(mut udp_rx) = self.plugin_service.subscribe_legacy_udp_events() {
            let udp_sink = Arc::clone(&sink);
            tokio::spawn(async move {
                while let Ok(_ev) = udp_rx.recv().await {
                    udp_sink(ProjectUpdateEvent {
                        project_id: None,
                        kind: ProjectUpdateKind::PluginStatusChanged,
                        online: None,
                    });
                }
            });
        }

        for id in self.project_manager.list_open_projects().await {
            if let Some(handle) = self.project_manager.get_project(&id).await {
                self.spawn_project_event_bridge(&handle);
            }
        }
    }

    fn spawn_project_event_bridge(&self, handle: &ProjectHandle) {
        let Some(sink) = self
            .project_update_sink
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        else {
            return;
        };

        let mut rx = handle.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ProjectEvent::FsChanged { project_id, .. })
                    | Ok(ProjectEvent::FsRescanRequired { project_id, .. }) => {
                        sink(ProjectUpdateEvent {
                            project_id: Some(project_id),
                            kind: ProjectUpdateKind::FsChanged,
                            online: None,
                        });
                    }
                    Ok(ProjectEvent::RemotePolled {
                        project_id, online, ..
                    }) => {
                        sink(ProjectUpdateEvent {
                            project_id: Some(project_id),
                            kind: ProjectUpdateKind::RemotePolled,
                            online: Some(online),
                        });
                    }
                    Ok(ProjectEvent::RemotePollError { project_id, .. }) => {
                        sink(ProjectUpdateEvent {
                            project_id: Some(project_id),
                            kind: ProjectUpdateKind::RemotePolled,
                            online: Some(false),
                        });
                    }
                    Ok(ProjectEvent::RemoteUpdated { project_id, .. }) => {
                        sink(ProjectUpdateEvent {
                            project_id: Some(project_id),
                            kind: ProjectUpdateKind::RemoteUpdated,
                            online: Some(true),
                        });
                    }
                    Ok(ProjectEvent::MutationFinished { project_id, .. }) => {
                        sink(ProjectUpdateEvent {
                            project_id: Some(project_id),
                            kind: ProjectUpdateKind::MutationFinished,
                            online: None,
                        });
                    }
                    Ok(ProjectEvent::ProjectClosed { .. }) => break,
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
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
        let git_runner = GitRunner::resolve_default(git_override)
            .await?
            .with_trusted_directories(Arc::clone(&self.trusted_directories));

        let _guard = self.project_open_lock.lock().await;
        let mut opened = Vec::new();
        for entry in &registry.projects {
            if self.project_manager.get_project(&entry.id).await.is_some() {
                opened.push(entry.id.clone());
                continue;
            }
            if let Ok(handle) = self
                .project_manager
                .open_project_with_settings(&entry.id, &entry.path, git_runner.clone(), &settings)
                .await
            {
                self.spawn_project_event_bridge(&handle);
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
        let git_runner = GitRunner::resolve_default(git_override)
            .await?
            .with_trusted_directories(Arc::clone(&self.trusted_directories));

        let handle = self
            .project_manager
            .open_project_with_settings(&entry.id, &entry.path, git_runner, &settings)
            .await?;
        self.spawn_project_event_bridge(&handle);
        Ok(handle)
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

    /// Resolves a [`GitRunner`] honoring `AppSettings::git_path_override` and per-invocation
    /// trusted `safe.directory` entries.
    pub async fn resolve_git_runner(&self) -> Result<GitRunner, AppError> {
        let settings = load_app_settings(self.config_paths.app_dir())?;
        let git_override = settings
            .git_path_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Ok(GitRunner::resolve_default(git_override)
            .await?
            .with_trusted_directories(Arc::clone(&self.trusted_directories)))
    }

    /// Executes a cancellable clone and (when `request.register_project` is `true`) registers and
    /// opens the project inside the same single-terminal-event lifecycle.
    pub async fn clone_repository_with_registration(
        self: &Arc<Self>,
        request: &CloneRepositoryRequest,
        progress_sink: Option<CloneProgressSink>,
    ) -> Result<CloneRepositoryResult, AppError> {
        let git = self.resolve_git_runner().await?;
        let register_project = request.register_project;
        let services = Arc::clone(self);

        workflows::clone_repository_with_post_hook(
            &git,
            &self.adapter_registry,
            &self.clone_manager,
            request,
            progress_sink,
            move |repo_path, detected| async move {
                if register_project {
                    let id = services
                        .register_cloned_project(&repo_path, detected.as_ref())
                        .await?;
                    Ok(Some(id))
                } else {
                    Ok(None)
                }
            },
        )
        .await
    }

    /// Registers a freshly cloned repository in `<config_dir>/GitQuay/projects.json` (reusing an
    /// existing entry if the normalized path is already registered) and opens it in
    /// [`Self::project_manager`].
    ///
    /// Any persistence or actor-open failure is surfaced with the cloned `repo_path` so the user
    /// can add/open the existing checkout without recloning.
    pub async fn register_cloned_project(
        &self,
        repo_path: &Path,
        detected: Option<&DetectedProject>,
    ) -> Result<String, AppError> {
        self.register_cloned_project_inner(repo_path, detected)
            .await
            .map_err(|err| annotate_post_clone_registration_error(err, repo_path))
    }

    async fn register_cloned_project_inner(
        &self,
        repo_path: &Path,
        detected: Option<&DetectedProject>,
    ) -> Result<String, AppError> {
        let _guard = self.project_open_lock.lock().await;
        let mut registry = load_projects_registry(self.config_paths.app_dir())?;
        let repo_str = repo_path.display().to_string();

        let project_id = if let Some(existing) = registry.find_by_path(&repo_str) {
            existing.id.clone()
        } else {
            let name = detected
                .map(|d| d.project_name.clone())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    repo_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "Project".to_string());

            let base_slug: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            let base_slug = base_slug.trim_matches('-').to_string();
            let base_slug = if base_slug.is_empty() {
                "project".to_string()
            } else {
                base_slug
            };

            let mut candidate_id = base_slug.clone();
            let mut suffix = 2u32;
            while registry.get(&candidate_id).is_some() {
                candidate_id = format!("{base_slug}-{suffix}");
                suffix = suffix.saturating_add(1);
            }

            let adapter_id = detected
                .map(|d| d.adapter_id.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ADAPTER_ID.to_string());
            let project_file = detected.and_then(|d| d.project_file.clone());

            registry.add(ProjectEntry {
                id: candidate_id.clone(),
                name,
                path: repo_str.clone(),
                project_file,
                adapter_id,
                engine_path_override: None,
                custom_overrides: BTreeMap::new(),
            })?;
            save_projects_registry(self.config_paths.app_dir(), &registry)?;
            candidate_id
        };

        if self.project_manager.get_project(&project_id).await.is_none() {
            let settings = load_app_settings(self.config_paths.app_dir())?;
            let git_override = settings
                .git_path_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let git_runner = GitRunner::resolve_default(git_override)
                .await?
                .with_trusted_directories(Arc::clone(&self.trusted_directories));
            let handle = self
                .project_manager
                .open_project_with_settings(&project_id, repo_path, git_runner, &settings)
                .await?;
            self.spawn_project_event_bridge(&handle);
        }

        Ok(project_id)
    }

    /// Updates the in-memory cached task list for `project_id` so preview and commit workflows
    /// can pass full matched task metadata into `getCommitPrefix(branchName, task, ctx)`.
    pub fn update_cached_tasks(&self, project_id: &str, tasks: Vec<TaskItem>) {
        if let Ok(mut guard) = self.cached_tasks.write() {
            guard.insert(project_id.to_string(), tasks);
        }
    }

    /// Finds the cached [`TaskItem`] matching `branch_name` or `explicit_task_key` for `project_id`.
    pub fn find_cached_task_for_branch(
        &self,
        project_id: &str,
        branch_name: &str,
        explicit_task_key: Option<&str>,
    ) -> Option<TaskItem> {
        let guard = self.cached_tasks.read().ok()?;
        let tasks = guard.get(project_id)?;
        find_matched_task_for_branch(tasks, branch_name, explicit_task_key)
    }

    /// Starts the authenticated localhost TCP MCP IPC server bound to `127.0.0.1` and writes
    /// its discovery metadata to `config.discovery_file` (default `<AppData>/GitQuay/mcp-ipc.json`).
    pub async fn start_mcp_ipc_server(
        self: &Arc<Self>,
        config: McpIpcServerConfig,
    ) -> Result<Arc<McpIpcServer>, AppError> {
        let dispatcher = Arc::new(DesktopMcpDispatcher::new(
            Arc::clone(self),
            Arc::clone(&self.mcp_ui_bridge),
        ));
        let server = Arc::new(McpIpcServer::start(config, dispatcher).await?);
        let prev = self
            .mcp_ipc_server
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .replace(Arc::clone(&server));
        if let Some(old_server) = prev {
            old_server.shutdown().await;
        }
        Ok(server)
    }

    /// Returns the running [`McpIpcServer`] if started.
    pub fn mcp_ipc_server(&self) -> Option<Arc<McpIpcServer>> {
        self.mcp_ipc_server
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Returns the cached [`TraySettings`] snapshot used by synchronous window/tray handlers.
    pub fn tray_settings_snapshot(&self) -> TraySettings {
        self.tray_settings
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Updates the in-memory [`TraySettings`] snapshot after settings load or save.
    pub fn update_tray_settings(&self, tray: TraySettings) {
        *self.tray_settings.write().unwrap_or_else(|p| p.into_inner()) = tray;
    }

    /// Evaluates the application Exit Guard against active project mutations and clones.
    pub async fn check_exit_guard(&self) -> ExitGuardStatus {
        evaluate_exit_guard(&self.project_manager, &self.clone_manager).await
    }

    /// Freezes admission of any new project exclusive mutations and new repository clones until
    /// the returned guard is dropped (used to prevent races during update install & restart).
    pub fn pause_mutation_and_clone_admission(&self) -> MaintenanceAdmissionGuard {
        MaintenanceAdmissionGuard {
            _mutation_guard: self.project_manager.pause_mutation_admission(),
            _clone_guard: self.clone_manager.pause_admission(),
        }
    }

    /// Gracefully shuts down all active clone/pull operations, pending MCP UI requests,
    /// the MCP localhost IPC server, open project actors, and the shared plugin IPC service.
    pub async fn shutdown(&self) {
        self.mcp_ui_bridge
            .cancel_all("GitQuay GUI is shutting down.");
        let mcp_server = self
            .mcp_ipc_server
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(server) = mcp_server {
            server.shutdown().await;
        }
        self.operation_registry.cancel_all();
        self.clone_manager.cancel_all();
        self.project_manager.shutdown_all().await;
        self.plugin_service.shutdown().await;
    }
}

fn annotate_post_clone_registration_error(mut err: AppError, repo_path: &Path) -> AppError {
    let repo_display = repo_path.display().to_string();
    err.stage = "clone.register_project".to_string();
    err.title = "Cloned Repository Registration Failed".to_string();
    if !err.message.contains(&repo_display) {
        err.message = format!(
            "The repository was cloned to '{repo_display}', but registering or opening it failed: {}. You can add the existing folder without recloning.",
            err.message
        );
    }
    err.technical.file_path = Some(repo_display);
    err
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
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            shell::focus_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(builder.invoke_handler())
        .on_window_event(|window, event| {
            shell::handle_main_window_event(window, event);
        })
        .setup(move |app| {
            let services = Arc::new(
                tauri::async_runtime::block_on(DesktopServices::start_for_paths(config_paths))
                    .map_err(|err| std::io::Error::other(err.message))?,
            );
            let update_handle = app.handle().clone();
            let update_sink: ProjectUpdateSink = Arc::new(move |event: ProjectUpdateEvent| {
                let _ = event.emit(&update_handle);
            });
            tauri::async_runtime::block_on(services.install_project_update_sink(update_sink));

            // Wire Human-in-the-Loop MCP UI hooks and start the localhost MCP IPC server.
            let mcp_req_handle = app.handle().clone();
            let mcp_req_sink: McpUiRequestSink = Arc::new(move |event: McpUiRequestEvent| {
                let _ = event.emit(&mcp_req_handle);
            });
            let mcp_cancel_handle = app.handle().clone();
            let mcp_cancel_sink: McpUiCancelSink = Arc::new(move |event: McpUiCancelledEvent| {
                let _ = event.emit(&mcp_cancel_handle);
            });
            let mcp_focus_handle = app.handle().clone();
            let mcp_focus_hook: McpWindowFocusHook = Arc::new(move || {
                shell::focus_main_window(&mcp_focus_handle);
            });
            services
                .mcp_ui_bridge
                .install_hooks(mcp_req_sink, mcp_cancel_sink, mcp_focus_hook);
            let mcp_ipc_config = McpIpcServerConfig {
                discovery_file: Some(services.config_paths.mcp_ipc_file()),
                port: 0,
            };
            tauri::async_runtime::block_on(services.start_mcp_ipc_server(mcp_ipc_config))
                .map_err(|err| std::io::Error::other(err.message))?;

            // Initialize System Tray, macOS native minimize observer, and `startMinimized` visibility.
            shell::setup_system_tray(app)
                .map_err(|err| std::io::Error::other(err.message))?;
            if let Some(minimize_guard) = shell::install_main_window_minimize_observer(app)
                .map_err(|err| std::io::Error::other(err.message))?
            {
                app.manage(minimize_guard);
            }
            let initial_tray = services.tray_settings_snapshot();
            shell::apply_initial_window_visibility(app.handle(), &initial_tray);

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

    app.run(|app_handle, event| match event {
        tauri::RunEvent::ExitRequested { api, .. } => {
            shell::handle_exit_requested(app_handle, &api);
        }
        tauri::RunEvent::Exit => {
            if let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() {
                tauri::async_runtime::block_on(services.shutdown());
            }
        }
        _ => {}
    });

    Ok(())
}
