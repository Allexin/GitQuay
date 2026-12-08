//! Typed Tauri IPC commands exposed to the frontend via `tauri-specta`.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::AppError;

/// Basic application and runtime environment metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub os: String,
    pub arch: String,
}

/// Returns application metadata (name, version, platform OS, and CPU architecture).
#[tauri::command]
#[specta::specta]
pub fn get_app_info() -> Result<AppInfo, AppError> {
    Ok(AppInfo {
        name: "GitQuay".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_app_info_returns_package_and_platform_metadata() {
        let info = get_app_info().expect("get_app_info should succeed");
        assert_eq!(info.name, "GitQuay");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.arch, std::env::consts::ARCH);
        assert!(!info.version.is_empty());
        assert!(!info.os.is_empty());
        assert!(!info.arch.is_empty());
    }
}
