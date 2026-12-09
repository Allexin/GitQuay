//! OS-specific platform abstractions.
//!
//! All OS-specific APIs (Windows console handling, Win32 Restart Manager file-lock detection,
//! OS native keyring, process inspection, Linux GTK/display pre-flight checks) are isolated
//! behind `#[cfg(target_os = "...")]` with clean cross-platform fallbacks.

pub mod console;
pub mod display;
pub mod file_lock;
pub mod fs_ops;
pub mod fs_watcher;
pub mod keyring;
pub mod process;
pub mod process_tree;
pub mod shell;
pub mod unreal;
pub mod window;
