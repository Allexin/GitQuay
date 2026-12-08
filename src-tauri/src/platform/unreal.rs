//! OS-specific Unreal Engine installation discovery.
//!
//! - **Windows:** Queries Windows Registry:
//!   - `HKLM\SOFTWARE\EpicGames\Unreal Engine\<association>` (`InstalledDirectory`)
//!   - `HKCU\SOFTWARE\EpicGames\Unreal Engine\<association>` (`InstalledDirectory`)
//!   - `HKCU\SOFTWARE\Epic Games\Unreal Engine\Builds` (source-built GUID -> path values)
//!   - Epic Games Launcher `%ProgramData%\Epic\UnrealEngineLauncher\LauncherInstalled.dat`
//! - **macOS:** `~/Library/Application Support/Epic/UnrealEngine/Install.ini` and standard
//!   `/Users/Shared/Epic Games/UE_<ver>` / `/Applications/Epic Games/UE_<ver>` paths.
//! - **Linux:** `~/.config/Epic/UnrealEngine/Install.ini` and standard install roots.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::AppError;

/// Provenance of a discovered Unreal Engine installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UnrealDiscoverySource {
    /// Explicit per-project override configured in `projects.json`.
    ProjectOverride,
    /// Windows Registry launcher key (`HKLM`/`HKCU\SOFTWARE\EpicGames\Unreal Engine\<ver>`).
    RegistryLauncher,
    /// Windows Registry source build entry (`HKCU\SOFTWARE\Epic Games\Unreal Engine\Builds`).
    RegistrySourceBuild,
    /// Epic Games Launcher `LauncherInstalled.dat` manifest.
    LauncherInstalledDat,
    /// Unix `Install.ini` (`[Installations]` section).
    InstallIni,
    /// Standard OS installation directory fallback.
    StandardPath,
}

/// A discovered Unreal Engine installation on the local machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnrealInstall {
    /// Version string (e.g. `"5.4"`) or GUID (e.g. `"{12345678-...}"`).
    pub association: String,
    /// Normalized engine root directory (the directory containing `Engine/`).
    pub engine_root: PathBuf,
    /// Where this installation was discovered.
    pub source: UnrealDiscoverySource,
}

/// Abstraction over OS-specific Unreal Engine installation discovery for deterministic testing.
pub trait UnrealInstallLocator: Send + Sync {
    /// Resolves an Unreal Engine installation matching `association` (e.g. `"5.4"` or `"{GUID}"`).
    fn find_by_association(&self, association: &str) -> Result<Option<UnrealInstall>, AppError>;

    /// Lists all Unreal Engine installations discoverable on the host machine.
    fn list_installations(&self) -> Result<Vec<UnrealInstall>, AppError>;
}

/// Default [`UnrealInstallLocator`] backed by host OS discovery mechanisms.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemUnrealLocator;

impl UnrealInstallLocator for SystemUnrealLocator {
    fn find_by_association(&self, association: &str) -> Result<Option<UnrealInstall>, AppError> {
        find_unreal_installation(association)
    }

    fn list_installations(&self) -> Result<Vec<UnrealInstall>, AppError> {
        list_unreal_installations()
    }
}

/// Normalizes an Unreal Engine root path so callers can supply either `<Root>` (containing
/// `Engine/`) or `<Root>/Engine` directly.
pub fn normalize_engine_root(path: &Path) -> PathBuf {
    if path.join("Engine").is_dir() {
        return path.to_path_buf();
    }
    let is_engine_leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("Engine"));
    if is_engine_leaf && path.join("Binaries").is_dir() {
        if let Some(parent) = path.parent() {
            return parent.to_path_buf();
        }
    }
    path.to_path_buf()
}

/// Resolves an Unreal Engine installation for `association` on the current host OS.
pub fn find_unreal_installation(association: &str) -> Result<Option<UnrealInstall>, AppError> {
    let assoc = association.trim();
    if assoc.is_empty() {
        return Ok(None);
    }

    #[cfg(target_os = "windows")]
    {
        find_windows_installation(assoc)
    }

    #[cfg(not(target_os = "windows"))]
    {
        find_unix_installation(assoc)
    }
}

/// Lists all discoverable Unreal Engine installations on the current host OS.
pub fn list_unreal_installations() -> Result<Vec<UnrealInstall>, AppError> {
    #[cfg(target_os = "windows")]
    {
        list_windows_installations()
    }

    #[cfg(not(target_os = "windows"))]
    {
        list_unix_installations()
    }
}

#[cfg(target_os = "windows")]
fn find_windows_installation(assoc: &str) -> Result<Option<UnrealInstall>, AppError> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::types::FromRegValue;
    use winreg::RegKey;

    let subkey = format!("SOFTWARE\\EpicGames\\Unreal Engine\\{assoc}");
    let flags_to_try = [KEY_READ | KEY_WOW64_64KEY, KEY_READ];

    // 1. HKLM\SOFTWARE\EpicGames\Unreal Engine\<assoc> -> InstalledDirectory
    for flags in flags_to_try {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        if let Ok(key) = hklm.open_subkey_with_flags(&subkey, flags) {
            if let Ok(dir) = key.get_value::<String, _>("InstalledDirectory") {
                if let Some(root) = existing_engine_root(&dir) {
                    return Ok(Some(UnrealInstall {
                        association: assoc.to_string(),
                        engine_root: root,
                        source: UnrealDiscoverySource::RegistryLauncher,
                    }));
                }
            }
        }
    }

    // 2. HKCU\SOFTWARE\EpicGames\Unreal Engine\<assoc> -> InstalledDirectory
    for flags in flags_to_try {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey_with_flags(&subkey, flags) {
            if let Ok(dir) = key.get_value::<String, _>("InstalledDirectory") {
                if let Some(root) = existing_engine_root(&dir) {
                    return Ok(Some(UnrealInstall {
                        association: assoc.to_string(),
                        engine_root: root,
                        source: UnrealDiscoverySource::RegistryLauncher,
                    }));
                }
            }
        }
    }

    // 3. Source builds: HKCU\SOFTWARE\Epic Games\Unreal Engine\Builds -> value `<assoc>`
    let builds_key_path = "SOFTWARE\\Epic Games\\Unreal Engine\\Builds";
    for flags in flags_to_try {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(builds_key) = hkcu.open_subkey_with_flags(builds_key_path, flags) {
            if let Ok(dir) = builds_key.get_value::<String, _>(assoc) {
                if let Some(root) = existing_engine_root(&dir) {
                    return Ok(Some(UnrealInstall {
                        association: assoc.to_string(),
                        engine_root: root,
                        source: UnrealDiscoverySource::RegistrySourceBuild,
                    }));
                }
            }
            // Case-insensitive GUID match fallback in case brace casing differs.
            for (name, val) in builds_key.enum_values().flatten() {
                if name.eq_ignore_ascii_case(assoc) {
                    if let Ok(dir) = String::from_reg_value(&val) {
                        if let Some(root) = existing_engine_root(&dir) {
                            return Ok(Some(UnrealInstall {
                                association: name,
                                engine_root: root,
                                source: UnrealDiscoverySource::RegistrySourceBuild,
                            }));
                        }
                    }
                }
            }
        }
    }

    // 4. Fallback: Epic Games Launcher `LauncherInstalled.dat`.
    if let Some(dat_path) = windows_launcher_installed_dat_path() {
        if let Ok(raw) = std::fs::read_to_string(&dat_path) {
            for (ver, root) in parse_launcher_installed_dat(&raw) {
                if ver.eq_ignore_ascii_case(assoc) && root.exists() {
                    return Ok(Some(UnrealInstall {
                        association: ver,
                        engine_root: normalize_engine_root(&root),
                        source: UnrealDiscoverySource::LauncherInstalledDat,
                    }));
                }
            }
        }
    }

    Ok(None)
}

#[cfg(target_os = "windows")]
fn list_windows_installations() -> Result<Vec<UnrealInstall>, AppError> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::types::FromRegValue;
    use winreg::RegKey;

    let mut installs: Vec<UnrealInstall> = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();

    let mut push_unique = |assoc: String, dir: &str, source: UnrealDiscoverySource| {
        if let Some(root) = existing_engine_root(dir) {
            let key = assoc.to_ascii_lowercase();
            if seen.insert(key) {
                installs.push(UnrealInstall {
                    association: assoc,
                    engine_root: root,
                    source,
                });
            }
        }
    };

    for root_hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let hive = RegKey::predef(root_hive);
        if let Ok(ue_key) = hive
            .open_subkey_with_flags("SOFTWARE\\EpicGames\\Unreal Engine", KEY_READ | KEY_WOW64_64KEY)
            .or_else(|_| hive.open_subkey_with_flags("SOFTWARE\\EpicGames\\Unreal Engine", KEY_READ))
        {
            for subkey_name in ue_key.enum_keys().flatten() {
                if let Ok(sub) = ue_key.open_subkey_with_flags(&subkey_name, KEY_READ) {
                    if let Ok(dir) = sub.get_value::<String, _>("InstalledDirectory") {
                        push_unique(subkey_name, &dir, UnrealDiscoverySource::RegistryLauncher);
                    }
                }
            }
        }
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(builds) = hkcu
        .open_subkey_with_flags(
            "SOFTWARE\\Epic Games\\Unreal Engine\\Builds",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .or_else(|_| {
            hkcu.open_subkey_with_flags("SOFTWARE\\Epic Games\\Unreal Engine\\Builds", KEY_READ)
        })
    {
        for (name, val) in builds.enum_values().flatten() {
            if let Ok(dir) = String::from_reg_value(&val) {
                push_unique(name, &dir, UnrealDiscoverySource::RegistrySourceBuild);
            }
        }
    }

    if let Some(dat_path) = windows_launcher_installed_dat_path() {
        if let Ok(raw) = std::fs::read_to_string(&dat_path) {
            for (ver, root) in parse_launcher_installed_dat(&raw) {
                push_unique(
                    ver,
                    &root.to_string_lossy(),
                    UnrealDiscoverySource::LauncherInstalledDat,
                );
            }
        }
    }

    installs.sort_by(|a, b| a.association.cmp(&b.association));
    Ok(installs)
}

#[cfg(target_os = "windows")]
fn windows_launcher_installed_dat_path() -> Option<PathBuf> {
    let program_data = std::env::var_os("ProgramData")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    Some(
        program_data
            .join("Epic")
            .join("UnrealEngineLauncher")
            .join("LauncherInstalled.dat"),
    )
}

#[cfg(not(target_os = "windows"))]
fn find_unix_installation(assoc: &str) -> Result<Option<UnrealInstall>, AppError> {
    // 1. Check `Install.ini` (`[Installations]` section).
    if let Some(ini_path) = unix_install_ini_path() {
        if let Ok(raw) = std::fs::read_to_string(&ini_path) {
            let entries = parse_install_ini(&raw);
            for (key, path) in entries {
                if key.eq_ignore_ascii_case(assoc) && path.exists() {
                    return Ok(Some(UnrealInstall {
                        association: key,
                        engine_root: normalize_engine_root(&path),
                        source: UnrealDiscoverySource::InstallIni,
                    }));
                }
            }
        }
    }

    // 2. Check standard OS installation paths for `UE_<assoc>`.
    for candidate in unix_standard_candidates(assoc) {
        if candidate.is_dir() {
            return Ok(Some(UnrealInstall {
                association: assoc.to_string(),
                engine_root: normalize_engine_root(&candidate),
                source: UnrealDiscoverySource::StandardPath,
            }));
        }
    }

    Ok(None)
}

#[cfg(not(target_os = "windows"))]
fn list_unix_installations() -> Result<Vec<UnrealInstall>, AppError> {
    let mut installs: Vec<UnrealInstall> = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();

    if let Some(ini_path) = unix_install_ini_path() {
        if let Ok(raw) = std::fs::read_to_string(&ini_path) {
            for (key, path) in parse_install_ini(&raw) {
                if path.exists() && seen.insert(key.to_ascii_lowercase()) {
                    installs.push(UnrealInstall {
                        association: key,
                        engine_root: normalize_engine_root(&path),
                        source: UnrealDiscoverySource::InstallIni,
                    });
                }
            }
        }
    }

    for dir in unix_standard_scan_roots() {
        if let Ok(read_dir) = std::fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if let Some(ver) = name.strip_prefix("UE_") {
                    if !ver.is_empty() && seen.insert(ver.to_ascii_lowercase()) {
                        installs.push(UnrealInstall {
                            association: ver.to_string(),
                            engine_root: normalize_engine_root(&path),
                            source: UnrealDiscoverySource::StandardPath,
                        });
                    }
                }
            }
        }
    }

    installs.sort_by(|a, b| a.association.cmp(&b.association));
    Ok(installs)
}

#[cfg(target_os = "macos")]
fn unix_install_ini_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Epic")
            .join("UnrealEngine")
            .join("Install.ini"),
    )
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn unix_install_ini_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            return Some(p.join("Epic").join("UnrealEngine").join("Install.ini"));
        }
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("Epic")
            .join("UnrealEngine")
            .join("Install.ini"),
    )
}

#[cfg(target_os = "macos")]
fn unix_standard_scan_roots() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Users/Shared/Epic Games"),
        PathBuf::from("/Applications/Epic Games"),
    ]
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn unix_standard_scan_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/opt")];
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let h = PathBuf::from(home);
        roots.push(h.join("Epic Games"));
        roots.push(h);
    }
    roots
}

#[cfg(not(target_os = "windows"))]
fn unix_standard_candidates(assoc: &str) -> Vec<PathBuf> {
    let folder_name = format!("UE_{assoc}");
    unix_standard_scan_roots()
        .into_iter()
        .map(|root| root.join(&folder_name))
        .collect()
}

#[cfg(target_os = "windows")]
fn existing_engine_root(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    candidate.exists().then(|| normalize_engine_root(&candidate))
}

/// Parses a Unix Unreal Engine `Install.ini` file (`[Installations]` section).
pub fn parse_install_ini(content: &str) -> BTreeMap<String, PathBuf> {
    let mut result = BTreeMap::new();
    let mut in_installations = false;

    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = line[1..line.len() - 1].trim();
            in_installations = section.eq_ignore_ascii_case("Installations");
            continue;
        }
        if !in_installations {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim().trim_matches('"');
            if !key.is_empty() && !value.is_empty() {
                result.insert(key.to_string(), PathBuf::from(value));
            }
        }
    }

    result
}

/// Parses an Epic Games Launcher `LauncherInstalled.dat` JSON manifest and extracts
/// `(engine_version, install_location)` pairs for entries whose `AppName` starts with `UE_`.
pub fn parse_launcher_installed_dat(content: &str) -> Vec<(String, PathBuf)> {
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(rename = "InstallationList", default)]
        installation_list: Vec<Entry>,
    }

    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "InstallLocation", default)]
        install_location: String,
        #[serde(rename = "AppName", default)]
        app_name: String,
    }

    let cleaned = content.trim_start_matches('\u{feff}');
    let Ok(manifest) = serde_json::from_str::<Manifest>(cleaned) else {
        return Vec::new();
    };

    manifest
        .installation_list
        .into_iter()
        .filter_map(|entry| {
            let ver = entry.app_name.strip_prefix("UE_")?.trim();
            let loc = entry.install_location.trim();
            if ver.is_empty() || loc.is_empty() {
                return None;
            }
            Some((ver.to_string(), PathBuf::from(loc)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_install_ini_installations_section() {
        let sample = "\
\u{feff}[Other]
Ignored=/tmp/ignored

[Installations]
; comment line
5.4=/Users/Shared/Epic Games/UE_5.4
{12345678-1234-1234-1234-123456789ABC}=\"/opt/UnrealSource\"

[PostSection]
5.3=/should/be/ignored
";
        let map = parse_install_ini(sample);
        assert_eq!(map.len(), 2);
        assert_eq!(
            map.get("5.4"),
            Some(&PathBuf::from("/Users/Shared/Epic Games/UE_5.4"))
        );
        assert_eq!(
            map.get("{12345678-1234-1234-1234-123456789ABC}"),
            Some(&PathBuf::from("/opt/UnrealSource"))
        );
        assert!(!map.contains_key("Ignored"));
        assert!(!map.contains_key("5.3"));
    }

    #[test]
    fn parses_launcher_installed_dat_entries() {
        let sample = r#"{
            "InstallationList": [
                {
                    "InstallLocation": "C:\\Program Files\\Epic Games\\UE_5.4",
                    "AppName": "UE_5.4"
                },
                {
                    "InstallLocation": "C:\\Program Files\\Epic Games\\Fortnite",
                    "AppName": "Fortnite"
                },
                {
                    "InstallLocation": "D:\\Engines\\UE_4.27",
                    "AppName": "UE_4.27"
                }
            ]
        }"#;

        let parsed = parse_launcher_installed_dat(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "5.4");
        assert_eq!(
            parsed[0].1,
            PathBuf::from(r"C:\Program Files\Epic Games\UE_5.4")
        );
        assert_eq!(parsed[1].0, "4.27");
        assert_eq!(parsed[1].1, PathBuf::from(r"D:\Engines\UE_4.27"));
    }

    #[test]
    fn normalize_engine_root_accepts_both_root_and_engine_subdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let engine_dir = dir.path().join("Engine");
        let binaries_dir = engine_dir.join("Binaries");
        std::fs::create_dir_all(&binaries_dir).expect("create Engine/Binaries");

        assert_eq!(normalize_engine_root(dir.path()), dir.path());
        assert_eq!(normalize_engine_root(&engine_dir), dir.path());
    }
}
