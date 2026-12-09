export type Locale = "en" | "ru";

export interface Messages {
  // App & Metadata
  appName: string;
  appTagline: string;
  loadingMetadata: string;
  runtimeLabel: string;
  platformLabel: string;
  runtimeDesktop: string;
  runtimeBrowser: string;
  languageLabel: string;
  themeLabel: string;
  themeDark: string;
  themeLight: string;
  themeSystem: string;
  layoutLabel: string;
  layoutClassic: string;
  layoutModern: string;
  ipcErrorTitle: string;
  ipcErrorMessage: string;

  // Startup Load Errors (Settings & Projects Registry)
  settingsLoadErrorTitle: string;
  settingsLoadErrorDescription: string;
  settingsRetryLoad: string;
  settingsResetDefaults: string;
  projectsLoadErrorTitle: string;
  projectsRetryLoad: string;

  // First-Launch Visual Layout Picker
  pickerBadge: string;
  pickerTitle: string;
  pickerSubtitle: string;
  pickerSwitchNote: string;
  pickerClassicTitle: string;
  pickerClassicBadge: string;
  pickerClassicDescription: string;
  pickerClassicBullet1: string;
  pickerClassicBullet2: string;
  pickerClassicBullet3: string;
  pickerClassicAction: string;
  pickerModernTitle: string;
  pickerModernBadge: string;
  pickerModernDescription: string;
  pickerModernBullet1: string;
  pickerModernBullet2: string;
  pickerModernBullet3: string;
  pickerModernAction: string;

  // Navigation & Shell
  navWorkspace: string;
  navDashboard: string;
  navChanges: string;
  navBranches: string;
  navHistory: string;
  navWorldPartition: string;
  navScripts: string;
  navSettings: string;
  sidebarProjects: string;
  sidebarNoProjects: string;
  sidebarFavorites: string;
  sidebarFavoritesEmpty: string;
  sidebarMyTasks: string;
  sidebarMyTasksEmpty: string;
  classicConsoleToggle: string;
  classicBranchTreeTitle: string;
  classicBranchFilterPlaceholder: string;
  classicCloseDialog: string;
  classicActionsGroupTitle: string;
  classicViewsGroupTitle: string;
  branchSectionFavorites: string;
  branchSectionMyTasks: string;
  branchSectionLocal: string;
  branchSectionRemotes: string;
  branchNoMatches: string;

  // Header & Status Badges
  statusOnline: string;
  statusOffline: string;
  statusUnknown: string;
  pluginConnected: string;
  pluginOffline: string;
  pluginTooltipConnected: string;
  pluginTooltipOffline: string;
  pillIncoming: string;
  pillUnpushed: string;
  pillModified: string;
  branchDetached: string;
  branchInitial: string;
  copyBranch: string;
  copied: string;
  switchBranchShort: string;
  refresh: string;

  // Dashboard View
  dashboardTitle: string;
  dashboardNoProjectTitle: string;
  dashboardNoProjectDescription: string;
  dashboardLoadingProject: string;
  dashboardRepoSummaryTitle: string;
  dashboardCurrentBranch: string;
  dashboardUpstream: string;
  dashboardNoUpstream: string;
  dashboardLastCommit: string;
  dashboardNoCommits: string;
  dashboardUserEmail: string;
  dashboardNotConfigured: string;
  dashboardRemoteUrl: string;
  dashboardNoRemote: string;
  dashboardPrimaryActionsTitle: string;
  dashboardActionUpdate: string;
  dashboardActionUpdateHint: string;
  dashboardActionSend: string;
  dashboardActionSendHint: string;
  dashboardActionIntegrate: string;
  dashboardActionIntegrateHint: string;
  dashboardActionSwitch: string;
  dashboardActionSwitchHint: string;
  dashboardLfsLocksTitle: string;
  dashboardLfsLocksDisabled: string;
  dashboardLfsLocksEmpty: string;
  dashboardLfsLocksError: string;
  dashboardLfsLocksStale: string;
  dashboardLfsLocksTotal: string;
  dashboardLfsLocksMine: string;
  dashboardLfsLocksOthers: string;
  dashboardLfsRefresh: string;
  dashboardAdapterActionsTitle: string;
  dashboardAdapterEmpty: string;
  dashboardCopy: string;
  dashboardEdit: string;
  dashboardSave: string;
  dashboardCancel: string;
  dashboardEmailPlaceholder: string;
  dashboardRemoteUrlPlaceholder: string;
  dashboardRemoteRedactedWarning: string;

  // Relative Time
  timeJustNow: string;
  timeMinutesAgo: string;
  timeHoursAgo: string;
  timeDaysAgo: string;

  // Operation Progress & Diagnostics Drawer
  drawerTitle: string;
  drawerExpand: string;
  drawerCollapse: string;
  drawerIdle: string;
  drawerRunning: string;
  drawerCompleted: string;
  drawerCancelled: string;
  drawerFailed: string;
  drawerStop: string;
  drawerStopping: string;
  drawerCopyDiagnostics: string;
  drawerCopiedDiagnostics: string;
  drawerClearCompleted: string;
  drawerLogsTitle: string;
  drawerNoOperations: string;
  drawerNoLogs: string;

  // Built-in Localized Operation Titles, Phases & Messages
  opPull: string;
  opPush: string;
  opClone: string;
  phasePreparing: string;
  phaseFetching: string;
  phaseMerging: string;
  phaseFinalizing: string;
  phasePushing: string;
  phaseCloning: string;
  phaseConfiguring: string;
  phaseDetectingProject: string;
  phaseRunning: string;
  phaseUpToDate: string;
  phaseCompleted: string;
  phaseCancelled: string;
  phaseFailed: string;
  msgPullPreparing: string;
  msgPullFetching: string;
  msgPullMerging: string;
  msgPullFinalizing: string;
  msgPullUpToDate: string;
  msgPullApplied: string;
  msgPullReadyToReview: string;
  msgPullConflicts: string;
  msgPullCancelled: string;
  msgPushPushing: string;
  msgPushPushed: string;
  msgAdapterRunning: string;
  msgAdapterCompleted: string;
  operationCancelRefused: string;

  // Engine Adapter Names, Action Labels & Disabled Reasons
  adapterGenericName: string;
  adapterUnrealName: string;
  adapterGenericOpenFolder: string;
  adapterGenericOpenTerminal: string;
  adapterGenericOpenIde: string;
  adapterUnrealOpenEditor: string;
  adapterUnrealStartStandalone: string;
  adapterUnrealOpenSln: string;
  adapterUnrealGenerateProjectFiles: string;
  adapterUnrealBuildProject: string;
  adapterUnrealInstallPlugin: string;
  adapterUnrealUpdatePlugin: string;
  adapterUnrealMigratePlugin: string;
  adapterUnrealPluginUpToDate: string;
  adapterUnrealPluginNewer: string;
  adapterUnrealPluginLocallyModified: string;
  adapterReasonProjectDirMissing: string;
  adapterReasonNoUproject: string;
  adapterReasonNoCppSource: string;
  adapterReasonNoSln: string;
  adapterReasonEditorGuardPlugin: string;
  adapterReasonPluginUpToDate: string;
  adapterReasonPluginNewer: string;
  adapterReasonPluginModified: string;

  // Structured Error Banner
  errorDismiss: string;
  errorTechnicalShow: string;
  errorTechnicalHide: string;
  errorStageLabel: string;
  errorCommandLabel: string;
  errorExitCodeLabel: string;
  errorFilePathLabel: string;
  errorLockingProcessLabel: string;
  errorStdoutLabel: string;
  errorStderrLabel: string;
  errorCatGitRepoOwnership: string;
  errorCatGitAuthSsh: string;
  errorCatGitAuthHttps: string;
  errorCatGitPushRejected: string;
  errorCatGitCommandFailed: string;
  errorCatFsFileLocked: string;
  errorCatEditorRunning: string;
  errorCatTransactionFailed: string;
  errorCatNetwork: string;
  errorCatIo: string;
  errorCatKeyring: string;
  errorCatPlatform: string;
  errorCatCancelled: string;
  errorCatInvalidInput: string;
  errorCatInternal: string;

  // Recovery Actions & Outcomes
  recoveryRetry: string;
  recoveryTrustRepo: string;
  recoveryOpenSshKeyManager: string;
  recoveryCopySshPublicKey: string;
  recoveryUpdateFromServer: string;
  recoveryFocusEditor: string;
  recoveryRollbackTransaction: string;
  recoveryCopyDiagnostics: string;
  recoveryOpenSettings: string;
  focusEditorNotFoundTitle: string;
  focusEditorNotFoundMessage: string;
  sshNoPublicKeyTitle: string;
  sshNoPublicKeyMessage: string;
  recoveryRollbackStaleTitle: string;
  recoveryRollbackStaleMessage: string;

  // Recovery Required & External Git State Banners
  recoveryBadgeRequired: string;
  recoveryTxTitle: string;
  recoveryTxDescription: string;
  recoveryTxIdLabel: string;
  recoveryTxOpLabel: string;
  recoveryTxStateLabel: string;
  recoveryTxConflictsLabel: string;
  recoveryTxRollback: string;
  recoveryTxResume: string;
  recoveryTxMarkResolved: string;
  txOpPull: string;
  txOpIntegrate: string;
  txOpSwitchBranch: string;
  txStatePreflight: string;
  txStateSnapshotCreated: string;
  txStateMergingRemote: string;
  txStateMergeConflicts: string;
  txStateApplyingLocal: string;
  txStateLocalConflicts: string;
  txStateReadyToReview: string;
  txStateFinalizing: string;
  txStateRollingBack: string;
  txStateRecoveryRequired: string;
  recoveryExtTitle: string;
  recoveryExtDescription: string;
  recoveryExtMarkerLabel: string;
  recoveryExtAbort: string;
  recoveryExtSequencerNote: string;
  extKindMerge: string;
  extKindRebase: string;
  extKindCherryPick: string;
  extKindRevert: string;
  extKindBisect: string;
  extKindSequencer: string;

  // Stub & Settings Views (including SSH Key Manager)
  stubComingSoonBadge: string;
  stubChangesDescription: string;
  stubBranchesDescription: string;
  stubHistoryDescription: string;
  stubWorldPartitionDescription: string;
  stubScriptsDescription: string;
  settingsTitle: string;
  settingsDescription: string;
  settingsWorkspaceSection: string;
  settingsAppearanceSection: string;
  settingsSshSection: string;
  settingsSshDescription: string;
  settingsAboutSection: string;
  settingsLayoutDescription: string;
  settingsThemeDescription: string;
  settingsLanguageDescription: string;
  settingsOpenPickerAgain: string;
  sshKeysLoading: string;
  sshKeysEmpty: string;
  sshRefreshKeys: string;
  sshCopyPublicKey: string;
  sshGenerateKey: string;
  sshGeneratingKey: string;
  sshKeyNameLabel: string;
  sshCommentLabel: string;
}

export const MESSAGES: Record<Locale, Messages> = {
  en: {
    appName: "GitQuay",
    appTagline: "Zero-stash desktop Git client with pluggable engine integration",
    loadingMetadata: "Loading application metadata...",
    runtimeLabel: "Runtime",
    platformLabel: "Platform",
    runtimeDesktop: "Tauri Desktop",
    runtimeBrowser: "Browser Preview",
    languageLabel: "Language",
    themeLabel: "Theme",
    themeDark: "Dark",
    themeLight: "Light",
    themeSystem: "System",
    layoutLabel: "Workspace Layout",
    layoutClassic: "Classic",
    layoutModern: "Modern",
    ipcErrorTitle: "Backend Communication Error",
    ipcErrorMessage:
      "Unable to retrieve application metadata from the desktop backend. Restart GitQuay and try again.",

    settingsLoadErrorTitle: "Unable to Load Saved Settings",
    settingsLoadErrorDescription:
      "GitQuay paused saving settings so your existing configuration file is not overwritten. Fix the file and retry, or explicitly reset to defaults.",
    settingsRetryLoad: "Retry Loading Settings",
    settingsResetDefaults: "Reset Settings to Defaults",
    projectsLoadErrorTitle: "Unable to Load Registered Projects",
    projectsRetryLoad: "Retry Loading Projects",

    pickerBadge: "First Launch Setup",
    pickerTitle: "Choose your GitQuay workspace layout",
    pickerSubtitle:
      "Both layouts share the exact same Git workflows, zero-stash safety engine, and live state. Pick the arrangement that matches your team's habits.",
    pickerSwitchNote: "You can switch between Classic and Modern anytime in Settings.",
    pickerClassicTitle: "Classic Layout",
    pickerClassicBadge: "Familiar Split View",
    pickerClassicDescription:
      "Preserves traditional desktop Git muscle memory with top project tabs, split status & branch tree, focused overlay dialogs, and a toggleable console.",
    pickerClassicBullet1: "Top project tabs with instant project switching",
    pickerClassicBullet2: "Side-by-side status, action buttons, and categorized branch tree",
    pickerClassicBullet3: "Toggleable operation console & focused overlay dialogs",
    pickerClassicAction: "Use Classic Layout",
    pickerModernTitle: "Modern Layout",
    pickerModernBadge: "Full-Pane Workspace",
    pickerModernDescription:
      "Streamlined workspace with a left navigation sidebar, rich status header bar, full-pane views without modal clutter, and a collapsible bottom drawer.",
    pickerModernBullet1: "Left sidebar with project switcher, navigation, Favorites & My Tasks",
    pickerModernBullet2: "Top header with branch pills, online/plugin badges & quick actions",
    pickerModernBullet3: "Dedicated full-pane views + collapsible Operation Diagnostics Drawer",
    pickerModernAction: "Use Modern Layout",

    navWorkspace: "Workspace",
    navDashboard: "Dashboard",
    navChanges: "Changes",
    navBranches: "Branches",
    navHistory: "History & Review",
    navWorldPartition: "World Partition",
    navScripts: "Scripts",
    navSettings: "Settings",
    sidebarProjects: "Projects",
    sidebarNoProjects: "No projects registered yet",
    sidebarFavorites: "Favorites",
    sidebarFavoritesEmpty: "No favorite branches pinned",
    sidebarMyTasks: "My Tasks",
    sidebarMyTasksEmpty: "Connect a task tracker in repository settings",
    classicConsoleToggle: "Console",
    classicBranchTreeTitle: "Branches",
    classicBranchFilterPlaceholder: "Filter branches...",
    classicCloseDialog: "Close",
    classicActionsGroupTitle: "Workflow Actions",
    classicViewsGroupTitle: "Views",
    branchSectionFavorites: "Favorites",
    branchSectionMyTasks: "My Tasks",
    branchSectionLocal: "Local",
    branchSectionRemotes: "Remotes",
    branchNoMatches: "No matching branches",

    statusOnline: "Online",
    statusOffline: "Offline",
    statusUnknown: "Status Unknown",
    pluginConnected: "Editor Plugin Connected",
    pluginOffline: "Editor Plugin Offline",
    pluginTooltipConnected: "GitQuayEditorPlugin is connected to Unreal Editor",
    pluginTooltipOffline: "Unreal Editor plugin is not currently connected",
    pillIncoming: "Incoming",
    pillUnpushed: "Unpushed",
    pillModified: "Modified",
    branchDetached: "Detached HEAD",
    branchInitial: "Initial (no commits)",
    copyBranch: "Copy branch name",
    copied: "Copied",
    switchBranchShort: "Switch",
    refresh: "Refresh",

    dashboardTitle: "Dashboard",
    dashboardNoProjectTitle: "No repository selected",
    dashboardNoProjectDescription:
      "Select a project from the workspace switcher or clone a repository to inspect its status, branches, and engine actions.",
    dashboardLoadingProject: "Loading repository summary...",
    dashboardRepoSummaryTitle: "Repository Summary",
    dashboardCurrentBranch: "Current Branch",
    dashboardUpstream: "Upstream",
    dashboardNoUpstream: "No upstream tracking branch",
    dashboardLastCommit: "Last Commit",
    dashboardNoCommits: "No commits yet",
    dashboardUserEmail: "User Email",
    dashboardNotConfigured: "Not configured",
    dashboardRemoteUrl: "Remote URL",
    dashboardNoRemote: "No remote configured",
    dashboardPrimaryActionsTitle: "Primary Workflows",
    dashboardActionUpdate: "Update from Server",
    dashboardActionUpdateHint: "Zero-stash transactional pull with rollback guarantee",
    dashboardActionSend: "Send to Server",
    dashboardActionSendHint: "Review local changes, commit, and push to server",
    dashboardActionIntegrate: "Integrate",
    dashboardActionIntegrateHint: "Merge another branch safely via zero-stash transaction",
    dashboardActionSwitch: "Switch Branch",
    dashboardActionSwitchHint: "Switch branches with pre-flight conflict check",
    dashboardLfsLocksTitle: "Git LFS Locks",
    dashboardLfsLocksDisabled: "LFS locking is disabled for this repository.",
    dashboardLfsLocksEmpty: "No active LFS locks on this repository.",
    dashboardLfsLocksError: "Git LFS locks are currently unavailable.",
    dashboardLfsLocksStale: "Showing last known locks (refresh failed).",
    dashboardLfsLocksTotal: "Active locks",
    dashboardLfsLocksMine: "Yours",
    dashboardLfsLocksOthers: "Others",
    dashboardLfsRefresh: "Refresh Locks",
    dashboardAdapterActionsTitle: "Engine Quick Actions",
    dashboardAdapterEmpty: "No quick actions available for this adapter.",
    dashboardCopy: "Copy",
    dashboardEdit: "Edit",
    dashboardSave: "Save",
    dashboardCancel: "Cancel",
    dashboardEmailPlaceholder: "developer@studio.com",
    dashboardRemoteUrlPlaceholder: "git@github.com:org/repo.git",
    dashboardRemoteRedactedWarning:
      "Replace the masked [REDACTED] placeholder with a valid credential-free URL or full URL before saving.",

    timeJustNow: "just now",
    timeMinutesAgo: "{n}m ago",
    timeHoursAgo: "{n}h ago",
    timeDaysAgo: "{n}d ago",

    drawerTitle: "Operations & Diagnostics",
    drawerExpand: "Expand drawer",
    drawerCollapse: "Collapse drawer",
    drawerIdle: "All operations idle",
    drawerRunning: "Running",
    drawerCompleted: "Completed",
    drawerCancelled: "Cancelled",
    drawerFailed: "Failed",
    drawerStop: "Stop",
    drawerStopping: "Stopping...",
    drawerCopyDiagnostics: "Copy Diagnostic Bundle",
    drawerCopiedDiagnostics: "Diagnostic Bundle Copied",
    drawerClearCompleted: "Clear finished",
    drawerLogsTitle: "Diagnostic Output",
    drawerNoOperations: "No active or recent operations yet.",
    drawerNoLogs: "Streaming Git and workflow output will appear here.",

    opPull: "Update from Server",
    opPush: "Send to Server",
    opClone: "Clone Repository",
    phasePreparing: "Preparing",
    phaseFetching: "Fetching",
    phaseMerging: "Merging",
    phaseFinalizing: "Finalizing",
    phasePushing: "Pushing",
    phaseCloning: "Cloning",
    phaseConfiguring: "Configuring",
    phaseDetectingProject: "Detecting Project",
    phaseRunning: "Running",
    phaseUpToDate: "Up to date",
    phaseCompleted: "Completed",
    phaseCancelled: "Cancelled",
    phaseFailed: "Failed",
    msgPullPreparing: "Inspecting branch and upstream tracking status...",
    msgPullFetching: "Fetching latest commits from '{remote}'...",
    msgPullMerging: "Applying Zero-Stash transactional pull from '{upstream}'...",
    msgPullFinalizing: "Finalizing update and cleaning up transaction refs...",
    msgPullUpToDate: "Repository is already up to date with server.",
    msgPullApplied: "Update from server applied cleanly.",
    msgPullReadyToReview: "Update ready to review — click Apply or Cancel & Rollback.",
    msgPullConflicts: "Update paused with {count} conflict(s) awaiting resolution.",
    msgPullCancelled: "Update from Server was cancelled cleanly.",
    msgPushPushing: "Pushing unpushed commits to server...",
    msgPushPushed: "Commits pushed to server.",
    msgAdapterRunning: "Running {action}...",
    msgAdapterCompleted: "{action} completed.",
    operationCancelRefused: "Operation could not be stopped because it is no longer cancellable.",

    adapterGenericName: "Generic Git",
    adapterUnrealName: "Unreal Engine",
    adapterGenericOpenFolder: "Open Folder",
    adapterGenericOpenTerminal: "Open Terminal",
    adapterGenericOpenIde: "Open in IDE",
    adapterUnrealOpenEditor: "Open in Unreal Editor",
    adapterUnrealStartStandalone: "Start Standalone",
    adapterUnrealOpenSln: "Open .sln",
    adapterUnrealGenerateProjectFiles: "Generate Project Files",
    adapterUnrealBuildProject: "Build Project",
    adapterUnrealInstallPlugin: "Install Editor Plugin",
    adapterUnrealUpdatePlugin: "Update Editor Plugin",
    adapterUnrealMigratePlugin: "Migrate Editor Plugin",
    adapterUnrealPluginUpToDate: "Editor Plugin Up to Date",
    adapterUnrealPluginNewer: "Editor Plugin Newer Than Bundled",
    adapterUnrealPluginLocallyModified: "Editor Plugin Locally Modified",
    adapterReasonProjectDirMissing: "Project directory does not exist.",
    adapterReasonNoUproject: "No .uproject file found for this project.",
    adapterReasonNoCppSource: "Project has no C++ Source directory or Modules to build.",
    adapterReasonNoSln: "Solution file (.sln) not found. Generate project files first.",
    adapterReasonEditorGuardPlugin:
      "Close Unreal Editor before installing or updating GitQuayEditorPlugin.",
    adapterReasonPluginUpToDate: "GitQuayEditorPlugin is already installed and up to date.",
    adapterReasonPluginNewer:
      "Installed GitQuayEditorPlugin is newer than the version bundled with GitQuay.",
    adapterReasonPluginModified:
      "GitQuayEditorPlugin has local modifications. Use force reinstall to overwrite local changes.",

    errorDismiss: "Dismiss",
    errorTechnicalShow: "Show technical details",
    errorTechnicalHide: "Hide technical details",
    errorStageLabel: "Stage",
    errorCommandLabel: "Command",
    errorExitCodeLabel: "Exit Code",
    errorFilePathLabel: "File Path",
    errorLockingProcessLabel: "Locking Process",
    errorStdoutLabel: "Standard Output (tail)",
    errorStderrLabel: "Standard Error (tail)",
    errorCatGitRepoOwnership: "Repository Ownership",
    errorCatGitAuthSsh: "SSH Authentication",
    errorCatGitAuthHttps: "HTTPS Authentication",
    errorCatGitPushRejected: "Push Rejected",
    errorCatGitCommandFailed: "Git Command Failed",
    errorCatFsFileLocked: "File Locked",
    errorCatEditorRunning: "Editor Running",
    errorCatTransactionFailed: "Transaction Error",
    errorCatNetwork: "Network Error",
    errorCatIo: "Filesystem Error",
    errorCatKeyring: "Credential Store",
    errorCatPlatform: "Platform Error",
    errorCatCancelled: "Cancelled",
    errorCatInvalidInput: "Invalid Input",
    errorCatInternal: "Unexpected Error",

    recoveryRetry: "Retry",
    recoveryTrustRepo: "Trust Repository",
    recoveryOpenSshKeyManager: "Open SSH Key Manager",
    recoveryCopySshPublicKey: "Copy SSH Public Key",
    recoveryUpdateFromServer: "Update from Server",
    recoveryFocusEditor: "Focus Editor",
    recoveryRollbackTransaction: "Rollback Safely",
    recoveryCopyDiagnostics: "Copy Diagnostic Bundle",
    recoveryOpenSettings: "Open Settings",
    focusEditorNotFoundTitle: "Could Not Focus Editor Window",
    focusEditorNotFoundMessage:
      "No visible top-level window was found for {process}. Bring the editor window to the foreground manually and close it before retrying.",
    sshNoPublicKeyTitle: "No SSH Public Key Found",
    sshNoPublicKeyMessage:
      "No SSH public key (.pub) was found in ~/.ssh. Open SSH Key Manager to generate a new ed25519 keypair.",
    recoveryRollbackStaleTitle: "Review Current Recovery Banner",
    recoveryRollbackStaleMessage:
      "This error is not bound to a specific transaction ID. Review the current Recovery Banner on the Dashboard before rolling back so a newer transaction is never affected.",

    recoveryBadgeRequired: "Recovery Required",
    recoveryTxTitle: "Recovery Required — Interrupted GitQuay Transaction",
    recoveryTxDescription:
      "A previous Zero-Stash transaction did not finish cleanly. You can safely restore the repository to its exact pre-operation state or resume where it left off.",
    recoveryTxIdLabel: "Transaction",
    recoveryTxOpLabel: "Operation",
    recoveryTxStateLabel: "Interrupted State",
    recoveryTxConflictsLabel: "Unmerged Files",
    recoveryTxRollback: "Rollback to Pre-Operation State",
    recoveryTxResume: "Resume Conflict Resolution",
    recoveryTxMarkResolved: "Mark as Manually Resolved",
    txOpPull: "Update from Server",
    txOpIntegrate: "Integrate Branch",
    txOpSwitchBranch: "Switch Branch",
    txStatePreflight: "Pre-flight Checks",
    txStateSnapshotCreated: "Snapshot Created",
    txStateMergingRemote: "Merging Remote Changes",
    txStateMergeConflicts: "Merge Conflicts",
    txStateApplyingLocal: "Applying Local Changes",
    txStateLocalConflicts: "Local Conflicts",
    txStateReadyToReview: "Ready to Review",
    txStateFinalizing: "Finalizing",
    txStateRollingBack: "Rolling Back",
    txStateRecoveryRequired: "Recovery Required",
    recoveryExtTitle: "External Git Operation In Progress",
    recoveryExtDescription:
      "GitQuay detected an unfinished Git operation started outside GitQuay. Abort it cleanly before running new repository workflows.",
    recoveryExtMarkerLabel: "Git Marker",
    recoveryExtAbort: "Abort External {kind}",
    recoveryExtSequencerNote:
      "Generic Git sequencer state must be finished or aborted in your terminal.",
    extKindMerge: "Merge",
    extKindRebase: "Rebase",
    extKindCherryPick: "Cherry-Pick",
    extKindRevert: "Revert",
    extKindBisect: "Bisect",
    extKindSequencer: "Sequencer",

    stubComingSoonBadge: "Connected to Shared Shell",
    stubChangesDescription:
      "Working-tree staging, local ignore, inline diffs, and commit workflows will render in this shared pane.",
    stubBranchesDescription:
      "Categorized branch tree, branch naming templates, diff with branch, and integrate workflows will render in this shared pane.",
    stubHistoryDescription:
      "First-parent commit history, contiguous code review ranges, and safe mixed reset will render in this shared pane.",
    stubWorldPartitionDescription:
      "Unreal Engine __ExternalActors__ and __ExternalObjects__ searchable metadata table will render in this shared pane.",
    stubScriptsDescription:
      "Global and project-local custom script runner with live Operation Drawer output will render in this shared pane.",
    settingsTitle: "Settings",
    settingsDescription: "Configure workspace layout, appearance, localization, and SSH keys.",
    settingsWorkspaceSection: "Workspace Layout",
    settingsAppearanceSection: "Theme & Language",
    settingsSshSection: "SSH Key Manager",
    settingsSshDescription:
      "Inspect existing SSH keys in ~/.ssh, copy public keys for your Git provider, or generate a new ed25519 keypair.",
    settingsAboutSection: "Application Info",
    settingsLayoutDescription:
      "Switch between Classic split-view and Modern full-pane workspace layouts at any time. Both share your active repository, state, and operations.",
    settingsThemeDescription: "Choose between Dark and Light interface themes.",
    settingsLanguageDescription: "Switch the user interface between English and Russian.",
    settingsOpenPickerAgain: "Open Visual Layout Picker",
    sshKeysLoading: "Scanning ~/.ssh for keys...",
    sshKeysEmpty: "No SSH keys found in ~/.ssh yet.",
    sshRefreshKeys: "Refresh Keys",
    sshCopyPublicKey: "Copy Public Key",
    sshGenerateKey: "Generate ed25519 Key",
    sshGeneratingKey: "Generating...",
    sshKeyNameLabel: "Key filename",
    sshCommentLabel: "Comment (email)",
  },
  ru: {
    appName: "GitQuay",
    appTagline: "Настольный Git-клиент без stash с подключаемой интеграцией движков",
    loadingMetadata: "Загрузка сведений о приложении...",
    runtimeLabel: "Среда выполнения",
    platformLabel: "Платформа",
    runtimeDesktop: "Tauri Desktop",
    runtimeBrowser: "Просмотр в браузере",
    languageLabel: "Язык",
    themeLabel: "Тема",
    themeDark: "Тёмная",
    themeLight: "Светлая",
    themeSystem: "Системная",
    layoutLabel: "Компоновка интерфейса",
    layoutClassic: "Классическая",
    layoutModern: "Современная",
    ipcErrorTitle: "Ошибка связи с приложением",
    ipcErrorMessage:
      "Не удалось получить сведения о приложении от настольного бэкенда. Перезапустите GitQuay и повторите попытку.",

    settingsLoadErrorTitle: "Не удалось загрузить сохранённые настройки",
    settingsLoadErrorDescription:
      "GitQuay приостановил сохранение настроек, чтобы не перезаписать существующий файл конфигурации. Исправьте файл и повторите загрузку или явно сбросьте настройки.",
    settingsRetryLoad: "Повторить загрузку настроек",
    settingsResetDefaults: "Сбросить настройки по умолчанию",
    projectsLoadErrorTitle: "Не удалось загрузить список проектов",
    projectsRetryLoad: "Повторить загрузку проектов",

    pickerBadge: "Первичная настройка",
    pickerTitle: "Выберите компоновку рабочего пространства GitQuay",
    pickerSubtitle:
      "Обе компоновки используют одни и те же сценарии Git, транзакционный движок без stash и общее состояние. Выберите привычный формат работы.",
    pickerSwitchNote:
      "Вы сможете переключить Классическую и Современную компоновку в любой момент в Настройках.",
    pickerClassicTitle: "Классическая компоновка",
    pickerClassicBadge: "Привычный разделённый вид",
    pickerClassicDescription:
      "Сохраняет привычную пространственную организацию: вкладки проектов сверху, разделённая панель статуса и дерева веток, диалоги и сворачиваемая консоль.",
    pickerClassicBullet1: "Верхние вкладки проектов для мгновенного переключения",
    pickerClassicBullet2: "Статус проекта с кнопками действий рядом с деревом веток",
    pickerClassicBullet3: "Сворачиваемая консоль операций и сфокусированные диалоги",
    pickerClassicAction: "Выбрать Классическую",
    pickerModernTitle: "Современная компоновка",
    pickerModernBadge: "Полноэкранные разделы",
    pickerModernDescription:
      "Обновлённый интерфейс с боковой панелью навигации, информативной верхней строкой, отдельными разделами без лишних модальных окон и нижней панелью операций.",
    pickerModernBullet1: "Левая панель: проекты, навигация, Избранное и Мои задачи",
    pickerModernBullet2: "Верхняя панель: ветка, счётчики, статус сети и плагина, быстрые действия",
    pickerModernBullet3: "Отдельные полноэкранные разделы и сворачиваемая панель диагностики",
    pickerModernAction: "Выбрать Современную",

    navWorkspace: "Рабочее пространство",
    navDashboard: "Обзор",
    navChanges: "Изменения",
    navBranches: "Ветки",
    navHistory: "История и ревью",
    navWorldPartition: "World Partition",
    navScripts: "Скрипты",
    navSettings: "Настройки",
    sidebarProjects: "Проекты",
    sidebarNoProjects: "Проекты пока не добавлены",
    sidebarFavorites: "Избранное",
    sidebarFavoritesEmpty: "Нет закреплённых веток",
    sidebarMyTasks: "Мои задачи",
    sidebarMyTasksEmpty: "Подключите трекер задач в настройках репозитория",
    classicConsoleToggle: "Консоль",
    classicBranchTreeTitle: "Ветки",
    classicBranchFilterPlaceholder: "Фильтр веток...",
    classicCloseDialog: "Закрыть",
    classicActionsGroupTitle: "Основные действия",
    classicViewsGroupTitle: "Разделы",
    branchSectionFavorites: "Избранное",
    branchSectionMyTasks: "Мои задачи",
    branchSectionLocal: "Локальные",
    branchSectionRemotes: "Удалённые",
    branchNoMatches: "Подходящих веток не найдено",

    statusOnline: "В сети",
    statusOffline: "Не в сети",
    statusUnknown: "Статус неизвестен",
    pluginConnected: "Плагин редактора подключён",
    pluginOffline: "Плагин редактора отключён",
    pluginTooltipConnected: "GitQuayEditorPlugin подключён к Unreal Editor",
    pluginTooltipOffline: "Плагин Unreal Editor сейчас не подключён",
    pillIncoming: "Входящие",
    pillUnpushed: "Не отправлено",
    pillModified: "Изменено",
    branchDetached: "Отсоединённый HEAD",
    branchInitial: "Новый репозиторий (нет коммитов)",
    copyBranch: "Скопировать имя ветки",
    copied: "Скопировано",
    switchBranchShort: "Переключить",
    refresh: "Обновить",

    dashboardTitle: "Обзор",
    dashboardNoProjectTitle: "Репозиторий не выбран",
    dashboardNoProjectDescription:
      "Выберите проект в переключателе рабочего пространства или клонируйте репозиторий для просмотра статуса, веток и действий движка.",
    dashboardLoadingProject: "Загрузка сводки репозитория...",
    dashboardRepoSummaryTitle: "Сводка репозитория",
    dashboardCurrentBranch: "Текущая ветка",
    dashboardUpstream: "Отслеживаемая ветка",
    dashboardNoUpstream: "Нет отслеживаемой ветки",
    dashboardLastCommit: "Последний коммит",
    dashboardNoCommits: "Коммитов пока нет",
    dashboardUserEmail: "Email пользователя",
    dashboardNotConfigured: "Не задан",
    dashboardRemoteUrl: "URL удалённого репозитория",
    dashboardNoRemote: "Удалённый репозиторий не настроен",
    dashboardPrimaryActionsTitle: "Основные сценарии",
    dashboardActionUpdate: "Обновить с сервера",
    dashboardActionUpdateHint: "Транзакционное обновление без stash с гарантией отката",
    dashboardActionSend: "Отправить на сервер",
    dashboardActionSendHint: "Просмотр локальных изменений, коммит и отправка",
    dashboardActionIntegrate: "Интегрировать",
    dashboardActionIntegrateHint: "Безопасное слияние ветки через транзакцию без stash",
    dashboardActionSwitch: "Переключить ветку",
    dashboardActionSwitchHint: "Переключение ветки с предварительной проверкой конфликтов",
    dashboardLfsLocksTitle: "Блокировки Git LFS",
    dashboardLfsLocksDisabled: "Блокировки Git LFS отключены для этого репозитория.",
    dashboardLfsLocksEmpty: "Активных блокировок LFS в этом репозитории нет.",
    dashboardLfsLocksError: "Список блокировок Git LFS сейчас недоступен.",
    dashboardLfsLocksStale: "Показаны последние известные блокировки (ошибка обновления).",
    dashboardLfsLocksTotal: "Активных блокировок",
    dashboardLfsLocksMine: "Ваши",
    dashboardLfsLocksOthers: "Других участников",
    dashboardLfsRefresh: "Обновить блокировки",
    dashboardAdapterActionsTitle: "Быстрые действия движка",
    dashboardAdapterEmpty: "Для этого адаптера нет быстрых действий.",
    dashboardCopy: "Копировать",
    dashboardEdit: "Изменить",
    dashboardSave: "Сохранить",
    dashboardCancel: "Отмена",
    dashboardEmailPlaceholder: "developer@studio.com",
    dashboardRemoteUrlPlaceholder: "git@github.com:org/repo.git",
    dashboardRemoteRedactedWarning:
      "Замените скрытый маркер [REDACTED] на корректный URL перед сохранением.",

    timeJustNow: "только что",
    timeMinutesAgo: "{n} мин. назад",
    timeHoursAgo: "{n} ч. назад",
    timeDaysAgo: "{n} дн. назад",

    drawerTitle: "Операции и диагностика",
    drawerExpand: "Развернуть панель",
    drawerCollapse: "Свернуть панель",
    drawerIdle: "Нет активных операций",
    drawerRunning: "Выполняется",
    drawerCompleted: "Завершено",
    drawerCancelled: "Отменено",
    drawerFailed: "Ошибка",
    drawerStop: "Остановить",
    drawerStopping: "Остановка...",
    drawerCopyDiagnostics: "Копировать диагностику",
    drawerCopiedDiagnostics: "Диагностика скопирована",
    drawerClearCompleted: "Очистить завершённые",
    drawerLogsTitle: "Журнал диагностики",
    drawerNoOperations: "Активных или недавних операций пока нет.",
    drawerNoLogs: "Потоковый вывод Git и операций будет отображаться здесь.",

    opPull: "Обновление с сервера",
    opPush: "Отправка на сервер",
    opClone: "Клонирование репозитория",
    phasePreparing: "Подготовка",
    phaseFetching: "Загрузка с сервера",
    phaseMerging: "Слияние",
    phaseFinalizing: "Завершение",
    phasePushing: "Отправка",
    phaseCloning: "Клонирование",
    phaseConfiguring: "Настройка",
    phaseDetectingProject: "Определение проекта",
    phaseRunning: "Выполнение",
    phaseUpToDate: "Актуально",
    phaseCompleted: "Завершено",
    phaseCancelled: "Отменено",
    phaseFailed: "Ошибка",
    msgPullPreparing: "Проверка ветки и отслеживаемой удалённой ветки...",
    msgPullFetching: "Загрузка новых коммитов из «{remote}»...",
    msgPullMerging: "Применение транзакционного обновления без stash из «{upstream}»...",
    msgPullFinalizing: "Завершение обновления и очистка временных ссылок...",
    msgPullUpToDate: "Репозиторий уже актуален относительно сервера.",
    msgPullApplied: "Обновление с сервера успешно применено.",
    msgPullReadyToReview: "Обновление готово к проверке — нажмите «Применить» или «Откатить».",
    msgPullConflicts: "Обновление приостановлено: требуется разрешить конфликты ({count}).",
    msgPullCancelled: "Обновление с сервера отменено.",
    msgPushPushing: "Отправка локальных коммитов на сервер...",
    msgPushPushed: "Коммиты успешно отправлены на сервер.",
    msgAdapterRunning: "Выполнение действия «{action}»...",
    msgAdapterCompleted: "Действие «{action}» завершено.",
    operationCancelRefused: "Операцию невозможно остановить, так как она уже не поддерживает отмену.",

    adapterGenericName: "Обычный Git",
    adapterUnrealName: "Unreal Engine",
    adapterGenericOpenFolder: "Открыть папку",
    adapterGenericOpenTerminal: "Открыть терминал",
    adapterGenericOpenIde: "Открыть в IDE",
    adapterUnrealOpenEditor: "Открыть в Unreal Editor",
    adapterUnrealStartStandalone: "Запустить Standalone",
    adapterUnrealOpenSln: "Открыть .sln",
    adapterUnrealGenerateProjectFiles: "Сгенерировать файлы проекта",
    adapterUnrealBuildProject: "Собрать проект",
    adapterUnrealInstallPlugin: "Установить плагин редактора",
    adapterUnrealUpdatePlugin: "Обновить плагин редактора",
    adapterUnrealMigratePlugin: "Перенести плагин редактора",
    adapterUnrealPluginUpToDate: "Плагин редактора актуален",
    adapterUnrealPluginNewer: "Установлен более новый плагин редактора",
    adapterUnrealPluginLocallyModified: "Плагин редактора изменён локально",
    adapterReasonProjectDirMissing: "Каталог проекта не существует.",
    adapterReasonNoUproject: "Файл .uproject не найден для этого проекта.",
    adapterReasonNoCppSource: "В проекте нет каталога C++ Source или модулей для сборки.",
    adapterReasonNoSln: "Файл решения (.sln) не найден. Сначала сгенерируйте файлы проекта.",
    adapterReasonEditorGuardPlugin:
      "Закройте Unreal Editor перед установкой или обновлением GitQuayEditorPlugin.",
    adapterReasonPluginUpToDate: "GitQuayEditorPlugin уже установлен и актуален.",
    adapterReasonPluginNewer:
      "Установленная версия GitQuayEditorPlugin новее встроенной в GitQuay.",
    adapterReasonPluginModified:
      "В GitQuayEditorPlugin есть локальные изменения. Используйте принудительную переустановку.",

    errorDismiss: "Скрыть",
    errorTechnicalShow: "Показать технические детали",
    errorTechnicalHide: "Скрыть технические детали",
    errorStageLabel: "Этап",
    errorCommandLabel: "Команда",
    errorExitCodeLabel: "Код возврата",
    errorFilePathLabel: "Путь к файлу",
    errorLockingProcessLabel: "Блокирующий процесс",
    errorStdoutLabel: "Стандартный вывод (фрагмент)",
    errorStderrLabel: "Вывод ошибок (фрагмент)",
    errorCatGitRepoOwnership: "Владелец репозитория",
    errorCatGitAuthSsh: "Аутентификация SSH",
    errorCatGitAuthHttps: "Аутентификация HTTPS",
    errorCatGitPushRejected: "Отправка отклонена",
    errorCatGitCommandFailed: "Ошибка команды Git",
    errorCatFsFileLocked: "Файл заблокирован",
    errorCatEditorRunning: "Редактор запущен",
    errorCatTransactionFailed: "Ошибка транзакции",
    errorCatNetwork: "Ошибка сети",
    errorCatIo: "Ошибка файловой системы",
    errorCatKeyring: "Хранилище учётных данных",
    errorCatPlatform: "Ошибка платформы",
    errorCatCancelled: "Отменено",
    errorCatInvalidInput: "Некорректные данные",
    errorCatInternal: "Неожиданная ошибка",

    recoveryRetry: "Повторить",
    recoveryTrustRepo: "Доверять репозиторию",
    recoveryOpenSshKeyManager: "Менеджер SSH-ключей",
    recoveryCopySshPublicKey: "Копировать публичный SSH-ключ",
    recoveryUpdateFromServer: "Обновить с сервера",
    recoveryFocusEditor: "Переключиться на редактор",
    recoveryRollbackTransaction: "Безопасно откатить",
    recoveryCopyDiagnostics: "Копировать диагностику",
    recoveryOpenSettings: "Открыть настройки",
    focusEditorNotFoundTitle: "Не удалось переключиться на окно редактора",
    focusEditorNotFoundMessage:
      "Видимое окно процесса {process} не найдено. Переключитесь на редактор вручную и закройте его перед повтором.",
    sshNoPublicKeyTitle: "Публичный SSH-ключ не найден",
    sshNoPublicKeyMessage:
      "В каталоге ~/.ssh не найден публичный ключ (.pub). Откройте менеджер SSH-ключей, чтобы создать новый ключ ed25519.",
    recoveryRollbackStaleTitle: "Проверьте текущий баннер восстановления",
    recoveryRollbackStaleMessage:
      "Эта ошибка не привязана к конкретному идентификатору транзакции. Проверьте текущий баннер восстановления на экране обзора, чтобы не откатить более новую транзакцию.",

    recoveryBadgeRequired: "Требуется восстановление",
    recoveryTxTitle: "Требуется восстановление — прерванная транзакция GitQuay",
    recoveryTxDescription:
      "Предыдущая транзакция без stash не была завершена. Вы можете безопасно восстановить исходное состояние репозитория или продолжить разрешение конфликтов.",
    recoveryTxIdLabel: "Транзакция",
    recoveryTxOpLabel: "Операция",
    recoveryTxStateLabel: "Прерванный этап",
    recoveryTxConflictsLabel: "Конфликтные файлы",
    recoveryTxRollback: "Откатить к исходному состоянию",
    recoveryTxResume: "Продолжить разрешение конфликтов",
    recoveryTxMarkResolved: "Отметить как решённое вручную",
    txOpPull: "Обновление с сервера",
    txOpIntegrate: "Интеграция ветки",
    txOpSwitchBranch: "Переключение ветки",
    txStatePreflight: "Предварительная проверка",
    txStateSnapshotCreated: "Снимок создан",
    txStateMergingRemote: "Слияние удалённых изменений",
    txStateMergeConflicts: "Конфликты слияния",
    txStateApplyingLocal: "Применение локальных изменений",
    txStateLocalConflicts: "Локальные конфликты",
    txStateReadyToReview: "Готово к проверке",
    txStateFinalizing: "Завершение",
    txStateRollingBack: "Откат изменений",
    txStateRecoveryRequired: "Требуется восстановление",
    recoveryExtTitle: "Обнаружена внешняя операция Git",
    recoveryExtDescription:
      "GitQuay обнаружил незавершённую операцию Git, запущенную вне приложения. Прервите её перед выполнением новых операций.",
    recoveryExtMarkerLabel: "Маркер Git",
    recoveryExtAbort: "Прервать внешний {kind}",
    recoveryExtSequencerNote:
      "Состояние общего секвенсора Git нужно завершить или отменить в терминале.",
    extKindMerge: "Merge",
    extKindRebase: "Rebase",
    extKindCherryPick: "Cherry-Pick",
    extKindRevert: "Revert",
    extKindBisect: "Bisect",
    extKindSequencer: "Sequencer",

    stubComingSoonBadge: "Подключено к общей оболочке",
    stubChangesDescription:
      "Индексация изменений, локальное игнорирование, встроенный diff и коммиты будут отображаться в этом общем разделе.",
    stubBranchesDescription:
      "Категоризированное дерево веток, шаблоны именования веток, сравнение и интеграция будут отображаться в этом общем разделе.",
    stubHistoryDescription:
      "История коммитов (--first-parent), диапазоны код-ревью и безопасный сброс будут отображаться в этом общем разделе.",
    stubWorldPartitionDescription:
      "Таблица метаданных Unreal Engine __ExternalActors__ и __ExternalObjects__ с поиском будет отображаться в этом общем разделе.",
    stubScriptsDescription:
      "Запуск глобальных и проектных скриптов с потоковым выводом в панель операций будет отображаться в этом общем разделе.",
    settingsTitle: "Настройки",
    settingsDescription: "Настройка компоновки рабочего пространства, темы, языка и SSH-ключей.",
    settingsWorkspaceSection: "Компоновка рабочего пространства",
    settingsAppearanceSection: "Тема и язык",
    settingsSshSection: "Менеджер SSH-ключей",
    settingsSshDescription:
      "Просмотр существующих SSH-ключей в ~/.ssh, копирование публичных ключей и генерация новой пары ключей ed25519.",
    settingsAboutSection: "О приложении",
    settingsLayoutDescription:
      "Переключайте Классическую и Современную компоновки в любой момент. Обе используют один и тот же проект, состояние и операции.",
    settingsThemeDescription: "Выберите светлую или тёмную тему интерфейса.",
    settingsLanguageDescription: "Переключение интерфейса между английским и русским языками.",
    settingsOpenPickerAgain: "Открыть визуальный выбор компоновки",
    sshKeysLoading: "Поиск ключей в ~/.ssh...",
    sshKeysEmpty: "В каталоге ~/.ssh пока не найдено SSH-ключей.",
    sshRefreshKeys: "Обновить ключи",
    sshCopyPublicKey: "Копировать публичный ключ",
    sshGenerateKey: "Создать ключ ed25519",
    sshGeneratingKey: "Создание...",
    sshKeyNameLabel: "Имя файла ключа",
    sshCommentLabel: "Комментарий (email)",
  },
};
