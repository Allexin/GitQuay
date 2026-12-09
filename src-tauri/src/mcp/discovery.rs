//! User-private discovery file (`<AppData>/GitQuay/mcp-ipc.json`) and token utilities.
//!
//! Security properties:
//! - Generates a 256-bit cryptographically random hex token via OS CSPRNG (`getrandom`).
//! - Writes `mcp-ipc.json` atomically (`temp -> fsync -> rename`) with restrictive `0o600`
//!   permissions on Unix (Windows `%APPDATA%` is already user-private).
//! - Verifies tokens using constant-time comparison to avoid timing side channels.
//! - Cleans up `mcp-ipc.json` on shutdown only if the file still belongs to this `instance_id`.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::config::ConfigPaths;
use crate::error::AppError;
use crate::mcp::types::{McpIpcEndpointInfo, MCP_IPC_FILE_ENV_VAR, MCP_IPC_SCHEMA_VERSION};
use crate::tx::journal::{next_sequence, sync_dir};

/// Generates a 256-bit cryptographically random lowercase hex token (64 hex chars).
pub fn generate_ipc_token() -> Result<String, AppError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| {
        AppError::platform(
            "mcp.ipc.token",
            format!("Failed to generate cryptographically secure MCP IPC token: {err}"),
        )
    })?;
    Ok(encode_hex(&bytes))
}

/// Generates a unique per-server instance identifier.
pub fn generate_instance_id() -> Result<String, AppError> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|err| {
        AppError::platform(
            "mcp.ipc.instance_id",
            format!("Failed to generate MCP IPC instance ID: {err}"),
        )
    })?;
    Ok(format!("mcp-{}-{}", std::process::id(), encode_hex(&bytes)))
}

/// Constant-time string comparison for bearer token verification.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Resolves the MCP discovery file path: honors `GITQUAY_MCP_IPC_FILE` when set, otherwise
/// defaults to `<config_dir>/GitQuay/mcp-ipc.json`.
pub fn resolve_default_mcp_ipc_file() -> Result<PathBuf, AppError> {
    if let Some(override_path) = std::env::var_os(MCP_IPC_FILE_ENV_VAR).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(override_path));
    }
    Ok(ConfigPaths::resolve_default()?.mcp_ipc_file())
}

/// Atomically writes [`McpIpcEndpointInfo`] to `target` with user-private permissions.
pub fn write_mcp_ipc_file_private(
    target: &Path,
    info: &McpIpcEndpointInfo,
) -> Result<PathBuf, AppError> {
    let stage = "mcp.ipc.discovery.write";
    let parent = target.parent().ok_or_else(|| {
        AppError::invalid_input(
            stage,
            format!("MCP discovery path '{}' has no parent directory.", target.display()),
        )
    })?;

    fs::create_dir_all(parent).map_err(|err| {
        AppError::io(
            stage,
            format!(
                "Failed to create MCP discovery directory '{}': {err}",
                parent.display()
            ),
            Some(parent.display().to_string()),
        )
    })?;

    let mut payload = serde_json::to_vec_pretty(info).map_err(|err| {
        AppError::internal(
            stage,
            format!("Failed to serialize MCP IPC discovery metadata: {err}"),
        )
    })?;
    payload.push(b'\n');

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mcp-ipc.json");
    let seq = next_sequence();
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res: io::Result<()> = (|| {
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::io(
            stage,
            format!(
                "Failed to write MCP discovery file '{}': {err}",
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
                "Failed to atomically replace MCP discovery file '{}': {err}",
                target.display()
            ),
            Some(target.display().to_string()),
        ));
    }

    sync_dir(parent)?;
    Ok(target.to_path_buf())
}

/// Reads and validates [`McpIpcEndpointInfo`] from `path`.
pub fn read_mcp_ipc_file(path: &Path) -> Result<McpIpcEndpointInfo, String> {
    let raw = fs::read_to_string(path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            format!("discovery file '{}' not found", path.display())
        } else {
            format!("failed to read discovery file '{}': {err}", path.display())
        }
    })?;

    let info: McpIpcEndpointInfo = serde_json::from_str(&raw)
        .map_err(|err| format!("invalid MCP discovery file '{}': {err}", path.display()))?;

    if info.version != MCP_IPC_SCHEMA_VERSION {
        return Err(format!(
            "unsupported MCP discovery schema version {} (expected {MCP_IPC_SCHEMA_VERSION})",
            info.version
        ));
    }
    if info.port == 0 || info.token.trim().is_empty() || info.host.trim().is_empty() {
        return Err(format!(
            "incomplete MCP discovery file '{}'",
            path.display()
        ));
    }
    Ok(info)
}

/// Removes `path` only if its recorded `instance_id` still matches `expected_instance_id`.
pub fn remove_mcp_ipc_file_if_owned(path: &Path, expected_instance_id: &str) {
    let Ok(info) = read_mcp_ipc_file(path) else {
        return;
    };
    if info.instance_id == expected_instance_id {
        let _ = fs::remove_file(path);
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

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
