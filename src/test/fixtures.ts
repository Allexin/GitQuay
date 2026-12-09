import type {
  AppError,
  BranchTreeResponse,
  FileDiffResponse,
  LfsLocksResponse,
  LocalChangesResponse,
  ProjectDashboardResponse,
  ProjectEntry,
  RecoveryState,
  TransactionJournal,
  TransactionState,
  TransactionStatusResponse,
} from "../bindings";

export function makeProject(overrides: Partial<ProjectEntry> = {}): ProjectEntry {
  return {
    id: "proj-unreal",
    name: "StarlightGame",
    path: "E:/Projects/StarlightGame",
    projectFile: "StarlightGame.uproject",
    adapterId: "unreal",
    enginePathOverride: null,
    customOverrides: {},
    ...overrides,
  };
}

export function makeDashboard(
  overrides: Partial<ProjectDashboardResponse> = {},
): ProjectDashboardResponse {
  return {
    projectId: "proj-unreal",
    projectName: "StarlightGame",
    repoPath: "E:/Projects/StarlightGame",
    adapterId: "unreal",
    adapterDisplayName: "Unreal Engine",
    branch: {
      oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      head: "feature/PROJ-42",
      upstream: "origin/feature/PROJ-42",
      ahead: 2,
      behind: 3,
      detached: false,
      initial: false,
    },
    modifiedCount: 4,
    stagedCount: 1,
    unstagedCount: 2,
    untrackedCount: 1,
    lastCommit: {
      hash: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      shortHash: "95cc367",
      authorName: "Allex",
      authorEmail: "allex@studio.dev",
      authoredAt: new Date(Date.now() - 15 * 60 * 1000).toISOString(),
      subject: "PROJ-42 Tune vehicle suspension damping",
      body: "",
    },
    userName: "Allex",
    userEmail: "allex@studio.dev",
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
        projectPath: "E:/Projects/StarlightGame",
        ueVersion: "5.4",
        pid: 14220,
        pluginVersion: "1.0.0",
      },
    },
    adapterActions: [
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
        id: "open_sln",
        label: "Open .sln",
        i18NKey: "adapter.unreal.openSln",
        icon: "file-code",
        enabled: false,
        disabledReason: "Solution file (.sln) not found. Generate project files first.",
        requiresMutationLane: false,
        isPrimary: false,
      },
    ],
    recovery: { kind: "CLEAN" },
    activeTransaction: null,
    conflictsCount: 0,
    lfsLocksEnabled: true,
    ...overrides,
  };
}

export function makeBranchTree(projectId: string = "proj-unreal"): BranchTreeResponse {
  return {
    projectId,
    currentBranch: "feature/PROJ-42",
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
        isCurrent: true,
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
        isCurrent: false,
        isFavorite: true,
        taskKey: null,
      },
    ],
    remotes: [
      {
        name: "origin/release/1.2",
        refname: "refs/remotes/origin/release/1.2",
        oid: "2222222222222222222222222222222222222222",
        kind: "REMOTE",
        remoteName: "origin",
        branchName: "release/1.2",
        upstream: null,
        isCurrent: false,
        isFavorite: false,
        taskKey: null,
      },
    ],
    favoriteNames: ["main"],
  };
}

export function makeLfsLocks(projectId: string = "proj-unreal"): LfsLocksResponse {
  return {
    projectId,
    locks: [
      {
        id: "lock-1",
        path: "Content/Maps/MainArena.umap",
        owner: "Allex",
        lockedAt: "2026-12-08T10:00:00Z",
        isMine: true,
      },
      {
        id: "lock-2",
        path: "Content/Vehicles/Buggy.uasset",
        owner: "Nina",
        lockedAt: "2026-12-08T11:00:00Z",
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
}

export function makeAppError(overrides: Partial<AppError> = {}): AppError {
  return {
    category: "GIT_PUSH_REJECTED",
    stage: "push.send",
    title: "Push Rejected by Server",
    message: "Remote branch has newer commits. Update from server first.",
    technical: {
      command: "git push --porcelain origin feature/PROJ-42",
      exitCode: 1,
      stdoutTail: "! refs/heads/feature/PROJ-42:refs/heads/feature/PROJ-42 [rejected] (non-fast-forward)",
      stderrTail: "error: failed to push some refs",
      filePath: "E:/Projects/StarlightGame",
      lockingProcess: null,
      lockingProcesses: [],
    },
    recoveryActions: [
      { kind: "UPDATE_FROM_SERVER" },
      { kind: "RETRY" },
      { kind: "COPY_DIAGNOSTIC_BUNDLE" },
    ],
    recoverable: true,
    ...overrides,
  };
}

export function makeTransactionRecoveryState(
  unmergedFiles: string[] = ["Content/Player.uasset"],
  options?: {
    interruptedState?: TransactionState;
    canRollback?: boolean;
    canResume?: boolean;
    canMarkResolved?: boolean;
    cleanupOnly?: boolean;
  },
): RecoveryState {
  const interruptedState = options?.interruptedState ?? "MERGE_CONFLICTS";
  const cleanupOnly = options?.cleanupOnly ?? false;
  const canRollback = options?.canRollback ?? interruptedState !== "FINALIZING";
  const canResume =
    options?.canResume ??
    (interruptedState === "MERGE_CONFLICTS" ||
      interruptedState === "LOCAL_CONFLICTS" ||
      interruptedState === "READY_TO_REVIEW" ||
      (interruptedState === "FINALIZING" && cleanupOnly));
  const canMarkResolved =
    options?.canMarkResolved ??
    ((interruptedState === "READY_TO_REVIEW" && unmergedFiles.length === 0) ||
      (interruptedState === "FINALIZING" && cleanupOnly));

  return {
    kind: "TRANSACTION_RECOVERY_REQUIRED",
    journal: {
      version: 1,
      id: "20261208-120000-8f3a1c",
      operation: "pull",
      state: "RECOVERY_REQUIRED",
      startedAt: "2026-12-08T12:00:00Z",
      originalBranch: "feature/PROJ-42",
      originalHead: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      targetRef: "origin/feature/PROJ-42",
      targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
      hasLocalChanges: true,
      cleanupOnly,
      pendingLocalConflicts: [],
      conflictedPaths: [],
      resolvedConflicts: {},
      expectedHead: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      expectedReviewIndexTree: null,
      pendingPhase2MarkerCleanup: false,
      createTrackingFromRef: null,
      snapshots: {
        indexTree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        indexRef: "refs/gitquay/tx/20261208-120000-8f3a1c/index",
        worktreeRef: "refs/gitquay/tx/20261208-120000-8f3a1c/worktree",
        worktreeCommit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        untrackedColliding: [],
        rawWorktreeFiles: {},
      },
    },
    interruptedState,
    unmergedFiles,
    canRollback,
    canResume,
    canMarkResolved,
  };
}

export function makeExternalGitState(
  kind: "MERGE" | "REBASE" | "CHERRY_PICK" | "REVERT" | "BISECT" | "SEQUENCER" = "MERGE",
): RecoveryState {
  return {
    kind: "EXTERNAL_GIT_STATE",
    state: {
      kind,
      markerPath: "E:/Projects/StarlightGame/.git/MERGE_HEAD",
    },
  };
}

export function makeLocalChanges(
  overrides: Partial<LocalChangesResponse> = {},
): LocalChangesResponse {
  return {
    projectId: "proj-unreal",
    branch: {
      oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
      head: "feature/PROJ-42",
      upstream: "origin/feature/PROJ-42",
      ahead: 2,
      behind: 0,
      detached: false,
      initial: false,
    },
    suggestedCommitPrefix: "PROJ-42 #comment ",
    autoPrefixEnabled: true,
    items: [
      {
        path: "Source/Vehicles/Suspension.cpp",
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
        path: "Content/Vehicles/Buggy.uasset",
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
        path: "docs/notes.md",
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
      {
        path: "Config/LocalScratch.ini",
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
        category: "LOCAL_IGNORE",
        isLocallyIgnored: true,
        defaultSelected: false,
        score: null,
      },
    ],
    localIgnorePaths: ["Config/LocalScratch.ini"],
    hasUnmerged: false,
    totalCount: 5,
    stagedCount: 1,
    unstagedCount: 3,
    untrackedCount: 1,
    locallyIgnoredCount: 1,
    ...overrides,
  };
}

export function makeFileDiff(overrides: Partial<FileDiffResponse> = {}): FileDiffResponse {
  return {
    path: "Source/Vehicles/Suspension.cpp",
    scope: "HEAD",
    patch: [
      "diff --git a/Source/Vehicles/Suspension.cpp b/Source/Vehicles/Suspension.cpp",
      "index 1234567..89abcde 100644",
      "--- a/Source/Vehicles/Suspension.cpp",
      "+++ b/Source/Vehicles/Suspension.cpp",
      "@@ -10,3 +10,4 @@ float ComputeDamping()",
      "   const float base = 1.0f;",
      "-  return base * 0.5f;",
      "+  const float tuning = 0.75f;",
      "+  return base * tuning;",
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
    ...overrides,
  };
}

export function makeTransactionJournal(
  overrides: Partial<TransactionJournal> = {},
): TransactionJournal {
  return {
    version: 1,
    id: "20261209-010000-abcdef",
    operation: "pull",
    state: "MERGE_CONFLICTS",
    startedAt: "2026-12-09T01:00:00Z",
    originalBranch: "feature/PROJ-42",
    originalHead: "95cc36763c49bd05229c0f0db0451fbbddacf167",
    targetRef: "origin/feature/PROJ-42",
    targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
    hasLocalChanges: true,
    cleanupOnly: false,
    pendingLocalConflicts: [],
    conflictedPaths: [],
    resolvedConflicts: {},
    expectedHead: "95cc36763c49bd05229c0f0db0451fbbddacf167",
    expectedReviewIndexTree: null,
    pendingPhase2MarkerCleanup: false,
    createTrackingFromRef: null,
    snapshots: {
      indexTree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
      indexRef: "refs/gitquay/tx/20261209-010000-abcdef/index",
      worktreeRef: "refs/gitquay/tx/20261209-010000-abcdef/worktree",
      worktreeCommit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      untrackedColliding: [],
      rawWorktreeFiles: {},
    },
    ...overrides,
  };
}

export function makeTransactionStatus(
  overrides: Partial<TransactionStatusResponse> = {},
): TransactionStatusResponse {
  const journal = overrides.activeJournal === undefined ? makeTransactionJournal() : overrides.activeJournal;
  const conflicts = overrides.conflicts ?? [
    {
      path: "Source/Vehicles/Suspension.cpp",
      phase: "MERGE_CONFLICTS",
      kind: "BOTH_MODIFIED",
      hasBase: true,
      hasLocal: true,
      hasServer: true,
    },
    {
      path: "Content/Vehicles/Buggy.uasset",
      phase: "MERGE_CONFLICTS",
      kind: "BOTH_MODIFIED",
      hasBase: true,
      hasLocal: true,
      hasServer: true,
    },
  ];
  return {
    projectId: "proj-unreal",
    recovery: { kind: "CLEAN" },
    activeJournal: journal,
    conflicts,
    reviewItems: [
      ...conflicts.map((conflict) => ({
        path: conflict.path,
        oldPath: null,
        category: "CONFLICTS" as const,
        changeCategory: conflict.path.startsWith("Content/")
          ? ("CONTENT" as const)
          : ("SOURCE" as const),
        isBinaryAsset: conflict.path.endsWith(".uasset"),
        resolved: false,
        conflict,
      })),
      {
        path: "Source/Vehicles/Chassis.cpp",
        oldPath: null,
        category: "AUTO_MERGED",
        changeCategory: "SOURCE",
        isBinaryAsset: false,
        resolved: true,
        conflict: null,
      },
      {
        path: "Content/Maps/MainArena.umap",
        oldPath: null,
        category: "UPDATED",
        changeCategory: "CONTENT",
        isBinaryAsset: true,
        resolved: true,
        conflict: null,
      },
      {
        path: "Source/Vehicles/Turbo.h",
        oldPath: null,
        category: "ADDED",
        changeCategory: "SOURCE",
        isBinaryAsset: false,
        resolved: true,
        conflict: null,
      },
      {
        path: "Source/Legacy/OldWheel.cpp",
        oldPath: null,
        category: "DELETED",
        changeCategory: "SOURCE",
        isBinaryAsset: false,
        resolved: true,
        conflict: null,
      },
      {
        path: "docs/VehicleTuning.md",
        oldPath: "docs/Tuning.md",
        category: "RENAMED",
        changeCategory: "OTHER",
        isBinaryAsset: false,
        resolved: true,
        conflict: null,
      },
    ],
    ...overrides,
  };
}
