import type {
  BranchTreeResponse,
  FileDiffResponse,
  LfsLocksResponse,
  LocalChangesResponse,
  ProjectDashboardResponse,
  ProjectEntry,
  UpdateCheckResult,
} from "../bindings";
import type { Locale } from "../i18n";
import type { TaskTrackerBranchItem } from "./branches";
import type { WorkspaceInitialState } from "../store/workspaceStore";

export type DevDemoPreset =
  | "classic-unreal"
  | "classic-generic"
  | "classic-empty"
  | "modern-unreal"
  | "modern-generic";

const DEMO_APP_INFO = {
  name: "GitQuay",
  version: "0.1.0-qa.3",
  os: "windows",
  arch: "x86_64",
};

const DEMO_UPDATE_AVAILABLE: UpdateCheckResult = {
  channel: "qa",
  endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
  currentVersion: "0.1.0-qa.3",
  updateAvailable: true,
  version: "0.1.0-qa.4",
  pubDate: "2026-12-09T11:30:00Z",
  releaseNotes: "- Compact DGS-inspired Classic layout\n- Native folder picker & project management\n- AIDE-style bottom status bar update indicator",
  signaturePolicy: "Ed25519 (minisign)",
};

function buildUnrealDemoData(): {
  projects: ProjectEntry[];
  activeProjectId: string;
  dashboardsByProject: Record<string, ProjectDashboardResponse>;
  branchTreesByProject: Record<string, BranchTreeResponse>;
  lfsLocksByProject: Record<string, LfsLocksResponse>;
  myTasks: TaskTrackerBranchItem[];
  localChanges: LocalChangesResponse;
  initialFileDiffs: Record<string, FileDiffResponse>;
} {
  const projAs: ProjectEntry = {
    id: "proj-as",
    name: "AS",
    path: "E:/Radar/Projects/as_game",
    projectFile: "AS.uproject",
    adapterId: "unreal",
    enginePathOverride: null,
    customOverrides: {},
  };
  const projDgs: ProjectEntry = {
    id: "proj-dgs",
    name: "dgs_project",
    path: "E:/Radar/Projects/dgs_project",
    projectFile: "dgs_project.uproject",
    adapterId: "unreal",
    enginePathOverride: null,
    customOverrides: {},
  };
  const projAre: ProjectEntry = {
    id: "proj-are",
    name: "StarlightGame",
    path: "E:/Radar/Projects/StarlightGame",
    projectFile: "StarlightGame.uproject",
    adapterId: "unreal",
    enginePathOverride: null,
    customOverrides: {},
  };

  const unrealActions = [
    {
      id: "start_standalone",
      label: "Start Standalone",
      i18NKey: "adapter.unreal.startStandalone",
      icon: "play",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    },
    {
      id: "open_editor",
      label: "Open in Unreal Editor",
      i18NKey: "adapter.unreal.openEditor",
      icon: "unreal",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: true,
    },
    {
      id: "open_sln",
      label: "Open .sln",
      i18NKey: "adapter.unreal.openSln",
      icon: "file-code",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    },
    {
      id: "build_project",
      label: "Build Project",
      i18NKey: "adapter.unreal.buildProject",
      icon: "hammer",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: true,
      isPrimary: false,
    },
    {
      id: "generate_project_files",
      label: "Generate Project Files",
      i18NKey: "adapter.unreal.generateProjectFiles",
      icon: "wrench",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: true,
      isPrimary: false,
    },
    {
      id: "install_plugin",
      label: "Update UE Plugin",
      i18NKey: "adapter.unreal.updatePlugin",
      icon: "plugin",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    },
  ];

  const areDashboard: ProjectDashboardResponse = {
    projectId: projAre.id,
    projectName: projAre.name,
    repoPath: projAre.path,
    adapterId: "unreal",
    adapterDisplayName: "Unreal Engine",
    branch: {
      oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      head: "feature/PROJ-42",
      upstream: "origin/feature/PROJ-42",
      ahead: 1,
      behind: 2,
      detached: false,
      initial: false,
    },
    modifiedCount: 5,
    stagedCount: 1,
    unstagedCount: 3,
    untrackedCount: 1,
    lastCommit: {
      hash: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      shortHash: "95cc367",
      authorName: "Alexander",
      authorEmail: "alexander@basov.link",
      authoredAt: new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString(),
      subject: "PROJ-42 Tune vehicle suspension damping curves",
      body: "",
    },
    userName: "Alexander",
    userEmail: "alexander@basov.link",
    remoteName: "origin",
    remoteUrl: "git@github.com:Allexin/StarlightGame.git",
    online: true,
    pluginStatus: {
      connected: true,
      session: {
        sessionId: 1,
        transport: "TCP_JSON_RPC",
        protocolVersion: 1,
        projectName: "StarlightGame",
        projectPath: projAre.path,
        ueVersion: "5.4",
        pid: 14220,
        pluginVersion: "1.0.0",
      },
    },
    adapterActions: unrealActions,
    recovery: { kind: "CLEAN" },
    activeTransaction: null,
    conflictsCount: 0,
    lfsLocksEnabled: true,
  };

  const asDashboard: ProjectDashboardResponse = {
    ...areDashboard,
    projectId: projAs.id,
    projectName: projAs.name,
    repoPath: projAs.path,
    branch: {
      oid: "1111111111111111111111111111111111111111",
      head: "main",
      upstream: "origin/main",
      ahead: 0,
      behind: 0,
      detached: false,
      initial: false,
    },
    modifiedCount: 0,
    stagedCount: 0,
    unstagedCount: 0,
    untrackedCount: 0,
    remoteUrl: "git@github.com:Allexin/as_game.git",
    pluginStatus: { connected: false, session: null },
    lfsLocksEnabled: false,
  };

  const dgsDashboard: ProjectDashboardResponse = {
    ...asDashboard,
    projectId: projDgs.id,
    projectName: projDgs.name,
    repoPath: projDgs.path,
    remoteUrl: "git@github.com:Allexin/dgs_project.git",
  };

  const makeUnrealTree = (projectId: string): BranchTreeResponse => ({
    projectId,
    currentBranch: projectId === projAre.id ? "feature/PROJ-42" : "main",
    detached: false,
    headOid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
    favorites: [
      {
        name: "main",
        refname: "refs/heads/main",
        oid: "1111111111111111111111111111111111111111",
        kind: "LOCAL",
        remoteName: null,
        branchName: "main",
        upstream: "origin/main",
        isCurrent: projectId !== projAre.id,
        isFavorite: true,
        taskKey: null,
      },
      {
        name: "origin/release/2.4",
        refname: "refs/remotes/origin/release/2.4",
        oid: "2222222222222222222222222222222222222222",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "release/2.4",
        upstream: null,
        isCurrent: false,
        isFavorite: true,
        taskKey: null,
      },
    ],
    local: [
      {
        name: "feature/PROJ-42",
        refname: "refs/heads/feature/PROJ-42",
        oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
        kind: "LOCAL",
        remoteName: null,
        branchName: "feature/PROJ-42",
        upstream: "origin/feature/PROJ-42",
        isCurrent: projectId === projAre.id,
        isFavorite: false,
        taskKey: "PROJ-42",
      },
      {
        name: "main",
        refname: "refs/heads/main",
        oid: "1111111111111111111111111111111111111111",
        kind: "LOCAL",
        remoteName: null,
        branchName: "main",
        upstream: "origin/main",
        isCurrent: projectId !== projAre.id,
        isFavorite: true,
        taskKey: null,
      },
      {
        name: "bugfix/PROJ-99",
        refname: "refs/heads/bugfix/PROJ-99",
        oid: "3333333333333333333333333333333333333333",
        kind: "LOCAL",
        remoteName: null,
        branchName: "bugfix/PROJ-99",
        upstream: "origin/bugfix/PROJ-99",
        isCurrent: false,
        isFavorite: false,
        taskKey: "PROJ-99",
      },
    ],
    remotes: [
      {
        name: "origin/main",
        refname: "refs/remotes/origin/main",
        oid: "1111111111111111111111111111111111111111",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "main",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
      {
        name: "origin/dev",
        refname: "refs/remotes/origin/dev",
        oid: "4444444444444444444444444444444444444444",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "dev",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
      {
        name: "origin/release/2.4",
        refname: "refs/remotes/origin/release/2.4",
        oid: "2222222222222222222222222222222222222222",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "release/2.4",
        upstream: null,
        isCurrent: false,
        isFavorite: true,
        taskKey: null,
      },
      {
        name: "origin/feature/lighting-pass",
        refname: "refs/remotes/origin/feature/lighting-pass",
        oid: "5555555555555555555555555555555555555555",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "feature/lighting-pass",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
    ],
    favoriteNames: ["main", "origin/release/2.4"],
  });

  const lfsLocks: LfsLocksResponse = {
    projectId: projAre.id,
    locks: [
      {
        id: "lock-1",
        path: "Content/Maps/MainArena.umap",
        owner: "Alexander",
        lockedAt: "2026-12-09T09:15:00Z",
        isMine: true,
      },
      {
        id: "lock-2",
        path: "Content/Vehicles/Buggy_BP.uasset",
        owner: "Nina",
        lockedAt: "2026-12-09T10:40:00Z",
        isMine: false,
      },
    ],
    totalCount: 2,
    verified: true,
    policy: {
      enabled: true,
      autoUnlockOnCommit: true,
      autoUnlockOnRevert: false,
    },
  };

  const myTasks: TaskTrackerBranchItem[] = [
    {
      key: "PROJ-42",
      title: "Tune vehicle suspension damping curves",
      taskType: "Story",
      branchHint: "feature/PROJ-42",
      statusLabel: "In Progress",
      statusCategory: "in_progress",
      priority: "High",
      url: "https://tracker.studio.dev/browse/PROJ-42",
    },
    {
      key: "PROJ-99",
      title: "Fix desert map skybox seam",
      taskType: "Bug",
      branchHint: "bugfix/PROJ-99",
      statusLabel: "To Do",
      statusCategory: "todo",
      priority: "Medium",
      url: "https://tracker.studio.dev/browse/PROJ-99",
    },
  ];

  const localChanges: LocalChangesResponse = {
    projectId: projAre.id,
    branch: areDashboard.branch,
    suggestedCommitPrefix: "PROJ-42 ",
    autoPrefixEnabled: true,
    items: [
      {
        path: "Source/Vehicles/SuspensionComponent.cpp",
        origPath: null,
        kind: "ORDINARY",
        xy: ".M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "Content/Vehicles/Buggy_BP.uasset",
        origPath: null,
        kind: "ORDINARY",
        xy: "M.",
        indexStatus: "M",
        worktreeStatus: ".",
        staged: true,
        unstaged: false,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: true,
        category: "CONTENT",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset",
        origPath: null,
        kind: "ORDINARY",
        xy: ".M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: true,
        category: "CONTENT",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "Config/DefaultGame.ini",
        origPath: null,
        kind: "ORDINARY",
        xy: ".M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "OTHER",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "docs/tuning-notes.md",
        origPath: null,
        kind: "UNTRACKED",
        xy: "??",
        indexStatus: "?",
        worktreeStatus: "?",
        staged: false,
        unstaged: true,
        isUntracked: true,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "OTHER",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
    ],
    localIgnorePaths: [],
    hasUnmerged: false,
    totalCount: 5,
    stagedCount: 1,
    unstagedCount: 3,
    untrackedCount: 1,
    locallyIgnoredCount: 0,
  };

  const initialFileDiffs: Record<string, FileDiffResponse> = {
    "Source/Vehicles/SuspensionComponent.cpp": {
      path: "Source/Vehicles/SuspensionComponent.cpp",
      scope: "HEAD",
      patch: [
        "diff --git a/Source/Vehicles/SuspensionComponent.cpp b/Source/Vehicles/SuspensionComponent.cpp",
        "index 3a92d10..8f4c219 100644",
        "--- a/Source/Vehicles/SuspensionComponent.cpp",
        "+++ b/Source/Vehicles/SuspensionComponent.cpp",
        "@@ -42,7 +42,9 @@ float USuspensionComponent::ComputeDampingForce(float CompressionVelocity) const",
        " {",
        "   const float BaseRatio = FMath::Clamp(DampingRatio, 0.1f, 2.0f);",
        "-  return CompressionVelocity * SpringStiffness * BaseRatio * 0.45f;",
        "+  const float ReboundScale = CompressionVelocity < 0.0f ? ReboundMultiplier : 1.0f;",
        "+  const float TunedForce = CompressionVelocity * SpringStiffness * BaseRatio * 0.62f;",
        "+  return TunedForce * ReboundScale;",
        " }",
      ].join("\n"),
      isBinary: false,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
    "Content/Vehicles/Buggy_BP.uasset": {
      path: "Content/Vehicles/Buggy_BP.uasset",
      scope: "HEAD",
      patch: "",
      isBinary: true,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "UNREAL_ASSET",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: true,
        editorExe: null,
        projectFile: "E:/Radar/Projects/StarlightGame/StarlightGame.uproject",
        warning: null,
      },
    },
    "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset": {
      path: "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset",
      scope: "HEAD",
      patch: "",
      isBinary: true,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "UNREAL_ASSET",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: true,
        editorExe: null,
        projectFile: "E:/Radar/Projects/StarlightGame/StarlightGame.uproject",
        warning: null,
      },
    },
    "Config/DefaultGame.ini": {
      path: "Config/DefaultGame.ini",
      scope: "HEAD",
      patch: [
        "diff --git a/Config/DefaultGame.ini b/Config/DefaultGame.ini",
        "index 9a12b41..c44e901 100644",
        "--- a/Config/DefaultGame.ini",
        "+++ b/Config/DefaultGame.ini",
        "@@ -12,3 +12,4 @@",
        " [/Script/StarlightGame.VehicleSettings]",
        "-DefaultDampingRatio=0.45",
        "+DefaultDampingRatio=0.62",
        "+ReboundMultiplier=1.15",
      ].join("\n"),
      isBinary: false,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
    "docs/tuning-notes.md": {
      path: "docs/tuning-notes.md",
      scope: "HEAD",
      patch: [
        "--- /dev/null",
        "+++ b/docs/tuning-notes.md",
        "@@ -0,0 +1,3 @@",
        "+# PROJ-42 Suspension Tuning",
        "+- Raised base damping ratio from 0.45 to 0.62 for desert dunes.",
        "+- Added rebound multiplier (1.15x) to reduce bounce after jumps.",
      ].join("\n"),
      isBinary: false,
      isUntracked: true,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
  };

  return {
    projects: [projAs, projDgs, projAre],
    activeProjectId: projAre.id,
    dashboardsByProject: {
      [projAs.id]: asDashboard,
      [projDgs.id]: dgsDashboard,
      [projAre.id]: areDashboard,
    },
    branchTreesByProject: {
      [projAs.id]: makeUnrealTree(projAs.id),
      [projDgs.id]: makeUnrealTree(projDgs.id),
      [projAre.id]: makeUnrealTree(projAre.id),
    },
    lfsLocksByProject: {
      [projAre.id]: lfsLocks,
    },
    myTasks,
    localChanges,
    initialFileDiffs,
  };
}

function buildGenericDemoData(): {
  projects: ProjectEntry[];
  activeProjectId: string;
  dashboardsByProject: Record<string, ProjectDashboardResponse>;
  branchTreesByProject: Record<string, BranchTreeResponse>;
  localChanges: LocalChangesResponse;
  initialFileDiffs: Record<string, FileDiffResponse>;
} {
  const projGitQuay: ProjectEntry = {
    id: "proj-gitquay",
    name: "GitQuay",
    path: "E:/Projects/GitQuay",
    projectFile: null,
    adapterId: "generic",
    enginePathOverride: null,
    customOverrides: {},
  };
  const projTools: ProjectEntry = {
    id: "proj-tools",
    name: "BuildTools",
    path: "E:/Projects/BuildTools",
    projectFile: null,
    adapterId: "generic",
    enginePathOverride: null,
    customOverrides: {},
  };

  const genericActions = [
    {
      id: "open_folder",
      label: "Open Folder",
      i18NKey: "adapter.generic.openFolder",
      icon: "folder",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    },
    {
      id: "open_terminal",
      label: "Open Terminal",
      i18NKey: "adapter.generic.openTerminal",
      icon: "terminal",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    },
    {
      id: "open_ide",
      label: "Open in IDE",
      i18NKey: "adapter.generic.openIde",
      icon: "code",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: true,
    },
  ];

  const gqDashboard: ProjectDashboardResponse = {
    projectId: projGitQuay.id,
    projectName: projGitQuay.name,
    repoPath: projGitQuay.path,
    adapterId: "generic",
    adapterDisplayName: "Generic Git Repository",
    branch: {
      oid: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
      head: "main",
      upstream: "origin/main",
      ahead: 1,
      behind: 0,
      detached: false,
      initial: false,
    },
    modifiedCount: 3,
    stagedCount: 1,
    unstagedCount: 2,
    untrackedCount: 0,
    lastCommit: {
      hash: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
      shortHash: "a4b8c9d",
      authorName: "Alexander",
      authorEmail: "alexander@basov.link",
      authoredAt: new Date(Date.now() - 35 * 60 * 1000).toISOString(),
      subject: "Redesign Classic layout and add project picker",
      body: "",
    },
    userName: "Alexander",
    userEmail: "alexander@basov.link",
    remoteName: "origin",
    remoteUrl: "git@github.com:Allexin/GitQuay.git",
    online: true,
    pluginStatus: { connected: false, session: null },
    adapterActions: genericActions,
    recovery: { kind: "CLEAN" },
    activeTransaction: null,
    conflictsCount: 0,
    lfsLocksEnabled: false,
  };

  const toolsDashboard: ProjectDashboardResponse = {
    ...gqDashboard,
    projectId: projTools.id,
    projectName: projTools.name,
    repoPath: projTools.path,
    branch: {
      oid: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      head: "develop",
      upstream: "origin/develop",
      ahead: 0,
      behind: 0,
      detached: false,
      initial: false,
    },
    modifiedCount: 0,
    stagedCount: 0,
    unstagedCount: 0,
    remoteUrl: "git@github.com:Allexin/BuildTools.git",
  };

  const makeGenericTree = (projectId: string): BranchTreeResponse => ({
    projectId,
    currentBranch: projectId === projGitQuay.id ? "main" : "develop",
    detached: false,
    headOid: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
    favorites: [
      {
        name: "main",
        refname: "refs/heads/main",
        oid: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
        kind: "LOCAL",
        remoteName: null,
        branchName: "main",
        upstream: "origin/main",
        isCurrent: projectId === projGitQuay.id,
        isFavorite: true,
        taskKey: null,
      },
    ],
    local: [
      {
        name: "main",
        refname: "refs/heads/main",
        oid: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
        kind: "LOCAL",
        remoteName: null,
        branchName: "main",
        upstream: "origin/main",
        isCurrent: projectId === projGitQuay.id,
        isFavorite: true,
        taskKey: null,
      },
      {
        name: "feature/ui-redesign",
        refname: "refs/heads/feature/ui-redesign",
        oid: "c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0",
        kind: "LOCAL",
        remoteName: null,
        branchName: "feature/ui-redesign",
        upstream: "origin/feature/ui-redesign",
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
    ],
    remotes: [
      {
        name: "origin/main",
        refname: "refs/remotes/origin/main",
        oid: "a4b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "main",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
      {
        name: "origin/qa",
        refname: "refs/remotes/origin/qa",
        oid: "d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "qa",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
    ],
    favoriteNames: ["main"],
  });

  const localChanges: LocalChangesResponse = {
    projectId: projGitQuay.id,
    branch: gqDashboard.branch,
    suggestedCommitPrefix: null,
    autoPrefixEnabled: false,
    items: [
      {
        path: "src/layouts/ClassicLayout.tsx",
        origPath: null,
        kind: "ORDINARY",
        xy: "M.",
        indexStatus: "M",
        worktreeStatus: ".",
        staged: true,
        unstaged: false,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "src/components/ClassicProjectPane.tsx",
        origPath: null,
        kind: "ORDINARY",
        xy: ".M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "src-tauri/src/commands.rs",
        origPath: null,
        kind: "ORDINARY",
        xy: ".M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
    ],
    localIgnorePaths: [],
    hasUnmerged: false,
    totalCount: 3,
    stagedCount: 1,
    unstagedCount: 2,
    untrackedCount: 0,
    locallyIgnoredCount: 0,
  };

  const initialFileDiffs: Record<string, FileDiffResponse> = {
    "src/layouts/ClassicLayout.tsx": {
      path: "src/layouts/ClassicLayout.tsx",
      scope: "HEAD",
      patch: [
        "diff --git a/src/layouts/ClassicLayout.tsx b/src/layouts/ClassicLayout.tsx",
        "index 51a9c02..a94e711 100644",
        "--- a/src/layouts/ClassicLayout.tsx",
        "+++ b/src/layouts/ClassicLayout.tsx",
        "@@ -42,5 +42,6 @@ export function ClassicLayout() {",
        "-  <div className=\"grid grid-cols-1 lg:grid-cols-12 gap-4 p-4\">",
        "+  <div className=\"grid grid-cols-1 md:grid-cols-12 gap-2 p-2\">",
        "+    {/* Left 40% Branch Tree | Right 60% Compact Metadata & Actions */}",
      ].join("\n"),
      isBinary: false,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
    "src/components/ClassicProjectPane.tsx": {
      path: "src/components/ClassicProjectPane.tsx",
      scope: "HEAD",
      patch: [
        "diff --git a/src/components/ClassicProjectPane.tsx b/src/components/ClassicProjectPane.tsx",
        "index 0000000..4410cd2 100644",
        "--- a/src/components/ClassicProjectPane.tsx",
        "+++ b/src/components/ClassicProjectPane.tsx",
        "@@ -1,3 +1,4 @@",
        "+// High-density DGS-inspired 6-row metadata block & grouped actions",
        "+export function ClassicProjectPane() {",
      ].join("\n"),
      isBinary: false,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
    "src-tauri/src/commands.rs": {
      path: "src-tauri/src/commands.rs",
      scope: "HEAD",
      patch: [
        "diff --git a/src-tauri/src/commands.rs b/src-tauri/src/commands.rs",
        "index 88b12a0..f23e904 100644",
        "--- a/src-tauri/src/commands.rs",
        "+++ b/src-tauri/src/commands.rs",
        "@@ -132,3 +132,7 @@ pub fn list_projects(",
        "+#[tauri::command]",
        "+#[specta::specta]",
        "+pub async fn pick_directory(title: Option<String>) -> Result<Option<String>, AppError> {",
      ].join("\n"),
      isBinary: false,
      isUntracked: false,
      truncated: false,
      diffTool: {
        kind: "TEXT",
        diffCommand: null,
        mergeCommand: null,
        supportsLiveEditorDiff: false,
        editorExe: null,
        projectFile: null,
        warning: null,
      },
    },
  };

  return {
    projects: [projGitQuay, projTools],
    activeProjectId: projGitQuay.id,
    dashboardsByProject: {
      [projGitQuay.id]: gqDashboard,
      [projTools.id]: toolsDashboard,
    },
    branchTreesByProject: {
      [projGitQuay.id]: makeGenericTree(projGitQuay.id),
      [projTools.id]: makeGenericTree(projTools.id),
    },
    localChanges,
    initialFileDiffs,
  };
}

/**
 * Parses `?demo=classic-unreal | classic-generic | classic-empty | modern-unreal | modern-generic`
 * in development mode (`import.meta.env.DEV`) to provide deterministic visual-review states.
 */
export function resolveDevDemoInitialState(): WorkspaceInitialState | undefined {
  if (!import.meta.env.DEV || typeof window === "undefined") {
    return undefined;
  }

  const params = new URLSearchParams(window.location.search);
  const preset = params.get("demo") as DevDemoPreset | null;
  if (!preset) {
    return undefined;
  }

  const themeParam = params.get("theme");
  const theme = themeParam === "light" ? "light" : "dark";
  const langParam = params.get("lang");
  const locale: Locale = langParam === "ru" ? "ru" : "en";
  const tabsParam = Number.parseInt(params.get("tabs") ?? "", 10);
  const extraTabCount =
    Number.isFinite(tabsParam) && tabsParam > 3 ? Math.min(tabsParam - 3, 25) : 0;

  switch (preset) {
    case "classic-unreal": {
      const data = buildUnrealDemoData();
      const extraProjects: ProjectEntry[] = Array.from({ length: extraTabCount }, (_, idx) => ({
        id: `proj-extra-${idx + 1}`,
        name: `StudioProject_${idx + 1}`,
        path: `E:/Radar/Projects/StudioProject_${idx + 1}`,
        projectFile: `StudioProject_${idx + 1}.uproject`,
        adapterId: "unreal",
        enginePathOverride: null,
        customOverrides: {},
      }));
      return {
        appInfo: DEMO_APP_INFO,
        isDemoMode: true,
        updateCheck: DEMO_UPDATE_AVAILABLE,
        locale,
        settings: { uiLayout: "classic", theme, language: locale, updateChannel: "qa" },
        projects: [...data.projects, ...extraProjects],
        activeProjectId: data.activeProjectId,
        dashboardsByProject: data.dashboardsByProject,
        branchTreesByProject: data.branchTreesByProject,
        lfsLocksByProject: data.lfsLocksByProject,
        myTasks: data.myTasks,
        localChanges: data.localChanges,
        initialFileDiffs: data.initialFileDiffs,
        activeView: "dashboard",
      };
    }
    case "classic-generic": {
      const data = buildGenericDemoData();
      return {
        appInfo: DEMO_APP_INFO,
        isDemoMode: true,
        updateCheck: DEMO_UPDATE_AVAILABLE,
        locale,
        settings: { uiLayout: "classic", theme, language: locale, updateChannel: "qa" },
        projects: data.projects,
        activeProjectId: data.activeProjectId,
        dashboardsByProject: data.dashboardsByProject,
        branchTreesByProject: data.branchTreesByProject,
        localChanges: data.localChanges,
        initialFileDiffs: data.initialFileDiffs,
        activeView: "dashboard",
      };
    }
    case "classic-empty":
      return {
        appInfo: DEMO_APP_INFO,
        isDemoMode: true,
        updateCheck: DEMO_UPDATE_AVAILABLE,
        locale,
        settings: { uiLayout: "classic", theme, language: locale, updateChannel: "qa" },
        projects: [],
        activeProjectId: null,
        activeView: "dashboard",
      };
    case "modern-unreal": {
      const data = buildUnrealDemoData();
      return {
        appInfo: DEMO_APP_INFO,
        isDemoMode: true,
        updateCheck: DEMO_UPDATE_AVAILABLE,
        locale,
        settings: { uiLayout: "modern", theme, language: locale, updateChannel: "qa" },
        projects: data.projects,
        activeProjectId: data.activeProjectId,
        dashboardsByProject: data.dashboardsByProject,
        branchTreesByProject: data.branchTreesByProject,
        lfsLocksByProject: data.lfsLocksByProject,
        myTasks: data.myTasks,
        localChanges: data.localChanges,
        initialFileDiffs: data.initialFileDiffs,
        activeView: "dashboard",
      };
    }
    case "modern-generic": {
      const data = buildGenericDemoData();
      return {
        appInfo: DEMO_APP_INFO,
        isDemoMode: true,
        updateCheck: DEMO_UPDATE_AVAILABLE,
        locale,
        settings: { uiLayout: "modern", theme, language: locale, updateChannel: "qa" },
        projects: data.projects,
        activeProjectId: data.activeProjectId,
        dashboardsByProject: data.dashboardsByProject,
        branchTreesByProject: data.branchTreesByProject,
        localChanges: data.localChanges,
        initialFileDiffs: data.initialFileDiffs,
        activeView: "dashboard",
      };
    }
    default:
      return undefined;
  }
}
