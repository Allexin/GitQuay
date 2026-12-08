//! Crash-safe atomic file persistence (`write temp -> fsync -> rename -> sync dir`).
//!
//! Shared across all GitQuay configuration, project registry, cached repo config,
//! and per-repository state/ignore files.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::AppError;
use crate::tx::journal::{next_sequence, sync_dir};

/// Atomically writes `bytes` to `target` via `temp file -> sync_all -> rename -> sync_dir`.
///
/// Creates parent directories automatically if missing. Never leaves a truncated or
/// partially written target file on crash or I/O error.
pub fn write_atomic_bytes(
    target: &Path,
    bytes: &[u8],
    stage: &str,
) -> Result<PathBuf, AppError> {
    let parent = target.parent().ok_or_else(|| {
        AppError::invalid_input(
            stage,
            format!("Target path '{}' has no parent directory.", target.display()),
        )
    })?;

    fs::create_dir_all(parent).map_err(|err| {
        AppError::io(
            stage,
            format!(
                "Failed to create directory '{}' for '{}': {err}",
                parent.display(),
                target.display()
            ),
            Some(parent.display().to_string()),
        )
    })?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = next_sequence();
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let write_res: io::Result<()> = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::io(
            stage,
            format!(
                "Failed to write and fsync temporary file '{}': {err}",
                tmp_path.display()
            ),
            Some(tmp_path.display().to_string()),
        ));
    }

    if let Err(err) = rename_replacing(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::io(
            stage,
            format!(
                "Failed to atomically replace '{}': {err}",
                target.display()
            ),
            Some(target.display().to_string()),
        ));
    }

    sync_dir(parent)?;
    Ok(target.to_path_buf())
}

/// Serializes `value` as pretty JSON (with a trailing newline) and writes it atomically to `target`.
pub fn write_json_atomic<T: Serialize>(
    target: &Path,
    value: &T,
    stage: &str,
) -> Result<PathBuf, AppError> {
    let mut payload = serde_json::to_vec_pretty(value).map_err(|err| {
        AppError::internal(
            stage,
            format!("Failed to serialize JSON for '{}': {err}", target.display()),
        )
    })?;
    payload.push(b'\n');
    write_atomic_bytes(target, &payload, stage)
}

/// Atomically replaces `target` with `tmp_path`, retrying transient Windows sharing violations.
fn rename_replacing(tmp_path: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        const MAX_ATTEMPTS: usize = 12;
        let mut last_err = None;
        for attempt in 0..MAX_ATTEMPTS {
            match fs::rename(tmp_path, target) {
                Ok(()) => return Ok(()),
                Err(err)
                    if err.kind() == ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32)) =>
                {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err
            .unwrap_or_else(|| io::Error::new(ErrorKind::PermissionDenied, "rename failed")))
    }
    #[cfg(not(windows))]
    {
        let _ = ErrorKind::PermissionDenied;
        fs::rename(tmp_path, target)
    }
}
