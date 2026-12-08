//! OS-specific platform abstractions.
//!
//! All OS-specific APIs (Windows console handling, Linux GTK/display pre-flight checks)
//! are isolated behind `#[cfg(target_os = "...")]` with clean cross-platform fallbacks.

pub mod console;
pub mod display;
