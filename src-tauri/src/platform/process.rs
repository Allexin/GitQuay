//! Cross-platform process inspection helpers.
//!
//! Used by engine adapters (e.g. detecting whether Unreal Editor or Unity is running)
//! and lock diagnostics without shelling out to OS-specific utilities.

use serde::{Deserialize, Serialize};
use specta::Type;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Snapshot of a running OS process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub exe_path: Option<String>,
    pub cmd: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl ProcessInfo {
    /// Returns the executable basename from [`Self::exe_path`] when available, falling back
    /// to [`Self::name`].
    ///
    /// On Linux, `sysinfo::Process::name()` reads `/proc/<pid>/comm`, which is truncated to
    /// 15 bytes and can be renamed by the process. Preferring the executable path's basename
    /// ensures long executable names (such as `UnrealEditor-Linux-Shipping`) match reliably.
    pub fn effective_exe_name(&self) -> &str {
        if let Some(exe) = self.exe_path.as_deref() {
            if let Some(base) = extract_basename(exe) {
                return base;
            }
        }
        &self.name
    }
}

/// Trait abstracting OS process inspection so callers (such as `EngineAdapter`)
/// can be unit-tested deterministically without spawning real processes.
pub trait ProcessInspector: Send + Sync {
    /// Lists all currently visible running processes.
    fn list_processes(&self) -> Vec<ProcessInfo>;

    /// Looks up a single running process by PID.
    fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo>;

    /// Finds all running processes whose executable basename (falling back to process name
    /// when the executable path is unavailable) matches `name` (case-insensitive, tolerating
    /// an optional `.exe` suffix).
    fn find_by_name(&self, name: &str) -> Vec<ProcessInfo> {
        let target = normalize_process_name(name);
        if target.is_empty() {
            return Vec::new();
        }
        self.list_processes()
            .into_iter()
            .filter(|proc_info| normalize_process_name(proc_info.effective_exe_name()) == target)
            .collect()
    }

    /// Returns `true` if any running process matches `name`.
    fn is_running_by_name(&self, name: &str) -> bool {
        !self.find_by_name(name).is_empty()
    }

    /// Returns `true` if a process with the given `pid` is currently running.
    fn is_pid_running(&self, pid: u32) -> bool {
        self.find_by_pid(pid).is_some()
    }

    /// Finds processes matching `exe_name` whose command-line arguments contain `arg_substring`
    /// (case-insensitive). Useful for matching an editor instance opened on a specific project file.
    fn find_by_name_and_arg(&self, exe_name: &str, arg_substring: &str) -> Vec<ProcessInfo> {
        let needle = arg_substring.to_ascii_lowercase();
        if needle.is_empty() {
            return self.find_by_name(exe_name);
        }
        self.find_by_name(exe_name)
            .into_iter()
            .filter(|proc_info| {
                proc_info
                    .cmd
                    .iter()
                    .any(|arg| arg.to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }
}

/// Default cross-platform [`ProcessInspector`] backed by `sysinfo`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SysinfoProcessInspector;

impl SysinfoProcessInspector {
    fn refresh_kind() -> ProcessRefreshKind {
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
    }

    fn from_sysinfo_process(process: &sysinfo::Process) -> ProcessInfo {
        ProcessInfo {
            pid: process.pid().as_u32(),
            name: process.name().to_string_lossy().into_owned(),
            exe_path: process.exe().map(|p| p.to_string_lossy().into_owned()),
            cmd: process
                .cmd()
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect(),
            cwd: process.cwd().map(|p| p.to_string_lossy().into_owned()),
        }
    }
}

impl ProcessInspector for SysinfoProcessInspector {
    fn list_processes(&self) -> Vec<ProcessInfo> {
        let mut system = System::new();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, Self::refresh_kind());

        let mut list: Vec<ProcessInfo> = system
            .processes()
            .values()
            .map(Self::from_sysinfo_process)
            .collect();
        list.sort_by_key(|p| p.pid);
        list
    }

    fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo> {
        let target_pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target_pid]),
            true,
            Self::refresh_kind(),
        );
        system
            .process(target_pid)
            .map(Self::from_sysinfo_process)
    }
}

/// Lists all currently running processes on the host OS.
pub fn list_processes() -> Vec<ProcessInfo> {
    SysinfoProcessInspector.list_processes()
}

/// Looks up a single running process by PID.
pub fn find_process_by_pid(pid: u32) -> Option<ProcessInfo> {
    SysinfoProcessInspector.find_by_pid(pid)
}

/// Finds all running processes matching `name` (case-insensitive, `.exe`-tolerant).
pub fn find_processes_by_name(name: &str) -> Vec<ProcessInfo> {
    SysinfoProcessInspector.find_by_name(name)
}

/// Returns `true` if any running process matches `name`.
pub fn is_process_running(name: &str) -> bool {
    SysinfoProcessInspector.is_running_by_name(name)
}

/// Returns `true` if a process with `pid` is currently running.
pub fn is_pid_running(pid: u32) -> bool {
    SysinfoProcessInspector.is_pid_running(pid)
}

/// Extracts the final path component across both `/` and `\` separators.
fn extract_basename(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    (!base.is_empty()).then_some(base)
}

/// Normalizes a process name for cross-platform comparison by lowercasing and stripping
/// a trailing `.exe` suffix if present.
pub(crate) fn normalize_process_name(name: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockInspector(Vec<ProcessInfo>);
    impl ProcessInspector for MockInspector {
        fn list_processes(&self) -> Vec<ProcessInfo> {
            self.0.clone()
        }
        fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo> {
            self.0.iter().find(|p| p.pid == pid).cloned()
        }
    }

    #[test]
    fn finds_current_process_by_pid_and_name() {
        let current_pid = std::process::id();
        let current = find_process_by_pid(current_pid)
            .expect("current test process must be discoverable by PID");

        assert_eq!(current.pid, current_pid);
        assert!(!current.name.is_empty());
        assert!(is_pid_running(current_pid));

        let target_name = current.effective_exe_name().to_string();
        let by_exact_name = find_processes_by_name(&target_name);
        assert!(
            by_exact_name.iter().any(|p| p.pid == current_pid),
            "expected current PID {current_pid} in lookup for '{target_name}'"
        );

        // Case-insensitive and `.exe`-stripped lookup should also match.
        let stripped_upper = normalize_process_name(&target_name).to_ascii_uppercase();
        let by_normalized = find_processes_by_name(&stripped_upper);
        assert!(
            by_normalized.iter().any(|p| p.pid == current_pid),
            "expected current PID {current_pid} in normalized lookup for '{stripped_upper}'"
        );
        assert!(is_process_running(&stripped_upper));
    }

    #[test]
    fn list_processes_contains_current_pid_and_is_sorted() {
        let current_pid = std::process::id();
        let all = list_processes();
        assert!(!all.is_empty());
        assert!(all.iter().any(|p| p.pid == current_pid));
        assert!(all.windows(2).all(|w| w[0].pid <= w[1].pid));
    }

    #[test]
    fn nonexistent_pid_and_name_return_empty() {
        assert!(find_process_by_pid(u32::MAX).is_none());
        assert!(!is_pid_running(u32::MAX));
        assert!(find_processes_by_name("__gitquay_nonexistent_process_99999__").is_empty());
        assert!(!is_process_running("__gitquay_nonexistent_process_99999__"));
        assert!(find_processes_by_name("   ").is_empty());
    }

    #[test]
    fn prefers_exe_path_basename_over_truncated_or_renamed_process_name() {
        let inspector = MockInspector(vec![
            // Simulates Linux 15-byte `/proc/<pid>/comm` truncation where `exe_path` has the full name.
            ProcessInfo {
                pid: 3001,
                name: "UnrealEditor-Li".to_string(),
                exe_path: Some(
                    "/opt/UnrealEngine/Engine/Binaries/Linux/UnrealEditor-Linux-Shipping"
                        .to_string(),
                ),
                cmd: vec!["UnrealEditor-Linux-Shipping".to_string()],
                cwd: None,
            },
            // Simulates a process without an accessible `exe_path` (falls back to `name`).
            ProcessInfo {
                pid: 3002,
                name: "Unity".to_string(),
                exe_path: None,
                cmd: vec![],
                cwd: None,
            },
        ]);

        let ue_matches = inspector.find_by_name("UnrealEditor-Linux-Shipping");
        assert_eq!(ue_matches.len(), 1);
        assert_eq!(ue_matches[0].pid, 3001);

        // When `exe_path` is present, its basename takes precedence over the truncated `comm`.
        assert!(inspector.find_by_name("UnrealEditor-Li").is_empty());

        // When `exe_path` is absent, fallback to `name` succeeds.
        let unity_matches = inspector.find_by_name("unity");
        assert_eq!(unity_matches.len(), 1);
        assert_eq!(unity_matches[0].pid, 3002);
    }

    #[test]
    fn trait_supports_deterministic_mocking_for_arg_matching() {
        let inspector = MockInspector(vec![
            ProcessInfo {
                pid: 1001,
                name: "UnrealEditor.exe".to_string(),
                exe_path: Some("C:\\UE\\UnrealEditor.exe".to_string()),
                cmd: vec![
                    "UnrealEditor.exe".to_string(),
                    "E:\\Games\\ProjectA\\ProjectA.uproject".to_string(),
                ],
                cwd: None,
            },
            ProcessInfo {
                pid: 2002,
                name: "UnrealEditor.exe".to_string(),
                exe_path: Some("C:\\UE\\UnrealEditor.exe".to_string()),
                cmd: vec![
                    "UnrealEditor.exe".to_string(),
                    "E:\\Games\\ProjectB\\ProjectB.uproject".to_string(),
                ],
                cwd: None,
            },
        ]);

        let matches = inspector.find_by_name_and_arg("UnrealEditor", "ProjectB.uproject");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].pid, 2002);
    }
}
