#pragma once

#include "CoreMinimal.h"
#include "Modules/ModuleManager.h"

class FGitQuayTcpClient;
// TODO(remove-2027-12): Remove legacy UDP 50505 transport forward declaration.
class FGitQuayLegacyUdpTransport;

/**
 * GitQuay Unreal Editor plugin module.
 *
 * Bridges Unreal Editor to GitQuay over localhost TCP newline-delimited JSON-RPC 2.0
 * (discovered via <AppData>/GitQuay/ipc.json, default 127.0.0.1:50515) with an isolated
 * legacy UDP 50505 fallback sharing the same AssetRegistry / AssetTools core.
 */
class FGitQuayEditorPluginModule : public IModuleInterface
{
public:
	virtual void StartupModule() override;
	virtual void ShutdownModule() override;

private:
	TUniquePtr<FGitQuayTcpClient> TcpClient;
	// TODO(remove-2027-12): Remove legacy UDP 50505 transport instance.
	TUniquePtr<FGitQuayLegacyUdpTransport> LegacyUdpTransport;
};
