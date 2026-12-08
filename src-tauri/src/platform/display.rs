//! Platform display/GUI environment pre-flight checks.
//!
//! On Linux, `tao`/`wry` panics inside GTK initialization if GTK fails to open a
//! display. Calling `gtk::init()` up front lets GTK itself probe X11, Wayland
//! (including default `wayland-0` under `XDG_RUNTIME_DIR` and `WAYLAND_SOCKET`),
//! and converts initialization failures into structured [`AppError`] values.

use crate::error::AppError;

/// Verifies that the platform GUI runtime can be initialized without panicking.
#[cfg(target_os = "linux")]
pub fn ensure_gui_environment() -> Result<(), AppError> {
    gtk::init().map_err(|err| {
        AppError::internal(
            "app.startup",
            format!("Failed to initialize GTK display environment: {err}"),
        )
    })
}

/// No-op on Windows and macOS where desktop windowing does not panic on GTK init.
#[cfg(not(target_os = "linux"))]
pub fn ensure_gui_environment() -> Result<(), AppError> {
    Ok(())
}
