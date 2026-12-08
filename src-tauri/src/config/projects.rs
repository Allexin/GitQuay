//! Projects registry persisted at `<config_dir>/GitQuay/projects.json`.
//!
//! Tracks registered GitQuay repositories/projects, their engine adapter IDs,
//! and per-project engine path or custom overrides with CRUD helpers and atomic persistence.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::config::atomic::write_json_atomic;
use crate::error::{AppError, ErrorCategory, TechnicalDetails};

/// Current schema version for `projects.json`.
pub const PROJECTS_REGISTRY_VERSION: u32 = 1;

/// Filename for the registered projects list.
pub const PROJECTS_REGISTRY_FILENAME: &str = "projects.json";

/// Default engine adapter ID for generic Git repositories.
pub const DEFAULT_ADAPTER_ID: &str = "generic";

fn default_registry_version() -> u32 {
    PROJECTS_REGISTRY_VERSION
}

fn default_adapter_id() -> String {
    DEFAULT_ADAPTER_ID.to_string()
}

/// Single registered project entry in `projects.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    /// Stable unique identifier for this project entry.
    pub id: String,
    /// Human-readable display name shown in the project switcher.
    pub name: String,
    /// Root path to the Git repository / project directory.
    pub path: String,
    /// Optional project descriptor file (e.g. `.uproject` path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// Engine adapter identifier (`"generic"`, `"unreal"`, `"unity"`, ...).
    #[serde(default = "default_adapter_id")]
    pub adapter_id: String,
    /// Optional custom engine installation path override for this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_path_override: Option<String>,
    /// Additional per-project key/value overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_overrides: BTreeMap<String, String>,
}

/// Persisted list of registered GitQuay projects (`<config_dir>/GitQuay/projects.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectsRegistry {
    #[serde(default = "default_registry_version")]
    pub version: u32,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
}

impl Default for ProjectsRegistry {
    fn default() -> Self {
        Self {
            version: PROJECTS_REGISTRY_VERSION,
            projects: Vec::new(),
        }
    }
}

/// Normalizes a filesystem path string for case/separator-tolerant comparison.
pub(crate) fn normalize_project_path_key(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    let stripped = trimmed.trim_end_matches('/');
    #[cfg(windows)]
    {
        stripped.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.to_string()
    }
}

impl ProjectsRegistry {
    /// Returns a slice of all registered projects.
    pub fn list(&self) -> &[ProjectEntry] {
        &self.projects
    }

    /// Looks up a project by its unique `id`.
    pub fn get(&self, id: &str) -> Option<&ProjectEntry> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// Looks up a project by its repository path (normalized for separators and OS case).
    pub fn find_by_path(&self, path: &str) -> Option<&ProjectEntry> {
        let needle = normalize_project_path_key(path);
        self.projects
            .iter()
            .find(|p| normalize_project_path_key(&p.path) == needle)
    }

    /// Adds a new project entry, failing with `InvalidInput` if `id` or normalized `path`
    /// already exists or if required fields are blank.
    pub fn add(&mut self, entry: ProjectEntry) -> Result<(), AppError> {
        validate_project_entry(&entry, "config.projects.add")?;

        if self.get(&entry.id).is_some() {
            return Err(AppError::invalid_input(
                "config.projects.add",
                format!("Project with id '{}' is already registered.", entry.id),
            ));
        }
        if self.find_by_path(&entry.path).is_some() {
            return Err(AppError::invalid_input(
                "config.projects.add",
                format!("Project at path '{}' is already registered.", entry.path),
            ));
        }

        self.projects.push(entry);
        Ok(())
    }

    /// Updates an existing project entry matched by `entry.id`.
    pub fn update(&mut self, entry: ProjectEntry) -> Result<(), AppError> {
        validate_project_entry(&entry, "config.projects.update")?;

        let new_path_key = normalize_project_path_key(&entry.path);
        if self
            .projects
            .iter()
            .any(|p| p.id != entry.id && normalize_project_path_key(&p.path) == new_path_key)
        {
            return Err(AppError::invalid_input(
                "config.projects.update",
                format!(
                    "Another project is already registered at path '{}'.",
                    entry.path
                ),
            ));
        }

        let existing = self
            .projects
            .iter_mut()
            .find(|p| p.id == entry.id)
            .ok_or_else(|| {
                AppError::invalid_input(
                    "config.projects.update",
                    format!("Project with id '{}' does not exist.", entry.id),
                )
            })?;
        *existing = entry;
        Ok(())
    }

    /// Removes the project with the given `id`. Returns `true` if a project was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.projects.len();
        self.projects.retain(|p| p.id != id);
        self.projects.len() != before
    }
}

fn validate_project_entry(entry: &ProjectEntry, stage: &str) -> Result<(), AppError> {
    if entry.id.trim().is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Project id must not be empty.",
        ));
    }
    if entry.name.trim().is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Project name must not be empty.",
        ));
    }
    if entry.path.trim().is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Project path must not be empty.",
        ));
    }
    Ok(())
}

/// Returns `<app_config_dir>/projects.json`.
pub fn projects_registry_path(app_config_dir: &Path) -> PathBuf {
    app_config_dir.join(PROJECTS_REGISTRY_FILENAME)
}

/// Loads [`ProjectsRegistry`] from `<app_config_dir>/projects.json`.
///
/// Returns an empty [`ProjectsRegistry`] if the file does not exist yet.
pub fn load_projects_registry(app_config_dir: &Path) -> Result<ProjectsRegistry, AppError> {
    let path = projects_registry_path(app_config_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(ProjectsRegistry::default()),
        Err(err) => {
            return Err(AppError::io(
                "config.projects.read",
                format!("Failed to read projects registry '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };

    serde_json::from_str::<ProjectsRegistry>(&raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "config.projects.parse",
            "Invalid Projects Registry",
            format!(
                "Projects registry file '{}' could not be parsed: {err}",
                path.display()
            ),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })
}

/// Atomically persists [`ProjectsRegistry`] to `<app_config_dir>/projects.json`.
pub fn save_projects_registry(
    app_config_dir: &Path,
    registry: &ProjectsRegistry,
) -> Result<PathBuf, AppError> {
    let path = projects_registry_path(app_config_dir);
    write_json_atomic(&path, registry, "config.projects.write")
}
