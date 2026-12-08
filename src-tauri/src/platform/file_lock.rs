//! Cross-platform file-lock diagnostics.
//!
//! On Windows, uses the Win32 Restart Manager API (`RmStartSession`, `RmRegisterResources`,
//! `RmGetList`, `RmEndSession`) to identify the exact processes holding open handles on a file.
//! On Unix (macOS/Linux), provides a clean fallback using `lsof` when available.

use std::io::ErrorKind;
use std::path::Path;

use crate::error::{AppError, LockingAppType, LockingProcessInfo};
#[cfg(any(test, not(target_os = "windows")))]
use crate::error::TechnicalDetails;

/// Queries the operating system for processes currently holding an open handle or lock on `path`.
///
/// Returns `Ok(Vec::new())` if the file does not exist (`ErrorKind::NotFound`) or no locking
/// processes are detected. Metadata or OS inspection failures are returned as structured
/// [`AppError`] values rather than silently masquerading as an unlocked file.
pub fn find_locking_processes(path: &Path) -> Result<Vec<LockingProcessInfo>, AppError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => find_locking_processes_impl(path),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(AppError::io(
            "platform.file_lock",
            format!("Failed to inspect file metadata before checking locks: {err}"),
            Some(path.display().to_string()),
        )),
    }
}

#[cfg(target_os = "windows")]
fn find_locking_processes_impl(path: &Path) -> Result<Vec<LockingProcessInfo>, AppError> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::RestartManager::{
        RmConsole, RmCritical, RmEndSession, RmExplorer, RmGetList, RmMainWindow, RmOtherWindow,
        RmRegisterResources, RmService, RmStartSession, RmUnknownApp, CCH_RM_SESSION_KEY,
        RM_APP_TYPE, RM_PROCESS_INFO,
    };

    /// RAII guard ensuring `RmEndSession` is always called even on early return.
    struct RmSession(u32);

    impl Drop for RmSession {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid session handle acquired from `RmStartSession`.
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    fn map_app_type(raw: RM_APP_TYPE) -> LockingAppType {
        match raw {
            x if x == RmMainWindow => LockingAppType::MainWindow,
            x if x == RmOtherWindow => LockingAppType::OtherWindow,
            x if x == RmService => LockingAppType::Service,
            x if x == RmExplorer => LockingAppType::Explorer,
            x if x == RmConsole => LockingAppType::Console,
            x if x == RmCritical => LockingAppType::Critical,
            x if x == RmUnknownApp => LockingAppType::Unknown,
            _ => LockingAppType::Unknown,
        }
    }

    fn decode_utf16_z(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().to_string()
    }

    // `RmRegisterResources` requires full (absolute) filenames and rejects `\\?\` extended-length
    // drive prefixes on some Windows versions. Resolve relative paths via `std::path::absolute`
    // and strip `\\?\` directly on the UTF-16 buffer to preserve arbitrary native Windows paths.
    let abs_path = std::path::absolute(path).map_err(|err| {
        AppError::io(
            "platform.file_lock",
            format!("Failed to resolve absolute path for file lock check: {err}"),
            Some(path.display().to_string()),
        )
    })?;
    let wide_raw: Vec<u16> = abs_path.as_os_str().encode_wide().collect();
    let wide_path = strip_windows_verbatim_prefix_utf16(&wide_raw);

    let mut session_handle: u32 = 0;
    let mut session_key: Vec<u16> = vec![0u16; (CCH_RM_SESSION_KEY as usize) + 1];

    // SAFETY: `session_handle` and `session_key` are valid writable buffers of required size.
    let start_rc = unsafe { RmStartSession(&mut session_handle, 0, session_key.as_mut_ptr()) };
    if start_rc != ERROR_SUCCESS {
        return Err(AppError::platform(
            "platform.file_lock",
            format!("Windows Restart Manager RmStartSession failed with Win32 error {start_rc}"),
        ));
    }
    let _session_guard = RmSession(session_handle);

    let files = [wide_path.as_ptr()];
    // SAFETY: `files` points to a single null-terminated UTF-16 path string valid for this call.
    let reg_rc = unsafe {
        RmRegisterResources(
            session_handle,
            1,
            files.as_ptr(),
            0,
            ptr::null(),
            0,
            ptr::null(),
        )
    };
    if reg_rc != ERROR_SUCCESS {
        return Err(AppError::platform(
            "platform.file_lock",
            format!(
                "Windows Restart Manager RmRegisterResources failed with Win32 error {reg_rc}"
            ),
        ));
    }

    let mut proc_info_needed: u32 = 0;
    let mut proc_info_count: u32 = 0;
    let mut reboot_reasons: u32 = 0;
    let mut proc_infos: Vec<RM_PROCESS_INFO> = Vec::new();

    // Retry a few times in case additional processes open the file between calls.
    const MAX_ATTEMPTS: usize = 4;
    let mut last_rc = ERROR_SUCCESS;
    for _ in 0..MAX_ATTEMPTS {
        let buf_ptr = if proc_info_count == 0 {
            ptr::null_mut()
        } else {
            proc_infos.as_mut_ptr()
        };

        // SAFETY: `buf_ptr` is either null (with `proc_info_count == 0`) or points to a buffer
        // of at least `proc_info_count` `RM_PROCESS_INFO` entries.
        last_rc = unsafe {
            RmGetList(
                session_handle,
                &mut proc_info_needed,
                &mut proc_info_count,
                buf_ptr,
                &mut reboot_reasons,
            )
        };

        if last_rc == ERROR_SUCCESS {
            break;
        }
        if last_rc == ERROR_MORE_DATA {
            let needed = proc_info_needed as usize;
            // SAFETY: `RM_PROCESS_INFO` is a plain C struct where all-zeroes is valid.
            proc_infos = vec![unsafe { std::mem::zeroed::<RM_PROCESS_INFO>() }; needed];
            proc_info_count = proc_info_needed;
            continue;
        }

        return Err(AppError::platform(
            "platform.file_lock",
            format!("Windows Restart Manager RmGetList failed with Win32 error {last_rc}"),
        ));
    }

    if last_rc != ERROR_SUCCESS {
        return Err(AppError::platform(
            "platform.file_lock",
            format!(
                "Windows Restart Manager RmGetList did not converge after {MAX_ATTEMPTS} attempts (error {last_rc})"
            ),
        ));
    }

    let mut results = Vec::with_capacity(proc_info_count as usize);
    for info in proc_infos.iter().take(proc_info_count as usize) {
        let pid = info.Process.dwProcessId;
        let mut name = decode_utf16_z(&info.strAppName);
        if name.is_empty() {
            name = crate::platform::process::find_process_by_pid(pid)
                .map(|p| p.effective_exe_name().to_string())
                .unwrap_or_else(|| "Unknown".to_string());
        }
        let service_short = decode_utf16_z(&info.strServiceShortName);
        let service_short_name = (!service_short.is_empty()).then_some(service_short);

        results.push(LockingProcessInfo {
            pid,
            name,
            app_type: map_app_type(info.ApplicationType),
            service_short_name,
        });
    }

    results.sort_by_key(|p| p.pid);
    results.dedup_by(|a, b| a.pid == b.pid);
    Ok(results)
}

/// Strips a leading `\\?\` or `\\?\UNC\` prefix directly on a UTF-16 path slice and appends
/// a NUL terminator, preserving arbitrary native UTF-16 code units without lossy UTF-8 conversion.
#[cfg(target_os = "windows")]
fn strip_windows_verbatim_prefix_utf16(wide: &[u16]) -> Vec<u16> {
    const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const VERBATIM_UNC_PREFIX: [u16; 8] = [
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];

    let mut out = if let Some(rest) = wide.strip_prefix(&VERBATIM_UNC_PREFIX) {
        let mut buf = Vec::with_capacity(rest.len() + 3);
        buf.push(b'\\' as u16);
        buf.push(b'\\' as u16);
        buf.extend_from_slice(rest);
        buf
    } else if let Some(rest) = wide.strip_prefix(&VERBATIM_PREFIX) {
        let mut buf = Vec::with_capacity(rest.len() + 1);
        buf.extend_from_slice(rest);
        buf
    } else {
        let mut buf = Vec::with_capacity(wide.len() + 1);
        buf.extend_from_slice(wide);
        buf
    };

    out.push(0);
    out
}

/// Clean Unix fallback using `lsof -F pc -- <path>` when `lsof` is available.
#[cfg(not(target_os = "windows"))]
fn find_locking_processes_impl(path: &Path) -> Result<Vec<LockingProcessInfo>, AppError> {
    use std::process::Command;

    let output = match Command::new("lsof")
        .args(["-F", "pc", "--"])
        .arg(path)
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            // `lsof` is optional on minimal Linux installs; degrade gracefully.
            return Ok(Vec::new());
        }
        Err(err) => {
            return Err(AppError::platform(
                "platform.file_lock",
                format!("Failed to execute lsof for file lock diagnostics: {err}"),
            ));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    interpret_lsof_output(output.status.code(), &stdout, &stderr, path)
}

/// Interprets `lsof -F pc` exit status and output, distinguishing confirmed "no lockers"
/// (exit code 1 with empty stdout and stderr) from real inspection failures (signal
/// termination, non-1 exit codes, or stderr errors).
#[cfg(any(test, not(target_os = "windows")))]
fn interpret_lsof_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
    path: &Path,
) -> Result<Vec<LockingProcessInfo>, AppError> {
    match exit_code {
        Some(0) => Ok(parse_lsof_pc_output(stdout)),
        Some(1) if stdout.trim().is_empty() && stderr.trim().is_empty() => Ok(Vec::new()),
        Some(code) => {
            let mut details = TechnicalDetails::new()
                .with_command("lsof -F pc -- <path>")
                .with_exit_code(code)
                .with_file_path(path.display().to_string());
            if !stderr.trim().is_empty() {
                details = details.with_stderr(stderr);
            }
            Err(AppError::platform(
                "platform.file_lock",
                format!("lsof failed while inspecting file locks (exit code {code})."),
            )
            .with_technical(details))
        }
        None => {
            let mut details = TechnicalDetails::new()
                .with_command("lsof -F pc -- <path>")
                .with_file_path(path.display().to_string());
            if !stderr.trim().is_empty() {
                details = details.with_stderr(stderr);
            }
            Err(AppError::platform(
                "platform.file_lock",
                "lsof was terminated by a signal while inspecting file locks.",
            )
            .with_technical(details))
        }
    }
}

/// Parses `lsof -F pc` machine-readable output (`p<pid>\nc<command>\n...`).
#[cfg(any(test, not(target_os = "windows")))]
fn parse_lsof_pc_output(stdout: &str) -> Vec<LockingProcessInfo> {
    let mut results = Vec::new();
    let mut current_pid: Option<u32> = None;

    for line in stdout.lines() {
        if let Some(pid_str) = line.strip_prefix('p') {
            current_pid = pid_str.trim().parse::<u32>().ok();
        } else if let Some(cmd) = line.strip_prefix('c') {
            if let Some(pid) = current_pid.take() {
                let name = cmd.trim().to_string();
                results.push(LockingProcessInfo {
                    pid,
                    name: if name.is_empty() {
                        "Unknown".to_string()
                    } else {
                        name
                    },
                    app_type: LockingAppType::Unknown,
                    service_short_name: None,
                });
            }
        }
    }

    results.sort_by_key(|p| p.pid);
    results.dedup_by(|a, b| a.pid == b.pid);
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCategory;

    #[test]
    fn nonexistent_file_returns_empty_without_error() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let missing = dir.path().join("does-not-exist.uasset");
        let lockers = find_locking_processes(&missing).expect("missing file should not error");
        assert!(lockers.is_empty());
    }

    #[test]
    fn metadata_failure_returns_structured_io_error_instead_of_empty() {
        // An embedded NUL byte in a path causes `symlink_metadata` to return `InvalidInput`
        // (not `NotFound`), verifying we surface inspection failures as `AppError::io`.
        let invalid = Path::new("invalid\0path");
        let err = find_locking_processes(invalid)
            .expect_err("metadata error must not be swallowed as empty");
        assert_eq!(err.category, ErrorCategory::Io);
        assert_eq!(err.stage, "platform.file_lock");
    }

    #[test]
    fn interprets_unix_lsof_success_no_lockers_and_failures_distinctly() {
        let sample_path = Path::new("/tmp/test.uasset");

        // Exit 0 with locking processes.
        let sample = "p14220\ncUnrealEditor\np888\ncgit\np14220\ncUnrealEditor\n";
        let parsed = interpret_lsof_output(Some(0), sample, "", sample_path)
            .expect("exit 0 should parse lockers");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].pid, 888);
        assert_eq!(parsed[0].name, "git");
        assert_eq!(parsed[1].pid, 14220);
        assert_eq!(parsed[1].name, "UnrealEditor");

        // Exit 1 with empty stdout and stderr -> confirmed no lockers.
        let none = interpret_lsof_output(Some(1), "", "", sample_path)
            .expect("exit 1 with empty output means no lockers");
        assert!(none.is_empty());

        // Exit 1 with stderr diagnostics -> structured platform error.
        let err_stderr =
            interpret_lsof_output(Some(1), "", "lsof: status error on /tmp/test.uasset", sample_path)
                .expect_err("exit 1 with stderr must return an error");
        assert_eq!(err_stderr.category, ErrorCategory::Platform);
        assert_eq!(err_stderr.technical.exit_code, Some(1));

        // Non-1 failure exit code -> structured platform error.
        let err_code2 = interpret_lsof_output(Some(2), "", "usage error", sample_path)
            .expect_err("exit 2 must return an error");
        assert_eq!(err_code2.category, ErrorCategory::Platform);
        assert_eq!(err_code2.technical.exit_code, Some(2));

        // Terminated by signal (`None`) -> structured platform error.
        let err_signal = interpret_lsof_output(None, "", "", sample_path)
            .expect_err("signal termination must return an error");
        assert_eq!(err_signal.category, ErrorCategory::Platform);
        assert!(err_signal.message.contains("signal"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_restart_manager_detects_exclusive_lock_on_absolute_and_relative_temp_files() {
        use std::fs::OpenOptions;
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;

        let current_pid = std::process::id();

        // 1. Absolute path under system temp directory.
        let abs_dir = tempfile::tempdir().expect("tempdir should be created");
        let locked_abs = abs_dir.path().join("locked_asset.bin");
        assert!(locked_abs.is_absolute());

        {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_abs)
                .expect("should open temp file with exclusive lock");
            file.write_all(b"gitquay lock test")
                .expect("should write to locked temp file");
            file.flush().expect("should flush locked temp file");

            let lockers = find_locking_processes(&locked_abs)
                .expect("Windows Restart Manager should succeed on locked absolute temp file");

            let current = lockers
                .iter()
                .find(|p| p.pid == current_pid)
                .unwrap_or_else(|| {
                    panic!(
                        "expected Restart Manager to report current PID {current_pid}, got: {lockers:?}"
                    )
                });
            assert!(
                !current.name.is_empty(),
                "detected locking process should have a non-empty name"
            );
        }

        let after_unlock = find_locking_processes(&locked_abs)
            .expect("Windows Restart Manager should succeed after file is unlocked");
        assert!(
            !after_unlock.iter().any(|p| p.pid == current_pid),
            "expected current PID {current_pid} to be absent after releasing file lock, got: {after_unlock:?}"
        );

        // 2. Relative path resolved without mutating process CWD (thread-safe).
        let target_dir = Path::new("target");
        std::fs::create_dir_all(target_dir).expect("target dir should exist");
        let rel_temp_dir =
            tempfile::tempdir_in(target_dir).expect("relative tempdir under target should be created");
        let rel_path = target_dir
            .join(
                rel_temp_dir
                    .path()
                    .file_name()
                    .expect("tempdir should have a directory name"),
            )
            .join("locked_relative.bin");
        assert!(rel_path.is_relative(), "test path must be relative");

        {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&rel_path)
                .expect("should open relative temp file with exclusive lock");
            file.write_all(b"gitquay relative lock test")
                .expect("should write to locked relative temp file");
            file.flush().expect("should flush locked relative temp file");

            let lockers = find_locking_processes(&rel_path)
                .expect("Windows Restart Manager should succeed on locked relative temp file");
            assert!(
                lockers.iter().any(|p| p.pid == current_pid),
                "expected Restart Manager to report current PID {current_pid} for relative path '{}', got: {lockers:?}",
                rel_path.display()
            );
        }
    }
}
