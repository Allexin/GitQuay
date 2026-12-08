//! Isolated legacy UDP 50505 compatibility fallback transport for deployed DGS / UE Editor plugins.
//!
//! TODO(remove-2027-12): Remove legacy UDP 50505 fallback transport module.
//!
//! Deployed DGS wire protocol (`docs/SPECIFICATION.md` §2.2):
//! - Heartbeat / discovery (plugin -> client on UDP `50505`):
//!   - Online:  `0xFD` + `"1#<project>#<receive-port>"` + `0x00`
//!   - Offline: `0xFD` + `"0#<project>#<receive-port>"` + `0x00`
//! - Commands (client -> plugin on advertised `<receive-port>`, NUL-terminated UTF-8):
//!   - Metadata query: `"CMD&GET_INFO=<package>\0"`
//!   - Open asset:     `"<package>\0"` (bare package path, fire-and-forget, no ack)
//!   - Diff packages:  `"<old-package>=<new-package>\0"` (two UE package names, fire-and-forget, no ack)
//!     Note: file-based `.uasset`/`.umap` diffs cannot be consumed by deployed DGS and return an
//!     explicit `DiffAssetsResult { opened: false, unsupported: true, .. }` so callers fall back
//!     to `gitquay merge-proxy`.
//! - Metadata replies (plugin -> client on requester UDP port / `50505`):
//!   - `0xFE` + `"<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>"` + `0x00`
//!   - Missing package: empty `<outer-path>`, `<actor-label>`, and `<asset-name>`
//!     (e.g. `0xFE<project>#<requested-package>###\0`), decoded with `error: Some(...)`.
//!
//! This module is intentionally isolated from the primary localhost TCP JSON-RPC 2.0 transport
//! (`server.rs`) so it can be removed cleanly without touching the primary protocol.

// TODO(remove-2027-12): Remove legacy UDP 50505 fallback transport module.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::ue_plugin::protocol::{
    match_keys_overlap, plugin_project_match_keys, target_project_match_keys,
    ConnectedPluginSession, DiffAssetsParams, DiffAssetsResult, ExternalAssetInfo, OpenAssetParams,
    OpenAssetResult, PluginConnectionEvent, PluginConnectionStatus, PluginTransport,
};
use crate::ue_plugin::server::plugin_not_connected_error;

// TODO(remove-2027-12): Remove legacy UDP 50505 constants and wire codecs.
/// Default localhost UDP port for legacy Unreal Editor plugin discovery and replies.
pub const LEGACY_UDP_DEFAULT_PORT: u16 = 50505;

/// Leading marker byte (`0xFD`) for legacy DGS heartbeat / presence datagrams.
pub const LEGACY_UDP_HEARTBEAT_PREFIX: u8 = 0xFD;

/// Leading marker byte (`0xFE`) for legacy DGS metadata reply datagrams.
pub const LEGACY_UDP_METADATA_PREFIX: u8 = 0xFE;

/// Trailing NUL terminator byte (`0x00`) on all legacy UDP frames.
pub const LEGACY_UDP_FRAME_END: u8 = 0x00;

/// Exact outer-path error text emitted by deployed DGS when a queried package is missing or invalid.
pub const LEGACY_UDP_MISSING_OUTER_TEXT: &str = "Package not found or invalid";

/// Exact placeholder text emitted by deployed DGS for missing label/asset fields.
pub const LEGACY_UDP_NO_DATA_TEXT: &str = "no data";

/// Maximum UDP datagram payload size over IPv4.
pub const MAX_LEGACY_UDP_PACKET_BYTES: usize = 65_507;

/// Legacy protocol version identifier reported in `ConnectedPluginSession`.
pub const LEGACY_UDP_PROTOCOL_VERSION: u32 = 0;

/// Default peer inactivity TTL after which a silent legacy UDP peer is considered offline.
pub const DEFAULT_LEGACY_UDP_PEER_TTL: Duration = Duration::from_secs(15);

/// Default timeout awaiting a legacy UDP metadata reply datagram.
pub const DEFAULT_LEGACY_UDP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

const EVENT_CHANNEL_CAPACITY: usize = 64;

static NEXT_LEGACY_SESSION_ID: AtomicU64 = AtomicU64::new(1_000_000);
static NEXT_LEGACY_WAITER_ID: AtomicU64 = AtomicU64::new(1);

/// Decoded legacy UDP heartbeat packet (`0xFD <1|0>#<project>#<receive-port> 0x00`).
// TODO(remove-2027-12): Remove legacy UDP heartbeat type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyUdpHeartbeat {
    pub online: bool,
    pub project: String,
    pub receive_port: u16,
}

/// Decoded deployed DGS metadata reply packet:
/// `0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0`.
// TODO(remove-2027-12): Remove legacy UDP metadata reply type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMetadataReply {
    pub project: String,
    pub info: ExternalAssetInfo,
}

/// Encodes a legacy DGS heartbeat packet (`0xFD <1|0>#<project>#<receive-port> 0x00`).
// TODO(remove-2027-12): Remove legacy UDP heartbeat encoder.
pub fn encode_legacy_heartbeat(heartbeat: &LegacyUdpHeartbeat) -> Result<Vec<u8>, AppError> {
    if heartbeat.project.trim().is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP heartbeat project name must not be empty.",
        ));
    }
    if heartbeat.online && heartbeat.receive_port == 0 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP online heartbeat must advertise a non-zero receive port.",
        ));
    }
    validate_no_framing_bytes(&heartbeat.project, "project")?;
    if heartbeat.project.contains('#') {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP heartbeat project identifier must not contain '#'.",
        ));
    }

    let flag = if heartbeat.online { 1 } else { 0 };
    let body = format!("{flag}#{}#{}", heartbeat.project.trim(), heartbeat.receive_port);
    let mut out = Vec::with_capacity(body.len() + 2);
    out.push(LEGACY_UDP_HEARTBEAT_PREFIX);
    out.extend_from_slice(body.as_bytes());
    out.push(LEGACY_UDP_FRAME_END);
    Ok(out)
}

/// Decodes a legacy DGS heartbeat packet (`0xFD <1|0>#<project>#<receive-port> 0x00`).
// TODO(remove-2027-12): Remove legacy UDP heartbeat decoder.
pub fn decode_legacy_heartbeat(bytes: &[u8]) -> Result<LegacyUdpHeartbeat, AppError> {
    if bytes.len() < 4 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP heartbeat packet is too short.",
        ));
    }
    if bytes[0] != LEGACY_UDP_HEARTBEAT_PREFIX {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!(
                "Legacy UDP heartbeat must start with 0x{:02X} (found 0x{:02X}).",
                LEGACY_UDP_HEARTBEAT_PREFIX, bytes[0]
            ),
        ));
    }
    if bytes[bytes.len() - 1] != LEGACY_UDP_FRAME_END {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP heartbeat must terminate with NUL (0x00).",
        ));
    }

    let inner = &bytes[1..bytes.len() - 1];
    if inner
        .iter()
        .any(|&b| b == LEGACY_UDP_HEARTBEAT_PREFIX || b == LEGACY_UDP_FRAME_END)
    {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP heartbeat contains unexpected interior framing byte.",
        ));
    }

    let body = std::str::from_utf8(inner).map_err(|err| {
        AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!("Legacy UDP heartbeat is not valid UTF-8: {err}"),
        )
    })?;

    let parts: Vec<&str> = body.split('#').collect();
    if parts.len() < 3 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!("Legacy UDP heartbeat must match '<0|1>#<project>#<port>', got '{body}'."),
        ));
    }

    let online = match parts[0].trim() {
        "1" => true,
        "0" => false,
        other => {
            return Err(AppError::invalid_input(
                "ue_plugin.legacy_udp.decode",
                format!("Invalid legacy UDP heartbeat online flag '{other}' (expected '0' or '1')."),
            ))
        }
    };

    let project = parts[1].trim().to_string();
    if project.is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP heartbeat project identifier must not be empty.",
        ));
    }

    let receive_port = parts[2].trim().parse::<u16>().map_err(|err| {
        AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!("Invalid legacy UDP receive port '{}': {err}", parts[2]),
        )
    })?;
    if online && receive_port == 0 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP online heartbeat must advertise a non-zero receive port.",
        ));
    }

    Ok(LegacyUdpHeartbeat {
        online,
        project,
        receive_port,
    })
}

/// Encodes a NUL-terminated legacy UDP request payload (no `0xFD`/`0xFE` prefix).
// TODO(remove-2027-12): Remove legacy UDP command encoder.
pub fn encode_legacy_command(command: &str) -> Result<Vec<u8>, AppError> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP command must not be empty.",
        ));
    }
    validate_no_framing_bytes(trimmed, "command")?;
    if trimmed.len() + 1 > MAX_LEGACY_UDP_PACKET_BYTES {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP command exceeds maximum UDP datagram size.",
        ));
    }
    let mut out = Vec::with_capacity(trimmed.len() + 1);
    out.extend_from_slice(trimmed.as_bytes());
    out.push(LEGACY_UDP_FRAME_END);
    Ok(out)
}

/// Decodes a NUL-terminated legacy UDP request payload.
// TODO(remove-2027-12): Remove legacy UDP command decoder.
pub fn decode_legacy_command(bytes: &[u8]) -> Result<String, AppError> {
    if bytes.len() < 2 || bytes[bytes.len() - 1] != LEGACY_UDP_FRAME_END {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP command must be a non-empty NUL-terminated string.",
        ));
    }
    if bytes[0] == LEGACY_UDP_HEARTBEAT_PREFIX || bytes[0] == LEGACY_UDP_METADATA_PREFIX {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP command must not start with 0xFD or 0xFE.",
        ));
    }
    let inner = &bytes[..bytes.len() - 1];
    if inner.contains(&LEGACY_UDP_FRAME_END) {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP command contains interior NUL byte.",
        ));
    }
    let text = std::str::from_utf8(inner).map_err(|err| {
        AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!("Legacy UDP command is not valid UTF-8: {err}"),
        )
    })?;
    if text.trim().is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP command must not be empty.",
        ));
    }
    Ok(text.to_string())
}

/// Encodes a deployed DGS metadata query: `CMD&GET_INFO=<package>\0`.
// TODO(remove-2027-12): Remove legacy GET_INFO request helper.
pub fn encode_legacy_get_info_request(package_path: &str) -> Result<Vec<u8>, AppError> {
    if package_path.trim().is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.get_external_asset_info",
            "Package path must not be empty.",
        ));
    }
    encode_legacy_command(&format!("CMD&GET_INFO={}", package_path.trim()))
}

/// Encodes a deployed DGS open-asset request: bare NUL-terminated `<package>\0`.
// TODO(remove-2027-12): Remove legacy bare open-asset request helper.
pub fn encode_legacy_open_asset_request(asset_path: &str) -> Result<Vec<u8>, AppError> {
    let trimmed = asset_path.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.open_asset",
            "Asset path must not be empty.",
        ));
    }
    if trimmed.contains('=') || trimmed.to_ascii_uppercase().starts_with("CMD&") {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.open_asset",
            "Legacy UDP bare package path must not contain '=' or start with 'CMD&'.",
        ));
    }
    encode_legacy_command(trimmed)
}

/// Encodes a deployed DGS package-diff request: `<old-package>=<new-package>\0`.
// TODO(remove-2027-12): Remove legacy package-diff request helper.
pub fn encode_legacy_diff_packages_request(
    old_package: &str,
    new_package: &str,
) -> Result<Vec<u8>, AppError> {
    let left = old_package.trim();
    let right = new_package.trim();
    if left.is_empty() || right.is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.diff_assets",
            "Both old and new UE package names are required for legacy UDP diff.",
        ));
    }
    if left.contains('=') || right.contains('=') {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.diff_assets",
            "Legacy UDP package names must not contain '='.",
        ));
    }
    encode_legacy_command(&format!("{left}={right}"))
}

/// Encodes a deployed DGS `0xFE` metadata reply in the exact deployed field order:
/// `0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0`.
// TODO(remove-2027-12): Remove legacy metadata reply encoder.
pub fn encode_legacy_metadata_reply(reply: &LegacyMetadataReply) -> Result<Vec<u8>, AppError> {
    if reply.project.trim().is_empty() || reply.info.package_path.trim().is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            "Legacy UDP metadata reply requires non-empty project and packagePath.",
        ));
    }

    let body = if reply.info.error.is_some() {
        // Exact deployed DGS missing-package format:
        // 0xFE<project>#<package>#Package not found or invalid#no data#no data\0
        format!(
            "{}#{}#{LEGACY_UDP_MISSING_OUTER_TEXT}#{LEGACY_UDP_NO_DATA_TEXT}#{LEGACY_UDP_NO_DATA_TEXT}",
            reply.project.trim(),
            reply.info.package_path.trim()
        )
    } else {
        format!(
            "{}#{}#{}#{}#{}",
            reply.project.trim(),
            reply.info.package_path.trim(),
            reply.info.outer_map.as_deref().unwrap_or(""),
            reply.info.actor_label.as_deref().unwrap_or(""),
            reply.info.asset_class.as_deref().unwrap_or(""),
        )
    };
    validate_no_framing_bytes(&body, "metadata reply")?;
    let mut out = Vec::with_capacity(body.len() + 2);
    out.push(LEGACY_UDP_METADATA_PREFIX);
    out.extend_from_slice(body.as_bytes());
    out.push(LEGACY_UDP_FRAME_END);
    Ok(out)
}

/// Decodes a deployed DGS `0xFE` metadata reply:
/// `0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0`.
///
/// Recognizes deployed missing-package replies (empty `<outer-path>`, `<actor-label>`, and
/// `<asset-name>`, or missing trailing fields) and surfaces them as `ExternalAssetInfo { error: Some(...) }`.
// TODO(remove-2027-12): Remove legacy metadata reply decoder.
pub fn decode_legacy_metadata_reply(bytes: &[u8]) -> Result<LegacyMetadataReply, AppError> {
    if bytes.len() < 4 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP metadata reply packet is too short.",
        ));
    }
    if bytes[0] != LEGACY_UDP_METADATA_PREFIX {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!(
                "Legacy UDP metadata reply must start with 0x{:02X} (found 0x{:02X}).",
                LEGACY_UDP_METADATA_PREFIX, bytes[0]
            ),
        ));
    }
    if bytes[bytes.len() - 1] != LEGACY_UDP_FRAME_END {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP metadata reply must terminate with NUL (0x00).",
        ));
    }

    let inner = &bytes[1..bytes.len() - 1];
    if inner.contains(&LEGACY_UDP_FRAME_END) {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP metadata reply contains interior NUL byte.",
        ));
    }
    let body = std::str::from_utf8(inner).map_err(|err| {
        AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!("Legacy UDP metadata reply is not valid UTF-8: {err}"),
        )
    })?;

    let parts: Vec<&str> = body.split('#').collect();
    if parts.len() < 2 {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            format!(
                "Legacy UDP metadata reply must match '<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>', got '{body}'."
            ),
        ));
    }

    let project = parts[0].trim().to_string();
    let package_path = parts[1].trim().to_string();
    if project.is_empty() || package_path.is_empty() {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.decode",
            "Legacy UDP metadata reply requires non-empty project and requested package.",
        ));
    }

    let raw_outer = parts.get(2).and_then(|s| non_empty_opt(s));
    let raw_label = parts.get(3).and_then(|s| non_empty_opt(s));
    let raw_asset = parts.get(4).and_then(|s| non_empty_opt(s));

    // Exact deployed DGS missing-package response:
    // `0xFE<project>#<package>#Package not found or invalid#no data#no data\0`
    // (also tolerate empty fields `###` or `NOT_FOUND` / `NONE` sentinels).
    let is_deployed_missing_outer = raw_outer
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case(LEGACY_UDP_MISSING_OUTER_TEXT));
    let label_is_no_data = raw_label
        .as_deref()
        .is_none_or(|v| v.eq_ignore_ascii_case(LEGACY_UDP_NO_DATA_TEXT));
    let asset_is_no_data = raw_asset
        .as_deref()
        .is_none_or(|v| v.eq_ignore_ascii_case(LEGACY_UDP_NO_DATA_TEXT));
    let is_missing_sentinel = is_deployed_missing_outer
        || (label_is_no_data
            && asset_is_no_data
            && raw_outer.as_deref().is_none_or(|v| {
                v.eq_ignore_ascii_case(LEGACY_UDP_NO_DATA_TEXT)
                    || v.eq_ignore_ascii_case("NOT_FOUND")
                    || v.eq_ignore_ascii_case("NONE")
            }));

    let info = if is_missing_sentinel {
        let err_msg = if is_deployed_missing_outer {
            LEGACY_UDP_MISSING_OUTER_TEXT.to_string()
        } else {
            format!("Asset not found in Unreal Editor: {package_path}")
        };
        ExternalAssetInfo {
            package_path,
            actor_label: None,
            asset_class: None,
            outer_map: None,
            error: Some(err_msg),
        }
    } else {
        let strip_no_data = |opt: Option<String>| {
            opt.filter(|v| !v.eq_ignore_ascii_case(LEGACY_UDP_NO_DATA_TEXT))
        };
        ExternalAssetInfo {
            package_path,
            actor_label: strip_no_data(raw_label),
            asset_class: strip_no_data(raw_asset),
            outer_map: strip_no_data(raw_outer),
            error: None,
        }
    };

    Ok(LegacyMetadataReply { project, info })
}

/// Returns `true` if `raw` looks like a UE logical package path (e.g. `/Game/...`, `/Temp/...`)
/// rather than an OS filesystem `.uasset`/`.umap` path.
pub fn is_ue_package_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') || trimmed.contains('\\') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(".uasset") || lower.ends_with(".umap") {
        return false;
    }
    // Reject real filesystem paths on Unix that exist on disk.
    !Path::new(trimmed).exists()
}

fn validate_no_framing_bytes(value: &str, label: &str) -> Result<(), AppError> {
    if value.as_bytes().iter().any(|&b| {
        b == LEGACY_UDP_HEARTBEAT_PREFIX
            || b == LEGACY_UDP_METADATA_PREFIX
            || b == LEGACY_UDP_FRAME_END
    }) {
        return Err(AppError::invalid_input(
            "ue_plugin.legacy_udp.encode",
            format!(
                "Legacy UDP {label} contains reserved framing byte (0xFD, 0xFE, or 0x00)."
            ),
        ));
    }
    Ok(())
}

/// Configuration for [`LegacyUdpFallbackServer`].
// TODO(remove-2027-12): Remove legacy UDP fallback configuration.
#[derive(Debug, Clone)]
pub struct LegacyUdpConfig {
    /// Preferred localhost UDP port (`50505` by default; `0` for ephemeral port in tests).
    pub preferred_port: u16,
    /// Fall back to an ephemeral localhost UDP port if `preferred_port` is already in use.
    pub fallback_to_ephemeral: bool,
    /// Peer expiry duration when no heartbeats are received.
    pub peer_ttl: Duration,
    /// Timeout waiting for a metadata reply datagram from a legacy peer.
    pub request_timeout: Duration,
    /// When `true`, sends outgoing legacy commands (`CMD&GET_INFO`, open, diff) from a distinct
    /// ephemeral localhost UDP socket while receiving `0xFD` heartbeats and `0xFE` replies on the
    /// fixed listener socket (matching deployed DGS behavior where replies always go to port 50505).
    pub separate_request_socket: bool,
}

impl Default for LegacyUdpConfig {
    fn default() -> Self {
        Self {
            preferred_port: LEGACY_UDP_DEFAULT_PORT,
            fallback_to_ephemeral: true,
            peer_ttl: DEFAULT_LEGACY_UDP_PEER_TTL,
            request_timeout: DEFAULT_LEGACY_UDP_REQUEST_TIMEOUT,
            separate_request_socket: false,
        }
    }
}

impl LegacyUdpConfig {
    /// Returns a test-friendly configuration bound to an ephemeral UDP port.
    pub fn ephemeral() -> Self {
        Self {
            preferred_port: 0,
            fallback_to_ephemeral: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
struct LegacyPeerEntry {
    /// Source address that sent the `0xFD` heartbeat.
    heartbeat_addr: SocketAddr,
    /// Advertised `<receive-port>` address where commands (`CMD&GET_INFO=...`, bare opens, diffs) are sent.
    receive_addr: SocketAddr,
    info: ConnectedPluginSession,
    match_keys: Vec<String>,
    project_name_lower: String,
    last_seen: Instant,
}

struct PendingInfoWaiter {
    id: u64,
    peer_ip: IpAddr,
    receive_port: u16,
    heartbeat_port: u16,
    project_name_lower: String,
    exact_package_key: String,
    tx: oneshot::Sender<ExternalAssetInfo>,
}

struct LegacyUdpShared {
    peers: RwLock<HashMap<u64, LegacyPeerEntry>>,
    pending_info: Mutex<Vec<PendingInfoWaiter>>,
    events_tx: broadcast::Sender<PluginConnectionEvent>,
    config: LegacyUdpConfig,
}

impl LegacyUdpShared {
    fn upsert_peer(&self, sender_addr: SocketAddr, hb: &LegacyUdpHeartbeat) {
        let receive_addr = SocketAddr::new(sender_addr.ip(), hb.receive_port);
        let project_name = extract_project_name(&hb.project);
        let project_name_lower = project_name.to_ascii_lowercase();
        let match_keys = plugin_project_match_keys(&hb.project);
        let now = Instant::now();
        let mut peers = self.peers.write().unwrap();

        if let Some(existing) = peers
            .values_mut()
            .find(|p| p.receive_addr == receive_addr && p.project_name_lower == project_name_lower)
        {
            existing.heartbeat_addr = sender_addr;
            existing.last_seen = now;
            existing.info.project_name = project_name;
            existing.info.project_path = hb.project.clone();
            existing.match_keys = match_keys;
            return;
        }

        let session_id = NEXT_LEGACY_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let info = ConnectedPluginSession {
            session_id,
            transport: PluginTransport::LegacyUdp,
            protocol_version: LEGACY_UDP_PROTOCOL_VERSION,
            project_name,
            project_path: hb.project.clone(),
            ue_version: String::new(),
            pid: 0,
            plugin_version: None,
        };
        peers.insert(
            session_id,
            LegacyPeerEntry {
                heartbeat_addr: sender_addr,
                receive_addr,
                info: info.clone(),
                match_keys,
                project_name_lower,
                last_seen: now,
            },
        );
        let _ = self
            .events_tx
            .send(PluginConnectionEvent::Connected { session: info });
    }

    fn remove_peer_offline(&self, sender_addr: SocketAddr, hb: &LegacyUdpHeartbeat, reason: &str) {
        let project_name_lower = extract_project_name(&hb.project).to_ascii_lowercase();
        let removed: Vec<LegacyPeerEntry> = {
            let mut peers = self.peers.write().unwrap();
            let ids: Vec<u64> = peers
                .iter()
                .filter(|(_, p)| {
                    p.receive_addr.ip() == sender_addr.ip()
                        && p.project_name_lower == project_name_lower
                        && (hb.receive_port == 0 || p.receive_addr.port() == hb.receive_port)
                })
                .map(|(&id, _)| id)
                .collect();
            ids.into_iter().filter_map(|id| peers.remove(&id)).collect()
        };
        for peer in removed {
            let _ = self.events_tx.send(PluginConnectionEvent::Disconnected {
                session_id: peer.info.session_id,
                transport: PluginTransport::LegacyUdp,
                project_name: peer.info.project_name,
                project_path: peer.info.project_path,
                reason: reason.to_string(),
            });
        }
    }

    fn prune_expired_peers(&self) {
        let ttl = self.config.peer_ttl;
        let now = Instant::now();
        let expired: Vec<LegacyPeerEntry> = {
            let mut peers = self.peers.write().unwrap();
            let ids: Vec<u64> = peers
                .iter()
                .filter(|(_, p)| now.duration_since(p.last_seen) > ttl)
                .map(|(&id, _)| id)
                .collect();
            ids.into_iter().filter_map(|id| peers.remove(&id)).collect()
        };
        for peer in expired {
            let _ = self.events_tx.send(PluginConnectionEvent::Disconnected {
                session_id: peer.info.session_id,
                transport: PluginTransport::LegacyUdp,
                project_name: peer.info.project_name,
                project_path: peer.info.project_path,
                reason: "legacy UDP peer heartbeat expired".to_string(),
            });
        }
    }

    fn find_peer_for_project(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
    ) -> Option<LegacyPeerEntry> {
        self.prune_expired_peers();
        let target_keys = target_project_match_keys(project_path, project_file);
        let expected_name_lower = expected_project_name_lower(project_path, project_file);

        let peers = self.peers.read().unwrap();
        if let Some(exact) = peers
            .values()
            .filter(|peer| match_keys_overlap(&peer.match_keys, &target_keys))
            .max_by_key(|peer| peer.last_seen)
        {
            return Some(exact.clone());
        }

        expected_name_lower.and_then(|name_lower| {
            peers
                .values()
                .filter(|peer| peer.project_name_lower == name_lower)
                .max_by_key(|peer| peer.last_seen)
                .cloned()
        })
    }

    fn list_sessions(&self) -> Vec<ConnectedPluginSession> {
        self.prune_expired_peers();
        let peers = self.peers.read().unwrap();
        let mut out: Vec<ConnectedPluginSession> =
            peers.values().map(|p| p.info.clone()).collect();
        out.sort_by_key(|s| s.session_id);
        out
    }

    /// Strictly correlates an incoming `0xFE` metadata reply by:
    /// 1. Sender peer IP + known peer port (`receive_port` or `heartbeat_port`)
    /// 2. Exact project identity (`reply.project`)
    /// 3. Exact requested package identity (`reply.info.package_path`)
    ///
    /// Unmatched or late packets are silently ignored and never satisfy unrelated waiters.
    fn deliver_asset_info(&self, sender_addr: SocketAddr, reply: LegacyMetadataReply) {
        let reply_project_lower = extract_project_name(&reply.project).to_ascii_lowercase();
        let reply_package_key = normalize_package_key(&reply.info.package_path);
        let mut waiters = self.pending_info.lock().unwrap();
        let idx = waiters.iter().position(|w| {
            sender_addr.ip() == w.peer_ip
                && (sender_addr.port() == w.receive_port || sender_addr.port() == w.heartbeat_port)
                && reply_project_lower == w.project_name_lower
                && reply_package_key == w.exact_package_key
        });
        if let Some(pos) = idx {
            let waiter = waiters.remove(pos);
            let _ = waiter.tx.send(reply.info);
        }
    }
}

/// Isolated localhost UDP 50505 fallback transport listener & client dispatcher.
// TODO(remove-2027-12): Remove legacy UDP 50505 fallback server.
pub struct LegacyUdpFallbackServer {
    local_addr: SocketAddr,
    socket: Arc<UdpSocket>,
    request_socket: Option<Arc<UdpSocket>>,
    shared: Arc<LegacyUdpShared>,
    shutdown_tx: watch::Sender<bool>,
    recv_task: Mutex<Option<JoinHandle<()>>>,
}

impl LegacyUdpFallbackServer {
    /// Starts the isolated legacy UDP 50505 fallback listener on `127.0.0.1`.
    pub async fn start(config: LegacyUdpConfig) -> Result<Self, AppError> {
        let socket =
            bind_loopback_udp(config.preferred_port, config.fallback_to_ephemeral).await?;
        let local_addr = socket.local_addr().map_err(|err| {
            AppError::platform(
                "ue_plugin.legacy_udp.bind",
                format!("Failed to inspect bound legacy UDP socket address: {err}"),
            )
        })?;
        let request_socket = if config.separate_request_socket {
            Some(Arc::new(bind_loopback_udp(0, true).await?))
        } else {
            None
        };
        let socket = Arc::new(socket);
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let shared = Arc::new(LegacyUdpShared {
            peers: RwLock::new(HashMap::new()),
            pending_info: Mutex::new(Vec::new()),
            events_tx,
            config,
        });
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let recv_socket = Arc::clone(&socket);
        let recv_shared = Arc::clone(&shared);
        let recv_task = tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_LEGACY_UDP_PACKET_BYTES];
            let reap_interval = (recv_shared.config.peer_ttl / 2)
                .max(Duration::from_millis(25))
                .min(Duration::from_secs(2));
            let mut reaper = tokio::time::interval(reap_interval);

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = reaper.tick() => {
                        recv_shared.prune_expired_peers();
                    }
                    recv = recv_socket.recv_from(&mut buf) => {
                        let Ok((len, peer_addr)) = recv else {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                            continue;
                        };
                        handle_incoming_legacy_datagram(&recv_shared, peer_addr, &buf[..len]);
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            socket,
            request_socket,
            shared,
            shutdown_tx,
            recv_task: Mutex::new(Some(recv_task)),
        })
    }

    fn outbound_socket(&self) -> &UdpSocket {
        self.request_socket
            .as_deref()
            .unwrap_or(self.socket.as_ref())
    }

    /// Returns the local address used to send outbound legacy UDP requests (distinct from
    /// [`Self::local_addr`] when `separate_request_socket` is enabled).
    pub fn request_local_addr(&self) -> SocketAddr {
        self.outbound_socket()
            .local_addr()
            .unwrap_or(self.local_addr)
    }

    /// Returns the bound localhost UDP socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the bound UDP port.
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    /// Subscribes to legacy peer connect/disconnect lifecycle events.
    pub fn subscribe_events(&self) -> broadcast::Receiver<PluginConnectionEvent> {
        self.shared.events_tx.subscribe()
    }

    /// Lists all active non-expired legacy UDP plugin sessions.
    pub fn list_sessions(&self) -> Vec<ConnectedPluginSession> {
        self.shared.list_sessions()
    }

    /// Returns connection status for a specific Unreal project over the legacy UDP transport.
    pub fn connection_status_for_project(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
    ) -> PluginConnectionStatus {
        match self.shared.find_peer_for_project(project_path, project_file) {
            Some(peer) => PluginConnectionStatus::connected(peer.info),
            None => PluginConnectionStatus::disconnected(),
        }
    }

    /// Queries external asset metadata over the legacy UDP fallback transport by sending
    /// `CMD&GET_INFO=<package>\0` to the peer's advertised `<receive-port>` and strictly
    /// correlating `0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0` replies.
    pub async fn get_external_asset_info(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        paths: Vec<String>,
    ) -> Result<Vec<ExternalAssetInfo>, AppError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let peer = self
            .shared
            .find_peer_for_project(project_path, project_file)
            .ok_or_else(|| {
                plugin_not_connected_error("ue_plugin.legacy_udp.get_external_asset_info")
            })?;

        let mut results = Vec::with_capacity(paths.len());
        for path in paths {
            let encoded = encode_legacy_get_info_request(&path)?;
            let waiter_id = NEXT_LEGACY_WAITER_ID.fetch_add(1, Ordering::Relaxed);
            let exact_package_key = normalize_package_key(&path);
            let (tx, rx) = oneshot::channel();
            self.shared.pending_info.lock().unwrap().push(PendingInfoWaiter {
                id: waiter_id,
                peer_ip: peer.receive_addr.ip(),
                receive_port: peer.receive_addr.port(),
                heartbeat_port: peer.heartbeat_addr.port(),
                project_name_lower: peer.project_name_lower.clone(),
                exact_package_key,
                tx,
            });

            if let Err(err) = self.outbound_socket().send_to(&encoded, peer.receive_addr).await {
                self.shared
                    .pending_info
                    .lock()
                    .unwrap()
                    .retain(|w| w.id != waiter_id);
                return Err(AppError::new(
                    ErrorCategory::Network,
                    "ue_plugin.legacy_udp.get_external_asset_info",
                    "Legacy UDP Send Failed",
                    format!(
                        "Failed to send legacy CMD&GET_INFO datagram to {}: {err}",
                        peer.receive_addr
                    ),
                    TechnicalDetails::new(),
                    vec![RecoveryAction::Retry],
                    true,
                ));
            }

            match tokio::time::timeout(self.shared.config.request_timeout, rx).await {
                Ok(Ok(info)) => results.push(info),
                Ok(Err(_)) => {
                    return Err(AppError::new(
                        ErrorCategory::Network,
                        "ue_plugin.legacy_udp.get_external_asset_info",
                        "Legacy UDP Transport Closed",
                        "Legacy UDP transport stopped while awaiting metadata reply.",
                        TechnicalDetails::new(),
                        vec![RecoveryAction::Retry],
                        true,
                    ));
                }
                Err(_) => {
                    self.shared
                        .pending_info
                        .lock()
                        .unwrap()
                        .retain(|w| w.id != waiter_id);
                    return Err(AppError::new(
                        ErrorCategory::Network,
                        "ue_plugin.legacy_udp.get_external_asset_info",
                        "Legacy UDP Request Timed Out",
                        format!(
                            "Timed out after {}ms waiting for 0xFE metadata reply for '{path}'.",
                            self.shared.config.request_timeout.as_millis()
                        ),
                        TechnicalDetails::new(),
                        vec![RecoveryAction::Retry],
                        true,
                    ));
                }
            }
        }

        Ok(results)
    }

    /// Sends a deployed DGS bare NUL-terminated package path (`<package>\0`) to open an asset
    /// (fire-and-forget; deployed DGS sends no action acknowledgement).
    pub async fn open_asset(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: OpenAssetParams,
    ) -> Result<OpenAssetResult, AppError> {
        let encoded = encode_legacy_open_asset_request(&params.asset_path)?;
        let peer = self
            .shared
            .find_peer_for_project(project_path, project_file)
            .ok_or_else(|| plugin_not_connected_error("ue_plugin.legacy_udp.open_asset"))?;

        self.outbound_socket()
            .send_to(&encoded, peer.receive_addr)
            .await
            .map_err(|err| {
                AppError::new(
                    ErrorCategory::Network,
                    "ue_plugin.legacy_udp.open_asset",
                    "Legacy UDP Send Failed",
                    format!(
                        "Failed to send legacy open-asset datagram to {}: {err}",
                        peer.receive_addr
                    ),
                    TechnicalDetails::new(),
                    vec![RecoveryAction::Retry],
                    true,
                )
            })?;

        Ok(OpenAssetResult {
            opened: true,
            error: None,
        })
    }

    /// Handles `diffAssets` over the deployed legacy UDP transport.
    ///
    /// - When both `old_file_path` and `new_file_path` are UE package names (e.g. `/Temp/A`,
    ///   `/Game/B`), sends `<old-package>=<new-package>\0` (fire-and-forget; deployed DGS sends no ack).
    /// - When given filesystem `.uasset`/`.umap` file paths (which deployed DGS cannot consume),
    ///   does not send an invalid packet and returns an explicit unsupported result
    ///   (`DiffAssetsResult { opened: false, unsupported: true, .. }`) so the caller can fall back
    ///   to `gitquay merge-proxy`.
    pub async fn diff_assets(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: DiffAssetsParams,
    ) -> Result<DiffAssetsResult, AppError> {
        if params.old_file_path.trim().is_empty() || params.new_file_path.trim().is_empty() {
            return Err(AppError::invalid_input(
                "ue_plugin.legacy_udp.diff_assets",
                "Both oldFilePath and newFilePath are required for diffAssets.",
            ));
        }

        let peer = self
            .shared
            .find_peer_for_project(project_path, project_file)
            .ok_or_else(|| plugin_not_connected_error("ue_plugin.legacy_udp.diff_assets"))?;

        if !is_ue_package_path(&params.old_file_path) || !is_ue_package_path(&params.new_file_path) {
            return Ok(DiffAssetsResult {
                opened: false,
                unsupported: true,
                error: Some(
                    "Legacy UDP 50505 editor plugin only supports UE package-name diffs (<pkgA>=<pkgB>) and cannot open file-based diffs; fall back to gitquay merge-proxy."
                        .to_string(),
                ),
            });
        }

        let encoded =
            encode_legacy_diff_packages_request(&params.old_file_path, &params.new_file_path)?;
        self.outbound_socket()
            .send_to(&encoded, peer.receive_addr)
            .await
            .map_err(|err| {
                AppError::new(
                    ErrorCategory::Network,
                    "ue_plugin.legacy_udp.diff_assets",
                    "Legacy UDP Send Failed",
                    format!(
                        "Failed to send legacy package-diff datagram to {}: {err}",
                        peer.receive_addr
                    ),
                    TechnicalDetails::new(),
                    vec![RecoveryAction::Retry],
                    true,
                )
            })?;

        Ok(DiffAssetsResult {
            opened: true,
            unsupported: false,
            error: None,
        })
    }

    /// Shuts down the legacy UDP fallback listener.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let task = self.recv_task.lock().unwrap().take();
        if let Some(handle) = task {
            let _ = handle.await;
        }
    }
}

impl Drop for LegacyUdpFallbackServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.recv_task.lock().unwrap().take() {
            handle.abort();
        }
    }
}

async fn bind_loopback_udp(
    preferred_port: u16,
    fallback_to_ephemeral: bool,
) -> Result<UdpSocket, AppError> {
    let preferred = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, preferred_port));
    match UdpSocket::bind(preferred).await {
        Ok(sock) => Ok(sock),
        Err(err)
            if preferred_port != 0
                && fallback_to_ephemeral
                && err.kind() == ErrorKind::AddrInUse =>
        {
            let ephemeral = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            UdpSocket::bind(ephemeral).await.map_err(|ephem_err| {
                AppError::platform(
                    "ue_plugin.legacy_udp.bind",
                    format!(
                        "Failed to bind legacy UDP fallback on port {preferred_port} ({err}) and ephemeral fallback failed ({ephem_err})."
                    ),
                )
            })
        }
        Err(err) => Err(AppError::platform(
            "ue_plugin.legacy_udp.bind",
            format!("Failed to bind legacy UDP fallback on {preferred}: {err}"),
        )),
    }
}

fn handle_incoming_legacy_datagram(shared: &LegacyUdpShared, peer_addr: SocketAddr, data: &[u8]) {
    let Some(&first) = data.first() else {
        return;
    };
    match first {
        LEGACY_UDP_HEARTBEAT_PREFIX => {
            if let Ok(hb) = decode_legacy_heartbeat(data) {
                if hb.online {
                    shared.upsert_peer(peer_addr, &hb);
                } else {
                    shared.remove_peer_offline(peer_addr, &hb, "legacy UDP peer went offline");
                }
            }
        }
        LEGACY_UDP_METADATA_PREFIX => {
            if let Ok(reply) = decode_legacy_metadata_reply(data) {
                shared.deliver_asset_info(peer_addr, reply);
            }
        }
        _ => {}
    }
}

fn extract_project_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.to_ascii_lowercase().ends_with(".uproject") {
        if let Some(stem) = Path::new(trimmed).file_stem().and_then(|s| s.to_str()) {
            if !stem.trim().is_empty() {
                return stem.trim().to_string();
            }
        }
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        if let Some(name) = Path::new(trimmed).file_name().and_then(|s| s.to_str()) {
            if !name.trim().is_empty() {
                return name.trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn expected_project_name_lower(project_path: &Path, project_file: Option<&Path>) -> Option<String> {
    if let Some(stem) = project_file
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(stem.to_ascii_lowercase());
    }
    project_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn normalize_package_key(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    if let Some(pos) = s.to_ascii_lowercase().find("content/") {
        if !s.starts_with('/') {
            s = format!("/Game/{}", &s[pos + "content/".len()..]);
        }
    }
    for ext in [".uasset", ".umap"] {
        if s.to_ascii_lowercase().ends_with(ext) {
            s.truncate(s.len() - ext.len());
            break;
        }
    }
    s.to_ascii_lowercase()
}

fn non_empty_opt(s: &str) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
