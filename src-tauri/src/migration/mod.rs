//! Isolated legacy settings migration module.
//!
//! TODO(remove-2027-12): Remove legacy migration module.

pub mod legacy_import;

pub use legacy_import::{
    import_legacy_projects_list, import_legacy_repo_settings, LegacyProjectsImportReport,
    LegacyRepoImportReport, LEGACY_BRANCH_FAVORITES_FILENAME, LEGACY_IGNORE_FILENAME,
    LEGACY_PROJECTS_FILENAME, LEGACY_USER_SETTINGS_FILENAME,
};
