//! Desktop application shell: Single-Instance window focus, System Tray, Exit Guard,
//! OS Autostart, and Stable/QA GitHub Releases Auto-Updater (`docs/SPECIFICATION.md` §2.5).

pub mod autostart;
pub mod exit_guard;
pub mod updater;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime, WindowEvent};
use tauri_specta::Event;

use crate::config::TraySettings;
use crate::error::AppError;
use crate::platform;
use crate::DesktopServices;

pub use autostart::{apply_autostart_enabled, query_autostart_enabled, AutostartStatus};
pub use exit_guard::{
    build_exit_guard_status, evaluate_exit_guard, ActiveMutationSummary, ExitGuardController,
    ExitGuardStatus, ExitGuardTriggeredEvent, RequestExitResult,
};
pub use updater::{
    check_for_updates, ensure_exit_guard_idle, install_update, map_updater_error,
    update_endpoint_for_channel, validate_minisign_pubkey_b64, validate_release_version,
    UpdateCheckResult, UpdateInstallResult, UpdateProgressEvent, UpdateProgressSink,
    UpdateProgressStage, UpdaterService, QA_UPDATER_ENDPOINT, STABLE_UPDATER_ENDPOINT,
    UPDATER_SIGNATURE_ALGORITHM,
};

/// Main window label declared in `tauri.conf.json`.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Tray icon identifier.
pub const TRAY_ICON_ID: &str = "gitquay-tray";

/// Tray menu item identifier for toggling main window visibility.
pub const TRAY_MENU_SHOW_HIDE_ID: &str = "tray_show_hide";

/// Tray menu item identifier for quitting GitQuay (with Exit Guard).
pub const TRAY_MENU_QUIT_ID: &str = "tray_quit";

/// Decision produced when the user clicks the main window close button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCloseDecision {
    /// Hide the main window to the system tray without terminating the app.
    HideToTray,
    /// Block exit and prompt the user because exclusive operations are running.
    BlockWithExitGuard,
    /// Proceed with closing the window and exiting cleanly.
    AllowClose,
}

/// Decision produced when the user clicks the native window minimize button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowMinimizeDecision {
    /// Hide the minimized main window to the system tray.
    HideToTray,
    /// Leave the window minimized in the OS taskbar/dock normally.
    KeepNormal,
}

/// Pure decision function for native window minimize handling.
pub fn decide_window_minimize_action(
    tray: &TraySettings,
    is_minimized: bool,
) -> WindowMinimizeDecision {
    if is_minimized && tray.minimize_to_tray {
        WindowMinimizeDecision::HideToTray
    } else {
        WindowMinimizeDecision::KeepNormal
    }
}

/// Decision produced when the user explicitly requests application exit (tray Quit or OS quit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppExitDecision {
    /// Block exit and prompt the user because exclusive operations are running.
    BlockWithExitGuard,
    /// Proceed with graceful shutdown and process exit.
    AllowExit,
}

/// Pure decision function for main window `CloseRequested` handling.
pub fn decide_window_close_action(
    tray: &TraySettings,
    exit_guard: &ExitGuardStatus,
    force_exit_allowed: bool,
) -> WindowCloseDecision {
    if force_exit_allowed {
        return WindowCloseDecision::AllowClose;
    }
    if tray.minimize_to_tray {
        return WindowCloseDecision::HideToTray;
    }
    if !exit_guard.can_exit_immediately {
        return WindowCloseDecision::BlockWithExitGuard;
    }
    WindowCloseDecision::AllowClose
}

/// Pure decision function for explicit application exit (`tray_quit`, `ExitRequested`, or IPC).
pub fn decide_app_exit_action(
    exit_guard: &ExitGuardStatus,
    force_exit_allowed: bool,
) -> AppExitDecision {
    if force_exit_allowed || exit_guard.can_exit_immediately {
        AppExitDecision::AllowExit
    } else {
        AppExitDecision::BlockWithExitGuard
    }
}

/// Pure decision function for initial main window visibility on startup.
pub fn should_show_window_on_startup(tray: &TraySettings) -> bool {
    !tray.start_minimized
}

/// Minimal window visibility abstraction used to keep minimize-to-tray and tray-restore
/// lifecycle transitions cleanly unit-testable across all OSes (including macOS miniaturization).
pub trait WindowVisibilityControl {
    fn is_visible(&self) -> bool;
    fn is_minimized(&self) -> bool;
    fn hide_window(&self);
    fn unminimize_window(&self);
    fn show_window(&self);
    fn focus_window(&self);
}

impl<R: Runtime> WindowVisibilityControl for tauri::WebviewWindow<R> {
    fn is_visible(&self) -> bool {
        self.is_visible().unwrap_or(false)
    }

    fn is_minimized(&self) -> bool {
        self.is_minimized().unwrap_or(false)
    }

    fn hide_window(&self) {
        let _ = self.hide();
    }

    fn unminimize_window(&self) {
        let _ = self.unminimize();
    }

    fn show_window(&self) {
        let _ = self.show();
    }

    fn focus_window(&self) {
        let _ = self.set_focus();
    }
}

/// Applies native minimize/miniaturize handling to `window`, hiding to the tray when
/// `tray.minimize_to_tray` is enabled. Returns `true` if the window was hidden to the tray.
pub fn apply_native_minimize_to_window<W: WindowVisibilityControl>(
    tray: &TraySettings,
    window: &W,
) -> bool {
    if matches!(
        decide_window_minimize_action(tray, true),
        WindowMinimizeDecision::HideToTray
    ) {
        window.hide_window();
        true
    } else {
        false
    }
}

/// Restores a window hidden or miniaturized in the system tray (unminimize -> show -> focus).
pub fn restore_window_from_tray<W: WindowVisibilityControl>(window: &W) {
    window.unminimize_window();
    window.show_window();
    window.focus_window();
}

/// Toggles window visibility from the System Tray menu (`Show / Hide GitQuay`).
/// Returns `true` if the window is now visible/restored, or `false` if hidden to tray.
pub fn toggle_window_visibility<W: WindowVisibilityControl>(window: &W) -> bool {
    if window.is_visible() && !window.is_minimized() {
        window.hide_window();
        false
    } else {
        restore_window_from_tray(window);
        true
    }
}

/// Restores, shows, and brings the main GitQuay window to the foreground.
///
/// Used by `tauri-plugin-single-instance`, System Tray activation, MCP Human-in-the-Loop focus,
/// and Exit Guard prompts.
pub fn focus_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        restore_window_from_tray(&window);
    }
    let _ = platform::window::focus_process_window(std::process::id());
}

/// Toggles main window visibility from the System Tray menu (`Show / Hide GitQuay`).
pub fn toggle_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        if toggle_window_visibility(&window) {
            let _ = platform::window::focus_process_window(std::process::id());
        }
    }
}

/// Installs the platform-native minimize observer on the `"main"` window (specifically AppKit's
/// `NSWindowDidMiniaturizeNotification` on macOS) so clicking the native minimize button hides
/// GitQuay to the system tray whenever `minimizeToTray` is enabled.
pub fn install_main_window_minimize_observer<R: Runtime>(
    app: &App<R>,
) -> Result<Option<platform::window::NativeMinimizeObserverGuard>, AppError> {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return Ok(None);
    };
    let app_handle = app.handle().clone();
    let guard = platform::window::install_native_minimize_observer(&window, move || {
        let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() else {
            return;
        };
        let tray = services.tray_settings_snapshot();
        if let Some(main_win) = app_handle.get_webview_window(MAIN_WINDOW_LABEL) {
            let _ = apply_native_minimize_to_window(&tray, &main_win);
        }
    })?;
    Ok(Some(guard))
}

/// Applies `AppSettings::tray.start_minimized` to the main window during desktop setup.
pub fn apply_initial_window_visibility<R: Runtime>(app: &AppHandle<R>, tray: &TraySettings) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        if should_show_window_on_startup(tray) {
            let _ = window.show();
            let _ = window.set_focus();
        } else {
            let _ = window.hide();
        }
    }
}

/// Installs the cross-platform System Tray icon and menu (`Show / Hide GitQuay`, `Quit GitQuay`).
pub fn setup_system_tray<R: Runtime>(app: &App<R>) -> Result<(), AppError> {
    let show_hide = MenuItem::with_id(
        app,
        TRAY_MENU_SHOW_HIDE_ID,
        "Show / Hide GitQuay",
        true,
        None::<&str>,
    )
    .map_err(|err| AppError::platform("shell.tray.menu", format!("Failed to create tray item: {err}")))?;

    let separator = PredefinedMenuItem::separator(app).map_err(|err| {
        AppError::platform(
            "shell.tray.menu",
            format!("Failed to create tray menu separator: {err}"),
        )
    })?;

    let quit = MenuItem::with_id(app, TRAY_MENU_QUIT_ID, "Quit GitQuay", true, None::<&str>)
        .map_err(|err| {
            AppError::platform(
                "shell.tray.menu",
                format!("Failed to create tray quit item: {err}"),
            )
        })?;

    let menu = Menu::with_items(app, &[&show_hide, &separator, &quit]).map_err(|err| {
        AppError::platform("shell.tray.menu", format!("Failed to build tray menu: {err}"))
    })?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ICON_ID)
        .tooltip("GitQuay")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app_handle, event| match event.id().as_ref() {
            TRAY_MENU_SHOW_HIDE_ID => {
                toggle_main_window(app_handle);
            }
            TRAY_MENU_QUIT_ID => {
                handle_tray_quit(app_handle);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app).map_err(|err| {
        AppError::platform(
            "shell.tray.init",
            format!("Failed to initialize system tray icon: {err}"),
        )
    })?;

    Ok(())
}

/// Handles `WindowEvent::CloseRequested` and native minimize (`WindowEvent::Resized`) for the
/// main window, applying `minimizeToTray` and the Exit Guard for active exclusive mutations.
pub fn handle_main_window_event<R: Runtime>(window: &tauri::Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW_LABEL {
        return;
    }

    match event {
        WindowEvent::Resized(_) => {
            let Some(services) = window.app_handle().try_state::<Arc<DesktopServices>>() else {
                return;
            };
            let tray = services.tray_settings_snapshot();
            let is_minimized = window.is_minimized().unwrap_or(false);
            if matches!(
                decide_window_minimize_action(&tray, is_minimized),
                WindowMinimizeDecision::HideToTray
            ) {
                let _ = window.hide();
            }
        }
        WindowEvent::CloseRequested { api, .. } => {
            let app_handle = window.app_handle();
            let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() else {
                return;
            };

            let tray = services.tray_settings_snapshot();
            let force_allowed = services.exit_guard.is_force_exit_allowed();
            let exit_status = tauri::async_runtime::block_on(services.check_exit_guard());

            match decide_window_close_action(&tray, &exit_status, force_allowed) {
                WindowCloseDecision::HideToTray => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                WindowCloseDecision::BlockWithExitGuard => {
                    api.prevent_close();
                    focus_main_window(app_handle);
                    let _ = ExitGuardTriggeredEvent {
                        status: exit_status,
                        source: "window_close".to_string(),
                    }
                    .emit(app_handle);
                }
                WindowCloseDecision::AllowClose => {
                    // Mark force exit so the subsequent `RunEvent::ExitRequested` doesn't re-check.
                    services.exit_guard.allow_force_exit();
                }
            }
        }
        _ => {}
    }
}

/// Handles explicit `Quit GitQuay` clicks from the System Tray menu, enforcing the Exit Guard.
pub fn handle_tray_quit<R: Runtime>(app_handle: &AppHandle<R>) {
    let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() else {
        app_handle.exit(0);
        return;
    };

    let force_allowed = services.exit_guard.is_force_exit_allowed();
    let exit_status = tauri::async_runtime::block_on(services.check_exit_guard());

    match decide_app_exit_action(&exit_status, force_allowed) {
        AppExitDecision::AllowExit => {
            services.exit_guard.allow_force_exit();
            app_handle.exit(0);
        }
        AppExitDecision::BlockWithExitGuard => {
            focus_main_window(app_handle);
            let _ = ExitGuardTriggeredEvent {
                status: exit_status,
                source: "tray_quit".to_string(),
            }
            .emit(app_handle);
        }
    }
}

/// Handles `tauri::RunEvent::ExitRequested` to ensure OS-initiated quits also honor Exit Guard.
pub fn handle_exit_requested<R: Runtime>(
    app_handle: &AppHandle<R>,
    api: &tauri::ExitRequestApi,
) {
    let Some(services) = app_handle.try_state::<Arc<DesktopServices>>() else {
        return;
    };

    let force_allowed = services.exit_guard.is_force_exit_allowed();
    let exit_status = tauri::async_runtime::block_on(services.check_exit_guard());

    if matches!(
        decide_app_exit_action(&exit_status, force_allowed),
        AppExitDecision::BlockWithExitGuard
    ) {
        api.prevent_exit();
        focus_main_window(app_handle);
        let _ = ExitGuardTriggeredEvent {
            status: exit_status,
            source: "app_exit".to_string(),
        }
        .emit(app_handle);
    }
}
