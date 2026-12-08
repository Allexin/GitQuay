//! Generic Git repository adapter (`"generic"`).
//!
//! Default fallback [`EngineAdapter`] for any standard Git repository, providing
//! cross-platform quick actions (*Open Folder*, *Open Terminal*, *Open in IDE*),
//! standard text diff/merge tool resolution, and baseline `GITQUAY_*` script variables.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use crate::adapter::{
    base_script_env, text_diff_merge_tool, ChangedFile, DetectedProject, DiffMergeTool,
    EditorProcess, EngineAction, EngineAdapter, ProjectContext,
};
use crate::error::AppError;
use crate::platform::shell::{ShellLauncher, SystemShellLauncher};

/// Stable adapter identifier for [`GenericGitAdapter`].
pub const GENERIC_ADAPTER_ID: &str = "generic";

/// Quick action ID: open the project directory in the OS file manager.
pub const ACTION_OPEN_FOLDER: &str = "open_folder";

/// Quick action ID: open an OS terminal rooted at the project directory.
pub const ACTION_OPEN_TERMINAL: &str = "open_terminal";

/// Quick action ID: open the project directory in the configured or detected IDE.
pub const ACTION_OPEN_IDE: &str = "open_ide";

/// Universal fallback [`EngineAdapter`] for any Git repository.
pub struct GenericGitAdapter {
    shell_launcher: Arc<dyn ShellLauncher>,
}

impl Default for GenericGitAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl GenericGitAdapter {
    /// Creates a [`GenericGitAdapter`] backed by the host OS [`SystemShellLauncher`].
    pub fn new() -> Self {
        Self {
            shell_launcher: Arc::new(SystemShellLauncher),
        }
    }

    /// Creates a [`GenericGitAdapter`] with an injected [`ShellLauncher`] for testing.
    pub fn with_launcher(shell_launcher: Arc<dyn ShellLauncher>) -> Self {
        Self { shell_launcher }
    }
}

#[async_trait]
impl EngineAdapter for GenericGitAdapter {
    fn id(&self) -> &'static str {
        GENERIC_ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        "Generic Git Repository"
    }

    fn detect(&self, repo_path: &Path) -> Option<DetectedProject> {
        if !repo_path.is_dir() {
            return None;
        }
        let project_name = repo_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Repository")
            .to_string();

        Some(DetectedProject {
            adapter_id: GENERIC_ADAPTER_ID.to_string(),
            project_name,
            project_root: repo_path.display().to_string(),
            project_file: None,
            engine_association: None,
            metadata: BTreeMap::new(),
        })
    }

    fn detect_from_tree(&self, repo_name: &str, _tree_paths: &[String]) -> Vec<DetectedProject> {
        let project_name = repo_name.trim();
        let project_name = if project_name.is_empty() {
            "Repository".to_string()
        } else {
            project_name.to_string()
        };
        vec![DetectedProject {
            adapter_id: GENERIC_ADAPTER_ID.to_string(),
            project_name,
            project_root: ".".to_string(),
            project_file: None,
            engine_association: None,
            metadata: BTreeMap::new(),
        }]
    }

    async fn is_editor_running(
        &self,
        _project: &ProjectContext,
    ) -> Result<Option<EditorProcess>, AppError> {
        Ok(None)
    }

    fn toolbar_actions(&self, project: &ProjectContext) -> Vec<EngineAction> {
        let dir_exists = project.project_path.is_dir();
        let missing_reason = (!dir_exists).then(|| {
            format!(
                "Project directory '{}' does not exist.",
                project.project_path.display()
            )
        });

        vec![
            EngineAction {
                id: ACTION_OPEN_FOLDER.to_string(),
                label: "Open Folder".to_string(),
                i18n_key: "adapter.generic.openFolder".to_string(),
                icon: "folder".to_string(),
                enabled: dir_exists,
                disabled_reason: missing_reason.clone(),
                requires_mutation_lane: false,
                is_primary: false,
            },
            EngineAction {
                id: ACTION_OPEN_TERMINAL.to_string(),
                label: "Open Terminal".to_string(),
                i18n_key: "adapter.generic.openTerminal".to_string(),
                icon: "terminal".to_string(),
                enabled: dir_exists,
                disabled_reason: missing_reason.clone(),
                requires_mutation_lane: false,
                is_primary: false,
            },
            EngineAction {
                id: ACTION_OPEN_IDE.to_string(),
                label: "Open in IDE".to_string(),
                i18n_key: "adapter.generic.openIde".to_string(),
                icon: "code".to_string(),
                enabled: dir_exists,
                disabled_reason: missing_reason,
                requires_mutation_lane: false,
                is_primary: true,
            },
        ]
    }

    async fn execute_action(
        &self,
        project: &ProjectContext,
        action_id: &str,
    ) -> Result<(), AppError> {
        match action_id {
            ACTION_OPEN_FOLDER => self.shell_launcher.open_folder(&project.project_path),
            ACTION_OPEN_TERMINAL => self.shell_launcher.open_terminal(&project.project_path),
            ACTION_OPEN_IDE => self.shell_launcher.open_in_ide(
                &project.project_path,
                project.settings.external_tools.text_editor.as_deref(),
            ),
            other => Err(AppError::invalid_input(
                "adapter.generic.execute_action",
                format!("Unknown GenericGitAdapter action '{other}'."),
            )),
        }
    }

    fn resolve_diff_merge_tool(&self, project: &ProjectContext, _file_path: &Path) -> DiffMergeTool {
        text_diff_merge_tool(project)
    }

    async fn on_after_update(
        &self,
        _project: &ProjectContext,
        _changed_files: &[ChangedFile],
    ) -> Result<(), AppError> {
        Ok(())
    }

    fn script_env(&self, project: &ProjectContext) -> HashMap<String, String> {
        base_script_env(GENERIC_ADAPTER_ID, project)
    }
}
