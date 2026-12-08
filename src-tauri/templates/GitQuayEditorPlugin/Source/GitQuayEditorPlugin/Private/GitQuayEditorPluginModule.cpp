#include "GitQuayEditorPluginModule.h"

#include "AssetRegistry/AssetData.h"
#include "AssetRegistry/AssetRegistryModule.h"
#include "AssetToolsModule.h"
#include "Async/Async.h"
#include "Containers/Queue.h"
#include "Dom/JsonObject.h"
#include "Dom/JsonValue.h"
#include "Editor.h"
#include "Framework/Application/SlateApplication.h"
#include "HAL/FileManager.h"
#include "HAL/PlatformMisc.h"
#include "HAL/PlatformProcess.h"
#include "HAL/Runnable.h"
#include "HAL/RunnableThread.h"
#include "HAL/ThreadSafeBool.h"
#include "IAssetTools.h"
#include "IAssetTypeActions.h"
#include "Interfaces/IPv4/IPv4Address.h"
#include "Interfaces/IPv4/IPv4Endpoint.h"
#include "Misc/App.h"
#include "Misc/AutomationTest.h"
#include "Misc/CoreDelegates.h"
#include "Misc/EngineVersion.h"
#include "Misc/FileHelper.h"
#include "Misc/Guid.h"
#include "Misc/Paths.h"
#include "Misc/SecureHash.h"
#include "Curves/CurveFloat.h"
#include "Runtime/Launch/Resources/Version.h"
#include "Serialization/JsonReader.h"
#include "Serialization/JsonSerializer.h"
#include "Serialization/JsonWriter.h"
#include "Settings/EditorLoadingSavingSettings.h"
#include "SocketSubsystem.h"
#include "Sockets.h"
#include "Subsystems/AssetEditorSubsystem.h"
#include "UObject/Package.h"
#include "UObject/SoftObjectPath.h"
#include "UObject/StrongObjectPtr.h"
#include "UObject/UObjectGlobals.h"
#include "Widgets/SWindow.h"

DEFINE_LOG_CATEGORY_STATIC(LogGitQuayPlugin, Log, All);

namespace
{
constexpr int32 GitQuayProtocolVersion = 1;
constexpr int32 GitQuayDefaultTcpPort = 50515;
constexpr const TCHAR* GitQuayPluginVersionName = TEXT("1.0.0");

struct FGitQuayExternalAssetInfo
{
	FString PackagePath;
	FString ActorLabel;
	FString AssetClass;
	FString AssetName;
	FString OuterMap;
	FString Error;
};

struct FGitQuayIpcEndpoint
{
	FString Host = TEXT("127.0.0.1");
	int32 Port = GitQuayDefaultTcpPort;
};

FString GetGitQuayIpcJsonPath()
{
#if PLATFORM_WINDOWS
	FString BaseDir = FPlatformMisc::GetEnvironmentVariable(TEXT("APPDATA"));
	if (BaseDir.IsEmpty())
	{
		const FString Profile = FPlatformMisc::GetEnvironmentVariable(TEXT("USERPROFILE"));
		if (!Profile.IsEmpty())
		{
			BaseDir = FPaths::Combine(Profile, TEXT("AppData"), TEXT("Roaming"));
		}
	}
#elif PLATFORM_MAC
	const FString Home = FPlatformMisc::GetEnvironmentVariable(TEXT("HOME"));
	const FString BaseDir = Home.IsEmpty()
		? FString()
		: FPaths::Combine(Home, TEXT("Library"), TEXT("Application Support"));
#else
	FString BaseDir = FPlatformMisc::GetEnvironmentVariable(TEXT("XDG_CONFIG_HOME"));
	if (BaseDir.IsEmpty())
	{
		const FString Home = FPlatformMisc::GetEnvironmentVariable(TEXT("HOME"));
		if (!Home.IsEmpty())
		{
			BaseDir = FPaths::Combine(Home, TEXT(".config"));
		}
	}
#endif
	if (BaseDir.IsEmpty())
	{
		return FString();
	}
	return FPaths::Combine(BaseDir, TEXT("GitQuay"), TEXT("ipc.json"));
}

FGitQuayIpcEndpoint ResolveGitQuayIpcEndpoint()
{
	FGitQuayIpcEndpoint Endpoint;
	const FString IpcPath = GetGitQuayIpcJsonPath();
	if (IpcPath.IsEmpty() || !FPaths::FileExists(IpcPath))
	{
		return Endpoint;
	}

	FString RawJson;
	if (!FFileHelper::LoadFileToString(RawJson, *IpcPath))
	{
		return Endpoint;
	}

	TSharedPtr<FJsonObject> Root;
	const TSharedRef<TJsonReader<>> Reader = TJsonReaderFactory<>::Create(RawJson);
	if (FJsonSerializer::Deserialize(Reader, Root) && Root.IsValid())
	{
		FString ParsedHost;
		if (Root->TryGetStringField(TEXT("host"), ParsedHost) && !ParsedHost.IsEmpty())
		{
			Endpoint.Host = ParsedHost;
		}
		int32 ParsedPort = 0;
		if (Root->TryGetNumberField(TEXT("port"), ParsedPort) && ParsedPort > 0 && ParsedPort <= 65535)
		{
			Endpoint.Port = ParsedPort;
		}
	}
	return Endpoint;
}

/**
 * Shared Game Thread AssetRegistry / AssetTools core used by both the primary TCP JSON-RPC
 * transport and the isolated legacy UDP 50505 fallback transport.
 *
 * All public helpers MUST be invoked on the Game Thread (via asynchronous dispatch from socket
 * worker threads so editor shutdown can never deadlock).
 */
class FGitQuayAssetCore
{
public:
	static TArray<FGitQuayExternalAssetInfo> GetExternalAssetInfoOnGameThread(const TArray<FString>& Paths)
	{
		check(IsInGameThread());

		TArray<FGitQuayExternalAssetInfo> BatchResults;
		BatchResults.Reserve(Paths.Num());
		if (Paths.Num() == 0)
		{
			return BatchResults;
		}

		FAssetRegistryModule* AssetRegistryModule =
			FModuleManager::LoadModulePtr<FAssetRegistryModule>(TEXT("AssetRegistry"));
		if (!AssetRegistryModule)
		{
			for (const FString& Path : Paths)
			{
				FGitQuayExternalAssetInfo Item;
				Item.PackagePath = Path;
				Item.Error = TEXT("AssetRegistry module is unavailable.");
				BatchResults.Add(MoveTemp(Item));
			}
			return BatchResults;
		}

		IAssetRegistry& AssetRegistry = AssetRegistryModule->Get();
		for (const FString& RawPath : Paths)
		{
			FGitQuayExternalAssetInfo Item;
			Item.PackagePath = RawPath;

			const FString PackageName = NormalizeToPackagePath(RawPath);
			TArray<FAssetData> Assets;
			AssetRegistry.GetAssetsByPackageName(FName(*PackageName), Assets, true);

			if (Assets.Num() == 0)
			{
				Item.Error = FString::Printf(TEXT("Asset not found in AssetRegistry: %s"), *PackageName);
				BatchResults.Add(MoveTemp(Item));
				continue;
			}

			const FAssetData& AssetData = Assets[0];
			Item.PackagePath = AssetData.PackageName.ToString();
			Item.AssetName = AssetData.AssetName.ToString();

			// Prefer FAssetData::TagsAndValues to avoid blocking UObject loads on the Game Thread.
			FString TagValue;
			if (AssetData.GetTagValue(TEXT("ActorLabel"), TagValue) && !TagValue.IsEmpty())
			{
				Item.ActorLabel = TagValue;
			}
			else if (AssetData.GetTagValue(TEXT("DisplayName"), TagValue) && !TagValue.IsEmpty())
			{
				Item.ActorLabel = TagValue;
			}
			else
			{
				Item.ActorLabel = Item.AssetName;
			}

			if (AssetData.GetTagValue(TEXT("ActorClass"), TagValue) && !TagValue.IsEmpty())
			{
				Item.AssetClass = TagValue;
			}
			else
			{
#if ENGINE_MAJOR_VERSION >= 5 && ENGINE_MINOR_VERSION >= 1
				Item.AssetClass = AssetData.AssetClassPath.GetAssetName().ToString();
#else
				Item.AssetClass = AssetData.AssetClass.ToString();
#endif
			}

			if (AssetData.GetTagValue(TEXT("OuterMap"), TagValue) && !TagValue.IsEmpty())
			{
				Item.OuterMap = TagValue;
			}
			else if (AssetData.GetTagValue(TEXT("WorldPath"), TagValue) && !TagValue.IsEmpty())
			{
				Item.OuterMap = TagValue;
			}
			else
			{
				Item.OuterMap = InferOuterMapFromExternalPath(Item.PackagePath);
			}

			BatchResults.Add(MoveTemp(Item));
		}

		return BatchResults;
	}

	static bool OpenAssetOnGameThread(const FString& AssetPath, FString& OutError)
	{
		check(IsInGameThread());

		if (!GEditor)
		{
			OutError = TEXT("GEditor is unavailable.");
			return false;
		}

		UAssetEditorSubsystem* AssetEditorSubsystem = GEditor->GetEditorSubsystem<UAssetEditorSubsystem>();
		if (!AssetEditorSubsystem)
		{
			OutError = TEXT("UAssetEditorSubsystem is unavailable.");
			return false;
		}

		const FString PackagePath = NormalizeToPackagePath(AssetPath);
		UObject* AssetObject = ResolveAssetObjectOnGameThread(PackagePath);
		if (!AssetObject)
		{
			OutError = FString::Printf(TEXT("Asset not found or failed to load: %s"), *PackagePath);
			return false;
		}

		// Use the UObject* overload which returns bool (the FString overload returns void in UE 5.x).
		const bool bOpened = AssetEditorSubsystem->OpenEditorForAsset(AssetObject);
		if (!bOpened)
		{
			OutError = FString::Printf(TEXT("Failed to open asset '%s' in Unreal Editor."), *PackagePath);
		}
		return bOpened;
	}

	static bool DiffAssetsOnGameThread(
		const FString& OldFilePath,
		const FString& NewFilePath,
		const FString& PackagePath,
		const FString& OldRevision,
		const FString& NewRevision,
		FString& OutError)
	{
		check(IsInGameThread());

		if (!FPaths::FileExists(OldFilePath) || !FPaths::FileExists(NewFilePath))
		{
			OutError = TEXT("Both oldFilePath and newFilePath must exist on disk for diffAssets.");
			return false;
		}

		TArray<TStrongObjectPtr<UPackage>> TempPackages;
		UObject* OldAsset = LoadTempAssetFromFile(OldFilePath, TEXT("Old"), TempPackages);
		UObject* NewAsset = LoadTempAssetFromFile(NewFilePath, TEXT("New"), TempPackages);

		return ExecuteDiffOnLoadedAssets(
			OldAsset,
			NewAsset,
			PackagePath,
			OldRevision,
			NewRevision,
			TempPackages,
			OutError);
	}

	/**
	 * Diffs two loaded UE package paths (used by the isolated legacy UDP `<pkgA>=<pkgB>` route).
	 */
	static bool DiffPackageNamesOnGameThread(
		const FString& OldPackageName,
		const FString& NewPackageName,
		FString& OutError)
	{
		check(IsInGameThread());

		TArray<TStrongObjectPtr<UPackage>> TempPackages;
		UObject* OldAsset = FPaths::FileExists(OldPackageName)
			? LoadTempAssetFromFile(OldPackageName, TEXT("Old"), TempPackages)
			: ResolveAssetObjectOnGameThread(NormalizeToPackagePath(OldPackageName));
		UObject* NewAsset = FPaths::FileExists(NewPackageName)
			? LoadTempAssetFromFile(NewPackageName, TEXT("New"), TempPackages)
			: ResolveAssetObjectOnGameThread(NormalizeToPackagePath(NewPackageName));

		return ExecuteDiffOnLoadedAssets(
			OldAsset,
			NewAsset,
			NewPackageName,
			TEXT("Remote"),
			TEXT("Local"),
			TempPackages,
			OutError);
	}

	/** Releases any temp diff packages still tracked when the plugin shuts down. */
	static void ReleaseAllTrackedDiffPackages()
	{
		check(IsInGameThread());
		TArray<TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>>& Registry = GetTrackedDiffPackages();
		for (const TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>& WeakHeld : Registry)
		{
			if (TSharedPtr<TArray<TStrongObjectPtr<UPackage>>> Held = WeakHeld.Pin())
			{
				CleanupTempPackages(*Held);
			}
		}
		Registry.Reset();
	}

	/**
	 * Tracks `Saved/Diff/Text*.txt` dump files by modification timestamp, file size, and MD5 hash
	 * (not filename presence alone) so overwriting pre-existing dumps after an Unreal Editor
	 * restart (when `TempFileNum` resets to 0) is accurately detected.
	 */
	struct FDiffDumpFileState
	{
		FDateTime ModificationTime;
		int64 FileSize = 0;
		FMD5Hash ContentHash;
	};

	class FGitQuayDiffDumpTracker
	{
	public:
		void CaptureBefore(const FString& InDiffDir, const TArray<FString>& AssetNames)
		{
			DiffDir = InDiffDir;
			BeforeStates.Reset();
			if (DiffDir.IsEmpty())
			{
				return;
			}

			TArray<FString> Names;
			IFileManager::Get().FindFiles(Names, *FPaths::Combine(DiffDir, TEXT("*")), true, false);
			const FDateTime NowUtc = FDateTime::UtcNow();

			for (const FString& Name : Names)
			{
				const FString FullPath = FPaths::Combine(DiffDir, Name);
				FFileStatData Stat = IFileManager::Get().GetStatData(*FullPath);
				if (!Stat.bIsValid)
				{
					continue;
				}

				// If a pre-existing dump for one of the target assets (e.g. Text<Asset>-0.txt or
				// Temp<Asset>-HEAD.json) was written within the last 5 seconds, nudge its mtime
				// slightly backward so a same-tick, byte-identical overwrite still strictly
				// advances ModificationTime.
				if ((NowUtc - Stat.ModificationTime).GetTotalSeconds() < 5.0
					&& MatchesAnyAssetDumpName(Name, AssetNames))
				{
					const FDateTime NudgedTime = Stat.ModificationTime - FTimespan::FromSeconds(5);
					if (IFileManager::Get().SetTimeStamp(*FullPath, NudgedTime))
					{
						Stat = IFileManager::Get().GetStatData(*FullPath);
					}
				}

				FDiffDumpFileState State;
				State.ModificationTime = Stat.ModificationTime;
				State.FileSize = Stat.FileSize;
				State.ContentHash = FMD5Hash::HashFile(*FullPath);
				BeforeStates.Add(Name, MoveTemp(State));
			}
		}

		bool DetectNewOrUpdatedDumps() const
		{
			if (DiffDir.IsEmpty())
			{
				return false;
			}

			TArray<FString> Names;
			IFileManager::Get().FindFiles(Names, *FPaths::Combine(DiffDir, TEXT("*")), true, false);
			for (const FString& Name : Names)
			{
				const FString FullPath = FPaths::Combine(DiffDir, Name);
				const FFileStatData Stat = IFileManager::Get().GetStatData(*FullPath);
				if (!Stat.bIsValid)
				{
					continue;
				}

				const FDiffDumpFileState* Prev = BeforeStates.Find(Name);
				if (!Prev)
				{
					return true;
				}
				if (Stat.ModificationTime > Prev->ModificationTime || Stat.FileSize != Prev->FileSize)
				{
					return true;
				}
				const FMD5Hash NewHash = FMD5Hash::HashFile(*FullPath);
				if (NewHash != Prev->ContentHash)
				{
					return true;
				}
			}
			return false;
		}

		static bool EvaluateExternalDiffOutcome(
			bool bDumpWrittenOrUpdated,
			bool bExternalDiffPromptDeclined,
			const FString& FinalDiffTool,
			FString& OutError)
		{
			if (!bDumpWrittenOrUpdated)
			{
				OutError = TEXT("Unreal Editor did not open a diff window or external text diff tool for the requested assets.");
				return false;
			}
			if (bExternalDiffPromptDeclined || !IsDiffToolCommandAvailable(FinalDiffTool))
			{
				OutError = FString::Printf(
					TEXT("Failed to launch external text diff tool '%s' for asset diff."),
					*FinalDiffTool);
				return false;
			}
			return true;
		}

	private:
		static bool MatchesAnyAssetDumpName(const FString& FileName, const TArray<FString>& AssetNames)
		{
			for (const FString& AssetName : AssetNames)
			{
				if (!AssetName.IsEmpty()
					&& FileName.Contains(AssetName, ESearchCase::IgnoreCase))
				{
					return true;
				}
			}
			return false;
		}

		FString DiffDir;
		TMap<FString, FDiffDumpFileState> BeforeStates;
	};

	static bool IsMatchingDiffWindow(const TSharedRef<SWindow>& Win, const FString& AssetName)
	{
		if (Win->GetType() != EWindowType::Normal || Win->IsModalWindow())
		{
			return false;
		}
		const FString Title = Win->GetTitle().ToString();
		if (Title.Contains(TEXT("Diff"), ESearchCase::IgnoreCase)
			|| (!AssetName.IsEmpty() && Title.Contains(AssetName, ESearchCase::IgnoreCase)))
		{
			return true;
		}
		const FString ContentType = Win->GetContent()->GetTypeAsString();
		return ContentType.Contains(TEXT("Diff"), ESearchCase::IgnoreCase);
	}

	static bool IsDiffToolCommandAvailable(const FString& RawCommand)
	{
		FString Cmd = RawCommand;
		Cmd.TrimStartAndEndInline();
		Cmd.TrimQuotesInline();
		if (Cmd.IsEmpty())
		{
			return false;
		}
		if (FPaths::FileExists(Cmd))
		{
			return true;
		}
		// Relative or bare executable name (e.g. "P4Merge.exe"): probe PATH directories.
		const FString PathEnv = FPlatformMisc::GetEnvironmentVariable(TEXT("PATH"));
		if (PathEnv.IsEmpty())
		{
			return false;
		}
#if PLATFORM_WINDOWS
		const TCHAR* PathSep = TEXT(";");
#else
		const TCHAR* PathSep = TEXT(":");
#endif
		TArray<FString> Dirs;
		PathEnv.ParseIntoArray(Dirs, PathSep, true);
		for (const FString& Dir : Dirs)
		{
			const FString Candidate = FPaths::Combine(Dir, Cmd);
			if (FPaths::FileExists(Candidate))
			{
				return true;
			}
#if PLATFORM_WINDOWS
			if (FPaths::GetExtension(Cmd).IsEmpty() && FPaths::FileExists(Candidate + TEXT(".exe")))
			{
				return true;
			}
#endif
		}
		return false;
	}

	static bool ExecuteDiffOnLoadedAssets(
		UObject* OldAsset,
		UObject* NewAsset,
		const FString& PackagePath,
		const FString& OldRevision,
		const FString& NewRevision,
		TArray<TStrongObjectPtr<UPackage>>& TempPackages,
		FString& OutError)
	{
		if (!OldAsset || !NewAsset)
		{
			CleanupTempPackages(TempPackages);
			OutError = FString::Printf(
				TEXT("Failed to load assets for diff (package='%s')."),
				*PackagePath);
			return false;
		}

		// Mirror UE's UAssetToolsImpl::DiffAssets preconditions so declined diffs report explicit failure.
		if (OldAsset->GetClass() != NewAsset->GetClass())
		{
			const FString OldClassName = OldAsset->GetClass() ? OldAsset->GetClass()->GetName() : TEXT("None");
			const FString NewClassName = NewAsset->GetClass() ? NewAsset->GetClass()->GetName() : TEXT("None");
			CleanupTempPackages(TempPackages);
			OutError = FString::Printf(
				TEXT("Cannot diff assets of different classes (%s vs %s)."),
				*OldClassName,
				*NewClassName);
			return false;
		}

		FAssetToolsModule& AssetToolsModule =
			FModuleManager::LoadModuleChecked<FAssetToolsModule>(TEXT("AssetTools"));
		IAssetTools& AssetTools = AssetToolsModule.Get();

		const TWeakPtr<IAssetTypeActions> TypeActions =
			AssetTools.GetAssetTypeActionsForClass(NewAsset->GetClass());
		if (!TypeActions.IsValid())
		{
			CleanupTempPackages(TempPackages);
			OutError = FString::Printf(
				TEXT("No asset diff handler is registered for class '%s'."),
				*NewAsset->GetClass()->GetName());
			return false;
		}

		TSet<TSharedPtr<SWindow>> WindowsBefore;
		if (FSlateApplication::IsInitialized())
		{
			TArray<TSharedRef<SWindow>> ExistingWindows;
			FSlateApplication::Get().GetAllVisibleWindowsOrdered(ExistingWindows);
			for (const TSharedRef<SWindow>& Win : ExistingWindows)
			{
				WindowsBefore.Add(Win);
			}
		}
		FGitQuayDiffDumpTracker DiffDumpTracker;
		DiffDumpTracker.CaptureBefore(
			FPaths::DiffDir(),
			{ OldAsset->GetName(), NewAsset->GetName() });

		// Observe Unreal's modal prompt inside UAssetToolsImpl::CreateDiffProcess so declining
		// the replacement-tool prompt after a failed external tool launch (e.g. missing P4Merge.exe)
		// is accurately captured as a failed launch instead of falsely reporting opened: true.
		bool bExternalDiffPromptDeclined = false;
		auto PrevModalDelegate = FCoreDelegates::ModalMessageDialog;
		if (PrevModalDelegate.IsBound())
		{
			FCoreDelegates::ModalMessageDialog.BindLambda(
				[&PrevModalDelegate, &bExternalDiffPromptDeclined](
					EAppMsgCategory Category,
					EAppMsgType::Type MsgType,
					const FText& Msg,
					const FText& Title) -> EAppReturnType::Type
				{
					const EAppReturnType::Type Ret = PrevModalDelegate.Execute(Category, MsgType, Msg, Title);
					if (MsgType == EAppMsgType::YesNo && Ret == EAppReturnType::No)
					{
						bExternalDiffPromptDeclined = true;
					}
					return Ret;
				});
		}

		FRevisionInfo OldRevInfo;
		OldRevInfo.Revision = OldRevision.IsEmpty() ? TEXT("Remote") : OldRevision;
		FRevisionInfo NewRevInfo;
		NewRevInfo.Revision = NewRevision.IsEmpty() ? TEXT("Local") : NewRevision;

		const FString AssetName = NewAsset->GetName();
		AssetTools.DiffAssets(OldAsset, NewAsset, OldRevInfo, NewRevInfo);

		// Always restore the original modal dialog delegate immediately after DiffAssets returns.
		FCoreDelegates::ModalMessageDialog = PrevModalDelegate;

		// Outcome 1: In-Editor Slate diff window (Blueprint, Material, Details, DataTable, etc.).
		// Match specifically against newly created diff windows so unrelated windows are ignored.
		TSharedPtr<SWindow> DiffWindow;
		if (FSlateApplication::IsInitialized())
		{
			TArray<TSharedRef<SWindow>> WindowsAfter;
			FSlateApplication::Get().GetAllVisibleWindowsOrdered(WindowsAfter);
			for (const TSharedRef<SWindow>& Win : WindowsAfter)
			{
				if (!WindowsBefore.Contains(Win) && IsMatchingDiffWindow(Win, AssetName))
				{
					DiffWindow = Win;
				}
			}
		}

		if (DiffWindow.IsValid())
		{
			if (TempPackages.Num() > 0)
			{
				TSharedRef<TArray<TStrongObjectPtr<UPackage>>> HeldPackages =
					MakeShared<TArray<TStrongObjectPtr<UPackage>>>(MoveTemp(TempPackages));
				TrackHeldDiffPackages(HeldPackages);

				DiffWindow->GetOnWindowClosedEvent().AddLambda(
					[HeldPackages](const TSharedRef<SWindow>&)
					{
						CleanupTempPackages(*HeldPackages);
						UntrackHeldDiffPackages(HeldPackages);
					});
			}
			return true;
		}

		// Outcome 2: Default FAssetTypeActions_Base::PerformAssetDiff dumps assets to Text*.txt
		// in FPaths::DiffDir() (overwriting pre-existing filenames after an editor restart when
		// TempFileNum resets to 0) and invokes UAssetToolsImpl::CreateDiffProcess().
		const bool bDumpWrittenOrUpdated = DiffDumpTracker.DetectNewOrUpdatedDumps();
		const UEditorLoadingSavingSettings* LoadingSettings = GetDefault<UEditorLoadingSavingSettings>();
		const FString FinalDiffTool = LoadingSettings ? LoadingSettings->TextDiffToolPath.FilePath : FString();

		// External text diff reads dumped .txt files, so temporary UPackages can be released immediately.
		CleanupTempPackages(TempPackages);

		return FGitQuayDiffDumpTracker::EvaluateExternalDiffOutcome(
			bDumpWrittenOrUpdated,
			bExternalDiffPromptDeclined,
			FinalDiffTool,
			OutError);
	}

private:
	static TArray<TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>>& GetTrackedDiffPackages()
	{
		static TArray<TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>> Tracked;
		return Tracked;
	}

	static void TrackHeldDiffPackages(const TSharedRef<TArray<TStrongObjectPtr<UPackage>>>& Held)
	{
		TArray<TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>>& Registry = GetTrackedDiffPackages();
		Registry.RemoveAll([](const TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>& Entry)
		{
			return !Entry.IsValid();
		});
		Registry.Add(Held);
	}

	static void UntrackHeldDiffPackages(const TSharedRef<TArray<TStrongObjectPtr<UPackage>>>& Held)
	{
		TArray<TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>>& Registry = GetTrackedDiffPackages();
		Registry.RemoveAll([&Held](const TWeakPtr<TArray<TStrongObjectPtr<UPackage>>>& Entry)
		{
			return !Entry.IsValid() || Entry.Pin() == Held;
		});
	}

	static UObject* ResolveAssetObjectOnGameThread(const FString& PackagePath)
	{
		if (FAssetRegistryModule* AssetRegistryModule =
			FModuleManager::LoadModulePtr<FAssetRegistryModule>(TEXT("AssetRegistry")))
		{
			TArray<FAssetData> Assets;
			AssetRegistryModule->Get().GetAssetsByPackageName(FName(*PackagePath), Assets, true);
			if (Assets.Num() > 0)
			{
				if (UObject* Loaded = Assets[0].GetAsset())
				{
					return Loaded;
				}
			}
		}

		// Fallback for full object paths (/Game/Path/Asset.Asset) or short package names.
		FString ObjectPathStr = PackagePath;
		if (!ObjectPathStr.Contains(TEXT(".")))
		{
			const FString AssetName = FPackageName::GetShortName(ObjectPathStr);
			if (!AssetName.IsEmpty())
			{
				ObjectPathStr = FString::Printf(TEXT("%s.%s"), *ObjectPathStr, *AssetName);
			}
		}
		const FSoftObjectPath SoftPath(ObjectPathStr);
		return SoftPath.TryLoad();
	}

	static FString NormalizeToPackagePath(const FString& RawPath)
	{
		FString Normalized = RawPath;
		Normalized.ReplaceInline(TEXT("\\"), TEXT("/"));
		if (Normalized.StartsWith(TEXT("/Game/")) || Normalized.StartsWith(TEXT("/")))
		{
			return FPaths::ChangeExtension(Normalized, TEXT(""));
		}

		// Convert repo-relative Content/... paths into /Game/... package paths.
		const FString ContentPrefix = TEXT("Content/");
		const int32 ContentIdx = Normalized.Find(ContentPrefix, ESearchCase::IgnoreCase);
		if (ContentIdx != INDEX_NONE)
		{
			FString Relative = Normalized.Mid(ContentIdx + ContentPrefix.Len());
			Relative = FPaths::ChangeExtension(Relative, TEXT(""));
			return FString::Printf(TEXT("/Game/%s"), *Relative);
		}
		return FPaths::ChangeExtension(Normalized, TEXT(""));
	}

	static FString InferOuterMapFromExternalPath(const FString& PackagePath)
	{
		for (const TCHAR* Marker : { TEXT("/__ExternalActors__/"), TEXT("/__ExternalObjects__/") })
		{
			const int32 MarkerIdx = PackagePath.Find(Marker, ESearchCase::IgnoreCase);
			if (MarkerIdx != INDEX_NONE)
			{
				const FString AfterMarker = PackagePath.Mid(MarkerIdx + FCString::Strlen(Marker));
				TArray<FString> Segments;
				AfterMarker.ParseIntoArray(Segments, TEXT("/"), true);
				if (Segments.Num() >= 3)
				{
					// World Partition paths place two hash bucket folders + actor hash at the end.
					Segments.SetNum(Segments.Num() - 3);
					return FString::Printf(TEXT("/Game/%s"), *FString::Join(Segments, TEXT("/")));
				}
			}
		}
		return FString();
	}

	static UObject* LoadTempAssetFromFile(
		const FString& FilePath,
		const FString& Label,
		TArray<TStrongObjectPtr<UPackage>>& OutTempPackages)
	{
		const FString UniquePackageName = FString::Printf(
			TEXT("/Temp/GitQuayDiff_%s_%s"),
			*Label,
			*FGuid::NewGuid().ToString(EGuidFormats::Digits));

		UPackage* TempPackage = CreatePackage(*UniquePackageName);
		if (!TempPackage)
		{
			return nullptr;
		}

		TempPackage = LoadPackage(TempPackage, *FilePath, LOAD_ForDiff | LOAD_DisableCompileOnLoad);
		if (!TempPackage)
		{
			return nullptr;
		}

		OutTempPackages.Emplace(TempPackage);
		return TempPackage->FindAssetInPackage();
	}

	static void CleanupTempPackages(TArray<TStrongObjectPtr<UPackage>>& TempPackages)
	{
		for (TStrongObjectPtr<UPackage>& StrongPkg : TempPackages)
		{
			if (UPackage* Pkg = StrongPkg.Get())
			{
				ForEachObjectWithPackage(Pkg, [](UObject* Obj)
				{
					if (Obj)
					{
						Obj->ClearFlags(RF_Standalone | RF_Public);
#if ENGINE_MAJOR_VERSION >= 5
						Obj->MarkAsGarbage();
#else
						Obj->MarkPendingKill();
#endif
					}
					return true;
				});
				Pkg->ClearFlags(RF_Standalone | RF_Public);
#if ENGINE_MAJOR_VERSION >= 5
				Pkg->MarkAsGarbage();
#else
				Pkg->MarkPendingKill();
#endif
			}
			StrongPkg.Reset();
		}
		TempPackages.Reset();
	}
};

/**
 * Per-connection response queue invalidated immediately on socket disconnect so late Game Thread
 * completions from a prior connection can never leak onto a reconnected TCP socket.
 */
struct FTcpConnectionOutbox
{
	FThreadSafeBool bConnected = true;
	TQueue<FString, EQueueMode::Mpsc> Lines;
};

FString SerializeJsonLine(const TSharedRef<FJsonObject>& JsonObj)
{
	FString Payload;
	const TSharedRef<TJsonWriter<TCHAR, TCondensedJsonPrintPolicy<TCHAR>>> Writer =
		TJsonWriterFactory<TCHAR, TCondensedJsonPrintPolicy<TCHAR>>::Create(&Payload);
	if (!FJsonSerializer::Serialize(JsonObj, Writer))
	{
		return FString();
	}
	Payload.AppendChar(TEXT('\n'));
	return Payload;
}

void EnqueueResultResponse(
	const TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe>& ConnOutbox,
	const TSharedPtr<FJsonValue>& IdField,
	const TSharedRef<FJsonValue>& ResultValue)
{
	if (!IdField.IsValid() || !ConnOutbox->bConnected)
	{
		return;
	}
	const TSharedRef<FJsonObject> Response = MakeShared<FJsonObject>();
	Response->SetStringField(TEXT("jsonrpc"), TEXT("2.0"));
	Response->SetField(TEXT("id"), IdField);
	Response->SetField(TEXT("result"), ResultValue);
	const FString Line = SerializeJsonLine(Response);
	if (!Line.IsEmpty() && ConnOutbox->bConnected)
	{
		ConnOutbox->Lines.Enqueue(Line);
	}
}

void EnqueueErrorResponse(
	const TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe>& ConnOutbox,
	const TSharedPtr<FJsonValue>& IdField,
	int32 Code,
	const FString& Message)
{
	if (!IdField.IsValid() || !ConnOutbox->bConnected)
	{
		return;
	}
	const TSharedRef<FJsonObject> ErrObj = MakeShared<FJsonObject>();
	ErrObj->SetNumberField(TEXT("code"), Code);
	ErrObj->SetStringField(TEXT("message"), Message);

	const TSharedRef<FJsonObject> Response = MakeShared<FJsonObject>();
	Response->SetStringField(TEXT("jsonrpc"), TEXT("2.0"));
	Response->SetField(TEXT("id"), IdField);
	Response->SetObjectField(TEXT("error"), ErrObj);
	const FString Line = SerializeJsonLine(Response);
	if (!Line.IsEmpty() && ConnOutbox->bConnected)
	{
		ConnOutbox->Lines.Enqueue(Line);
	}
}
} // namespace

/**
 * Primary localhost TCP newline-delimited JSON-RPC 2.0 client connecting to GitQuay.
 *
 * Threading guarantees:
 * - The worker thread exclusively owns creating, reading, writing, and destroying `Socket`.
 * - Each TCP connection gets its own `FTcpConnectionOutbox` invalidated immediately on disconnect,
 *   so late Game Thread tasks from a prior connection can never leak responses onto a new socket.
 * - `ping` requests are answered immediately on the worker thread (never blocked by Game Thread loads).
 * - Asset operations run asynchronously on the Game Thread so `ShutdownModule()` never deadlocks.
 */
class FGitQuayTcpClient : public FRunnable
{
public:
	FGitQuayTcpClient()
		: bStopRequested(false)
		, Thread(nullptr)
	{
	}

	virtual ~FGitQuayTcpClient() override
	{
		StopAndJoin();
	}

	void Start()
	{
		bStopRequested.Store(false);
		Thread = FRunnableThread::Create(this, TEXT("GitQuayTcpClientThread"), 0, TPri_Normal);
	}

	void StopAndJoin()
	{
		bStopRequested.Store(true);
		if (Thread)
		{
			Thread->WaitForCompletion();
			delete Thread;
			Thread = nullptr;
		}
	}

	virtual void Stop() override
	{
		bStopRequested.Store(true);
	}

	virtual uint32 Run() override
	{
		while (!bStopRequested.Load())
		{
			// Always re-read ipc.json on each reconnect attempt so GitQuay restarts on a new port
			// are picked up automatically.
			const FGitQuayIpcEndpoint Endpoint = ResolveGitQuayIpcEndpoint();
			FSocket* Socket = ConnectToEndpoint(Endpoint);
			if (!Socket)
			{
				SleepInterruptible(0.5);
				continue;
			}

			// Allocate a dedicated per-connection outbox and invalidate it as soon as this socket ends.
			TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe> ConnOutbox =
				MakeShared<FTcpConnectionOutbox, ESPMode::ThreadSafe>();

			if (SendHello(Socket))
			{
				RunConnectionLoop(Socket, ConnOutbox);
			}

			ConnOutbox->bConnected = false;
			DestroyOwnedSocket(Socket);

			if (!bStopRequested.Load())
			{
				SleepInterruptible(0.5);
			}
		}
		return 0;
	}

private:
	void SleepInterruptible(double TotalSeconds) const
	{
		const double EndTime = FPlatformTime::Seconds() + TotalSeconds;
		while (!bStopRequested.Load() && FPlatformTime::Seconds() < EndTime)
		{
			FPlatformProcess::Sleep(0.02f);
		}
	}

	FSocket* ConnectToEndpoint(const FGitQuayIpcEndpoint& Endpoint)
	{
		ISocketSubsystem* SocketSubsystem = ISocketSubsystem::Get(PLATFORM_SOCKETSUBSYSTEM);
		if (!SocketSubsystem)
		{
			return nullptr;
		}

		FIPv4Address Addr;
		if (!FIPv4Address::Parse(Endpoint.Host, Addr))
		{
			Addr = FIPv4Address::InternalLoopback;
		}

		TSharedRef<FInternetAddr> InternetAddr = SocketSubsystem->CreateInternetAddr();
		InternetAddr->SetIp(Addr.Value);
		InternetAddr->SetPort(Endpoint.Port);

		FSocket* NewSocket = SocketSubsystem->CreateSocket(NAME_Stream, TEXT("GitQuayJsonRpcClient"), false);
		if (!NewSocket)
		{
			return nullptr;
		}

		NewSocket->SetNoDelay(true);
		if (!NewSocket->Connect(*InternetAddr))
		{
			SocketSubsystem->DestroySocket(NewSocket);
			return nullptr;
		}

		UE_LOG(LogGitQuayPlugin, Log, TEXT("Connected to GitQuay IPC at %s:%d"), *Endpoint.Host, Endpoint.Port);
		return NewSocket;
	}

	static void DestroyOwnedSocket(FSocket* Socket)
	{
		if (Socket)
		{
			Socket->Close();
			if (ISocketSubsystem* SocketSubsystem = ISocketSubsystem::Get(PLATFORM_SOCKETSUBSYSTEM))
			{
				SocketSubsystem->DestroySocket(Socket);
			}
		}
	}

	static bool SendUtf8Line(FSocket* Socket, const FString& Line)
	{
		if (!Socket || Line.IsEmpty())
		{
			return false;
		}

		FTCHARToUTF8 Utf8(*Line);
		const uint8* Data = reinterpret_cast<const uint8*>(Utf8.Get());
		int32 TotalRemaining = Utf8.Length();
		while (TotalRemaining > 0)
		{
			int32 BytesSent = 0;
			if (!Socket->Send(Data, TotalRemaining, BytesSent) || BytesSent <= 0)
			{
				return false;
			}
			Data += BytesSent;
			TotalRemaining -= BytesSent;
		}
		return true;
	}

	bool SendHello(FSocket* Socket)
	{
		const TSharedRef<FJsonObject> Params = MakeShared<FJsonObject>();
		Params->SetNumberField(TEXT("protocolVersion"), GitQuayProtocolVersion);
		Params->SetStringField(TEXT("projectName"), FApp::GetProjectName());
		Params->SetStringField(TEXT("projectPath"), FPaths::ConvertRelativePathToFull(FPaths::GetProjectFilePath()));
		Params->SetStringField(TEXT("ueVersion"), FEngineVersion::Current().ToString());
		Params->SetNumberField(TEXT("pid"), static_cast<double>(FPlatformProcess::GetCurrentProcessId()));
		Params->SetStringField(TEXT("pluginVersion"), GitQuayPluginVersionName);

		const TSharedRef<FJsonObject> Request = MakeShared<FJsonObject>();
		Request->SetStringField(TEXT("jsonrpc"), TEXT("2.0"));
		Request->SetNumberField(TEXT("id"), 1);
		Request->SetStringField(TEXT("method"), TEXT("hello"));
		Request->SetObjectField(TEXT("params"), Params);

		return SendUtf8Line(Socket, SerializeJsonLine(Request));
	}

	static bool FlushOutboundQueue(
		FSocket* Socket,
		const TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe>& ConnOutbox)
	{
		FString PendingLine;
		while (ConnOutbox->Lines.Dequeue(PendingLine))
		{
			if (!SendUtf8Line(Socket, PendingLine))
			{
				return false;
			}
		}
		return true;
	}

	void RunConnectionLoop(
		FSocket* Socket,
		const TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe>& ConnOutbox)
	{
		TArray<uint8> Buffer;
		uint8 Chunk[4096];

		while (!bStopRequested.Load())
		{
			if (!FlushOutboundQueue(Socket, ConnOutbox))
			{
				break;
			}

			// Wait for readability instead of HasPendingData so graceful TCP EOF (FIN) wakes us
			// and Recv() observes BytesRead == 0, triggering immediate reconnect + ipc.json reread.
			if (!Socket->Wait(ESocketWaitConditions::WaitForRead, FTimespan::FromMilliseconds(20)))
			{
				if (Socket->GetConnectionState() == SCS_ConnectionError)
				{
					break;
				}
				continue;
			}

			int32 BytesRead = 0;
			if (!Socket->Recv(Chunk, sizeof(Chunk), BytesRead) || BytesRead <= 0)
			{
				break;
			}

			Buffer.Append(Chunk, BytesRead);
			int32 NewlineIndex = INDEX_NONE;
			while ((NewlineIndex = Buffer.Find(static_cast<uint8>('\n'))) != INDEX_NONE)
			{
				TArray<uint8> LineBytes;
				LineBytes.Append(Buffer.GetData(), NewlineIndex);
				LineBytes.Add(0);
				Buffer.RemoveAt(0, NewlineIndex + 1);

				const FString Line =
					FString(UTF8_TO_TCHAR(reinterpret_cast<const ANSICHAR*>(LineBytes.GetData()))).TrimStartAndEnd();
				if (!Line.IsEmpty())
				{
					HandleMessage(Line, ConnOutbox);
				}
			}

			if (!FlushOutboundQueue(Socket, ConnOutbox))
			{
				break;
			}
		}
	}

	static void HandleMessage(
		const FString& Line,
		const TSharedRef<FTcpConnectionOutbox, ESPMode::ThreadSafe>& ConnOutbox)
	{
		TSharedPtr<FJsonObject> Message;
		const TSharedRef<TJsonReader<>> Reader = TJsonReaderFactory<>::Create(Line);
		if (!FJsonSerializer::Deserialize(Reader, Message) || !Message.IsValid())
		{
			return;
		}

		FString Method;
		if (!Message->TryGetStringField(TEXT("method"), Method))
		{
			return;
		}

		const TSharedPtr<FJsonValue> IdField = Message->TryGetField(TEXT("id"));
		const TSharedPtr<FJsonObject>* ParamsPtr = nullptr;
		Message->TryGetObjectField(TEXT("params"), ParamsPtr);

		// Answer keepalive pings immediately on the worker thread so long Game Thread loads
		// never starve keepalive heartbeats.
		if (Method == TEXT("ping"))
		{
			const TSharedRef<FJsonObject> Result = MakeShared<FJsonObject>();
			Result->SetBoolField(TEXT("pong"), true);
			EnqueueResultResponse(ConnOutbox, IdField, MakeShared<FJsonValueObject>(Result));
			return;
		}

		if (Method == TEXT("getExternalAssetInfo"))
		{
			TArray<FString> Paths;
			if (ParamsPtr && ParamsPtr->IsValid())
			{
				const TArray<TSharedPtr<FJsonValue>>* PathsArray = nullptr;
				if ((*ParamsPtr)->TryGetArrayField(TEXT("paths"), PathsArray) && PathsArray)
				{
					for (const TSharedPtr<FJsonValue>& Val : *PathsArray)
					{
						FString PathStr;
						if (Val.IsValid() && Val->TryGetString(PathStr))
						{
							Paths.Add(PathStr);
						}
					}
				}
			}

			AsyncTask(ENamedThreads::GameThread, [ConnOutbox, IdField, Paths = MoveTemp(Paths)]()
			{
				if (!ConnOutbox->bConnected)
				{
					return;
				}
				const TArray<FGitQuayExternalAssetInfo> InfoList =
					FGitQuayAssetCore::GetExternalAssetInfoOnGameThread(Paths);
				if (!ConnOutbox->bConnected)
				{
					return;
				}
				TArray<TSharedPtr<FJsonValue>> ResultArray;
				ResultArray.Reserve(InfoList.Num());
				for (const FGitQuayExternalAssetInfo& Item : InfoList)
				{
					const TSharedRef<FJsonObject> Obj = MakeShared<FJsonObject>();
					Obj->SetStringField(TEXT("packagePath"), Item.PackagePath);
					if (!Item.ActorLabel.IsEmpty())
					{
						Obj->SetStringField(TEXT("actorLabel"), Item.ActorLabel);
					}
					if (!Item.AssetClass.IsEmpty())
					{
						Obj->SetStringField(TEXT("assetClass"), Item.AssetClass);
					}
					if (!Item.OuterMap.IsEmpty())
					{
						Obj->SetStringField(TEXT("outerMap"), Item.OuterMap);
					}
					if (!Item.Error.IsEmpty())
					{
						Obj->SetStringField(TEXT("error"), Item.Error);
					}
					ResultArray.Add(MakeShared<FJsonValueObject>(Obj));
				}
				EnqueueResultResponse(ConnOutbox, IdField, MakeShared<FJsonValueArray>(ResultArray));
			});
			return;
		}

		if (Method == TEXT("openAsset"))
		{
			FString AssetPath;
			if (ParamsPtr && ParamsPtr->IsValid())
			{
				(*ParamsPtr)->TryGetStringField(TEXT("assetPath"), AssetPath);
			}

			AsyncTask(ENamedThreads::GameThread, [ConnOutbox, IdField, AssetPath = MoveTemp(AssetPath)]()
			{
				if (!ConnOutbox->bConnected)
				{
					return;
				}
				FString Error;
				const bool bOpened = FGitQuayAssetCore::OpenAssetOnGameThread(AssetPath, Error);
				if (!ConnOutbox->bConnected)
				{
					return;
				}
				const TSharedRef<FJsonObject> Result = MakeShared<FJsonObject>();
				Result->SetBoolField(TEXT("opened"), bOpened);
				if (!Error.IsEmpty())
				{
					Result->SetStringField(TEXT("error"), Error);
				}
				EnqueueResultResponse(ConnOutbox, IdField, MakeShared<FJsonValueObject>(Result));
			});
			return;
		}

		if (Method == TEXT("diffAssets"))
		{
			FString OldFilePath, NewFilePath, PackagePath, OldRevision, NewRevision;
			if (ParamsPtr && ParamsPtr->IsValid())
			{
				(*ParamsPtr)->TryGetStringField(TEXT("oldFilePath"), OldFilePath);
				(*ParamsPtr)->TryGetStringField(TEXT("newFilePath"), NewFilePath);
				(*ParamsPtr)->TryGetStringField(TEXT("packagePath"), PackagePath);
				(*ParamsPtr)->TryGetStringField(TEXT("oldRevision"), OldRevision);
				(*ParamsPtr)->TryGetStringField(TEXT("newRevision"), NewRevision);
			}

			AsyncTask(
				ENamedThreads::GameThread,
				[ConnOutbox, IdField, OldFilePath, NewFilePath, PackagePath, OldRevision, NewRevision]()
				{
					if (!ConnOutbox->bConnected)
					{
						return;
					}
					FString Error;
					const bool bOpened = FGitQuayAssetCore::DiffAssetsOnGameThread(
						OldFilePath, NewFilePath, PackagePath, OldRevision, NewRevision, Error);
					if (!ConnOutbox->bConnected)
					{
						return;
					}
					const TSharedRef<FJsonObject> Result = MakeShared<FJsonObject>();
					Result->SetBoolField(TEXT("opened"), bOpened);
					if (!Error.IsEmpty())
					{
						Result->SetStringField(TEXT("error"), Error);
					}
					EnqueueResultResponse(ConnOutbox, IdField, MakeShared<FJsonValueObject>(Result));
				});
			return;
		}

		EnqueueErrorResponse(ConnOutbox, IdField, -32601, FString::Printf(TEXT("Unknown method: %s"), *Method));
	}

	TAtomic<bool> bStopRequested;
	FRunnableThread* Thread;
};

// TODO(remove-2027-12): Remove isolated legacy UDP 50505 compatibility transport.
namespace
{
struct FLegacyUdpOutboundPacket
{
	uint32 DestIp = 0;
	int32 DestPort = 0;
	TArray<uint8> Bytes;
};

struct FLegacyUdpSharedOutbox
{
	FThreadSafeBool bAlive = true;
	TQueue<FLegacyUdpOutboundPacket, EQueueMode::Mpsc> Packets;
};
} // namespace

// TODO(remove-2027-12): Remove isolated legacy UDP 50505 compatibility transport.
class FGitQuayLegacyUdpTransport : public FRunnable
{
public:
	static constexpr int32 LegacyUdpDiscoveryPort = 50505;
	static constexpr uint8 HeartbeatPrefix = 0xFD;
	static constexpr uint8 MetadataPrefix = 0xFE;
	static constexpr uint8 FrameTerminator = 0x00;

	FGitQuayLegacyUdpTransport()
		: bStopRequested(false)
		, Outbox(MakeShared<FLegacyUdpSharedOutbox, ESPMode::ThreadSafe>())
		, Thread(nullptr)
	{
	}

	virtual ~FGitQuayLegacyUdpTransport() override
	{
		StopAndJoin();
	}

	void Start()
	{
		bStopRequested.Store(false);
		Outbox->bAlive = true;
		Thread = FRunnableThread::Create(this, TEXT("GitQuayLegacyUdpThread"), 0, TPri_Normal);
	}

	void StopAndJoin()
	{
		Outbox->bAlive = false;
		bStopRequested.Store(true);
		if (Thread)
		{
			Thread->WaitForCompletion();
			delete Thread;
			Thread = nullptr;
		}
	}

	virtual void Stop() override
	{
		Outbox->bAlive = false;
		bStopRequested.Store(true);
	}

	virtual uint32 Run() override
	{
		ISocketSubsystem* SocketSubsystem = ISocketSubsystem::Get(PLATFORM_SOCKETSUBSYSTEM);
		if (!SocketSubsystem)
		{
			return 0;
		}

		FSocket* UdpSocket = SocketSubsystem->CreateSocket(NAME_DGram, TEXT("GitQuayLegacyUdp"), false);
		if (!UdpSocket)
		{
			return 0;
		}

		TSharedRef<FInternetAddr> LocalBind = SocketSubsystem->CreateInternetAddr();
		LocalBind->SetIp(FIPv4Address::InternalLoopback.Value);
		LocalBind->SetPort(0);
		if (!UdpSocket->Bind(*LocalBind))
		{
			UdpSocket->Close();
			SocketSubsystem->DestroySocket(UdpSocket);
			return 0;
		}

		const int32 ReceivePort = UdpSocket->GetPortNo();
		TSharedRef<FInternetAddr> DiscoveryAddr = SocketSubsystem->CreateInternetAddr();
		DiscoveryAddr->SetIp(FIPv4Address::InternalLoopback.Value);
		DiscoveryAddr->SetPort(LegacyUdpDiscoveryPort);

		double LastHeartbeatTime = 0.0;
		uint8 Buffer[65507];

		while (!bStopRequested.Load())
		{
			FLegacyUdpOutboundPacket OutPacket;
			while (Outbox->Packets.Dequeue(OutPacket))
			{
				TSharedRef<FInternetAddr> DestAddr = SocketSubsystem->CreateInternetAddr();
				DestAddr->SetIp(OutPacket.DestIp);
				DestAddr->SetPort(OutPacket.DestPort);
				int32 BytesSent = 0;
				UdpSocket->SendTo(OutPacket.Bytes.GetData(), OutPacket.Bytes.Num(), BytesSent, *DestAddr);
			}

			// Advertise presence in deployed DGS format: 0xFD + "1#<project>#<receive-port>" + 0x00.
			const double Now = FPlatformTime::Seconds();
			if (Now - LastHeartbeatTime >= 5.0)
			{
				SendHeartbeat(UdpSocket, *DiscoveryAddr, true, ReceivePort);
				LastHeartbeatTime = Now;
			}

			if (!UdpSocket->Wait(ESocketWaitConditions::WaitForRead, FTimespan::FromMilliseconds(20)))
			{
				continue;
			}

			TSharedRef<FInternetAddr> Sender = SocketSubsystem->CreateInternetAddr();
			int32 BytesRead = 0;
			if (UdpSocket->RecvFrom(Buffer, sizeof(Buffer), BytesRead, *Sender) && BytesRead > 0)
			{
				HandleLegacyRequest(Buffer, BytesRead);
			}
		}

		// Announce graceful offline state (0xFD + "0#<project>#<receive-port>" + 0x00) before closing.
		SendHeartbeat(UdpSocket, *DiscoveryAddr, false, ReceivePort);
		UdpSocket->Close();
		SocketSubsystem->DestroySocket(UdpSocket);
		return 0;
	}

private:
	static void SendHeartbeat(FSocket* Socket, const FInternetAddr& Dest, bool bOnline, int32 ReceivePort)
	{
		const FString Payload = FString::Printf(
			TEXT("%d#%s#%d"),
			bOnline ? 1 : 0,
			FApp::GetProjectName(),
			ReceivePort);

		TArray<uint8> Wire;
		Wire.Add(HeartbeatPrefix);
		FTCHARToUTF8 Utf8(*Payload);
		Wire.Append(reinterpret_cast<const uint8*>(Utf8.Get()), Utf8.Length());
		Wire.Add(FrameTerminator);

		int32 BytesSent = 0;
		Socket->SendTo(Wire.GetData(), Wire.Num(), BytesSent, Dest);
	}

	static TArray<uint8> EncodeMetadataReply(const FString& Payload)
	{
		TArray<uint8> Wire;
		Wire.Add(MetadataPrefix);
		FTCHARToUTF8 Utf8(*Payload);
		Wire.Append(reinterpret_cast<const uint8*>(Utf8.Get()), Utf8.Length());
		Wire.Add(FrameTerminator);
		return Wire;
	}

	void HandleLegacyRequest(const uint8* Data, int32 Len)
	{
		int32 PayloadLen = Len;
		while (PayloadLen > 0 && Data[PayloadLen - 1] == FrameTerminator)
		{
			--PayloadLen;
		}
		if (PayloadLen <= 0)
		{
			return;
		}

		TArray<uint8> Copy;
		Copy.Append(Data, PayloadLen);
		Copy.Add(0);
		const FString Request =
			FString(UTF8_TO_TCHAR(reinterpret_cast<const ANSICHAR*>(Copy.GetData()))).TrimStartAndEnd();
		if (Request.IsEmpty())
		{
			return;
		}

		// Deployed DGS metadata query: "CMD&GET_INFO=<package>\0"
		// Reply in deployed DGS field order to the fixed DGS listener on 127.0.0.1:50505:
		// 0xFE<project>#<requested-package>#<outer-path>#<actor-label>#<asset-name>\0
		if (Request.StartsWith(TEXT("CMD&GET_INFO="), ESearchCase::IgnoreCase))
		{
			const FString RequestedPackage = Request.Mid(FCString::Strlen(TEXT("CMD&GET_INFO=")));
			const FString ProjectName = FApp::GetProjectName();
			TSharedRef<FLegacyUdpSharedOutbox, ESPMode::ThreadSafe> OutboxRef = Outbox;
			AsyncTask(ENamedThreads::GameThread, [OutboxRef, ProjectName, RequestedPackage]()
			{
				if (!OutboxRef->bAlive)
				{
					return;
				}
				const TArray<FGitQuayExternalAssetInfo> InfoList =
					FGitQuayAssetCore::GetExternalAssetInfoOnGameThread({ RequestedPackage });
				FString ReplyPayload;
				if (InfoList.Num() > 0 && InfoList[0].Error.IsEmpty())
				{
					const FGitQuayExternalAssetInfo& Item = InfoList[0];
					const FString AssetField = !Item.AssetName.IsEmpty() ? Item.AssetName : Item.AssetClass;
					ReplyPayload = FString::Printf(
						TEXT("%s#%s#%s#%s#%s"),
						*ProjectName,
						*RequestedPackage,
						*Item.OuterMap,
						*Item.ActorLabel,
						*AssetField);
				}
				else
				{
					// Exact deployed DGS missing-package response:
					// 0xFE<project>#<package>#Package not found or invalid#no data#no data\0
					ReplyPayload = FString::Printf(
						TEXT("%s#%s#Package not found or invalid#no data#no data"),
						*ProjectName,
						*RequestedPackage);
				}

				// Deployed DGS always delivers 0xFE metadata replies to the fixed listener on
				// 127.0.0.1:50505 even when the request originated from a separate ephemeral socket.
				FLegacyUdpOutboundPacket Packet;
				Packet.DestIp = FIPv4Address::InternalLoopback.Value;
				Packet.DestPort = LegacyUdpDiscoveryPort;
				Packet.Bytes = EncodeMetadataReply(ReplyPayload);
				OutboxRef->Packets.Enqueue(MoveTemp(Packet));
			});
			return;
		}

		// Ignore any other unknown CMD&... command without treating it as an asset package name.
		if (Request.StartsWith(TEXT("CMD&"), ESearchCase::IgnoreCase))
		{
			return;
		}

		// Deployed DGS diff command: two package names separated by '=' ("<oldPkg>=<newPkg>\0"),
		// fire-and-forget with no action acknowledgement.
		FString OldPkg, NewPkg;
		if (Request.Split(TEXT("="), &OldPkg, &NewPkg))
		{
			OldPkg.TrimStartAndEndInline();
			NewPkg.TrimStartAndEndInline();
			if (!OldPkg.IsEmpty() && !NewPkg.IsEmpty())
			{
				TSharedRef<FLegacyUdpSharedOutbox, ESPMode::ThreadSafe> OutboxRef = Outbox;
				AsyncTask(ENamedThreads::GameThread, [OutboxRef, OldPkg, NewPkg]()
				{
					if (!OutboxRef->bAlive)
					{
						return;
					}
					FString Error;
					FGitQuayAssetCore::DiffPackageNamesOnGameThread(OldPkg, NewPkg, Error);
				});
			}
			return;
		}

		// Deployed DGS open asset command: bare NUL-terminated package name ("<package>\0"),
		// fire-and-forget with no action acknowledgement.
		TSharedRef<FLegacyUdpSharedOutbox, ESPMode::ThreadSafe> OutboxRef = Outbox;
		AsyncTask(ENamedThreads::GameThread, [OutboxRef, Request]()
		{
			if (!OutboxRef->bAlive)
			{
				return;
			}
			FString Error;
			FGitQuayAssetCore::OpenAssetOnGameThread(Request, Error);
		});
	}

	TAtomic<bool> bStopRequested;
	TSharedRef<FLegacyUdpSharedOutbox, ESPMode::ThreadSafe> Outbox;
	FRunnableThread* Thread;
};

void FGitQuayEditorPluginModule::StartupModule()
{
	TcpClient = MakeUnique<FGitQuayTcpClient>();
	TcpClient->Start();

	// TODO(remove-2027-12): Remove legacy UDP 50505 transport startup.
	LegacyUdpTransport = MakeUnique<FGitQuayLegacyUdpTransport>();
	LegacyUdpTransport->Start();
}

void FGitQuayEditorPluginModule::ShutdownModule()
{
	// TODO(remove-2027-12): Remove legacy UDP 50505 transport shutdown.
	if (LegacyUdpTransport.IsValid())
	{
		LegacyUdpTransport->StopAndJoin();
		LegacyUdpTransport.Reset();
	}

	if (TcpClient.IsValid())
	{
		TcpClient->StopAndJoin();
		TcpClient.Reset();
	}

	if (IsInGameThread())
	{
		FGitQuayAssetCore::ReleaseAllTrackedDiffPackages();
	}
}

IMPLEMENT_MODULE(FGitQuayEditorPluginModule, GitQuayEditorPlugin)

#if WITH_DEV_AUTOMATION_TESTS
IMPLEMENT_SIMPLE_AUTOMATION_TEST(
	FGitQuayExternalDiffLaunchTest,
	"GitQuay.EditorPlugin.ExternalDiffLaunch",
	EAutomationTestFlags::EditorContext | EAutomationTestFlags::ProductFilter)

bool FGitQuayExternalDiffLaunchTest::RunTest(const FString& Parameters)
{
	// 1. Verify tracker detects overwrites of pre-existing dump files with identical filenames & content.
	const FString TempDiffDir = FPaths::Combine(
		FPaths::ProjectIntermediateDir(),
		FString::Printf(TEXT("GitQuayDiffTest_%s"), *FGuid::NewGuid().ToString(EGuidFormats::Digits)));
	IFileManager::Get().MakeDirectory(*TempDiffDir, true);

	const FString PreExisting0 = FPaths::Combine(TempDiffDir, TEXT("TextRestartAsset-0.txt"));
	const FString PreExisting1 = FPaths::Combine(TempDiffDir, TEXT("TextRestartAsset-1.txt"));
	const FString SameContent = TEXT("Begin Object Class=/Script/Engine.CurveFloat Name=\"RestartAsset\"\nEnd Object\n");
	TestTrue(TEXT("Write pre-existing dump 0"), FFileHelper::SaveStringToFile(SameContent, *PreExisting0));
	TestTrue(TEXT("Write pre-existing dump 1"), FFileHelper::SaveStringToFile(SameContent, *PreExisting1));

#if PLATFORM_WINDOWS
	const FString ValidHostExe = TEXT("C:\\Windows\\System32\\fc.exe");
#else
	const FString ValidHostExe = TEXT("/bin/sh");
#endif

	// Untouched pre-existing dumps must not report a diff launch.
	FGitQuayAssetCore::FGitQuayDiffDumpTracker UntouchedTracker;
	UntouchedTracker.CaptureBefore(TempDiffDir, { TEXT("RestartAsset") });
	TestFalse(TEXT("Untouched pre-existing dumps report false"), UntouchedTracker.DetectNewOrUpdatedDumps());

	// Overwriting pre-existing dumps with the exact same filenames and content must report true.
	FGitQuayAssetCore::FGitQuayDiffDumpTracker OverwriteTracker;
	OverwriteTracker.CaptureBefore(TempDiffDir, { TEXT("RestartAsset") });
	TestTrue(TEXT("Overwrite dump 0"), FFileHelper::SaveStringToFile(SameContent, *PreExisting0));
	TestTrue(TEXT("Overwrite dump 1"), FFileHelper::SaveStringToFile(SameContent, *PreExisting1));
	TestTrue(TEXT("Overwritten pre-existing dumps detected"), OverwriteTracker.DetectNewOrUpdatedDumps());

	FString EvalError;
	TestTrue(
		TEXT("Valid external diff tool succeeds with overwritten pre-existing dumps"),
		FGitQuayAssetCore::FGitQuayDiffDumpTracker::EvaluateExternalDiffOutcome(
			true, false, ValidHostExe, EvalError));
	TestFalse(
		TEXT("Declined replacement prompt reports failure"),
		FGitQuayAssetCore::FGitQuayDiffDumpTracker::EvaluateExternalDiffOutcome(
			true, true, ValidHostExe, EvalError));
	TestFalse(
		TEXT("Missing external diff tool reports failure"),
		FGitQuayAssetCore::FGitQuayDiffDumpTracker::EvaluateExternalDiffOutcome(
			true, false, TEXT("P4Merge_NonExistent_GitQuay.exe"), EvalError));

	IFileManager::Get().DeleteDirectory(*TempDiffDir, false, true);

	// 2. End-to-end UE IAssetTools::DiffAssets with pre-existing dumps in Saved/Diff.
	const FString DiffDir = FPaths::DiffDir();
	IFileManager::Get().MakeDirectory(*DiffDir, true);

	UPackage* PkgOld = CreatePackage(TEXT("/Temp/GitQuayDiffAutoTest_Old"));
	UPackage* PkgNew = CreatePackage(TEXT("/Temp/GitQuayDiffAutoTest_New"));
	UCurveFloat* OldCurve = NewObject<UCurveFloat>(PkgOld, TEXT("GitQuayRestartCurve"));
	UCurveFloat* NewCurve = NewObject<UCurveFloat>(PkgNew, TEXT("GitQuayRestartCurve"));

	// Pre-populate Saved/Diff dumps as left behind by a prior editor run (both Text*.txt and Temp*.json).
	const FString SavedDump0 = FPaths::Combine(DiffDir, TEXT("TextGitQuayRestartCurve-0.txt"));
	const FString SavedDump1 = FPaths::Combine(DiffDir, TEXT("TextGitQuayRestartCurve-1.txt"));
	const FString SavedJson0 = FPaths::Combine(DiffDir, TEXT("TempGitQuayRestartCurve-HEAD.json"));
	const FString SavedJson1 = FPaths::Combine(DiffDir, TEXT("TempGitQuayRestartCurve-Local.json"));
	FFileHelper::SaveStringToFile(TEXT("stale dump 0"), *SavedDump0);
	FFileHelper::SaveStringToFile(TEXT("stale dump 1"), *SavedDump1);
	FFileHelper::SaveStringToFile(TEXT("{}"), *SavedJson0);
	FFileHelper::SaveStringToFile(TEXT("{}"), *SavedJson1);

	UEditorLoadingSavingSettings* MutableSettings = GetMutableDefault<UEditorLoadingSavingSettings>();
	const FString OriginalDiffTool = MutableSettings->TextDiffToolPath.FilePath;

	// Case A: Valid external tool succeeds even when Saved/Diff already had those exact dump filenames.
	MutableSettings->TextDiffToolPath.FilePath = ValidHostExe;
	TArray<TStrongObjectPtr<UPackage>> TempPackagesA;
	FString DiffErrorA;
	const bool bOpenedWithPreExistingDumps = FGitQuayAssetCore::ExecuteDiffOnLoadedAssets(
		OldCurve,
		NewCurve,
		TEXT("/Temp/GitQuayRestartCurve"),
		TEXT("HEAD"),
		TEXT("Local"),
		TempPackagesA,
		DiffErrorA);
	TestTrue(
		FString::Printf(TEXT("External diff must succeed with pre-existing dumps (err='%s')"), *DiffErrorA),
		bOpenedWithPreExistingDumps);

	// Case B: Missing external diff tool (unattended decline / missing P4Merge.exe) reports failure.
	MutableSettings->TextDiffToolPath.FilePath = TEXT("C:\\NonExistent\\P4Merge_Missing_GitQuay.exe");
	TArray<TStrongObjectPtr<UPackage>> TempPackagesB;
	FString DiffErrorB;
	const bool bOpenedWithMissingTool = FGitQuayAssetCore::ExecuteDiffOnLoadedAssets(
		OldCurve,
		NewCurve,
		TEXT("/Temp/GitQuayRestartCurve"),
		TEXT("HEAD"),
		TEXT("Local"),
		TempPackagesB,
		DiffErrorB);
	TestFalse(TEXT("Missing external diff tool must report failure"), bOpenedWithMissingTool);
	TestFalse(TEXT("Missing tool failure must populate OutError"), DiffErrorB.IsEmpty());

	MutableSettings->TextDiffToolPath.FilePath = OriginalDiffTool;
	IFileManager::Get().Delete(*SavedDump0, false, true, true);
	IFileManager::Get().Delete(*SavedDump1, false, true, true);
	IFileManager::Get().Delete(*SavedJson0, false, true, true);
	IFileManager::Get().Delete(*SavedJson1, false, true, true);

	return true;
}
#endif
