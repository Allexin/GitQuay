//! `GitQuayEditorPlugin` IPC server, isolated legacy UDP 50505 fallback, and plugin installer.
//!
//! Specification: `docs/SPECIFICATION.md` §2.2 & §7.
//!
//! Architecture:
//! - Primary transport (`server.rs`): localhost TCP newline-delimited JSON-RPC 2.0 on
//!   `127.0.0.1:50515` (with ephemeral port fallback), endpoint metadata atomically persisted
//!   to `<AppData>/GitQuay/ipc.json` and cleaned up on shutdown.
//! - Isolated legacy fallback (`legacy_udp.rs`, tagged `TODO(remove-2027-12)`): UDP `50505`
//!   (`0xFD`/`0xFE`/`0x00` framing) used only when no primary TCP session is connected for a
//!   project.
//! - Plugin templates & installer (`installer.rs`): bundled UE C++ `GitQuayEditorPlugin`
//!   files and atomic one-click install/update/status detection integrated into `UnrealAdapter`.

pub mod installer;
// TODO(remove-2027-12): Remove isolated legacy UDP 50505 fallback transport module.
pub mod legacy_udp;
pub mod protocol;
pub mod server;

#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::Path;

use tokio::sync::broadcast;

use crate::config::ConfigPaths;
use crate::error::AppError;

pub use installer::{
    detect_plugin_status, find_legacy_dgs_plugin_dir, install_or_update_plugin_in_dir,
    install_or_update_plugin_in_dir_with_options, plugin_install_dir, BundledTemplateFile,
    LegacyPluginMigrationMode, PluginInstallInfo, PluginInstallOptions, PluginInstallResult,
    PluginInstallStatus, BUNDLED_PLUGIN_TEMPLATES, BUNDLED_PLUGIN_VERSION,
    BUNDLED_PLUGIN_VERSION_NAME, LEGACY_DGS_PLUGIN_NAME, PLUGIN_MANIFEST_FILENAME, UE_PLUGIN_NAME,
};
// TODO(remove-2027-12): Remove legacy UDP 50505 re-exports.
pub use legacy_udp::{
    decode_legacy_command, decode_legacy_heartbeat, decode_legacy_metadata_reply,
    encode_legacy_command, encode_legacy_diff_packages_request, encode_legacy_get_info_request,
    encode_legacy_heartbeat, encode_legacy_metadata_reply, encode_legacy_open_asset_request,
    is_ue_package_path, LegacyMetadataReply, LegacyUdpConfig, LegacyUdpFallbackServer,
    LegacyUdpHeartbeat, DEFAULT_LEGACY_UDP_PEER_TTL, DEFAULT_LEGACY_UDP_REQUEST_TIMEOUT,
    LEGACY_UDP_DEFAULT_PORT, LEGACY_UDP_FRAME_END, LEGACY_UDP_HEARTBEAT_PREFIX,
    LEGACY_UDP_METADATA_PREFIX, LEGACY_UDP_MISSING_OUTER_TEXT, LEGACY_UDP_NO_DATA_TEXT,
};
pub use protocol::{
    ConnectedPluginSession, DiffAssetsParams, DiffAssetsResult, ExternalAssetInfo,
    GetExternalAssetInfoParams, IpcEndpointInfo, OpenAssetParams, OpenAssetResult,
    PluginConnectionEvent, PluginConnectionStatus, PluginHelloParams, PluginHelloResult,
    PluginTransport, PongResult, DEFAULT_UE_PLUGIN_TCP_PORT, IPC_ENDPOINT_SCHEMA_VERSION,
    METHOD_DIFF_ASSETS, METHOD_GET_EXTERNAL_ASSET_INFO, METHOD_HELLO, METHOD_OPEN_ASSET,
    METHOD_PING, METHOD_PONG, UE_PLUGIN_PROTOCOL_VERSION,
};
pub use server::{
    UePluginServerConfig, UePluginTcpServer, DEFAULT_HELLO_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL,
    DEFAULT_PONG_TIMEOUT, DEFAULT_RPC_REQUEST_TIMEOUT,
};

/// Configuration for [`UePluginService`] combining the primary TCP JSON-RPC server and
/// optional isolated legacy UDP 50505 fallback.
#[derive(Debug, Clone)]
pub struct UePluginServiceConfig {
    /// Primary localhost TCP JSON-RPC 2.0 server configuration.
    pub tcp: UePluginServerConfig,
    // TODO(remove-2027-12): Remove optional legacy UDP 50505 fallback configuration.
    /// Optional isolated legacy UDP 50505 fallback configuration (`None` disables UDP fallback).
    pub legacy_udp: Option<LegacyUdpConfig>,
}

impl Default for UePluginServiceConfig {
    fn default() -> Self {
        Self {
            tcp: UePluginServerConfig::default(),
            // TODO(remove-2027-12): Remove legacy UDP default startup.
            legacy_udp: Some(LegacyUdpConfig::default()),
        }
    }
}

impl UePluginServiceConfig {
    /// Returns the production configuration targeting `paths.ipc_file()` with default TCP `50515`
    /// and isolated legacy UDP `50505` fallback.
    pub fn for_config_paths(paths: &ConfigPaths) -> Self {
        Self {
            tcp: UePluginServerConfig::for_config_paths(paths),
            // TODO(remove-2027-12): Remove legacy UDP default startup.
            legacy_udp: Some(LegacyUdpConfig::default()),
        }
    }

    /// Resolves OS-default [`ConfigPaths`] and returns the corresponding service configuration.
    pub fn from_default_paths() -> Result<Self, AppError> {
        let paths = ConfigPaths::resolve_default()?;
        Ok(Self::for_config_paths(&paths))
    }

    /// Test-friendly ephemeral configuration with TCP on port 0 and optional ephemeral UDP fallback.
    pub fn ephemeral(enable_legacy_udp: bool) -> Self {
        Self {
            tcp: UePluginServerConfig::ephemeral(),
            // TODO(remove-2027-12): Remove legacy UDP option from ephemeral test config.
            legacy_udp: enable_legacy_udp.then(LegacyUdpConfig::ephemeral),
        }
    }
}

/// High-level Unreal Editor plugin IPC coordinator used by `UnrealAdapter`, UI commands, and MCP.
///
/// Always prefers an active primary TCP JSON-RPC 2.0 session for a project, falling back to the
/// isolated legacy UDP 50505 listener only when no TCP session is connected.
pub struct UePluginService {
    tcp: UePluginTcpServer,
    // TODO(remove-2027-12): Remove isolated legacy UDP 50505 fallback field.
    legacy_udp: Option<LegacyUdpFallbackServer>,
}

impl UePluginService {
    /// Starts the primary TCP JSON-RPC 2.0 server and (if enabled) the isolated legacy UDP fallback.
    pub async fn start(mut config: UePluginServiceConfig) -> Result<Self, AppError> {
        // TODO(remove-2027-12): Remove legacy UDP fallback initialization.
        let legacy_udp = match config.legacy_udp.take() {
            Some(udp_cfg) => Some(LegacyUdpFallbackServer::start(udp_cfg).await?),
            None => None,
        };

        if let Some(udp) = &legacy_udp {
            config.tcp.legacy_udp_port = Some(udp.port());
        }

        let tcp = match UePluginTcpServer::start(config.tcp).await {
            Ok(server) => server,
            Err(err) => {
                if let Some(udp) = legacy_udp {
                    udp.shutdown().await;
                }
                return Err(err);
            }
        };

        Ok(Self { tcp, legacy_udp })
    }

    /// Returns a reference to the primary localhost TCP JSON-RPC 2.0 server.
    pub fn tcp_server(&self) -> &UePluginTcpServer {
        &self.tcp
    }

    /// Returns a reference to the isolated legacy UDP 50505 fallback server, if enabled.
    // TODO(remove-2027-12): Remove legacy UDP accessor.
    pub fn legacy_udp_server(&self) -> Option<&LegacyUdpFallbackServer> {
        self.legacy_udp.as_ref()
    }

    /// Returns the bound localhost TCP address (`127.0.0.1:<port>`).
    pub fn tcp_local_addr(&self) -> SocketAddr {
        self.tcp.local_addr()
    }

    /// Returns the bound localhost TCP port.
    pub fn tcp_port(&self) -> u16 {
        self.tcp.port()
    }

    /// Returns the bound localhost legacy UDP port, if enabled.
    // TODO(remove-2027-12): Remove legacy UDP port accessor.
    pub fn legacy_udp_port(&self) -> Option<u16> {
        self.legacy_udp.as_ref().map(LegacyUdpFallbackServer::port)
    }

    /// Returns the endpoint metadata written to `ipc.json`.
    pub fn endpoint_info(&self) -> &IpcEndpointInfo {
        self.tcp.endpoint_info()
    }

    /// Subscribes to primary TCP session lifecycle events.
    pub fn subscribe_tcp_events(&self) -> broadcast::Receiver<PluginConnectionEvent> {
        self.tcp.subscribe_events()
    }

    /// Subscribes to isolated legacy UDP session lifecycle events, if enabled.
    // TODO(remove-2027-12): Remove legacy UDP event subscription helper.
    pub fn subscribe_legacy_udp_events(&self) -> Option<broadcast::Receiver<PluginConnectionEvent>> {
        self.legacy_udp
            .as_ref()
            .map(LegacyUdpFallbackServer::subscribe_events)
    }

    /// Lists all currently connected editor plugin sessions across TCP (primary) and legacy UDP.
    pub fn list_sessions(&self) -> Vec<ConnectedPluginSession> {
        let mut sessions = self.tcp.list_sessions();
        // TODO(remove-2027-12): Remove legacy UDP session aggregation.
        if let Some(udp) = &self.legacy_udp {
            sessions.extend(udp.list_sessions());
        }
        sessions
    }

    /// Returns the active connection status for a project (preferring primary TCP JSON-RPC 2.0
    /// over legacy UDP 50505).
    pub fn connection_status_for_project(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
    ) -> PluginConnectionStatus {
        let tcp_status = self
            .tcp
            .connection_status_for_project(project_path, project_file);
        if tcp_status.connected {
            return tcp_status;
        }

        // TODO(remove-2027-12): Remove legacy UDP fallback lookup.
        if let Some(udp) = &self.legacy_udp {
            let udp_status = udp.connection_status_for_project(project_path, project_file);
            if udp_status.connected {
                return udp_status;
            }
        }

        PluginConnectionStatus::disconnected()
    }

    /// Queries batched World Partition external asset metadata (`__ExternalActors__` /
    /// `__ExternalObjects__`), routing to TCP JSON-RPC first and falling back to legacy UDP
    /// only when no TCP session is connected for the project.
    pub async fn get_external_asset_info(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        paths: Vec<String>,
    ) -> Result<Vec<ExternalAssetInfo>, AppError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }

        if self
            .tcp
            .connection_status_for_project(project_path, project_file)
            .connected
        {
            return self
                .tcp
                .get_external_asset_info(project_path, project_file, paths)
                .await;
        }

        // TODO(remove-2027-12): Remove legacy UDP fallback routing.
        if let Some(udp) = &self.legacy_udp {
            if udp
                .connection_status_for_project(project_path, project_file)
                .connected
            {
                return udp
                    .get_external_asset_info(project_path, project_file, paths)
                    .await;
            }
        }

        Err(server::plugin_not_connected_error(
            "ue_plugin.get_external_asset_info",
        ))
    }

    /// Opens an asset in the connected Unreal Editor instance (TCP first, legacy UDP fallback).
    pub async fn open_asset(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: OpenAssetParams,
    ) -> Result<OpenAssetResult, AppError> {
        if self
            .tcp
            .connection_status_for_project(project_path, project_file)
            .connected
        {
            return self
                .tcp
                .open_asset(project_path, project_file, params)
                .await;
        }

        // TODO(remove-2027-12): Remove legacy UDP fallback routing.
        if let Some(udp) = &self.legacy_udp {
            if udp
                .connection_status_for_project(project_path, project_file)
                .connected
            {
                return udp.open_asset(project_path, project_file, params).await;
            }
        }

        Err(server::plugin_not_connected_error("ue_plugin.open_asset"))
    }

    /// Launches `IAssetTools::DiffAssets` in the connected Unreal Editor instance
    /// (TCP first, legacy UDP fallback).
    pub async fn diff_assets(
        &self,
        project_path: &Path,
        project_file: Option<&Path>,
        params: DiffAssetsParams,
    ) -> Result<DiffAssetsResult, AppError> {
        if self
            .tcp
            .connection_status_for_project(project_path, project_file)
            .connected
        {
            return self
                .tcp
                .diff_assets(project_path, project_file, params)
                .await;
        }

        // TODO(remove-2027-12): Remove legacy UDP fallback routing.
        if let Some(udp) = &self.legacy_udp {
            if udp
                .connection_status_for_project(project_path, project_file)
                .connected
            {
                return udp.diff_assets(project_path, project_file, params).await;
            }
        }

        Err(server::plugin_not_connected_error("ue_plugin.diff_assets"))
    }

    /// Gracefully shuts down both the primary TCP server (cleaning up `ipc.json`) and
    /// the isolated legacy UDP fallback listener.
    pub async fn shutdown(&self) {
        self.tcp.shutdown().await;
        // TODO(remove-2027-12): Remove legacy UDP shutdown.
        if let Some(udp) = &self.legacy_udp {
            udp.shutdown().await;
        }
    }
}
