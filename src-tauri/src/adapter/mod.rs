//! Pluggable game-engine and repository integration layer (`docs/SPECIFICATION.md` §2.2 & §7).
//!
//! Core Git workflows remain completely engine-agnostic by delegating project detection,
//! running-editor guards, toolbar quick actions, asset diff/merge routing, post-update hooks,
//! and script environment variables to implementations of [`EngineAdapter`].

pub mod generic;
pub mod registry;
pub mod unreal;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::process::Command;

use crate::config::{AppSettings, ProjectEntry, DEFAULT_ADAPTER_ID};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{DiffEntry, DiffStatus};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::tx::engine::{AfterUpdateFuture, AfterUpdateHook};
use crate::tx::preflight::{EditorCheckFuture, EditorGuard, EditorProcessInfo};

pub use generic::{
    GenericGitAdapter, ACTION_OPEN_FOLDER, ACTION_OPEN_IDE, ACTION_OPEN_TERMINAL,
    GENERIC_ADAPTER_ID,
};
pub use registry::AdapterRegistry;
pub use unreal::{
    discover_uproject, parse_uproject_file, parse_uproject_str, ResolvedUnrealEngine,
    UProjectDescriptor, UProjectModule, UProjectPlugin, UnrealAdapter, ACTION_BUILD_PROJECT,
    ACTION_GENERATE_PROJECT_FILES, ACTION_INSTALL_PLUGIN, ACTION_OPEN_EDITOR, ACTION_OPEN_SLN,
    ACTION_START_STANDALONE, UNREAL_ADAPTER_ID,
};

/// Result produced when an [`EngineAdapter`] recognizes a project inside a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectedProject {
    /// Identifier of the adapter that detected this project (e.g. `"unreal"`, `"generic"`).
    pub adapter_id: String,
    /// Human-readable project name (e.g. `.uproject` stem or repository directory name).
    pub project_name: String,
    /// Directory containing the project root (often the repo root or a subfolder).
    pub project_root: String,
    /// Optional primary project descriptor file (e.g. path to `MyGame.uproject`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// Optional engine association identifier (e.g. `"5.4"` or `"{GUID}"` for Unreal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_association: Option<String>,
    /// Additional adapter-specific key/value metadata.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

/// Runtime context supplied to [`EngineAdapter`] operations for a specific project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectContext {
    /// Stable project identifier from `projects.json`.
    pub project_id: String,
    /// Human-readable project name.
    pub project_name: String,
    /// Root path of the Git working tree.
    pub repo_path: PathBuf,
    /// Project directory (equals `repo_path` when project lives at repo root, or parent of `project_file`).
    pub project_path: PathBuf,
    /// Optional descriptor file (e.g. `<repo>/MyGame.uproject`).
    pub project_file: Option<PathBuf>,
    /// Selected engine adapter ID (`"generic"`, `"unreal"`, ...).
    pub adapter_id: String,
    /// Optional per-project custom engine installation path override from `projects.json`.
    pub engine_path_override: Option<PathBuf>,
    /// Effective application settings (diff/merge/IDE tools, `auto_regen_sln`, etc.).
    pub settings: AppSettings,
    /// Additional per-project key/value overrides from `projects.json`.
    pub custom_overrides: BTreeMap<String, String>,
}

impl ProjectContext {
    /// Creates a minimal [`ProjectContext`] rooted at `repo_path` with default settings.
    pub fn new(repo_path: impl Into<PathBuf>) -> Self {
        let repo_path = repo_path.into();
        let project_name = repo_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Project")
            .to_string();

        Self {
            project_id: project_name.to_ascii_lowercase(),
            project_name,
            project_path: repo_path.clone(),
            repo_path,
            project_file: None,
            adapter_id: DEFAULT_ADAPTER_ID.to_string(),
            engine_path_override: None,
            settings: AppSettings::default(),
            custom_overrides: BTreeMap::new(),
        }
    }

    /// Constructs a [`ProjectContext`] from a persisted [`ProjectEntry`] and [`AppSettings`].
    pub fn from_entry(entry: &ProjectEntry, settings: AppSettings) -> Self {
        let repo_path = PathBuf::from(&entry.path);
        let project_file = entry
            .project_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| {
                let p = PathBuf::from(raw);
                if p.is_absolute() {
                    p
                } else {
                    repo_path.join(p)
                }
            });

        let project_path = project_file
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| repo_path.clone());

        let engine_path_override = entry
            .engine_path_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        Self {
            project_id: entry.id.clone(),
            project_name: entry.name.clone(),
            repo_path,
            project_path,
            project_file,
            adapter_id: entry.adapter_id.clone(),
            engine_path_override,
            settings,
            custom_overrides: entry.custom_overrides.clone(),
        }
    }

    /// Sets the project descriptor file and updates `project_path` to its parent directory.
    pub fn with_project_file(mut self, project_file: impl Into<PathBuf>) -> Self {
        let file = project_file.into();
        if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.project_path = parent.to_path_buf();
        }
        if let Some(stem) = file.file_stem().and_then(|s| s.to_str()) {
            if !stem.trim().is_empty() {
                self.project_name = stem.to_string();
            }
        }
        self.project_file = Some(file);
        self
    }

    /// Sets the per-project custom engine installation path override.
    pub fn with_engine_path_override(mut self, path: impl Into<PathBuf>) -> Self {
        self.engine_path_override = Some(path.into());
        self
    }

    /// Sets the effective [`AppSettings`].
    pub fn with_settings(mut self, settings: AppSettings) -> Self {
        self.settings = settings;
        self
    }

    /// Sets the project display name.
    pub fn with_project_name(mut self, name: impl Into<String>) -> Self {
        self.project_name = name.into();
        self
    }

    /// Sets the adapter ID on this context.
    pub fn with_adapter_id(mut self, adapter_id: impl Into<String>) -> Self {
        self.adapter_id = adapter_id.into();
        self
    }

    /// Adds a per-project custom override key/value entry.
    pub fn with_custom_override(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.custom_overrides.insert(key.into(), value.into());
        self
    }
}

/// Structured information about a currently running engine editor process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EditorProcess {
    pub pid: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
}

impl From<EditorProcess> for EditorProcessInfo {
    fn from(value: EditorProcess) -> Self {
        Self {
            process_name: value.name,
            pid: Some(value.pid),
        }
    }
}

/// Quick action descriptor exposed by an [`EngineAdapter`] for toolbar and dashboard UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EngineAction {
    /// Stable action identifier passed back to [`EngineAdapter::execute_action`].
    pub id: String,
    /// Human-readable default English label.
    pub label: String,
    /// Frontend localization key (`en` / `ru`).
    pub i18n_key: String,
    /// Logical icon token for the UI.
    pub icon: String,
    /// Whether this action is currently executable.
    pub enabled: bool,
    /// Explanation shown when `enabled == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
    /// Whether executing this action should occupy the Exclusive Mutation Lane (e.g. build/regen).
    pub requires_mutation_lane: bool,
    /// Whether this action should be highlighted as the primary adapter action.
    pub is_primary: bool,
}

/// Kind of diff/merge tool resolved for a given file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiffMergeToolKind {
    /// Standard inline or external text diff/merge tool.
    Text,
    /// Unreal Engine binary asset (`.uasset` / `.umap`) diff/merge via live Editor plugin or
    /// `gitquay merge-proxy`.
    UnrealAsset,
}

/// Resolved diff/merge tool descriptor for a specific repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffMergeTool {
    pub kind: DiffMergeToolKind,
    /// Configured external diff tool or `gitquay merge-proxy` diff descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_command: Option<String>,
    /// Configured external merge tool or `gitquay merge-proxy` merge descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_command: Option<String>,
    /// Indicates that a live running engine editor plugin may handle instant diffing.
    pub supports_live_editor_diff: bool,
    /// Resolved engine editor executable path for headless `merge-proxy` invocations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_exe: Option<String>,
    /// Project descriptor file path passed to engine diff/merge tooling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// Non-blocking warning if engine-specific tooling is currently unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Classification of a file change reported to [`EngineAdapter::on_after_update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

/// Single file modified during an update/pull/integrate operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Repository-relative path of the changed file.
    pub path: String,
    /// Previous repository-relative path when `kind == FileChangeKind::Renamed` or `Copied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub kind: FileChangeKind,
}

impl ChangedFile {
    /// Convenience constructor for non-rename file changes.
    pub fn new(path: impl Into<String>, kind: FileChangeKind) -> Self {
        Self {
            path: path.into(),
            old_path: None,
            kind,
        }
    }

    /// Convenience constructor for renamed files.
    pub fn renamed(old_path: impl Into<String>, new_path: impl Into<String>) -> Self {
        Self {
            path: new_path.into(),
            old_path: Some(old_path.into()),
            kind: FileChangeKind::Renamed,
        }
    }
}

impl From<&DiffEntry> for ChangedFile {
    fn from(entry: &DiffEntry) -> Self {
        let kind = match entry.status {
            DiffStatus::Added => FileChangeKind::Added,
            DiffStatus::Copied => FileChangeKind::Copied,
            DiffStatus::Deleted => FileChangeKind::Deleted,
            DiffStatus::Renamed => FileChangeKind::Renamed,
            DiffStatus::Modified
            | DiffStatus::TypeChanged
            | DiffStatus::Unmerged
            | DiffStatus::Unknown => FileChangeKind::Modified,
        };
        Self {
            path: entry.path.clone(),
            old_path: entry.old_path.clone(),
            kind,
        }
    }
}

/// Core pluggable engine adapter interface (`docs/SPECIFICATION.md` §7).
#[async_trait]
pub trait EngineAdapter: Send + Sync {
    /// Stable unique adapter identifier (`"generic"`, `"unreal"`, `"unity"`, ...).
    fn id(&self) -> &'static str;

    /// Human-readable adapter display name.
    fn display_name(&self) -> &'static str;

    /// Inspects `repo_path` and returns `Some(DetectedProject)` if this adapter recognizes it.
    fn detect(&self, repo_path: &Path) -> Option<DetectedProject>;

    /// Inspects a repository file tree (such as paths returned by `git ls-tree -r -z --name-only`)
    /// and returns all candidate project roots recognized by this adapter without requiring a
    /// working-tree checkout.
    fn detect_from_tree(&self, _repo_name: &str, _tree_paths: &[String]) -> Vec<DetectedProject> {
        Vec::new()
    }

    /// Detects whether an editor process associated with `project` is currently running.
    async fn is_editor_running(
        &self,
        project: &ProjectContext,
    ) -> Result<Option<EditorProcess>, AppError>;

    /// Returns the list of quick actions to display in the UI for `project`.
    fn toolbar_actions(&self, project: &ProjectContext) -> Vec<EngineAction>;

    /// Executes a quick action identified by `action_id` for `project`.
    async fn execute_action(
        &self,
        project: &ProjectContext,
        action_id: &str,
    ) -> Result<(), AppError>;

    /// Resolves the appropriate diff/merge tool descriptor for `file_path`.
    fn resolve_diff_merge_tool(&self, project: &ProjectContext, file_path: &Path) -> DiffMergeTool;

    /// Runs adapter-specific post-update hooks (e.g. regenerating `.sln` after C++/C# changes).
    async fn on_after_update(
        &self,
        project: &ProjectContext,
        changed_files: &[ChangedFile],
    ) -> Result<(), AppError>;

    /// Returns standardized adapter-provided environment variables for custom scripts.
    fn script_env(&self, project: &ProjectContext) -> HashMap<String, String>;
}

/// Output captured from executing a managed subprocess via [`CommandRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction for executing synchronous-completion tooling subprocesses (such as UBT build or
/// project-file generation) so adapters can be tested deterministically without real toolchains.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run_command(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &HashMap<String, String>,
        stage: &str,
    ) -> Result<CommandOutput, AppError>;
}

/// Default [`CommandRunner`] executing managed process trees via `tokio::process::Command`
/// and [`ProcessTreeGuard`].
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessCommandRunner;

#[async_trait]
impl CommandRunner for ProcessCommandRunner {
    async fn run_command(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &HashMap<String, String>,
        stage: &str,
    ) -> Result<CommandOutput, AppError> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }

        configure_command(&mut cmd, true);

        let command_display = format_command_display(program, args);
        let mut child = cmd.spawn().map_err(|err| {
            AppError::platform(
                stage,
                format!("Failed to start '{}': {err}", program.display()),
            )
            .with_technical(
                TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_file_path(cwd.display().to_string()),
            )
        })?;

        let mut tree_guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|err| {
            AppError::platform(
                stage,
                format!(
                    "Failed to initialize process-tree guard for '{}': {err}",
                    program.display()
                ),
            )
            .with_technical(TechnicalDetails::new().with_command(&command_display))
        })?;

        let output = child.wait_with_output().await.map_err(|err| {
            tree_guard.terminate_descendants();
            AppError::platform(
                stage,
                format!("Failed waiting for '{}': {err}", program.display()),
            )
            .with_technical(TechnicalDetails::new().with_command(&command_display))
        })?;

        tree_guard.disarm();

        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        if !output.status.success() {
            let mut details = TechnicalDetails::new()
                .with_command(&command_display)
                .with_exit_code(exit_code)
                .with_file_path(cwd.display().to_string());
            if !stdout.trim().is_empty() {
                details = details.with_stdout(&stdout);
            }
            if !stderr.trim().is_empty() {
                details = details.with_stderr(&stderr);
            }
            return Err(AppError::new(
                ErrorCategory::Platform,
                stage,
                "External Tool Command Failed",
                format!(
                    "'{}' exited with code {exit_code}.",
                    program
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("tool")
                ),
                details,
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            ));
        }

        Ok(CommandOutput {
            exit_code,
            stdout,
            stderr,
        })
    }
}

fn format_command_display(program: &Path, args: &[OsString]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(program.display().to_string());
    for arg in args {
        parts.push(arg.to_string_lossy().into_owned());
    }
    parts.join(" ")
}

/// Bridges an [`EngineAdapter`] and [`ProjectContext`] to the Phase 2 transaction engine's
/// [`EditorGuard`] pre-flight hook (`crate::tx::preflight::EditorGuard`).
pub struct AdapterEditorGuard {
    adapter: Arc<dyn EngineAdapter>,
    context: ProjectContext,
}

impl AdapterEditorGuard {
    /// Creates a new [`AdapterEditorGuard`] delegating pre-flight checks to `adapter`.
    pub fn new(adapter: Arc<dyn EngineAdapter>, context: ProjectContext) -> Self {
        Self { adapter, context }
    }
}

impl EditorGuard for AdapterEditorGuard {
    fn is_editor_running<'a>(&'a self, _repo_path: &'a Path) -> EditorCheckFuture<'a> {
        Box::pin(async move {
            let found = self.adapter.is_editor_running(&self.context).await?;
            Ok(found.map(EditorProcessInfo::from))
        })
    }
}

/// Bridges an [`EngineAdapter`] and [`ProjectContext`] to the Phase 2 transaction finalizer's
/// [`AfterUpdateHook`] (`crate::tx::engine::AfterUpdateHook`), converting Git [`DiffEntry`]
/// items into adapter [`ChangedFile`] descriptors.
pub struct AdapterAfterUpdateHook {
    adapter: Arc<dyn EngineAdapter>,
    context: ProjectContext,
}

impl AdapterAfterUpdateHook {
    /// Creates a new [`AdapterAfterUpdateHook`] delegating post-update work to `adapter`.
    pub fn new(adapter: Arc<dyn EngineAdapter>, context: ProjectContext) -> Self {
        Self { adapter, context }
    }
}

impl AfterUpdateHook for AdapterAfterUpdateHook {
    fn on_after_update<'a>(
        &'a self,
        _repo_path: &'a Path,
        changed_files: &'a [DiffEntry],
    ) -> AfterUpdateFuture<'a> {
        let converted: Vec<ChangedFile> = changed_files.iter().map(ChangedFile::from).collect();
        Box::pin(async move {
            self.adapter.on_after_update(&self.context, &converted).await
        })
    }
}

/// Builds the baseline standardized `GITQUAY_*` environment variables shared by all adapters.
pub(crate) fn base_script_env(
    adapter_id: &str,
    project: &ProjectContext,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("GITQUAY_ADAPTER_ID".to_string(), adapter_id.to_string());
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
    if let Some(project_file) = &project.project_file {
        env.insert(
            "GITQUAY_PROJECT_FILE".to_string(),
            project_file.display().to_string(),
        );
    }
    env
}

/// Builds the standard text diff/merge descriptor from [`ProjectContext::settings`].
pub(crate) fn text_diff_merge_tool(project: &ProjectContext) -> DiffMergeTool {
    let diff_command = project
        .settings
        .external_tools
        .diff_tool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let merge_command = project
        .settings
        .external_tools
        .merge_tool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    DiffMergeTool {
        kind: DiffMergeToolKind::Text,
        diff_command,
        merge_command,
        supports_live_editor_diff: false,
        editor_exe: None,
        project_file: project
            .project_file
            .as_ref()
            .map(|p| p.display().to_string()),
        warning: None,
    }
}
