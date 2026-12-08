//! Console attachment helpers for single-binary GUI + CLI execution on Windows.
//!
//! Because release builds use `#![windows_subsystem = "windows"]` so double-clicking
//! the GUI does not flash a console window, direct CLI invocations (`gitquay --help`,
//! `gitquay merge-proxy`, `gitquay mcp`) from a terminal start detached from the
//! parent console. Attaching to the parent console while preserving any already-redirected
//! handles (pipes, files, or character devices such as `NUL`) ensures both interactive
//! terminal output and redirected/piped stdio work reliably.

/// Attaches to the parent console on Windows if stdout/stderr are not already redirected
/// to a valid handle (pipe, disk file, or character device such as `NUL`), while
/// preserving every already-redirected standard handle.
///
/// On non-Windows platforms this is a no-op because stdio is always inherited.
#[cfg(target_os = "windows")]
pub fn attach_parent_console_if_needed() {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileType, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    unsafe fn has_redirected_handle(handle: HANDLE) -> bool {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let file_type = GetFileType(handle);
        matches!(file_type, FILE_TYPE_DISK | FILE_TYPE_PIPE | FILE_TYPE_CHAR)
    }

    // SAFETY: Win32 console/handle APIs are called with standard handle constants and
    // only restore handles that were obtained from `GetStdHandle` immediately prior.
    unsafe {
        let orig_in = GetStdHandle(STD_INPUT_HANDLE);
        let orig_out = GetStdHandle(STD_OUTPUT_HANDLE);
        let orig_err = GetStdHandle(STD_ERROR_HANDLE);

        let in_redirected = has_redirected_handle(orig_in);
        let out_redirected = has_redirected_handle(orig_out);
        let err_redirected = has_redirected_handle(orig_err);

        // If both stdout and stderr are already redirected (e.g., piped MCP or redirected
        // shell streams), there is no need to attach to a parent console at all.
        if out_redirected && err_redirected {
            return;
        }

        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            if in_redirected {
                SetStdHandle(STD_INPUT_HANDLE, orig_in);
            }
            if out_redirected {
                SetStdHandle(STD_OUTPUT_HANDLE, orig_out);
            }
            if err_redirected {
                SetStdHandle(STD_ERROR_HANDLE, orig_err);
            }
        }
    }
}

/// No-op on Unix platforms where CLI processes inherit stdio automatically.
#[cfg(not(target_os = "windows"))]
pub fn attach_parent_console_if_needed() {}
