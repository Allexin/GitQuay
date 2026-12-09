//! Cross-platform OS shell, terminal, IDE, and detached GUI process launchers.
//!
//! Isolates Windows-specific shell execution (`ShellExecuteW`, `explorer.exe`, `wt.exe`,
//! `CREATE_NEW_CONSOLE`) and Unix equivalents (`open`, `xdg-open`, `$TERMINAL`) behind a
//! mockable [`ShellLauncher`] trait so engine adapters can be tested deterministically.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};

/// Abstraction over OS shell / application launching for deterministic adapter testing.
pub trait ShellLauncher: Send + Sync {
    /// Opens a directory in the OS file explorer (Explorer / Finder / xdg-open).
    fn open_folder(&self, path: &Path) -> Result<(), AppError>;

    /// Reveals and selects a file (or opens its parent directory if the file was deleted)
    /// in the OS file explorer (Explorer `/select,` / Finder `-R` / Linux `xdg-open`).
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), AppError> {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        self.open_folder(dir)
    }

    /// Opens a file with its OS default associated application (e.g. `.sln` in Visual Studio).
    fn open_file(&self, path: &Path) -> Result<(), AppError>;

    /// Opens an interactive system terminal rooted at `dir`.
    fn open_terminal(&self, dir: &Path) -> Result<(), AppError>;

    /// Opens `path` in the user's configured text editor / IDE, or auto-detects a common IDE.
    fn open_in_ide(&self, path: &Path, configured_editor: Option<&str>) -> Result<(), AppError>;

    /// Spawns a detached process (e.g. Unreal Editor GUI) without blocking the caller and
    /// returns the spawned process ID.
    fn launch_detached(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
    ) -> Result<u32, AppError>;
}

/// Default [`ShellLauncher`] delegating to the host operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemShellLauncher;

impl ShellLauncher for SystemShellLauncher {
    fn open_folder(&self, path: &Path) -> Result<(), AppError> {
        open_folder(path)
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), AppError> {
        reveal_in_file_manager(path)
    }

    fn open_file(&self, path: &Path) -> Result<(), AppError> {
        open_file(path)
    }

    fn open_terminal(&self, dir: &Path) -> Result<(), AppError> {
        open_terminal(dir)
    }

    fn open_in_ide(&self, path: &Path, configured_editor: Option<&str>) -> Result<(), AppError> {
        open_in_ide(path, configured_editor)
    }

    fn launch_detached(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
    ) -> Result<u32, AppError> {
        launch_detached(program, args, cwd, env)
    }
}

/// Opens `path` in the OS file manager.
pub fn open_folder(path: &Path) -> Result<(), AppError> {
    validate_directory(path, "platform.shell.open_folder")?;

    #[cfg(target_os = "windows")]
    {
        spawn_detached_raw(
            OsStr::new("explorer.exe"),
            &[path.as_os_str().to_os_string()],
            None,
            &HashMap::new(),
            "platform.shell.open_folder",
        )?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        spawn_detached_raw(
            OsStr::new("open"),
            &[path.as_os_str().to_os_string()],
            None,
            &HashMap::new(),
            "platform.shell.open_folder",
        )?;
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        spawn_detached_raw(
            OsStr::new("xdg-open"),
            &[path.as_os_str().to_os_string()],
            None,
            &HashMap::new(),
            "platform.shell.open_folder",
        )?;
        Ok(())
    }
}

/// Reveals a file (selecting it when supported by the OS) or opens its containing folder
/// in the native file manager (Windows Explorer, macOS Finder, Linux `xdg-open`).
pub fn reveal_in_file_manager(path: &Path) -> Result<(), AppError> {
    if path.is_dir() {
        return open_folder(path);
    }

    if path.exists() {
        #[cfg(target_os = "windows")]
        {
            let mut select_arg = OsString::from("/select,");
            select_arg.push(path.as_os_str());
            spawn_detached_raw(
                OsStr::new("explorer.exe"),
                &[select_arg],
                None,
                &HashMap::new(),
                "platform.shell.reveal_in_file_manager",
            )?;
            return Ok(());
        }

        #[cfg(target_os = "macos")]
        {
            spawn_detached_raw(
                OsStr::new("open"),
                &[OsString::from("-R"), path.as_os_str().to_os_string()],
                None,
                &HashMap::new(),
                "platform.shell.reveal_in_file_manager",
            )?;
            return Ok(());
        }

        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            let parent = path.parent().ok_or_else(|| {
                AppError::io(
                    "platform.shell.reveal_in_file_manager",
                    format!("Cannot determine parent directory for '{}'.", path.display()),
                    Some(path.display().to_string()),
                )
            })?;
            return open_folder(parent);
        }
    }

    // Deleted file fallback: open the nearest existing parent directory.
    let mut cursor = path.parent();
    while let Some(dir) = cursor {
        if dir.is_dir() {
            return open_folder(dir);
        }
        cursor = dir.parent();
    }

    Err(AppError::io(
        "platform.shell.reveal_in_file_manager",
        format!(
            "Neither '{}' nor any parent directory exists on disk.",
            path.display()
        ),
        Some(path.display().to_string()),
    ))
}

/// Opens `path` with the OS default handler for its file type.
pub fn open_file(path: &Path) -> Result<(), AppError> {
    if !path.exists() {
        return Err(AppError::io(
            "platform.shell.open_file",
            format!("File '{}' does not exist.", path.display()),
            Some(path.display().to_string()),
        ));
    }

    #[cfg(target_os = "windows")]
    {
        windows_shell_open(path, "platform.shell.open_file")
    }

    #[cfg(target_os = "macos")]
    {
        spawn_detached_raw(
            OsStr::new("open"),
            &[path.as_os_str().to_os_string()],
            None,
            &HashMap::new(),
            "platform.shell.open_file",
        )?;
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        spawn_detached_raw(
            OsStr::new("xdg-open"),
            &[path.as_os_str().to_os_string()],
            None,
            &HashMap::new(),
            "platform.shell.open_file",
        )?;
        Ok(())
    }
}

/// Opens an interactive OS terminal rooted at `dir`.
pub fn open_terminal(dir: &Path) -> Result<(), AppError> {
    validate_directory(dir, "platform.shell.open_terminal")?;

    #[cfg(target_os = "windows")]
    {
        if let Some(wt) = find_executable_on_path("wt.exe") {
            spawn_detached_raw(
                wt.as_os_str(),
                &[OsString::from("-d"), dir.as_os_str().to_os_string()],
                Some(dir),
                &HashMap::new(),
                "platform.shell.open_terminal",
            )?;
            return Ok(());
        }

        let (shell_exe, args): (PathBuf, Vec<OsString>) =
            if let Some(pwsh) = find_executable_on_path("pwsh.exe") {
                (pwsh, vec![OsString::from("-NoExit")])
            } else if let Some(ps) = find_executable_on_path("powershell.exe") {
                (ps, vec![OsString::from("-NoExit")])
            } else {
                (PathBuf::from("cmd.exe"), Vec::new())
            };

        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let mut cmd = Command::new(&shell_exe);
        cmd.args(&args)
            .current_dir(dir)
            .creation_flags(CREATE_NEW_CONSOLE);
        cmd.spawn().map_err(|err| {
            AppError::platform(
                "platform.shell.open_terminal",
                format!(
                    "Failed to launch terminal '{}' in '{}': {err}",
                    shell_exe.display(),
                    dir.display()
                ),
            )
            .with_technical(
                TechnicalDetails::new()
                    .with_command(shell_exe.display().to_string())
                    .with_file_path(dir.display().to_string()),
            )
        })?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        spawn_detached_raw(
            OsStr::new("open"),
            &[
                OsString::from("-a"),
                OsString::from("Terminal"),
                dir.as_os_str().to_os_string(),
            ],
            Some(dir),
            &HashMap::new(),
            "platform.shell.open_terminal",
        )?;
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(term) = std::env::var_os("TERMINAL").filter(|v| !v.is_empty()) {
            if spawn_detached_raw(
                &term,
                &[],
                Some(dir),
                &HashMap::new(),
                "platform.shell.open_terminal",
            )
            .is_ok()
            {
                return Ok(());
            }
        }

        const LINUX_TERMINALS: &[(&str, &[&str])] = &[
            ("x-terminal-emulator", &[]),
            ("gnome-terminal", &[]),
            ("konsole", &["--workdir"]),
            ("xfce4-terminal", &[]),
            ("alacritty", &[]),
            ("kitty", &[]),
            ("xterm", &[]),
        ];

        for (exe, extra_args) in LINUX_TERMINALS {
            if let Some(found) = find_executable_on_path(exe) {
                let mut args: Vec<OsString> = extra_args.iter().map(OsString::from).collect();
                if *exe == "konsole" {
                    args.push(dir.as_os_str().to_os_string());
                }
                spawn_detached_raw(
                    found.as_os_str(),
                    &args,
                    Some(dir),
                    &HashMap::new(),
                    "platform.shell.open_terminal",
                )?;
                return Ok(());
            }
        }

        Err(AppError::platform(
            "platform.shell.open_terminal",
            "Could not find a supported terminal emulator on PATH (set $TERMINAL to override).",
        ))
    }
}

/// Opens `path` in the configured IDE/editor or falls back to well-known IDEs on `PATH`.
pub fn open_in_ide(path: &Path, configured_editor: Option<&str>) -> Result<(), AppError> {
    if !path.exists() {
        return Err(AppError::io(
            "platform.shell.open_ide",
            format!("Target path '{}' does not exist.", path.display()),
            Some(path.display().to_string()),
        ));
    }

    let cwd = if path.is_dir() {
        Some(path)
    } else {
        path.parent()
    };

    if let Some(editor) = configured_editor.map(str::trim).filter(|s| !s.is_empty()) {
        let resolved = resolve_executable_candidate(editor).ok_or_else(|| {
            AppError::new(
                ErrorCategory::InvalidInput,
                "platform.shell.open_ide",
                "Configured IDE Not Found",
                format!(
                    "The configured IDE/editor '{editor}' could not be found. Verify its path in Settings."
                ),
                TechnicalDetails::new()
                    .with_command(editor)
                    .with_file_path(path.display().to_string()),
                vec![RecoveryAction::OpenSettings {
                    section: Some("tools".to_string()),
                }],
                true,
            )
        })?;
        spawn_detached_raw(
            resolved.as_os_str(),
            &[path.as_os_str().to_os_string()],
            cwd,
            &HashMap::new(),
            "platform.shell.open_ide",
        )?;
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    const DEFAULT_IDES: &[&str] = &[
        "code.cmd",
        "code.exe",
        "cursor.cmd",
        "cursor.exe",
        "rider64.exe",
        "rider.cmd",
        "devenv.exe",
    ];

    #[cfg(not(target_os = "windows"))]
    const DEFAULT_IDES: &[&str] = &["code", "cursor", "rider", "zed"];

    for candidate in DEFAULT_IDES {
        if let Some(exe) = find_executable_on_path(candidate) {
            spawn_detached_raw(
                exe.as_os_str(),
                &[path.as_os_str().to_os_string()],
                cwd,
                &HashMap::new(),
                "platform.shell.open_ide",
            )?;
            return Ok(());
        }
    }

    Err(AppError::new(
        ErrorCategory::Platform,
        "platform.shell.open_ide",
        "No IDE Detected",
        "No supported IDE (VS Code, Cursor, Rider) was found on PATH. Configure your preferred editor in Settings.",
        TechnicalDetails::new().with_file_path(path.display().to_string()),
        vec![RecoveryAction::OpenSettings {
            section: Some("tools".to_string()),
        }],
        true,
    ))
}

/// Spawns a detached child process with arguments, optional working directory, and environment.
pub fn launch_detached(
    program: &Path,
    args: &[OsString],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> Result<u32, AppError> {
    spawn_detached_raw(
        program.as_os_str(),
        args,
        cwd,
        env,
        "platform.shell.launch_detached",
    )
}

fn validate_directory(dir: &Path, stage: &str) -> Result<(), AppError> {
    if !dir.exists() {
        return Err(AppError::io(
            stage,
            format!("Directory '{}' does not exist.", dir.display()),
            Some(dir.display().to_string()),
        ));
    }
    if !dir.is_dir() {
        return Err(AppError::invalid_input(
            stage,
            format!("Path '{}' is not a directory.", dir.display()),
        ));
    }
    Ok(())
}

fn spawn_detached_raw(
    program: &OsStr,
    args: &[OsString],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
    stage: &str,
) -> Result<u32, AppError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let child = cmd.spawn().map_err(|err| {
        let mut tech = TechnicalDetails::new().with_command(program.to_string_lossy().into_owned());
        if let Some(dir) = cwd {
            tech = tech.with_file_path(dir.display().to_string());
        }
        AppError::platform(
            stage,
            format!(
                "Failed to launch '{}': {err}",
                program.to_string_lossy()
            ),
        )
        .with_technical(tech)
    })?;

    let pid = child.id();

    #[cfg(unix)]
    {
        // Reap detached Unix child processes asynchronously so completed launcher processes
        // never accumulate as zombies during long-running desktop sessions.
        let mut child = child;
        let _ = std::thread::Builder::new()
            .name(format!("gitquay-reap-{pid}"))
            .spawn(move || {
                let _ = child.wait();
            });
    }

    Ok(pid)
}

/// Resolves an executable specified either as a direct path or by name on `PATH`.
pub fn resolve_executable_candidate(candidate: &str) -> Option<PathBuf> {
    let trimmed = candidate.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.components().count() > 1 || path.is_absolute() {
        return path.is_file().then_some(path);
    }
    find_executable_on_path(trimmed)
}

/// Searches `PATH` (honoring `PATHEXT` on Windows) for an executable file named `name`.
pub fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let candidate_path = Path::new(name);
    let has_ext = candidate_path.extension().is_some();

    #[cfg(target_os = "windows")]
    let exts: Vec<String> = if has_ext {
        vec![String::new()]
    } else {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .collect()
    };

    #[cfg(not(target_os = "windows"))]
    let exts: Vec<String> = {
        let _ = has_ext;
        vec![String::new()]
    };

    for dir in std::env::split_paths(&path_var) {
        for ext in &exts {
            let file_name = if ext.is_empty() {
                name.to_string()
            } else {
                format!("{name}{ext}")
            };
            let full = dir.join(file_name);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_shell_open(path: &Path, stage: &str) -> Result<(), AppError> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let mut verb: Vec<u16> = OsStr::new("open").encode_wide().collect();
    verb.push(0);

    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut wide_file: Vec<u16> = abs.as_os_str().encode_wide().collect();
    wide_file.push(0);

    let wide_dir: Option<Vec<u16>> = abs.parent().map(|p| {
        let mut buf: Vec<u16> = p.as_os_str().encode_wide().collect();
        buf.push(0);
        buf
    });
    let dir_ptr = wide_dir.as_ref().map_or(ptr::null(), |v| v.as_ptr());

    // SAFETY: All pointers are either null or point to NUL-terminated UTF-16 buffers valid for the call.
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            wide_file.as_ptr(),
            ptr::null(),
            dir_ptr,
            SW_SHOWNORMAL,
        )
    } as isize;

    // Win32 ShellExecuteW returns a value > 32 on success.
    if rc > 32 {
        Ok(())
    } else {
        Err(AppError::platform(
            stage,
            format!(
                "Windows ShellExecuteW failed to open '{}' (error code {rc}).",
                abs.display()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(abs.display().to_string())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_folder_rejects_missing_or_file_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        let err = open_folder(&missing).expect_err("missing dir must fail");
        assert_eq!(err.category, ErrorCategory::Io);

        let file = dir.path().join("plain.txt");
        std::fs::write(&file, "hi").expect("write file");
        let err = open_folder(&file).expect_err("file path must fail");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    #[test]
    fn open_file_rejects_missing_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.sln");
        let err = open_file(&missing).expect_err("missing file must fail");
        assert_eq!(err.category, ErrorCategory::Io);
    }

    #[test]
    fn open_in_ide_rejects_missing_configured_editor_with_settings_recovery() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = open_in_ide(dir.path(), Some("__gitquay_nonexistent_ide_binary_99999__"))
            .expect_err("missing configured IDE must return structured error");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
        assert!(err
            .recovery_actions
            .iter()
            .any(|a| matches!(a, RecoveryAction::OpenSettings { .. })));
    }

    #[test]
    fn resolve_executable_candidate_handles_direct_file_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake_exe = dir.path().join("my-editor.exe");
        std::fs::write(&fake_exe, b"").expect("create fake exe");

        let resolved = resolve_executable_candidate(&fake_exe.to_string_lossy())
            .expect("direct file path should resolve");
        assert_eq!(resolved, fake_exe);

        assert!(resolve_executable_candidate("").is_none());
        assert!(resolve_executable_candidate("   ").is_none());
    }
}
