//! Unreal Engine adapter (`"unreal"`).
//!
//! Implements Unreal Engine project integration (`docs/SPECIFICATION.md` §2.2 & §7):
//! - `.uproject` JSON parsing and discovery
//! - `EngineAssociation` resolution: per-project override -> OS discovery -> non-blocking error
//! - Process-based UE Editor Running Guard (`UnrealEditor` / `UE4Editor`)
//! - Quick Actions: *Open in Unreal Editor* (focuses existing interactive editor window if running),
//!   *Start Standalone* (`-game`), *Open `.sln`*, *Generate Project Files*, *Build Project* (UBT)
//! - `.uasset` / `.umap` diff & merge tool routing (referencing `gitquay merge-proxy` and live editor diff)
//! - Post-update hook: auto-regenerate `.sln` when `.cpp`/`.h`/`.cs` files are added or deleted
//! - Standardized `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`, `GITQUAY_UBT_EXE` script env vars

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::adapter::{
    base_script_env, text_diff_merge_tool, ChangedFile, CommandRunner, DetectedProject,
    DiffMergeTool, DiffMergeToolKind, EditorProcess, EngineAction, EngineAdapter, FileChangeKind,
    ProcessCommandRunner, ProjectContext,
};
use crate::error::{
    AppError, ErrorCategory, LockingAppType, LockingProcessInfo, RecoveryAction, TechnicalDetails,
};
use crate::platform::process::{normalize_process_name, ProcessInspector, SysinfoProcessInspector};
use crate::platform::shell::{find_executable_on_path, ShellLauncher, SystemShellLauncher};
use crate::platform::unreal::{
    normalize_engine_root, SystemUnrealLocator, UnrealDiscoverySource, UnrealInstallLocator,
};
use crate::platform::window::{SystemWindowFocuser, WindowFocuser};
use crate::ue_plugin::{
    detect_plugin_status, install_or_update_plugin_in_dir_with_options, DiffAssetsParams,
    DiffAssetsResult, ExternalAssetInfo, LegacyPluginMigrationMode, OpenAssetParams,
    OpenAssetResult, PluginConnectionStatus, PluginInstallInfo, PluginInstallOptions,
    PluginInstallResult, PluginInstallStatus, UePluginService,
};

/// Stable adapter identifier for [`UnrealAdapter`].
pub const UNREAL_ADAPTER_ID: &str = "unreal";

/// Quick action ID: launch Unreal Editor or focus the existing running Editor window.
pub const ACTION_OPEN_EDITOR: &str = "open_editor";

/// Quick action ID: start the project in standalone game mode (`-game`).
pub const ACTION_START_STANDALONE: &str = "start_standalone";

/// Quick action ID: open the generated Visual Studio / Rider `.sln` solution file.
pub const ACTION_OPEN_SLN: &str = "open_sln";

/// Quick action ID: regenerate IDE project files (`.sln`) via UnrealBuildTool.
pub const ACTION_GENERATE_PROJECT_FILES: &str = "generate_project_files";

/// Quick action ID: compile the C++ Editor target via UnrealBuildTool.
pub const ACTION_BUILD_PROJECT: &str = "build_project";

/// Action ID: install or update the bundled `GitQuayEditorPlugin` into `<ProjectRoot>/Plugins/`.
pub const ACTION_INSTALL_PLUGIN: &str = "install_plugin";

/// Custom override key in `ProjectEntry::custom_overrides` for overriding the UBT build target.
pub const OVERRIDE_UE_BUILD_TARGET: &str = "ueBuildTarget";

/// Custom override key in `ProjectEntry::custom_overrides` for overriding the UBT build configuration.
pub const OVERRIDE_UE_BUILD_CONFIG: &str = "ueBuildConfig";

/// Default UnrealBuildTool build configuration.
pub const DEFAULT_UE_BUILD_CONFIG: &str = "Development";

/// Directories skipped when scanning depth-1 subdirectories for a `.uproject` file.
const SKIP_SCAN_DIRS: &[&str] = &[
    ".git",
    ".gitquay",
    ".idea",
    ".vs",
    "Binaries",
    "DerivedDataCache",
    "Intermediate",
    "Saved",
    "node_modules",
    "target",
];

/// Host OS layout selector used for Unreal Engine tool path resolution (enables cross-OS layout tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum UeHostOs {
    Windows,
    MacOs,
    Linux,
}

impl UeHostOs {
    pub(crate) fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            Self::Linux
        }
    }

    pub(crate) fn ue_platform_name(self) -> &'static str {
        match self {
            Self::Windows => "Win64",
            Self::MacOs => "Mac",
            Self::Linux => "Linux",
        }
    }
}

/// Module entry inside an Unreal `.uproject` descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "PascalCase", default)]
pub struct UProjectModule {
    pub name: String,
    #[serde(rename = "Type", skip_serializing_if = "Option::is_none")]
    pub module_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loading_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_dependencies: Vec<String>,
}

/// Plugin entry inside an Unreal `.uproject` descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "PascalCase", default)]
pub struct UProjectPlugin {
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_allow_list: Vec<String>,
}

/// Parsed representation of an Unreal Engine `.uproject` JSON file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "PascalCase", default)]
pub struct UProjectDescriptor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_association: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<UProjectModule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<UProjectPlugin>,
}

impl UProjectDescriptor {
    /// Returns the trimmed non-empty `EngineAssociation`, if present.
    pub fn normalized_engine_association(&self) -> Option<&str> {
        self.engine_association
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// Parses `.uproject` JSON text (tolerating a leading UTF-8 BOM and unknown fields).
pub fn parse_uproject_str(
    raw: &str,
    source_path: Option<&Path>,
) -> Result<UProjectDescriptor, AppError> {
    let cleaned = raw.trim_start_matches('\u{feff}');
    let value: serde_json::Value = serde_json::from_str(cleaned).map_err(|err| {
        let mut details = TechnicalDetails::new();
        if let Some(path) = source_path {
            details = details.with_file_path(path.display().to_string());
        }
        AppError::new(
            ErrorCategory::InvalidInput,
            "adapter.unreal.uproject_parse",
            "Invalid .uproject File",
            format!("Failed to parse Unreal project descriptor JSON: {err}"),
            details,
            Vec::new(),
            true,
        )
    })?;

    if !value.is_object() {
        let mut details = TechnicalDetails::new();
        if let Some(path) = source_path {
            details = details.with_file_path(path.display().to_string());
        }
        return Err(AppError::new(
            ErrorCategory::InvalidInput,
            "adapter.unreal.uproject_parse",
            "Invalid .uproject File",
            "Unreal .uproject file must contain a top-level JSON object.",
            details,
            Vec::new(),
            true,
        ));
    }

    serde_json::from_value::<UProjectDescriptor>(value).map_err(|err| {
        let mut details = TechnicalDetails::new();
        if let Some(path) = source_path {
            details = details.with_file_path(path.display().to_string());
        }
        AppError::new(
            ErrorCategory::InvalidInput,
            "adapter.unreal.uproject_parse",
            "Invalid .uproject File",
            format!("Failed to decode Unreal project descriptor fields: {err}"),
            details,
            Vec::new(),
            true,
        )
    })
}

/// Reads and parses a `.uproject` file from disk.
pub fn parse_uproject_file(path: &Path) -> Result<UProjectDescriptor, AppError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        AppError::io(
            "adapter.unreal.uproject_read",
            format!("Failed to read .uproject file '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )
    })?;
    parse_uproject_str(&raw, Some(path))
}

/// Searches `repo_path` root (and depth-1 child directories) for an Unreal `.uproject` file.
pub fn discover_uproject(repo_path: &Path) -> Option<PathBuf> {
    if !repo_path.is_dir() {
        return None;
    }

    if let Some(root_match) = find_first_uproject_in_dir(repo_path) {
        return Some(root_match);
    }

    // Depth-1 scan for repositories where the Unreal project lives in a subfolder (e.g. `Game/`).
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(repo_path)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| {
                        !SKIP_SCAN_DIRS
                            .iter()
                            .any(|skip| skip.eq_ignore_ascii_case(name))
                    })
        })
        .collect();
    subdirs.sort();

    for subdir in subdirs {
        if let Some(found) = find_first_uproject_in_dir(&subdir) {
            return Some(found);
        }
    }

    None
}

fn find_first_uproject_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("uproject"))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Resolved directly invocable command for running UnrealBuildTool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UbtInvocation {
    /// Directly invocable executable or engine wrapper script (never a raw `.dll` or Unix `.exe`).
    pub program: PathBuf,
    /// Leading arguments required before UBT flags (e.g. `[UnrealBuildTool.dll]` for `dotnet`
    /// or `[UnrealBuildTool.exe]` for `mono`).
    pub prefix_args: Vec<OsString>,
}

impl UbtInvocation {
    fn into_command(self, mut ubt_args: Vec<OsString>) -> (PathBuf, Vec<OsString>) {
        if self.prefix_args.is_empty() {
            return (self.program, ubt_args);
        }
        let mut args = self.prefix_args;
        args.append(&mut ubt_args);
        (self.program, args)
    }
}

/// Resolved Unreal Engine installation and key tool executable paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUnrealEngine {
    pub engine_root: PathBuf,
    pub source: UnrealDiscoverySource,
    pub association: Option<String>,
    pub editor_exe: PathBuf,
    /// Resolved UBT binary or managed assembly (`UnrealBuildTool.exe`, `UnrealBuildTool`, or
    /// `UnrealBuildTool.dll` on standard Unix UE5 layouts).
    pub ubt_exe: PathBuf,
}

impl ResolvedUnrealEngine {
    /// Derives editor and UnrealBuildTool paths for an Unreal Engine root directory on the current host OS.
    pub fn from_root(
        raw_root: PathBuf,
        source: UnrealDiscoverySource,
        association: Option<String>,
    ) -> Self {
        Self::from_root_for_os(raw_root, source, association, UeHostOs::current())
    }

    pub(crate) fn from_root_for_os(
        raw_root: PathBuf,
        source: UnrealDiscoverySource,
        association: Option<String>,
        host_os: UeHostOs,
    ) -> Self {
        let engine_root = normalize_engine_root(&raw_root);
        let editor_exe = resolve_editor_executable(&engine_root, host_os);
        let ubt_exe = resolve_ubt_executable(&engine_root, host_os);

        Self {
            engine_root,
            source,
            association,
            editor_exe,
            ubt_exe,
        }
    }

    /// Returns `true` if `ubt_exe` points to a managed `.dll` assembly rather than a native executable.
    pub fn ubt_is_dll(&self) -> bool {
        self.ubt_exe
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
    }

    /// Returns `true` if `ubt_exe` is a directly executable native binary on `host_os`.
    ///
    /// On Windows, `.exe` is native and `.dll` is a managed assembly.
    /// On macOS/Linux, BOTH `.dll` (UE5 .NET) and `.exe` (UE4 Mono assembly) are managed
    /// assemblies and must be invoked through the engine wrapper scripts or runtime rather than
    /// executed directly.
    pub(crate) fn ubt_is_native_executable_for_os(&self, host_os: UeHostOs) -> bool {
        if !self.ubt_exe.is_file() {
            return false;
        }
        let ext = self.ubt_exe.extension().and_then(|e| e.to_str());
        match host_os {
            UeHostOs::Windows => !ext.is_some_and(|e| e.eq_ignore_ascii_case("dll")),
            UeHostOs::MacOs | UeHostOs::Linux => !ext
                .is_some_and(|e| e.eq_ignore_ascii_case("dll") || e.eq_ignore_ascii_case("exe")),
        }
    }

    /// Returns `true` if `ubt_exe` is a UE4 Mono PE `.exe` assembly on Unix.
    pub(crate) fn ubt_is_unix_mono_exe_for_os(&self, host_os: UeHostOs) -> bool {
        matches!(host_os, UeHostOs::MacOs | UeHostOs::Linux)
            && self.ubt_exe.is_file()
            && self
                .ubt_exe
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }

    /// Returns `true` if this engine root is an Epic Games Launcher installed build
    /// (`Engine/Build/InstalledBuild.txt` is present).
    pub fn is_installed_build(&self) -> bool {
        self.engine_root
            .join("Engine")
            .join("Build")
            .join("InstalledBuild.txt")
            .is_file()
    }

    /// Returns the engine-provided `RunUBT` launcher script if present.
    pub fn run_ubt_script(&self) -> Option<PathBuf> {
        self.run_ubt_script_for_os(UeHostOs::current())
    }

    pub(crate) fn run_ubt_script_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        let batch_dir = self.engine_root.join("Engine").join("Build").join("BatchFiles");
        let candidate = match host_os {
            UeHostOs::Windows => batch_dir.join("RunUBT.bat"),
            UeHostOs::MacOs | UeHostOs::Linux => batch_dir.join("RunUBT.sh"),
        };
        candidate.is_file().then_some(candidate)
    }

    /// Returns the engine-provided `Build` wrapper script (`Build.bat` / `Mac/Build.sh` / `Linux/Build.sh`) if present.
    pub fn build_script(&self) -> Option<PathBuf> {
        self.build_script_for_os(UeHostOs::current())
    }

    pub(crate) fn build_script_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        let batch_dir = self.engine_root.join("Engine").join("Build").join("BatchFiles");
        let candidates: Vec<PathBuf> = match host_os {
            UeHostOs::Windows => vec![batch_dir.join("Build.bat")],
            UeHostOs::MacOs => vec![
                batch_dir.join("Mac").join("Build.sh"),
                batch_dir.join("Build.sh"),
            ],
            UeHostOs::Linux => vec![
                batch_dir.join("Linux").join("Build.sh"),
                batch_dir.join("Build.sh"),
            ],
        };
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Returns the engine-provided `GenerateProjectFiles` script path if present.
    pub fn generate_project_files_script(&self) -> Option<PathBuf> {
        self.generate_project_files_script_for_os(UeHostOs::current())
    }

    pub(crate) fn generate_project_files_script_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        let batch_dir = self.engine_root.join("Engine").join("Build").join("BatchFiles");
        let candidates: Vec<PathBuf> = match host_os {
            UeHostOs::Windows => vec![batch_dir.join("GenerateProjectFiles.bat")],
            UeHostOs::MacOs => vec![
                batch_dir.join("Mac").join("GenerateProjectFiles.sh"),
                batch_dir.join("GenerateProjectFiles.sh"),
            ],
            UeHostOs::Linux => vec![
                batch_dir.join("Linux").join("GenerateProjectFiles.sh"),
                batch_dir.join("GenerateProjectFiles.sh"),
            ],
        };
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Locates the Unreal-bundled `.NET` runtime executable (`Engine/Binaries/ThirdParty/DotNet/.../dotnet[.exe]`).
    pub fn bundled_dotnet_exe(&self) -> Option<PathBuf> {
        self.bundled_dotnet_exe_for_os(UeHostOs::current())
    }

    pub(crate) fn bundled_dotnet_exe_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        let dotnet_root = self
            .engine_root
            .join("Engine")
            .join("Binaries")
            .join("ThirdParty")
            .join("DotNet");
        if !dotnet_root.is_dir() {
            return None;
        }

        let target_exe = match host_os {
            UeHostOs::Windows => "dotnet.exe",
            UeHostOs::MacOs | UeHostOs::Linux => "dotnet",
        };
        let os_hint = match host_os {
            UeHostOs::Windows => "win",
            UeHostOs::MacOs => "mac",
            UeHostOs::Linux => "linux",
        };

        let mut found = Vec::new();
        collect_named_files(&dotnet_root, target_exe, 4, &mut found);
        found.sort();

        // Prefer a bundled runtime whose directory path matches the current host OS (e.g. `linux`, `mac-arm64`, `win-x64`).
        if let Some(preferred) = found.iter().find(|p| {
            p.to_string_lossy()
                .to_ascii_lowercase()
                .contains(os_hint)
        }) {
            return Some(preferred.clone());
        }
        found.into_iter().next()
    }

    /// Locates Unreal's bundled Mono executable (`Engine/Binaries/ThirdParty/Mono/.../bin/mono`)
    /// for Unix UE4 installations when wrapper scripts are absent.
    pub(crate) fn bundled_mono_exe_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        if host_os == UeHostOs::Windows {
            return None;
        }
        let mono_root = self
            .engine_root
            .join("Engine")
            .join("Binaries")
            .join("ThirdParty")
            .join("Mono");
        if !mono_root.is_dir() {
            return None;
        }
        let os_hint = match host_os {
            UeHostOs::MacOs => "mac",
            UeHostOs::Linux => "linux",
            UeHostOs::Windows => return None,
        };

        let mut found = Vec::new();
        collect_named_files(&mono_root, "mono", 4, &mut found);
        found.sort();

        if let Some(preferred) = found.iter().find(|p| {
            p.to_string_lossy()
                .to_ascii_lowercase()
                .contains(os_hint)
        }) {
            return Some(preferred.clone());
        }
        found.into_iter().next()
    }

    /// Resolves the managed runtime fallback (`dotnet UnrealBuildTool.dll` or Unix UE4
    /// `mono UnrealBuildTool.exe`) when neither a native executable nor an engine wrapper script
    /// is available.
    fn resolve_managed_runtime_invocation_for_os(
        &self,
        host_os: UeHostOs,
    ) -> Option<UbtInvocation> {
        if self.ubt_exe.is_file() && self.ubt_is_dll() {
            let dotnet = self
                .bundled_dotnet_exe_for_os(host_os)
                .or_else(|| find_executable_on_path("dotnet"))?;
            return Some(UbtInvocation {
                program: dotnet,
                prefix_args: vec![self.ubt_exe.as_os_str().to_os_string()],
            });
        }
        if self.ubt_is_unix_mono_exe_for_os(host_os) {
            let mono = self
                .bundled_mono_exe_for_os(host_os)
                .or_else(|| find_executable_on_path("mono"))?;
            return Some(UbtInvocation {
                program: mono,
                prefix_args: vec![self.ubt_exe.as_os_str().to_os_string()],
            });
        }
        None
    }

    /// Resolves the directly invocable UBT tool or runtime launcher (plus any required leading
    /// managed assembly argument) for custom scripts, using the same native / engine-wrapper /
    /// managed-runtime rules as Build and Generate Project Files.
    ///
    /// Resolution priority:
    /// 1. Native executable (`UnrealBuildTool.exe` on Windows, native `UnrealBuildTool` on Unix).
    /// 2. Engine-provided `RunUBT` wrapper (`RunUBT.sh` / `RunUBT.bat`).
    /// 3. Engine-provided `Build` wrapper (`Linux/Build.sh`, `Mac/Build.sh`, `Build.bat`).
    /// 4. Managed runtime fallback (`dotnet` + `UnrealBuildTool.dll`, or Unix UE4 `mono` + `UnrealBuildTool.exe`).
    pub(crate) fn ubt_script_invocation_for_os(&self, host_os: UeHostOs) -> Option<UbtInvocation> {
        if self.ubt_is_native_executable_for_os(host_os) {
            return Some(UbtInvocation {
                program: self.ubt_exe.clone(),
                prefix_args: Vec::new(),
            });
        }
        if let Some(run_ubt) = self.run_ubt_script_for_os(host_os) {
            return Some(UbtInvocation {
                program: run_ubt,
                prefix_args: Vec::new(),
            });
        }
        if let Some(build_sh) = self.build_script_for_os(host_os) {
            return Some(UbtInvocation {
                program: build_sh,
                prefix_args: Vec::new(),
            });
        }
        self.resolve_managed_runtime_invocation_for_os(host_os)
    }

    /// Resolves the directly invocable UBT tool or runtime launcher to export to custom scripts
    /// (`GITQUAY_UBT_EXE`). Never returns a non-executable `.dll` or Unix UE4 PE `.exe` assembly.
    pub fn ubt_script_tool_path(&self) -> Option<PathBuf> {
        self.ubt_script_tool_path_for_os(UeHostOs::current())
    }

    pub(crate) fn ubt_script_tool_path_for_os(&self, host_os: UeHostOs) -> Option<PathBuf> {
        self.ubt_script_invocation_for_os(host_os)
            .map(|inv| inv.program)
    }

    /// Populates standardized UnrealBuildTool environment variables for custom scripts:
    ///
    /// - `GITQUAY_UBT_EXE`: Directly invocable UBT binary, engine wrapper script (`RunUBT.*` /
    ///   `Build.*`), or managed runtime (`dotnet` / `mono`) fallback.
    /// - `GITQUAY_UBT_ASSEMBLY`: Present **only** when `GITQUAY_UBT_EXE` points to a managed
    ///   runtime (`dotnet` or `mono`) that requires the UBT assembly path (`UnrealBuildTool.dll`
    ///   or Unix UE4 `UnrealBuildTool.exe`) as its first argument. Scripts can invoke UBT
    ///   uniformly across all platforms by passing `$GITQUAY_UBT_ASSEMBLY` before UBT flags
    ///   whenever it is set.
    /// - `GITQUAY_UBT_DLL` / `GITQUAY_DOTNET_EXE`: Exported when `UnrealBuildTool.dll` exists.
    /// - `GITQUAY_MONO_EXE`: Exported when a Unix UE4 PE `UnrealBuildTool.exe` + `mono` runtime
    ///   is detected.
    pub(crate) fn populate_ubt_script_env_for_os(
        &self,
        host_os: UeHostOs,
        env: &mut HashMap<String, String>,
    ) {
        if let Some(invocation) = self.ubt_script_invocation_for_os(host_os) {
            env.insert(
                "GITQUAY_UBT_EXE".to_string(),
                invocation.program.display().to_string(),
            );
            if let Some(assembly) = invocation.prefix_args.first() {
                env.insert(
                    "GITQUAY_UBT_ASSEMBLY".to_string(),
                    Path::new(assembly).display().to_string(),
                );
            }
        }
        if self.ubt_is_dll() && self.ubt_exe.is_file() {
            env.insert(
                "GITQUAY_UBT_DLL".to_string(),
                self.ubt_exe.display().to_string(),
            );
            if let Some(dotnet) = self
                .bundled_dotnet_exe_for_os(host_os)
                .or_else(|| find_executable_on_path("dotnet"))
            {
                env.insert("GITQUAY_DOTNET_EXE".to_string(), dotnet.display().to_string());
            }
        }
        if self.ubt_is_unix_mono_exe_for_os(host_os) {
            if let Some(mono) = self
                .bundled_mono_exe_for_os(host_os)
                .or_else(|| find_executable_on_path("mono"))
            {
                env.insert("GITQUAY_MONO_EXE".to_string(), mono.display().to_string());
            }
        }
    }

    /// Resolves `(program, args)` to invoke UnrealBuildTool for compiling a project target,
    /// supporting native UBT executables, engine wrapper scripts (`Build.sh`/`RunUBT.sh`/`Build.bat`),
    /// DLL-only UE5 layouts (`dotnet UnrealBuildTool.dll`), and Unix UE4 Mono layouts.
    pub(crate) fn resolve_build_command_for_os(
        &self,
        ubt_args: Vec<OsString>,
        host_os: UeHostOs,
    ) -> Option<(PathBuf, Vec<OsString>)> {
        if self.ubt_is_native_executable_for_os(host_os) {
            return Some((self.ubt_exe.clone(), ubt_args));
        }
        if let Some(build_script) = self.build_script_for_os(host_os) {
            return Some((build_script, ubt_args));
        }
        if let Some(run_ubt) = self.run_ubt_script_for_os(host_os) {
            return Some((run_ubt, ubt_args));
        }
        self.resolve_managed_runtime_invocation_for_os(host_os)
            .map(|inv| inv.into_command(ubt_args))
    }

    /// Resolves `(program, args)` to regenerate IDE project files (`.sln`), supporting native UBT,
    /// `GenerateProjectFiles.sh`/`.bat`, `RunUBT.sh`/`.bat`, DLL-only UE5 + `.NET`, and Unix UE4 + Mono.
    pub(crate) fn resolve_generate_project_files_command_for_os(
        &self,
        uproject: &Path,
        host_os: UeHostOs,
    ) -> Option<(PathBuf, Vec<OsString>)> {
        let mut ubt_args = vec![
            OsString::from("-projectfiles"),
            OsString::from(format!("-project={}", uproject.display())),
            OsString::from("-game"),
            OsString::from("-progress"),
        ];
        if self.is_installed_build() {
            ubt_args.push(OsString::from("-rocket"));
        }

        if self.ubt_is_native_executable_for_os(host_os) {
            return Some((self.ubt_exe.clone(), ubt_args));
        }
        if let Some(script) = self.generate_project_files_script_for_os(host_os) {
            return Some((
                script,
                vec![
                    OsString::from(format!("-project={}", uproject.display())),
                    OsString::from("-game"),
                ],
            ));
        }
        if let Some(run_ubt) = self.run_ubt_script_for_os(host_os) {
            return Some((run_ubt, ubt_args));
        }
        self.resolve_managed_runtime_invocation_for_os(host_os)
            .map(|inv| inv.into_command(ubt_args))
    }
}

fn collect_named_files(dir: &Path, target_name: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
            {
                out.push(path);
            }
        } else if depth > 0 && path.is_dir() {
            collect_named_files(&path, target_name, depth - 1, out);
        }
    }
}

fn resolve_editor_executable(engine_root: &Path, host_os: UeHostOs) -> PathBuf {
    let binaries = engine_root.join("Engine").join("Binaries");

    let candidates: Vec<PathBuf> = match host_os {
        UeHostOs::Windows => vec![
            binaries.join("Win64").join("UnrealEditor.exe"),
            binaries.join("Win64").join("UE4Editor.exe"),
        ],
        UeHostOs::MacOs => vec![
            binaries
                .join("Mac")
                .join("UnrealEditor.app")
                .join("Contents")
                .join("MacOS")
                .join("UnrealEditor"),
            binaries.join("Mac").join("UnrealEditor"),
            binaries
                .join("Mac")
                .join("UE4Editor.app")
                .join("Contents")
                .join("MacOS")
                .join("UE4Editor"),
            binaries.join("Mac").join("UE4Editor"),
        ],
        UeHostOs::Linux => vec![
            binaries.join("Linux").join("UnrealEditor"),
            binaries.join("Linux").join("UE4Editor"),
        ],
    };

    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

fn resolve_ubt_executable(engine_root: &Path, host_os: UeHostOs) -> PathBuf {
    let dotnet = engine_root.join("Engine").join("Binaries").join("DotNET");

    let candidates: Vec<PathBuf> = match host_os {
        UeHostOs::Windows => vec![
            dotnet.join("UnrealBuildTool").join("UnrealBuildTool.exe"),
            dotnet.join("UnrealBuildTool.exe"),
            dotnet.join("UnrealBuildTool").join("UnrealBuildTool.dll"),
        ],
        UeHostOs::MacOs | UeHostOs::Linux => vec![
            dotnet.join("UnrealBuildTool").join("UnrealBuildTool"),
            dotnet.join("UnrealBuildTool").join("UnrealBuildTool.dll"),
            dotnet.join("UnrealBuildTool.exe"),
        ],
    };

    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

/// Unreal Engine [`EngineAdapter`] implementation.
pub struct UnrealAdapter {
    process_inspector: Arc<dyn ProcessInspector>,
    unreal_locator: Arc<dyn UnrealInstallLocator>,
    shell_launcher: Arc<dyn ShellLauncher>,
    window_focuser: Arc<dyn WindowFocuser>,
    command_runner: Arc<dyn CommandRunner>,
    plugin_service: Option<Arc<UePluginService>>,
}

impl Default for UnrealAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl UnrealAdapter {
    /// Creates an [`UnrealAdapter`] wired to host OS implementations.
    pub fn new() -> Self {
        Self {
            process_inspector: Arc::new(SysinfoProcessInspector),
            unreal_locator: Arc::new(SystemUnrealLocator),
            shell_launcher: Arc::new(SystemShellLauncher),
            window_focuser: Arc::new(SystemWindowFocuser),
            command_runner: Arc::new(ProcessCommandRunner),
            plugin_service: None,
        }
    }

    /// Creates an [`UnrealAdapter`] with custom injectable dependencies for deterministic testing.
    pub fn with_dependencies(
        process_inspector: Arc<dyn ProcessInspector>,
        unreal_locator: Arc<dyn UnrealInstallLocator>,
        shell_launcher: Arc<dyn ShellLauncher>,
        window_focuser: Arc<dyn WindowFocuser>,
        command_runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            process_inspector,
            unreal_locator,
            shell_launcher,
            window_focuser,
            command_runner,
            plugin_service: None,
        }
    }

    /// Attaches a running [`UePluginService`] for live `GitQuayEditorPlugin` IPC communication.
    pub fn with_plugin_service(mut self, service: Arc<UePluginService>) -> Self {
        self.plugin_service = Some(service);
        self
    }

    /// Returns the attached [`UePluginService`], if configured.
    pub fn plugin_service(&self) -> Option<&Arc<UePluginService>> {
        self.plugin_service.as_ref()
    }

    /// Inspects `<ProjectRoot>/Plugins/GitQuayEditorPlugin/` to report whether the bundled
    /// Unreal Editor plugin is not installed, outdated, or up-to-date.
    pub fn plugin_install_status(
        &self,
        project: &ProjectContext,
    ) -> Result<PluginInstallInfo, AppError> {
        let uproject = self.resolve_uproject_path(project)?;
        let project_dir = uproject.parent().unwrap_or(&project.project_path);
        let descriptor = parse_uproject_file(&uproject).ok();
        Ok(detect_plugin_status(project_dir, descriptor.as_ref()))
    }

    /// Installs or updates `GitQuayEditorPlugin` into `<ProjectRoot>/Plugins/GitQuayEditorPlugin/`
    /// using default safety options (refuses to silently overwrite newer or locally modified files).
    ///
    /// Enforces the process-based UE Editor Running Guard first (`docs/SPECIFICATION.md` §2.2)
    /// so plugin source/descriptor files are never overwritten while Unreal Editor is running.
    pub async fn install_or_update_plugin(
        &self,
        project: &ProjectContext,
    ) -> Result<PluginInstallResult, AppError> {
        self.install_or_update_plugin_with_options(project, PluginInstallOptions::default())
            .await
    }

    /// Installs or updates `GitQuayEditorPlugin` into `<ProjectRoot>/Plugins/GitQuayEditorPlugin/`
    /// with explicit [`PluginInstallOptions`] (for example, allowing overwrite of local edits).
    pub async fn install_or_update_plugin_with_options(
        &self,
        project: &ProjectContext,
        options: PluginInstallOptions,
    ) -> Result<PluginInstallResult, AppError> {
        if let Some(running) = self.is_editor_running(project).await? {
            return Err(AppError::new(
                ErrorCategory::EditorRunning,
                "adapter.unreal.install_plugin",
                "Close Unreal Editor Before Installing Plugin",
                format!(
                    "Unreal Editor ({}, PID {}) is currently running for this project. Close it before installing or updating GitQuayEditorPlugin.",
                    running.name, running.pid
                ),
                TechnicalDetails::new().with_locking_processes(vec![LockingProcessInfo {
                    pid: running.pid,
                    name: running.name.clone(),
                    app_type: LockingAppType::MainWindow,
                    service_short_name: None,
                }]),
                vec![
                    RecoveryAction::FocusEditor {
                        pid: Some(running.pid),
                        process_name: running.name,
                    },
                    RecoveryAction::Retry,
                ],
                true,
            ));
        }

        let uproject = self.resolve_uproject_path(project)?;
        let project_dir = uproject.parent().unwrap_or(&project.project_path);
        let descriptor = parse_uproject_file(&uproject).ok();
        install_or_update_plugin_in_dir_with_options(
            project_dir,
            Some(&uproject),
            descriptor.as_ref(),
            options,
        )
    }

    // TODO(remove-2027-12): Remove legacy DGSPlugin migration helper.
    /// Migrates a project with an enabled legacy `DGSPlugin` to `GitQuayEditorPlugin` using
    /// `mode` (`DisableInUproject` or `RemoveLegacyDirectory`), enforcing the UE Editor Running
    /// Guard so only a single editor bridge remains enabled.
    pub async fn migrate_from_legacy_dgs_plugin(
        &self,
        project: &ProjectContext,
        mode: LegacyPluginMigrationMode,
    ) -> Result<PluginInstallResult, AppError> {
        self.install_or_update_plugin_with_options(
            project,
            PluginInstallOptions {
                overwrite_local_modifications: false,
                allow_downgrade: false,
                legacy_migration: mode,
            },
        )
        .await
    }

    /// Returns live `GitQuayEditorPlugin` connection status for `project`.
    pub fn plugin_connection_status(&self, project: &ProjectContext) -> PluginConnectionStatus {
        let Some(service) = &self.plugin_service else {
            return PluginConnectionStatus::disconnected();
        };
        let (project_dir, project_file) = self.plugin_lookup_paths(project);
        service.connection_status_for_project(&project_dir, project_file.as_deref())
    }

    /// Queries batched World Partition external asset metadata (`__ExternalActors__` /
    /// `__ExternalObjects__`) from the connected `GitQuayEditorPlugin`.
    pub async fn get_external_asset_info(
        &self,
        project: &ProjectContext,
        paths: Vec<String>,
    ) -> Result<Vec<ExternalAssetInfo>, AppError> {
        let service = self.require_plugin_service("adapter.unreal.get_external_asset_info")?;
        let (project_dir, project_file) = self.plugin_lookup_paths(project);
        service
            .get_external_asset_info(&project_dir, project_file.as_deref(), paths)
            .await
    }

    /// Opens an asset in the live connected Unreal Editor instance via `GitQuayEditorPlugin`.
    pub async fn open_asset_in_editor(
        &self,
        project: &ProjectContext,
        params: OpenAssetParams,
    ) -> Result<OpenAssetResult, AppError> {
        let service = self.require_plugin_service("adapter.unreal.open_asset")?;
        let (project_dir, project_file) = self.plugin_lookup_paths(project);
        service
            .open_asset(&project_dir, project_file.as_deref(), params)
            .await
    }

    /// Launches `IAssetTools::DiffAssets` in the live connected Unreal Editor instance via
    /// `GitQuayEditorPlugin`.
    pub async fn diff_assets_in_editor(
        &self,
        project: &ProjectContext,
        params: DiffAssetsParams,
    ) -> Result<DiffAssetsResult, AppError> {
        let service = self.require_plugin_service("adapter.unreal.diff_assets")?;
        let (project_dir, project_file) = self.plugin_lookup_paths(project);
        service
            .diff_assets(&project_dir, project_file.as_deref(), params)
            .await
    }

    fn require_plugin_service(&self, stage: &str) -> Result<&Arc<UePluginService>, AppError> {
        self.plugin_service.as_ref().ok_or_else(|| {
            AppError::new(
                ErrorCategory::Platform,
                stage,
                "Editor Plugin IPC Server Unavailable",
                "GitQuayEditorPlugin IPC service is not attached to this UnrealAdapter instance.",
                TechnicalDetails::new(),
                vec![RecoveryAction::Retry],
                true,
            )
        })
    }

    fn plugin_lookup_paths(&self, project: &ProjectContext) -> (PathBuf, Option<PathBuf>) {
        let uproject = self
            .resolve_uproject_path(project)
            .ok()
            .or_else(|| project.project_file.clone());
        let project_dir = uproject
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| project.project_path.clone());
        (project_dir, uproject)
    }

    /// Resolves the `.uproject` path for `project`, requiring it to exist on disk.
    pub fn resolve_uproject_path(&self, project: &ProjectContext) -> Result<PathBuf, AppError> {
        if let Some(explicit) = &project.project_file {
            if explicit.is_file() {
                return Ok(explicit.clone());
            }
            return Err(AppError::io(
                "adapter.unreal.uproject_missing",
                format!(
                    "Configured Unreal project file '{}' does not exist.",
                    explicit.display()
                ),
                Some(explicit.display().to_string()),
            ));
        }

        if let Some(found) = discover_uproject(&project.project_path)
            .or_else(|| discover_uproject(&project.repo_path))
        {
            return Ok(found);
        }

        Err(AppError::invalid_input(
            "adapter.unreal.uproject_missing",
            format!(
                "No .uproject file was found in '{}'.",
                project.project_path.display()
            ),
        ))
    }

    /// Returns the expected `.uproject` path identity for editor process guarding, preserving a
    /// configured `project.project_file` even if the file has been temporarily deleted on disk.
    fn expected_uproject_path_for_guard(&self, project: &ProjectContext) -> Option<PathBuf> {
        if let Some(explicit) = &project.project_file {
            return Some(explicit.clone());
        }
        discover_uproject(&project.project_path).or_else(|| discover_uproject(&project.repo_path))
    }

    /// Resolves the Unreal Engine installation for `project` following the strict priority order:
    /// 1. Per-project custom engine path override (`ProjectContext::engine_path_override`).
    /// 2. OS-specific Unreal Engine discovery (Windows Registry / Unix `Install.ini` / standard paths).
    /// 3. Non-blocking structured error prompting explicit engine selection in Settings.
    ///
    /// Repository-controlled filesystem paths in `.uproject`'s `EngineAssociation` are NEVER
    /// trusted automatically as an executable source; they fall through to step 3 so the user
    /// must explicitly configure an engine override via the engine picker.
    pub fn resolve_engine(&self, project: &ProjectContext) -> Result<ResolvedUnrealEngine, AppError> {
        let uproject_path = self.resolve_uproject_path(project).ok();
        let parsed = uproject_path
            .as_deref()
            .and_then(|p| parse_uproject_file(p).ok());
        let association = parsed
            .as_ref()
            .and_then(|d| d.normalized_engine_association().map(ToOwned::to_owned));

        // 1. Per-project custom engine path override takes absolute precedence.
        if let Some(override_path) = &project.engine_path_override {
            let normalized = normalize_engine_root(override_path);
            if !normalized.is_dir() {
                return Err(AppError::new(
                    ErrorCategory::InvalidInput,
                    "adapter.unreal.engine_resolve",
                    "Custom Unreal Engine Path Not Found",
                    format!(
                        "The configured Unreal Engine override path '{}' does not exist. Update or clear the override in Project Settings.",
                        override_path.display()
                    ),
                    TechnicalDetails::new().with_file_path(override_path.display().to_string()),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("engine".to_string()),
                    }],
                    true,
                ));
            }
            return Ok(ResolvedUnrealEngine::from_root(
                normalized,
                UnrealDiscoverySource::ProjectOverride,
                association,
            ));
        }

        // 2. OS-specific Unreal Engine discovery (only for non-path associations like `"5.4"` or `"{GUID}"`).
        let untrusted_path_assoc = association
            .as_deref()
            .is_some_and(is_untrusted_path_association);

        if let Some(assoc) = association.as_deref() {
            if !untrusted_path_assoc {
                if let Some(found) = self.unreal_locator.find_by_association(assoc)? {
                    return Ok(ResolvedUnrealEngine::from_root(
                        found.engine_root,
                        found.source,
                        Some(found.association),
                    ));
                }
            }
        }

        // 3. Non-blocking structured error prompting the user to pick an engine installation.
        let message = match association.as_deref() {
            Some(assoc) if untrusted_path_assoc => format!(
                "Repository EngineAssociation '{assoc}' is a filesystem path and is not executed automatically for security. Explicitly select your Unreal Engine installation in Settings."
            ),
            Some(assoc) => format!(
                "Could not locate Unreal Engine installation for EngineAssociation '{assoc}'. Choose an Unreal Engine folder in Settings to configure a per-project override."
            ),
            None => "Could not determine Unreal Engine installation because EngineAssociation is not set. Choose an Unreal Engine folder in Settings to configure a per-project override.".to_string(),
        };

        let mut details = TechnicalDetails::new();
        if let Some(uproj) = uproject_path {
            details = details.with_file_path(uproj.display().to_string());
        }

        Err(AppError::new(
            ErrorCategory::Platform,
            "adapter.unreal.engine_resolve",
            "Unreal Engine Installation Not Found",
            message,
            details,
            vec![RecoveryAction::OpenSettings {
                section: Some("engine".to_string()),
            }],
            true,
        ))
    }

    /// Generates IDE project files (`.sln`) for the Unreal project using UnrealBuildTool,
    /// engine `GenerateProjectFiles`/`RunUBT` scripts, or bundled `.NET` + `UnrealBuildTool.dll`.
    pub async fn generate_project_files(&self, project: &ProjectContext) -> Result<(), AppError> {
        let uproject = self.resolve_uproject_path(project)?;
        let engine = self.resolve_engine(project)?;
        let project_dir = uproject
            .parent()
            .unwrap_or(&project.project_path)
            .to_path_buf();
        let env = self.script_env(project);

        let (program, args) = engine
            .resolve_generate_project_files_command_for_os(&uproject, UeHostOs::current())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCategory::Platform,
                    "adapter.unreal.generate_project_files",
                    "UnrealBuildTool Not Found",
                    format!(
                        "Neither '{}' nor an Unreal GenerateProjectFiles/RunUBT launcher script (or .NET runtime for UnrealBuildTool.dll) was found in Unreal Engine root '{}'. Verify your engine path in Settings.",
                        engine.ubt_exe.display(),
                        engine.engine_root.display()
                    ),
                    TechnicalDetails::new().with_file_path(engine.ubt_exe.display().to_string()),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("engine".to_string()),
                    }],
                    true,
                )
            })?;

        self.command_runner
            .run_command(
                &program,
                &args,
                &project_dir,
                &env,
                "adapter.unreal.generate_project_files",
            )
            .await?;

        Ok(())
    }

    /// Builds the Unreal C++ Editor target via UnrealBuildTool (supporting native UBT,
    /// engine `Build.sh`/`RunUBT.sh`/`Build.bat` wrappers, and DLL-only UE5 layouts).
    pub async fn build_project(&self, project: &ProjectContext) -> Result<(), AppError> {
        let uproject = self.resolve_uproject_path(project)?;
        let project_dir = uproject
            .parent()
            .unwrap_or(&project.project_path)
            .to_path_buf();
        let descriptor = parse_uproject_file(&uproject).ok();

        if !has_cpp_project_source(&project_dir, descriptor.as_ref()) {
            return Err(AppError::invalid_input(
                "adapter.unreal.build_project",
                "This Unreal project has no C++ Source directory or Modules defined and does not require a C++ build.",
            ));
        }

        let engine = self.resolve_engine(project)?;
        let host_os = UeHostOs::current();

        let target = resolve_build_target(project, &uproject, &project_dir);
        let config = project
            .custom_overrides
            .get(OVERRIDE_UE_BUILD_CONFIG)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_UE_BUILD_CONFIG);
        let platform = host_os.ue_platform_name();

        let ubt_args = vec![
            OsString::from(target),
            OsString::from(platform),
            OsString::from(config),
            OsString::from(format!("-Project={}", uproject.display())),
            OsString::from("-WaitMutex"),
        ];

        let (program, args) = engine
            .resolve_build_command_for_os(ubt_args, host_os)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCategory::Platform,
                    "adapter.unreal.build_project",
                    "UnrealBuildTool Not Found",
                    format!(
                        "UnrealBuildTool executable, engine Build/RunUBT launcher script, or .NET runtime for '{}' was not found under '{}'. Verify your Unreal Engine path in Settings.",
                        engine.ubt_exe.display(),
                        engine.engine_root.display()
                    ),
                    TechnicalDetails::new().with_file_path(engine.ubt_exe.display().to_string()),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("engine".to_string()),
                    }],
                    true,
                )
            })?;

        let env = self.script_env(project);

        self.command_runner
            .run_command(
                &program,
                &args,
                &project_dir,
                &env,
                "adapter.unreal.build_project",
            )
            .await?;

        Ok(())
    }

    fn find_running_unreal_process(
        &self,
        project: &ProjectContext,
        interactive_only: bool,
    ) -> Option<EditorProcess> {
        let uproject_path = self.expected_uproject_path_for_guard(project)?;
        let processes = self.process_inspector.list_processes();
        let mut fallback_standalone: Option<EditorProcess> = None;

        for proc_info in processes {
            if !is_unreal_editor_executable(proc_info.effective_exe_name()) {
                continue;
            }
            if !cmd_matches_uproject(&proc_info.cmd, proc_info.cwd.as_deref(), &uproject_path) {
                continue;
            }

            let candidate = EditorProcess {
                pid: proc_info.pid,
                name: proc_info.effective_exe_name().to_string(),
                exe_path: proc_info.exe_path,
                project_file: Some(uproject_path.display().to_string()),
            };

            if is_standalone_game_cmd(&proc_info.cmd) {
                if !interactive_only && fallback_standalone.is_none() {
                    fallback_standalone = Some(candidate);
                }
                continue;
            }

            // Interactive Unreal Editor session always takes priority.
            return Some(candidate);
        }

        fallback_standalone
    }

    async fn open_in_editor(&self, project: &ProjectContext) -> Result<(), AppError> {
        // Focus an existing interactive Unreal Editor window when already running (ignoring
        // standalone `-game` instances so clicking "Open in Unreal Editor" opens or focuses the Editor).
        if let Some(running) = self.find_running_unreal_process(project, true) {
            let focused = self.window_focuser.focus_process_window(running.pid)?;
            if !focused {
                return Err(AppError::new(
                    ErrorCategory::Platform,
                    "adapter.unreal.open_editor",
                    "Could Not Focus Unreal Editor",
                    format!(
                        "Unreal Editor ({}, PID {}) is already running for this project, but its window could not be brought to the foreground. Switch to it manually or close it and retry.",
                        running.name, running.pid
                    ),
                    TechnicalDetails::new().with_locking_processes(vec![LockingProcessInfo {
                        pid: running.pid,
                        name: running.name.clone(),
                        app_type: LockingAppType::MainWindow,
                        service_short_name: None,
                    }]),
                    vec![
                        RecoveryAction::FocusEditor {
                            pid: Some(running.pid),
                            process_name: running.name,
                        },
                        RecoveryAction::Retry,
                    ],
                    true,
                ));
            }
            return Ok(());
        }

        let uproject = self.resolve_uproject_path(project)?;
        let engine = self.resolve_engine(project)?;
        ensure_editor_exe_exists(&engine, "adapter.unreal.open_editor")?;

        let project_dir = uproject.parent().unwrap_or(&project.project_path);
        let env = self.script_env(project);
        self.shell_launcher.launch_detached(
            &engine.editor_exe,
            &[uproject.as_os_str().to_os_string()],
            Some(project_dir),
            &env,
        )?;
        Ok(())
    }

    fn start_standalone(&self, project: &ProjectContext) -> Result<(), AppError> {
        let uproject = self.resolve_uproject_path(project)?;
        let engine = self.resolve_engine(project)?;
        ensure_editor_exe_exists(&engine, "adapter.unreal.start_standalone")?;

        let project_dir = uproject.parent().unwrap_or(&project.project_path);
        let env = self.script_env(project);
        // `-game` is Unreal Engine's cross-platform standalone game mode flag (equivalent to `/game`).
        self.shell_launcher.launch_detached(
            &engine.editor_exe,
            &[uproject.as_os_str().to_os_string(), OsString::from("-game")],
            Some(project_dir),
            &env,
        )?;
        Ok(())
    }

    fn open_sln(&self, project: &ProjectContext) -> Result<(), AppError> {
        let uproject = self.resolve_uproject_path(project).ok();
        let project_dir = uproject
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&project.project_path);
        let preferred_stem = uproject
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or(&project.project_name);

        let sln_path = find_solution_file(project_dir, preferred_stem).ok_or_else(|| {
            AppError::new(
                ErrorCategory::Io,
                "adapter.unreal.open_sln",
                "Solution File (.sln) Not Found",
                format!(
                    "No .sln solution file was found in '{}'. Run 'Generate Project Files' first.",
                    project_dir.display()
                ),
                TechnicalDetails::new().with_file_path(project_dir.display().to_string()),
                vec![RecoveryAction::Retry],
                true,
            )
        })?;

        self.shell_launcher.open_file(&sln_path)
    }
}

#[async_trait]
impl EngineAdapter for UnrealAdapter {
    fn id(&self) -> &'static str {
        UNREAL_ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        "Unreal Engine"
    }

    fn detect(&self, repo_path: &Path) -> Option<DetectedProject> {
        let uproject_path = discover_uproject(repo_path)?;
        let descriptor = parse_uproject_file(&uproject_path).ok()?;

        let project_name = uproject_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("UnrealProject")
            .to_string();
        let project_root = uproject_path
            .parent()
            .unwrap_or(repo_path)
            .display()
            .to_string();

        let mut metadata = BTreeMap::new();
        if let Some(ver) = descriptor.file_version {
            metadata.insert("fileVersion".to_string(), ver.to_string());
        }
        metadata.insert("moduleCount".to_string(), descriptor.modules.len().to_string());
        metadata.insert("pluginCount".to_string(), descriptor.plugins.len().to_string());
        let has_cpp = has_cpp_project_source(
            uproject_path.parent().unwrap_or(repo_path),
            Some(&descriptor),
        );
        metadata.insert("hasCpp".to_string(), has_cpp.to_string());

        Some(DetectedProject {
            adapter_id: UNREAL_ADAPTER_ID.to_string(),
            project_name,
            project_root,
            project_file: Some(uproject_path.display().to_string()),
            engine_association: descriptor
                .normalized_engine_association()
                .map(ToOwned::to_owned),
            metadata,
        })
    }

    fn detect_from_tree(&self, _repo_name: &str, tree_paths: &[String]) -> Vec<DetectedProject> {
        let mut matches: Vec<(usize, String)> = tree_paths
            .iter()
            .filter_map(|raw| {
                let norm = raw.replace('\\', "/");
                let norm = norm.trim_start_matches("./");
                if norm.is_empty() {
                    return None;
                }
                let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
                let filename = *segments.last()?;
                let has_uproject_ext = Path::new(filename)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("uproject"));
                if !has_uproject_ext {
                    return None;
                }
                // Skip build/cache/VCS directories.
                if segments[..segments.len().saturating_sub(1)]
                    .iter()
                    .any(|dir| SKIP_SCAN_DIRS.iter().any(|skip| skip.eq_ignore_ascii_case(dir)))
                {
                    return None;
                }
                Some((segments.len().saturating_sub(1), norm.to_string()))
            })
            .collect();

        matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        matches.dedup_by(|a, b| a.1 == b.1);

        matches
            .into_iter()
            .map(|(_, rel_file)| {
                let path = Path::new(&rel_file);
                let project_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("UnrealProject")
                    .to_string();
                let project_root = path
                    .parent()
                    .and_then(|p| p.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(".")
                    .to_string();

                DetectedProject {
                    adapter_id: UNREAL_ADAPTER_ID.to_string(),
                    project_name,
                    project_root,
                    project_file: Some(rel_file),
                    engine_association: None,
                    metadata: BTreeMap::new(),
                }
            })
            .collect()
    }

    async fn is_editor_running(
        &self,
        project: &ProjectContext,
    ) -> Result<Option<EditorProcess>, AppError> {
        Ok(self.find_running_unreal_process(project, false))
    }

    fn toolbar_actions(&self, project: &ProjectContext) -> Vec<EngineAction> {
        let uproject = self.resolve_uproject_path(project).ok();
        let project_dir = uproject
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&project.project_path);
        let descriptor = uproject.as_deref().and_then(|p| parse_uproject_file(p).ok());
        let engine_result = self.resolve_engine(project);
        let engine_error = engine_result.as_ref().err().map(|e| e.message.clone());
        let engine_ok = uproject.is_some() && engine_result.is_ok();
        let has_running_editor = self.find_running_unreal_process(project, true).is_some();
        let has_any_running_unreal = self.find_running_unreal_process(project, false).is_some();

        let preferred_stem = uproject
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or(&project.project_name);
        let has_sln = find_solution_file(project_dir, preferred_stem).is_some();
        let has_cpp = has_cpp_project_source(project_dir, descriptor.as_ref());

        let uproject_missing_reason = || Some("No .uproject file found for this project.".to_string());
        let engine_or_uproject_reason = if uproject.is_none() {
            uproject_missing_reason()
        } else {
            engine_error
        };

        let open_editor_enabled = engine_ok || has_running_editor;
        let open_editor_disabled_reason = if open_editor_enabled {
            None
        } else {
            engine_or_uproject_reason.clone()
        };

        let build_enabled = engine_ok && has_cpp;
        let build_disabled_reason = if !has_cpp {
            Some("Project has no C++ Source directory or Modules to build.".to_string())
        } else {
            engine_or_uproject_reason.clone()
        };

        let plugin_action = build_install_plugin_action(
            uproject.is_some(),
            has_any_running_unreal,
            project_dir,
            descriptor.as_ref(),
        );

        vec![
            EngineAction {
                id: ACTION_OPEN_EDITOR.to_string(),
                label: "Open in Unreal Editor".to_string(),
                i18n_key: "adapter.unreal.openEditor".to_string(),
                icon: "unreal".to_string(),
                enabled: open_editor_enabled,
                disabled_reason: open_editor_disabled_reason,
                requires_mutation_lane: false,
                is_primary: true,
            },
            EngineAction {
                id: ACTION_START_STANDALONE.to_string(),
                label: "Start Standalone".to_string(),
                i18n_key: "adapter.unreal.startStandalone".to_string(),
                icon: "play".to_string(),
                enabled: engine_ok,
                disabled_reason: engine_or_uproject_reason.clone(),
                requires_mutation_lane: false,
                is_primary: false,
            },
            EngineAction {
                id: ACTION_OPEN_SLN.to_string(),
                label: "Open .sln".to_string(),
                i18n_key: "adapter.unreal.openSln".to_string(),
                icon: "file-code".to_string(),
                enabled: has_sln,
                disabled_reason: (!has_sln)
                    .then(|| "Solution file (.sln) not found. Generate project files first.".to_string()),
                requires_mutation_lane: false,
                is_primary: false,
            },
            EngineAction {
                id: ACTION_GENERATE_PROJECT_FILES.to_string(),
                label: "Generate Project Files".to_string(),
                i18n_key: "adapter.unreal.generateProjectFiles".to_string(),
                icon: "wrench".to_string(),
                enabled: engine_ok,
                disabled_reason: engine_or_uproject_reason,
                requires_mutation_lane: true,
                is_primary: false,
            },
            EngineAction {
                id: ACTION_BUILD_PROJECT.to_string(),
                label: "Build Project".to_string(),
                i18n_key: "adapter.unreal.buildProject".to_string(),
                icon: "hammer".to_string(),
                enabled: build_enabled,
                disabled_reason: build_disabled_reason,
                requires_mutation_lane: true,
                is_primary: false,
            },
            plugin_action,
        ]
    }

    async fn execute_action(
        &self,
        project: &ProjectContext,
        action_id: &str,
    ) -> Result<(), AppError> {
        match action_id {
            ACTION_OPEN_EDITOR => self.open_in_editor(project).await,
            ACTION_START_STANDALONE => self.start_standalone(project),
            ACTION_OPEN_SLN => self.open_sln(project),
            ACTION_GENERATE_PROJECT_FILES => self.generate_project_files(project).await,
            ACTION_BUILD_PROJECT => self.build_project(project).await,
            ACTION_INSTALL_PLUGIN => {
                // TODO(remove-2027-12): Automatically disable legacy DGSPlugin in .uproject when
                // executing the one-click migrate/install toolbar action so only one bridge loads.
                let status = self.plugin_install_status(project)?;
                let options = if status.legacy_dgs_plugin_enabled {
                    PluginInstallOptions {
                        legacy_migration: LegacyPluginMigrationMode::DisableInUproject,
                        ..PluginInstallOptions::default()
                    }
                } else {
                    PluginInstallOptions::default()
                };
                self.install_or_update_plugin_with_options(project, options)
                    .await
                    .map(|_| ())
            }
            other => Err(AppError::invalid_input(
                "adapter.unreal.execute_action",
                format!("Unknown UnrealAdapter action '{other}'."),
            )),
        }
    }

    fn resolve_diff_merge_tool(&self, project: &ProjectContext, file_path: &Path) -> DiffMergeTool {
        if !is_unreal_binary_asset(file_path) {
            return text_diff_merge_tool(project);
        }

        let uproject = self
            .resolve_uproject_path(project)
            .ok()
            .map(|p| p.display().to_string());

        let (editor_exe, warning) = match self.resolve_engine(project) {
            Ok(engine) => (Some(engine.editor_exe.display().to_string()), None),
            Err(err) => (None, Some(err.message)),
        };

        DiffMergeTool {
            kind: DiffMergeToolKind::UnrealAsset,
            diff_command: Some("gitquay merge-proxy --mode diff".to_string()),
            merge_command: Some("gitquay merge-proxy --mode merge".to_string()),
            supports_live_editor_diff: true,
            editor_exe,
            project_file: uproject,
            warning,
        }
    }

    async fn on_after_update(
        &self,
        project: &ProjectContext,
        changed_files: &[ChangedFile],
    ) -> Result<(), AppError> {
        if !project.settings.auto_regen_sln {
            return Ok(());
        }
        if !requires_sln_regeneration(changed_files) {
            return Ok(());
        }
        self.generate_project_files(project).await
    }

    fn script_env(&self, project: &ProjectContext) -> HashMap<String, String> {
        let mut env = base_script_env(UNREAL_ADAPTER_ID, project);

        if let Ok(uproject) = self.resolve_uproject_path(project) {
            env.insert(
                "GITQUAY_PROJECT_FILE".to_string(),
                uproject.display().to_string(),
            );
            if let Ok(desc) = parse_uproject_file(&uproject) {
                if let Some(assoc) = desc.normalized_engine_association() {
                    env.insert(
                        "GITQUAY_ENGINE_ASSOCIATION".to_string(),
                        assoc.to_string(),
                    );
                }
            }
        }

        if let Ok(engine) = self.resolve_engine(project) {
            env.insert(
                "GITQUAY_ENGINE_PATH".to_string(),
                engine.engine_root.display().to_string(),
            );
            env.insert(
                "GITQUAY_EDITOR_EXE".to_string(),
                engine.editor_exe.display().to_string(),
            );
            engine.populate_ubt_script_env_for_os(UeHostOs::current(), &mut env);
        }

        env
    }
}

fn build_install_plugin_action(
    has_uproject: bool,
    has_running_editor: bool,
    project_dir: &Path,
    descriptor: Option<&UProjectDescriptor>,
) -> EngineAction {
    if !has_uproject {
        return EngineAction {
            id: ACTION_INSTALL_PLUGIN.to_string(),
            label: "Install Editor Plugin".to_string(),
            i18n_key: "adapter.unreal.installPlugin".to_string(),
            icon: "plug".to_string(),
            enabled: false,
            disabled_reason: Some("No .uproject file found for this project.".to_string()),
            requires_mutation_lane: true,
            is_primary: false,
        };
    }

    let info = detect_plugin_status(project_dir, descriptor);
    let editor_guard_reason =
        "Close Unreal Editor before installing or updating GitQuayEditorPlugin.".to_string();

    match info.status {
        PluginInstallStatus::NotInstalled => {
            let (label, i18n_key) = if info.legacy_dgs_plugin_enabled {
                (
                    "Migrate & Install Editor Plugin",
                    "adapter.unreal.migratePlugin",
                )
            } else {
                ("Install Editor Plugin", "adapter.unreal.installPlugin")
            };
            EngineAction {
                id: ACTION_INSTALL_PLUGIN.to_string(),
                label: label.to_string(),
                i18n_key: i18n_key.to_string(),
                icon: "plug".to_string(),
                enabled: !has_running_editor,
                disabled_reason: has_running_editor.then_some(editor_guard_reason),
                requires_mutation_lane: true,
                is_primary: false,
            }
        }
        PluginInstallStatus::Outdated => {
            let (label, i18n_key) = if info.legacy_dgs_plugin_enabled {
                (
                    "Migrate & Update Editor Plugin",
                    "adapter.unreal.migratePlugin",
                )
            } else {
                ("Update Editor Plugin", "adapter.unreal.updatePlugin")
            };
            EngineAction {
                id: ACTION_INSTALL_PLUGIN.to_string(),
                label: label.to_string(),
                i18n_key: i18n_key.to_string(),
                icon: "plug".to_string(),
                enabled: !has_running_editor,
                disabled_reason: has_running_editor.then_some(editor_guard_reason),
                requires_mutation_lane: true,
                is_primary: false,
            }
        }
        PluginInstallStatus::UpToDate if info.legacy_dgs_plugin_enabled => EngineAction {
            id: ACTION_INSTALL_PLUGIN.to_string(),
            label: "Disable Legacy DGSPlugin".to_string(),
            i18n_key: "adapter.unreal.migratePlugin".to_string(),
            icon: "plug".to_string(),
            enabled: !has_running_editor,
            disabled_reason: has_running_editor.then_some(editor_guard_reason),
            requires_mutation_lane: true,
            is_primary: false,
        },
        PluginInstallStatus::UpToDate => EngineAction {
            id: ACTION_INSTALL_PLUGIN.to_string(),
            label: "Editor Plugin Up to Date".to_string(),
            i18n_key: "adapter.unreal.pluginUpToDate".to_string(),
            icon: "plug-check".to_string(),
            enabled: false,
            disabled_reason: Some(
                "GitQuayEditorPlugin is already installed and up to date.".to_string(),
            ),
            requires_mutation_lane: true,
            is_primary: false,
        },
        PluginInstallStatus::Newer => EngineAction {
            id: ACTION_INSTALL_PLUGIN.to_string(),
            label: "Editor Plugin Newer Than Bundled".to_string(),
            i18n_key: "adapter.unreal.pluginNewer".to_string(),
            icon: "plug".to_string(),
            enabled: false,
            disabled_reason: Some(
                "Installed GitQuayEditorPlugin is newer than the version bundled with GitQuay."
                    .to_string(),
            ),
            requires_mutation_lane: true,
            is_primary: false,
        },
        PluginInstallStatus::LocallyModified => {
            let mut affected = info.modified_files;
            affected.extend(info.unmanaged_files);
            EngineAction {
                id: ACTION_INSTALL_PLUGIN.to_string(),
                label: "Editor Plugin Locally Modified".to_string(),
                i18n_key: "adapter.unreal.pluginLocallyModified".to_string(),
                icon: "plug".to_string(),
                enabled: false,
                disabled_reason: Some(format!(
                    "GitQuayEditorPlugin has local modifications or unmanaged files in [{}]. Use force reinstall to overwrite local changes.",
                    affected.join(", ")
                )),
                requires_mutation_lane: true,
                is_primary: false,
            }
        }
    }
}

fn ensure_editor_exe_exists(engine: &ResolvedUnrealEngine, stage: &str) -> Result<(), AppError> {
    if engine.editor_exe.is_file() {
        return Ok(());
    }
    Err(AppError::new(
        ErrorCategory::Platform,
        stage,
        "Unreal Editor Executable Not Found",
        format!(
            "Unreal Editor executable '{}' was not found under engine root '{}'. Verify your engine path in Settings.",
            engine.editor_exe.display(),
            engine.engine_root.display()
        ),
        TechnicalDetails::new().with_file_path(engine.editor_exe.display().to_string()),
        vec![RecoveryAction::OpenSettings {
            section: Some("engine".to_string()),
        }],
        true,
    ))
}

/// Returns `true` if `file_path` has an Unreal binary asset extension (`.uasset` or `.umap`).
pub fn is_unreal_binary_asset(file_path: &Path) -> bool {
    file_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("uasset") || ext.eq_ignore_ascii_case("umap"))
}

/// Returns `true` if any changed file adds, deletes, renames, or copies a `.cpp`, `.h`, or `.cs`
/// source/build file requiring `.sln` regeneration.
pub fn requires_sln_regeneration(changed_files: &[ChangedFile]) -> bool {
    changed_files.iter().any(|change| {
        let structural = matches!(
            change.kind,
            FileChangeKind::Added
                | FileChangeKind::Deleted
                | FileChangeKind::Renamed
                | FileChangeKind::Copied
        );
        if !structural {
            return false;
        }
        is_sln_trigger_extension(Path::new(&change.path))
            || change
                .old_path
                .as_deref()
                .is_some_and(|old| is_sln_trigger_extension(Path::new(old)))
    })
}

fn is_sln_trigger_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("cpp")
                || ext.eq_ignore_ascii_case("h")
                || ext.eq_ignore_ascii_case("cs")
        })
}

fn has_cpp_project_source(project_dir: &Path, descriptor: Option<&UProjectDescriptor>) -> bool {
    if project_dir.join("Source").is_dir() {
        return true;
    }
    descriptor.is_some_and(|d| !d.modules.is_empty())
}

fn find_solution_file(project_dir: &Path, preferred_stem: &str) -> Option<PathBuf> {
    let preferred = project_dir.join(format!("{preferred_stem}.sln"));
    if preferred.is_file() {
        return Some(preferred);
    }

    let mut slns: Vec<PathBuf> = std::fs::read_dir(project_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sln"))
        })
        .collect();
    slns.sort();
    slns.into_iter().next()
}

fn resolve_build_target(
    project: &ProjectContext,
    uproject: &Path,
    project_dir: &Path,
) -> String {
    if let Some(custom) = project
        .custom_overrides
        .get(OVERRIDE_UE_BUILD_TARGET)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return custom.to_string();
    }

    // Prefer a real `Source/*Editor.Target.cs` file if present.
    let source_dir = project_dir.join("Source");
    if let Ok(entries) = std::fs::read_dir(&source_dir) {
        let mut editor_targets: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                let target = name.strip_suffix(".Target.cs")?;
                target.ends_with("Editor").then(|| target.to_string())
            })
            .collect();
        editor_targets.sort();
        if let Some(target) = editor_targets.into_iter().next() {
            return target;
        }
    }

    let stem = uproject
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&project.project_name);
    format!("{stem}Editor")
}

/// Returns `true` if `EngineAssociation` looks like a filesystem path (relative or absolute)
/// rather than a version identifier (e.g. `"5.4"`) or source-build GUID (e.g. `"{...}"`).
fn is_untrusted_path_association(assoc: &str) -> bool {
    let trimmed = assoc.trim();
    trimmed.starts_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || has_windows_drive_prefix(trimmed)
}

/// Returns `true` if the executable basename matches an Unreal Editor process
/// (`UnrealEditor`, `UE4Editor`, or build-configuration variants like `UnrealEditor-Win64-DebugGame`).
pub(crate) fn is_unreal_editor_executable(exe_name: &str) -> bool {
    let norm = normalize_process_name(exe_name);
    norm == "unrealeditor"
        || norm == "ue4editor"
        || norm.starts_with("unrealeditor-")
        || norm.starts_with("ue4editor-")
}

/// Returns `true` if the process command line launches Unreal Engine in standalone game mode
/// (`-game` or `/game`) rather than the interactive Unreal Editor UI.
pub(crate) fn is_standalone_game_cmd(cmd: &[String]) -> bool {
    cmd.iter().skip(1).any(|arg| {
        let cleaned = arg.trim().trim_matches(['"', '\'']);
        cleaned.eq_ignore_ascii_case("-game") || cleaned.eq_ignore_ascii_case("/game")
    })
}

/// Checks whether a running process's command line references `uproject_path`.
///
/// - Absolute `.uproject` arguments are lexically normalized (handling `.`, `..`, separators,
///   quotes, and Windows verbatim prefixes) without requiring the file to still exist on disk.
/// - Relative arguments (including bare filenames like `MyGame.uproject`) are resolved strictly
///   against the **editor process's working directory** (`proc_cwd`), never against GitQuay's
///   working directory and never by blind filename matching across checkouts.
pub(crate) fn cmd_matches_uproject(
    cmd: &[String],
    proc_cwd: Option<&str>,
    uproject_path: &Path,
) -> bool {
    let target_keys = build_comparable_path_keys(uproject_path, true);

    for raw_arg in cmd.iter().skip(1) {
        let stripped = strip_project_arg_prefix(raw_arg);
        if stripped.is_empty() {
            continue;
        }
        if !stripped.to_ascii_lowercase().ends_with(".uproject") {
            continue;
        }

        let resolved_arg = if is_absolute_any_os(stripped) {
            stripped.to_string()
        } else {
            let Some(cwd) = proc_cwd.map(str::trim).filter(|c| !c.is_empty()) else {
                // Without the editor process's CWD, a relative/bare `.uproject` argument cannot
                // be attributed reliably to a specific checkout.
                continue;
            };
            join_path_strings(cwd, stripped)
        };

        let arg_keys = build_comparable_path_keys(Path::new(&resolved_arg), false);
        if arg_keys.iter().any(|k| target_keys.contains(k)) {
            return true;
        }
    }

    false
}

fn build_comparable_path_keys(path: &Path, allow_host_cwd_fallback: bool) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push_unique = |k: String| {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };

    let raw_str = path.to_string_lossy();
    let is_abs = is_absolute_any_os(&raw_str);
    push_unique(normalize_lexical_path(&raw_str));

    if allow_host_cwd_fallback && !is_abs {
        if let Ok(abs) = std::path::absolute(path) {
            push_unique(normalize_lexical_path(&abs.to_string_lossy()));
        }
    }

    if is_abs || allow_host_cwd_fallback {
        if let Ok(canon) = std::fs::canonicalize(path) {
            push_unique(normalize_lexical_path(&canon.to_string_lossy()));
        } else if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
            // When a configured `.uproject` has been deleted on disk, canonicalizing its still-existing
            // parent directory preserves symlink-normalized identity without failing.
            if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                let joined = canon_parent.join(file_name);
                push_unique(normalize_lexical_path(&joined.to_string_lossy()));
            }
        }
    }

    keys
}

fn strip_project_arg_prefix(arg: &str) -> &str {
    let trimmed = arg.trim().trim_matches(['"', '\'']);
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["-project=", "/project=", "project="] {
        if lower.starts_with(prefix) {
            return trimmed[prefix.len()..].trim().trim_matches(['"', '\'']);
        }
    }
    trimmed
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_absolute_any_os(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || (has_windows_drive_prefix(trimmed)
            && trimmed
                .as_bytes()
                .get(2)
                .is_some_and(|&b| b == b'/' || b == b'\\'))
}

fn join_path_strings(base: &str, rel: &str) -> String {
    let base_trimmed = base.trim().trim_matches(['"', '\'']).trim_end_matches(['/', '\\']);
    let rel_trimmed = rel.trim().trim_matches(['"', '\'']);
    format!("{base_trimmed}/{rel_trimmed}")
}

/// Lexically normalizes a filesystem path across Windows and Unix separators, collapsing `.` and
/// `..` segments and stripping Windows `\\?\` verbatim prefixes without touching the filesystem.
fn normalize_lexical_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    let without_verbatim = trimmed
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| trimmed.strip_prefix(r"\\?\").map(ToOwned::to_owned))
        .unwrap_or_else(|| trimmed.to_string());

    let slashes = without_verbatim.replace('\\', "/");

    let (prefix, rest): (String, &str) = if let Some(unc_rest) = slashes.strip_prefix("//") {
        ("//".to_string(), unc_rest)
    } else if has_windows_drive_prefix(&slashes) {
        let drive = slashes[..2].to_ascii_lowercase();
        let after = slashes[2..].trim_start_matches('/');
        (format!("{drive}/"), after)
    } else if let Some(unix_rest) = slashes.strip_prefix('/') {
        ("/".to_string(), unix_rest)
    } else {
        (String::new(), slashes.as_str())
    };

    let mut stack: Vec<String> = Vec::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if let Some(last) = stack.last() {
                if last != ".." {
                    stack.pop();
                    continue;
                }
            }
            if prefix.is_empty() {
                stack.push("..".to_string());
            }
        } else {
            stack.push(segment.to_ascii_lowercase());
        }
    }

    format!("{prefix}{}", stack.join("/"))
}
