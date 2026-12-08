using UnrealBuildTool;

public class GitQuayEditorPlugin : ModuleRules
{
	public GitQuayEditorPlugin(ReadOnlyTargetRules Target) : base(Target)
	{
		PCHUsage = PCHUsageMode.UseExplicitOrSharedPCHs;

		PublicDependencyModuleNames.AddRange(
			new string[]
			{
				"Core",
				"CoreUObject",
				"Engine"
			}
		);

		PrivateDependencyModuleNames.AddRange(
			new string[]
			{
				"AssetRegistry",
				"AssetTools",
				"Json",
				"JsonUtilities",
				"Networking",
				"Projects",
				"Slate",
				"SlateCore",
				"Sockets",
				"UnrealEd"
			}
		);
	}
}
