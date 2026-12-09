//! Cross-platform process window focusing helpers.
//!
//! Used by `UnrealAdapter` ("Open in Unreal Editor" focuses the existing window when already
//! running) and `RecoveryAction::FocusEditor`.
//!
//! - **Windows:** Win32 `EnumWindows` + `GetWindowThreadProcessId` + `ShowWindow(SW_RESTORE)`
//!   + `BringWindowToTop` + `SetForegroundWindow`.
//! - **macOS:** AppleScript (`osascript`) via `System Events`.
//! - **Linux:** `xdotool` / `wmctrl` best-effort fallback (clean `Ok(false)` on Wayland/headless).

use crate::error::AppError;

/// Abstraction over OS window focusing for deterministic testing.
pub trait WindowFocuser: Send + Sync {
    /// Brings the main visible window of process `pid` to the foreground.
    ///
    /// Returns `Ok(true)` if a matching window was located and focused, or `Ok(false)` if
    /// no focusable window was found for `pid`.
    fn focus_process_window(&self, pid: u32) -> Result<bool, AppError>;
}

/// Default [`WindowFocuser`] backed by the host OS window manager.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemWindowFocuser;

impl WindowFocuser for SystemWindowFocuser {
    fn focus_process_window(&self, pid: u32) -> Result<bool, AppError> {
        focus_process_window(pid)
    }
}

/// Attempts to restore and focus the main top-level window owned by `pid`.
pub fn focus_process_window(pid: u32) -> Result<bool, AppError> {
    if pid == 0 {
        return Ok(false);
    }
    focus_process_window_impl(pid)
}

#[cfg(target_os = "windows")]
fn focus_process_window_impl(pid: u32) -> Result<bool, AppError> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetWindow, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, SetForegroundWindow, ShowWindow, GW_OWNER, SW_RESTORE, SW_SHOW,
    };

    struct SearchState {
        target_pid: u32,
        primary_hwnd: HWND,
        fallback_hwnd: HWND,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` is a valid pointer to `SearchState` passed by `focus_process_window_impl`.
        let state = unsafe { &mut *(lparam as *mut SearchState) };

        let mut window_pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut window_pid);
        }
        if window_pid != state.target_pid {
            return 1; // Continue enumeration.
        }

        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }

        let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
        if owner.is_null() {
            state.primary_hwnd = hwnd;
            return 0; // Found top-level unowned window; stop enumeration.
        }

        if state.fallback_hwnd.is_null() {
            state.fallback_hwnd = hwnd;
        }
        1
    }

    let mut state = SearchState {
        target_pid: pid,
        primary_hwnd: std::ptr::null_mut(),
        fallback_hwnd: std::ptr::null_mut(),
    };

    // SAFETY: `state` lives for the entire synchronous duration of `EnumWindows`.
    unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            (&mut state as *mut SearchState) as LPARAM,
        );
    }

    let target = if !state.primary_hwnd.is_null() {
        state.primary_hwnd
    } else if !state.fallback_hwnd.is_null() {
        state.fallback_hwnd
    } else {
        return Ok(false);
    };

    // SAFETY: `target` is a valid HWND discovered by `EnumWindows` above.
    let activated = unsafe {
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_RESTORE);
        } else {
            ShowWindow(target, SW_SHOW);
        }
        BringWindowToTop(target);
        SetForegroundWindow(target) != 0
    };

    Ok(activated)
}

#[cfg(target_os = "macos")]
fn focus_process_window_impl(pid: u32) -> Result<bool, AppError> {
    use std::io::ErrorKind;
    use std::process::Command;

    let script = format!(
        "tell application \"System Events\" to set frontmost of the first process whose unix id is {pid} to true"
    );
    match Command::new("osascript").args(["-e", &script]).status() {
        Ok(status) => Ok(status.success()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(AppError::platform(
            "platform.window.focus",
            format!("Failed to invoke osascript to focus process PID {pid}: {err}"),
        )),
    }
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn focus_process_window_impl(pid: u32) -> Result<bool, AppError> {
    use std::io::ErrorKind;
    use std::process::Command;

    // Best-effort X11 activation via `xdotool`; gracefully returns `Ok(false)` on Wayland/headless.
    match Command::new("xdotool")
        .args(["search", "--pid", &pid.to_string(), "windowactivate"])
        .status()
    {
        Ok(status) if status.success() => return Ok(true),
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(AppError::platform(
                "platform.window.focus",
                format!("Failed to execute xdotool for PID {pid}: {err}"),
            ));
        }
    }

    // Secondary fallback via `wmctrl -lp` if available.
    match Command::new("wmctrl").arg("-lp").output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(wid) = find_wmctrl_window_id(&stdout, pid) {
                let status = Command::new("wmctrl")
                    .args(["-i", "-a", &wid])
                    .status()
                    .map_err(|err| {
                        AppError::platform(
                            "platform.window.focus",
                            format!("Failed to activate window '{wid}' via wmctrl: {err}"),
                        )
                    })?;
                return Ok(status.success());
            }
            Ok(false)
        }
        Ok(_) => Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(AppError::platform(
            "platform.window.focus",
            format!("Failed to query wmctrl for PID {pid}: {err}"),
        )),
    }
}

/// Parses `wmctrl -lp` output lines (`<window_id> <desktop> <pid> <host> <title>`)
/// and returns the first window ID owned by `pid`.
#[cfg(any(test, all(not(target_os = "windows"), not(target_os = "macos"))))]
fn find_wmctrl_window_id(output: &str, pid: u32) -> Option<String> {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let wid = parts.next()?;
        let _desktop = parts.next()?;
        let line_pid = parts.next()?.parse::<u32>().ok()?;
        if line_pid == pid {
            return Some(wid.to_string());
        }
    }
    None
}

/// Guard holding an OS-native window minimize observer.
///
/// On macOS, Tao's backend only emits `WindowEvent::Resized` from `windowDidResize` and does not
/// forward `NSWindowDidMiniaturizeNotification`. This guard keeps an AppKit notification observer
/// registered for `NSWindowDidMiniaturizeNotification` and removes it cleanly on drop.
/// On Windows and Linux, native minimize is already delivered via Tauri window events.
pub struct NativeMinimizeObserverGuard {
    #[cfg(target_os = "macos")]
    _observer: macos_minimize::MacOsMinimizeObserver,
}

/// Installs an OS-native minimize observer on `window` that invokes `on_minimized` whenever the
/// window is miniaturized/minimized natively (AppKit `NSWindowDidMiniaturizeNotification` on macOS;
/// no-op on Windows/Linux where `WindowEvent::Resized` handles minimize).
pub fn install_native_minimize_observer<R, F>(
    window: &tauri::WebviewWindow<R>,
    on_minimized: F,
) -> Result<NativeMinimizeObserverGuard, AppError>
where
    R: tauri::Runtime,
    F: Fn() + Send + Sync + 'static,
{
    #[cfg(target_os = "macos")]
    {
        let observer = macos_minimize::install(window, on_minimized)?;
        Ok(NativeMinimizeObserverGuard {
            _observer: observer,
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, on_minimized);
        Ok(NativeMinimizeObserverGuard {})
    }
}

#[cfg(target_os = "macos")]
mod macos_minimize {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::NSWindowDidMiniaturizeNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

    use crate::error::AppError;

    pub struct MacOsMinimizeObserver {
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    // SAFETY: `NSNotificationCenter` observer tokens returned by
    // `addObserverForName:object:queue:usingBlock:` are opaque thread-safe tokens in AppKit
    // that may be held across threads and removed via `defaultCenter().removeObserver(...)`.
    unsafe impl Send for MacOsMinimizeObserver {}
    unsafe impl Sync for MacOsMinimizeObserver {}

    impl Drop for MacOsMinimizeObserver {
        fn drop(&mut self) {
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: `self.token` is a valid observer returned by `addObserverForName:...`.
            unsafe {
                let observer: &AnyObject = (*self.token).as_ref();
                center.removeObserver(observer);
            }
        }
    }

    pub fn install<R, F>(
        window: &tauri::WebviewWindow<R>,
        on_minimized: F,
    ) -> Result<MacOsMinimizeObserver, AppError>
    where
        R: tauri::Runtime,
        F: Fn() + Send + Sync + 'static,
    {
        let raw_ns_window = window.ns_window().map_err(|err| {
            AppError::platform(
                "platform.window.macos_minimize_observer",
                format!("Failed to access macOS NSWindow handle: {err}"),
            )
        })?;
        let ns_window_ptr = NonNull::new(raw_ns_window.cast::<AnyObject>()).ok_or_else(|| {
            AppError::platform(
                "platform.window.macos_minimize_observer",
                "macOS NSWindow handle was unexpectedly null.",
            )
        })?;

        let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
            on_minimized();
        });
        let center = NSNotificationCenter::defaultCenter();

        // SAFETY: `ns_window_ptr` is a live `NSWindow` pointer owned by Tauri for this window,
        // `NSWindowDidMiniaturizeNotification` is a static AppKit notification name, and `block`
        // is a valid heap-retained Objective-C block capturing only `'static + Send + Sync` state.
        let token = unsafe {
            let ns_window_ref: &AnyObject = ns_window_ptr.as_ref();
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidMiniaturizeNotification),
                Some(ns_window_ref),
                None,
                &block,
            )
        };

        Ok(MacOsMinimizeObserver { token })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_zero_or_nonexistent_pid_returns_false_cleanly() {
        assert!(!focus_process_window(0).expect("pid 0 should return Ok(false)"));
        assert!(!focus_process_window(u32::MAX).expect("nonexistent pid should return Ok(false)"));
    }

    #[test]
    fn parses_wmctrl_window_list_for_pid() {
        let sample = "\
0x03200007  0 14220 devbox Unreal Editor - MyGame
0x04400010  0 9999  devbox Terminal
";
        assert_eq!(
            find_wmctrl_window_id(sample, 14220).as_deref(),
            Some("0x03200007")
        );
        assert_eq!(
            find_wmctrl_window_id(sample, 9999).as_deref(),
            Some("0x04400010")
        );
        assert!(find_wmctrl_window_id(sample, 12345).is_none());
    }
}
