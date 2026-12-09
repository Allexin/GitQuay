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
  navConflicts: string;
  navBranches: string;
  navHistory: string;
  navWorldPartition: string;
  navCloneProject: string;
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

  // Changes & Commit View
  changesTitle: string;
  changesSubtitle: string;
  changesNoProject: string;
  changesLoading: string;
  changesEmptyTitle: string;
  changesEmptyDescription: string;
  changesSearchPlaceholder: string;
  changesNoMatches: string;
  changesViewTree: string;
  changesViewFlat: string;
  changesSelectAll: string;
  changesDeselectAll: string;
  changesSelectedSummary: string;
  changesCategoryContent: string;
  changesCategorySource: string;
  changesCategoryOther: string;
  changesCategoryLocalIgnore: string;
  changesStatusModified: string;
  changesStatusAdded: string;
  changesStatusDeleted: string;
  changesStatusRenamed: string;
  changesStatusCopied: string;
  changesStatusUntracked: string;
  changesStatusUnmerged: string;
  changesStatusStaged: string;
  changesLfsLockedByYou: string;
  changesLfsLockedByOther: string;
  changesLfsUnknownOwner: string;
  changesWpLoadingLabel: string;
  changesWpActorBadge: string;
  changesWpFallbackBadge: string;
  changesRevealInExplorer: string;
  changesDiffScopeAria: string;
  changesViewModeAria: string;
  changesSelectFileAria: string;
  changesSelectFolderAria: string;
  changesSelectGroupAria: string;
  changesPushBranchFirstTime: string;
  changesAddLocalIgnore: string;
  changesRemoveLocalIgnore: string;
  changesLocalIgnoreHint: string;
  changesLocalIgnoreSelectedWarning: string;
  changesUnmergedWarning: string;
  changesOpenConflictsView: string;
  changesRevertSelected: string;
  changesRevertFile: string;
  changesRevertConfirmTitle: string;
  changesRevertConfirmDescription: string;
  changesRevertTrackedListTitle: string;
  changesRevertUntrackedListTitle: string;
  changesRevertConfirmAction: string;
  changesRevertInProgress: string;
  changesDiffSelectFilePrompt: string;
  changesDiffLoading: string;
  changesDiffEmpty: string;
  changesDiffErrorTitle: string;
  changesDiffRetry: string;
  changesDiffTruncated: string;
  changesDiffScopeHead: string;
  changesDiffScopeStaged: string;
  changesDiffScopeUnstaged: string;
  changesDiffOpenExternal: string;
  changesDiffOpening: string;
  changesDiffLaunchedPlugin: string;
  changesDiffLaunchedProxy: string;
  changesDiffLaunchedExternal: string;
  changesBinaryFileTitle: string;
  changesBinaryFileDescription: string;
  changesUassetTitle: string;
  changesUassetOpenDiff: string;
  changesUassetPackagePath: string;
  changesUassetDiffMode: string;
  changesUassetDiffModeLive: string;
  changesUassetDiffModeProxy: string;
  changesUassetActorLabel: string;
  changesUassetAssetClass: string;
  changesUassetOuterMap: string;
  changesCommitSectionTitle: string;
  changesCommitPlaceholder: string;
  changesCommitAutoPrefixToggle: string;
  changesCommitPrefixPreview: string;
  changesCommitAndPush: string;
  changesCommitOnly: string;
  changesPushUnpushed: string;
  changesCommitBusy: string;
  changesPushBusy: string;
  changesCommitSuccess: string;
  changesCommitPushSuccess: string;
  changesPushSuccess: string;
  changesLfsUnlockWarningTitle: string;
  changesUnpushedCount: string;

  // Conflict & Update Review View
  conflictsTitle: string;
  conflictsNoProject: string;
  conflictsLoading: string;
  conflictsLoadErrorTitle: string;
  conflictsEmptyTitle: string;
  conflictsEmptyDescription: string;
  liveTxBannerBadge: string;
  liveTxBannerTitle: string;
  liveTxBannerDescription: string;
  liveTxOpenReview: string;
  conflictsBackToDashboard: string;
  conflictsHeaderPill: string;
  conflictsPhaseIndicatorLabel: string;
  conflictsPhase1Title: string;
  conflictsPhase1Description: string;
  conflictsPhase2Title: string;
  conflictsPhase2Description: string;
  conflictsReviewPhaseTitle: string;
  conflictsReviewPhaseDescription: string;
  conflictsRemainingBadge: string;
  conflictsAllResolvedBadge: string;
  conflictsSearchPlaceholder: string;
  conflictsNoMatches: string;
  conflictsCatConflicts: string;
  conflictsCatAutoMerged: string;
  conflictsCatUpdated: string;
  conflictsCatAdded: string;
  conflictsCatDeleted: string;
  conflictsCatRenamed: string;
  conflictsKindBothModified: string;
  conflictsKindBothAdded: string;
  conflictsKindDeletedByLocal: string;
  conflictsKindDeletedByServer: string;
  conflictsKindBothDeleted: string;
  conflictsStatusUnresolved: string;
  conflictsStatusResolved: string;
  conflictsKeepLocal: string;
  conflictsUseServer: string;
  conflictsThreeWayMerge: string;
  conflictsResolvedManual: string;
  conflictsMergingBusy: string;
  conflictsBulkKeepLocal: string;
  conflictsBulkUseServer: string;
  conflictsBulkSelectedLabel: string;
  conflictsBulkConfirmTitle: string;
  conflictsBulkConfirmKeepLocal: string;
  conflictsBulkConfirmUseServer: string;
  conflictsBulkConfirmAction: string;
  conflictsContinuePhase2: string;
  conflictsContinueToReview: string;
  conflictsApplyUpdate: string;
  conflictsApplyDisabledTooltip: string;
  conflictsCancelRollback: string;
  conflictsRollbackConfirmTitle: string;
  conflictsRollbackConfirmDescription: string;
  conflictsRollbackConfirmAction: string;
  conflictsMergeResultResolved: string;
  conflictsMergeResultUnmodified: string;
  conflictsMergeResultMarkersRemain: string;
  conflictsMergeResultNonZero: string;
  conflictsAppliedSuccess: string;
  conflictsRolledBackSuccess: string;
  conflictsPreviewTitle: string;
  conflictsPreviewSelectPrompt: string;
  conflictsPreviewAvailability: string;
  conflictsSelectConflictAria: string;
  conflictsSideBase: string;
  conflictsSideLocal: string;
  conflictsSideServer: string;
  conflictsSidePresent: string;
  conflictsSideAbsent: string;

  // Branches View & Create Branch Dialog
  branchesTitle: string;
  branchesSubtitle: string;
  branchesNoProject: string;
  branchesLoading: string;
  branchesFilterPlaceholder: string;
  branchesFilterClear: string;
  branchesNewBranch: string;
  branchesCurrentBadge: string;
  branchesUpstreamLabel: string;
  branchesRemoteLabel: string;
  branchesTaskLinkedBadge: string;
  branchesMyTasksPlaceholder: string;
  branchesMyTasksCreateBranch: string;
  branchesMyTasksNoBranch: string;
  branchesEmptyLocal: string;
  branchesEmptyRemotes: string;
  branchesActionsAria: string;
  branchesMenuSwitch: string;
  branchesMenuCreateFrom: string;
  branchesMenuIntegrateIntoCurrent: string;
  branchesMenuIntegrateCurrentInto: string;
  branchesMenuDiffWithCurrent: string;
  branchesMenuReview: string;
  branchesMenuFavorite: string;
  branchesMenuUnfavorite: string;
  branchesMenuDeleteLocal: string;
  branchesMenuOpenTask: string;
  branchesMenuOpenTaskUnavailable: string;
  branchesMenuDeleteCurrentDisabled: string;
  branchesMenuDeleteRemoteDisabled: string;
  branchesSelectPrompt: string;
  branchesSelectedRefLabel: string;
  branchesSelectedOidLabel: string;
  branchesDiffTitle: string;
  branchesDiffModeDirect: string;
  branchesDiffModeThreeDot: string;
  branchesDiffLoading: string;
  branchesDiffEmpty: string;
  branchesDiffFilterPlaceholder: string;
  branchesDiffAheadBehind: string;
  branchesDiffFileCount: string;
  branchesSwitchPreflightTitle: string;
  branchesSwitchPreflightDescription: string;
  branchesSwitchPreflightConflictsTitle: string;
  branchesSwitchPreflightUntrackedTitle: string;
  branchesSwitchPreflightBlockedTitle: string;
  branchesSwitchPreflightCreateTracking: string;
  branchesSwitchConfirmAction: string;
  branchesSwitchBusy: string;
  branchesSwitchSuccess: string;
  branchesIntegrateIntoTitle: string;
  branchesIntegrateIntoDescription: string;
  branchesIntegrateAlreadyMerged: string;
  branchesIntegrateOlderFilesTitle: string;
  branchesIntegrateOlderFilesDescription: string;
  branchesIntegrateConfirmAction: string;
  branchesIntegrateBusy: string;
  branchesIntegrateCurrentIntoTitle: string;
  branchesIntegrateCurrentIntoDescription: string;
  branchesIntegrateCurrentIntoConfirmAction: string;
  branchesIntegrateCurrentIntoSuccess: string;
  branchesIntegrateCurrentIntoUpToDate: string;
  branchesDeleteConfirmTitle: string;
  branchesDeleteConfirmDescription: string;
  branchesDeleteForceLabel: string;
  branchesDeleteForceHint: string;
  branchesDeleteConfirmAction: string;
  branchesDeleteBusy: string;
  branchesDeleteSuccess: string;
  branchesAgeSeconds: string;
  branchesAgeMinutes: string;
  branchesAgeHours: string;
  branchesAgeDays: string;

  // Create Branch Dialog (branchNaming rules)
  createBranchTitle: string;
  createBranchSubtitle: string;
  createBranchModeTemplate: string;
  createBranchModeCustom: string;
  createBranchTemplateLabel: string;
  createBranchTaskKeyLabel: string;
  createBranchTaskKeyPlaceholder: string;
  createBranchNameLabel: string;
  createBranchNamePlaceholder: string;
  createBranchNameTransformHint: string;
  createBranchUserLabel: string;
  createBranchUserPlaceholder: string;
  createBranchDateLabel: string;
  createBranchDatePlaceholder: string;
  createBranchCustomNameLabel: string;
  createBranchCustomNamePlaceholder: string;
  createBranchStartPointLabel: string;
  createBranchStartPointHead: string;
  createBranchCheckoutOption: string;
  createBranchPushOption: string;
  createBranchPreviewTitle: string;
  createBranchPreviewEmpty: string;
  createBranchPreviewLoading: string;
  createBranchPolicyStrict: string;
  createBranchPolicySoft: string;
  createBranchPolicyFreeText: string;
  createBranchValidationHintLabel: string;
  createBranchRegexLabel: string;
  createBranchStatusValid: string;
  createBranchStatusBlocked: string;
  createBranchStatusWarning: string;
  createBranchSubmit: string;
  createBranchSubmitting: string;
  createBranchSuccess: string;
  createBranchSuccessPushed: string;
  createBranchFallbackEmptyError: string;
  createBranchFallbackInvalidRefError: string;

  // History & Review View
  historyTitle: string;
  historySubtitle: string;
  historyNoProject: string;
  historyLoading: string;
  historyEmptyTitle: string;
  historyEmptyDescription: string;
  historyBranchSelectorLabel: string;
  historyBranchCurrentHead: string;
  historyFirstParentBadge: string;
  historyLoadMore: string;
  historyLoadingMore: string;
  historyRangeHint: string;
  historyRangeActiveBadge: string;
  historyRangeClear: string;
  historyRangeAddCommit: string;
  historyRangeStartBadge: string;
  historyRangeEndBadge: string;
  historyCommitAuthorLabel: string;
  historyCommitDateLabel: string;
  historyCommitHashLabel: string;
  historyCommitParentsLabel: string;
  historyCommitRootBadge: string;
  historyCommitMergeBadge: string;
  historyRangeReviewTitle: string;
  historyRangeCommitsSummary: string;
  historyRangeBaselineLabel: string;
  historyChangedFilesTitle: string;
  historyChangedFilesEmpty: string;
  historyChangedFilesFilterPlaceholder: string;
  historySelectCommitPrompt: string;
  historyDetailsLoading: string;
  historyResetButton: string;
  historyResetOnlyCheckedOutTooltip: string;
  historyResetConfirmTitle: string;
  historyResetConfirmDescription: string;
  historyResetPreservesNote: string;
  historyResetBranchLabel: string;
  historyResetTargetLabel: string;
  historyResetConfirmAction: string;
  historyResetBusy: string;
  historyResetSuccess: string;

  // World Partition Assets View
  wpTitle: string;
  wpSubtitle: string;
  wpNoProject: string;
  wpNonUnrealTitle: string;
  wpNonUnrealDescription: string;
  wpLoading: string;
  wpLoadingLabels: string;
  wpEmptyTitle: string;
  wpEmptyDescription: string;
  wpPluginDisconnectedTitle: string;
  wpPluginDisconnectedDescription: string;
  wpPluginConnectedBadge: string;
  wpPluginDisconnectedBadge: string;
  wpSearchPlaceholder: string;
  wpFilterAll: string;
  wpFilterActors: string;
  wpFilterObjects: string;
  wpCountSummary: string;
  wpNoMatches: string;
  wpColFile: string;
  wpColActorLabel: string;
  wpColClass: string;
  wpColLevel: string;
  wpColActions: string;
  wpKindActor: string;
  wpKindObject: string;
  wpUnavailable: string;
  wpLookupLabel: string;
  wpLookupPlaceholder: string;
  wpLookupButton: string;
  wpLookupInvalidPath: string;
  wpOpenDiff: string;

  // Clone Project Wizard
  cloneTitle: string;
  cloneSubtitle: string;
  cloneStep1Title: string;
  cloneStep2Title: string;
  cloneStep3Title: string;
  cloneStep4Title: string;
  cloneStepIndicator: string;
  cloneUrlLabel: string;
  cloneUrlPlaceholder: string;
  cloneDetectUrl: string;
  cloneDetectingUrl: string;
  cloneProtocolLabel: string;
  cloneProviderLabel: string;
  cloneHostLabel: string;
  cloneRepoNameLabel: string;
  cloneSshRequiredBadge: string;
  cloneSshOptionalBadge: string;
  cloneFolderLabel: string;
  cloneFolderPlaceholder: string;
  cloneFolderSuggestedHint: string;
  cloneUseSuggestedName: string;
  cloneUserNameLabel: string;
  cloneUserNamePlaceholder: string;
  cloneUserEmailLabel: string;
  cloneUserEmailPlaceholder: string;
  cloneLocalIdentityNote: string;
  cloneValidationMissingUrl: string;
  cloneValidationMissingFolder: string;
  cloneSshOptionalNotice: string;
  cloneSshHostConfigured: string;
  cloneSshHostNotConfigured: string;
  cloneSshSelectKeyTitle: string;
  cloneSshUseDefaultKey: string;
  cloneSshUseDefaultKeyHint: string;
  cloneSshConfigureHost: string;
  cloneSshConfiguringHost: string;
  cloneSshConfigStatusCreated: string;
  cloneSshConfigStatusUpdated: string;
  cloneSshConfigStatusAlready: string;
  cloneSshGenerateTitle: string;
  cloneSshConfigureOnGenerate: string;
  cloneSshOverwriteExisting: string;
  cloneSshOpenProviderSettings: string;
  cloneBranchesTitle: string;
  cloneBranchesLoading: string;
  cloneBranchesEmpty: string;
  cloneBranchesFilterPlaceholder: string;
  cloneBranchesDefaultBadge: string;
  cloneBranchesRefresh: string;
  cloneRootsTitle: string;
  cloneRootsLoading: string;
  cloneRootsEmpty: string;
  cloneRootsRecommendedBadge: string;
  cloneRootsInspectedSummary: string;
  cloneRootsFileLabel: string;
  cloneRootsPathLabel: string;
  cloneOptionsTitle: string;
  cloneDepthLabel: string;
  cloneDepthPlaceholder: string;
  cloneRegisterProjectLabel: string;
  cloneBack: string;
  cloneNext: string;
  cloneSkipSsh: string;
  cloneStartButton: string;
  cloneDownloadTitle: string;
  cloneStagePreparing: string;
  cloneStageCloning: string;
  cloneStageConfiguring: string;
  cloneStageDetecting: string;
  cloneStageCompleted: string;
  cloneStageCancelled: string;
  cloneStageFailed: string;
  cloneCancelButton: string;
  cloneCancellingButton: string;
  cloneLiveLogsTitle: string;
  cloneLiveLogsEmpty: string;
  cloneSuccessTitle: string;
  cloneSuccessDescription: string;
  cloneSuccessPathLabel: string;
  cloneSuccessBranchLabel: string;
  cloneSuccessHeadLabel: string;
  cloneSuccessProjectLabel: string;
  cloneOpenProjectButton: string;
  cloneAnotherButton: string;
  cloneCancelledTitle: string;
  cloneCancelledDescription: string;
  cloneFailedTitle: string;
  cloneRetryButton: string;

  // Tabbed Settings Extensions
  settingsTabGeneral: string;
  settingsTabGitTools: string;
  settingsTabTaskTracker: string;
  settingsTabUpdates: string;
  settingsSavedToast: string;
  settingsSaveButton: string;
  settingsSavingButton: string;
  settingsClearButton: string;
  settingsAutomationSection: string;
  settingsPollIntervalLabel: string;
  settingsPollIntervalHint: string;
  settingsPollDisabledBadge: string;
  settingsAutoRegenSlnLabel: string;
  settingsAutoRegenSlnHint: string;
  settingsAutoPrefixLabel: string;
  settingsAutoPrefixHint: string;
  settingsLfsSection: string;
  settingsLfsUnlockCommitLabel: string;
  settingsLfsUnlockCommitHint: string;
  settingsLfsUnlockRevertLabel: string;
  settingsLfsUnlockRevertHint: string;
  settingsTraySection: string;
  settingsMinimizeToTrayLabel: string;
  settingsMinimizeToTrayHint: string;
  settingsStartMinimizedLabel: string;
  settingsStartMinimizedHint: string;
  settingsAutostartLabel: string;
  settingsAutostartHint: string;
  settingsGitSection: string;
  settingsGitPathLabel: string;
  settingsGitPathPlaceholder: string;
  settingsGitPathHint: string;
  settingsExternalToolsSection: string;
  settingsDiffToolLabel: string;
  settingsDiffToolPlaceholder: string;
  settingsMergeToolLabel: string;
  settingsMergeToolPlaceholder: string;
  settingsTextEditorLabel: string;
  settingsTextEditorPlaceholder: string;
  settingsExternalToolsHint: string;
  settingsSshConfigureHostLabel: string;
  settingsSshConfigureHostPlaceholder: string;
  settingsSshConfigureHostAction: string;
  settingsTrackerSection: string;
  settingsTrackerDescription: string;
  settingsBranchHandleLabel: string;
  settingsBranchHandlePlaceholder: string;
  settingsBranchHandleHint: string;
  settingsTrackerRepoSection: string;
  settingsTrackerNoProject: string;
  settingsTrackerConfigSourceLabel: string;
  settingsTrackerResolvedHandleLabel: string;
  settingsTrackerTemplatesCountLabel: string;
  settingsTrackerKeyringNote: string;
  settingsTrackerConfigSourceGitQuay: string;
  settingsTrackerConfigSourceLegacyDgs: string;
  settingsTrackerConfigSourceCached: string;
  settingsTrackerConfigSourceDefault: string;
  settingsTrackerProviderTypeLabel: string;
  settingsTrackerProviderNotConfigured: string;
  settingsTrackerHelpLink: string;
  settingsTrackerUserFieldsTitle: string;
  settingsTrackerSecretBadge: string;
  settingsTrackerSecretStoredBadge: string;
  settingsTrackerSecretPlaceholder: string;
  settingsTrackerSecretKeepPlaceholder: string;
  settingsTrackerClearSecretButton: string;
  settingsTrackerProxySection: string;
  settingsTrackerProxyUrlLabel: string;
  settingsTrackerProxyUrlPlaceholder: string;
  settingsTrackerProxyUserLabel: string;
  settingsTrackerProxyPasswordLabel: string;
  settingsTrackerSaveRepoButton: string;
  settingsUpdatesSection: string;
  settingsUpdatesDescription: string;
  settingsChannelStableTitle: string;
  settingsChannelStableDescription: string;
  settingsChannelQaTitle: string;
  settingsChannelQaDescription: string;
  settingsUpdatesSignatureNote: string;

  trackerRefreshTasks: string;
  trackerLoadingTasks: string;
  trackerLoadError: string;
  trackerOpenSettings: string;
  trackerViewDetails: string;
  trackerTransitionAction: string;
  trackerCardLoading: string;
  trackerCardDescriptionTitle: string;
  trackerCardNoDescription: string;
  trackerCardAssigneeLabel: string;
  trackerCardReporterLabel: string;
  trackerCardPriorityLabel: string;
  trackerCardTypeLabel: string;
  trackerCardLabelsTitle: string;
  trackerCardChecklistTitle: string;
  trackerCardLinksTitle: string;
  trackerCardCommentsTitle: string;
  trackerCardCommentsEmpty: string;
  trackerCardCommentPlaceholder: string;
  trackerCardAddCommentBtn: string;
  trackerCardAddingComment: string;
  trackerCardCommentAdded: string;
  trackerCardActionsTitle: string;
  trackerCardActionRunning: string;
  trackerCardActionConfirm: string;
  trackerCardOpenInBrowser: string;
  trackerCardSwitchBranch: string;
  trackerTransitionDialogTitle: string;
  trackerTransitionDialogSubtitle: string;
  trackerTransitionLoading: string;
  trackerTransitionEmpty: string;
  trackerTransitionSelectLabel: string;
  trackerTransitionFieldsTitle: string;
  trackerTransitionRequiredCount: string;
  trackerTransitionRequiredError: string;
  trackerTransitionInvalidNumberError: string;
  trackerTransitionSelectPlaceholder: string;
  trackerTransitionSubmit: string;
  trackerTransitionSubmitting: string;
  trackerTransitionSuccess: string;
  trackerTransitionBrowserFallbackHint: string;
  trackerTransitionOpenInBrowser: string;
  trackerTransitionUnavailableError: string;
  branchesOpenTaskNoMatch: string;
  settingsTrackerTrustRequiredTitle: string;
  settingsTrackerTrustApprovedBadge: string;
  settingsTrackerTrustApproveBtn: string;
  settingsTrackerTrustApproving: string;
  settingsTrackerTrustSourceLabel: string;
  settingsTrackerTrustShaLabel: string;
  settingsTrackerTrustOriginsLabel: string;
  settingsTrackerTrustNoOrigins: string;
  createBranchTrackerSuggestionLabel: string;
  createBranchUseTrackerSuggestion: string;
  // Built-in MCP Server & Human-in-the-Loop UI flows
  mcpBannerBadge: string;
  mcpQueueCount: string;
  mcpCancelRequest: string;
  mcpCreateBranchBannerTitle: string;
  mcpCreateBranchBannerSubtitle: string;
  mcpCreateBranchTransitionCheckbox: string;
  mcpCommitBannerTitle: string;
  mcpCommitBannerSubtitle: string;
  mcpCommitRecommendedPush: string;
  mcpCommitRecommendedOnly: string;
  mcpCommitPartialLocalBanner: string;
  mcpCommitFinishLocalBtn: string;
  mcpTransitionBannerTitle: string;
  mcpTransitionBannerSubtitle: string;
  mcpCommentDialogTitle: string;
  mcpCommentDialogSubtitle: string;
  mcpCommentTextLabel: string;
  mcpCommentPostBtn: string;
  mcpCommentPosting: string;
  settingsMcpTitle: string;
  settingsMcpDescription: string;
  settingsMcpTransitionPolicyLabel: string;
  settingsMcpCommentPolicyLabel: string;
  settingsMcpPolicyConfirm: string;
  settingsMcpPolicyAuto: string;
  // Shell: Autostart, Exit Guard & GitHub Releases Updater
  settingsAutostartSyncing: string;
  settingsAutostartEnabledBadge: string;
  settingsAutostartDisabledBadge: string;
  settingsUpdaterEndpointLabel: string;
  settingsUpdaterCheckBtn: string;
  settingsUpdaterChecking: string;
  settingsUpdaterUpToDate: string;
  settingsUpdaterAvailableTitle: string;
  settingsUpdaterPublishedLabel: string;
  settingsUpdaterReleaseNotesTitle: string;
  settingsUpdaterSignaturePolicyBadge: string;
  settingsUpdaterSignatureVerifiedBadge: string;
  settingsUpdaterInstallBtn: string;
  settingsUpdaterInstalling: string;
  settingsUpdaterStageDownloading: string;
  settingsUpdaterStageDownloadingBytes: string;
  settingsUpdaterStageVerifying: string;
  settingsUpdaterStageInstalling: string;
  settingsUpdaterReadyTitle: string;
  settingsUpdaterReadyDescription: string;
  settingsUpdaterRestartBtn: string;
  settingsUpdaterRestarting: string;
  settingsUpdaterDesktopOnlyHint: string;
  exitGuardTitle: string;
  exitGuardDescription: string;
  exitGuardActiveMutationsTitle: string;
  exitGuardActiveClonesSummary: string;
  exitGuardKeepRunningBtn: string;
  exitGuardQuitAnywayBtn: string;
  exitGuardQuittingBtn: string;
  // Empty Workspace, Project Management & Redesigned Classic Layout
  welcomeTitle: string;
  welcomeDescription: string;
  welcomeAddExistingBtn: string;
  welcomeCloneRepoBtn: string;
  welcomePickingFolder: string;
  welcomeDesktopPickerNote: string;
  projectAddMenuAria: string;
  projectAddExisting: string;
  projectCloneRepository: string;
  projectRemoveFromGitQuay: string;
  projectRemoveConfirmTitle: string;
  projectRemoveConfirmDescription: string;
  projectRemoveConfirmDiskSafeNote: string;
  projectRemoveConfirmAction: string;
  projectRemoveBusy: string;
  settingsProjectsSection: string;
  settingsProjectsDescription: string;
  settingsProjectsEmpty: string;
  settingsProjectsRemoveBtn: string;
  classicProjectLabel: string;
  classicToolbarOpenFolder: string;
  classicToolbarScripts: string;
  classicToolbarPlay: string;
  classicToolbarUeEditor: string;
  classicToolbarSln: string;
  classicToolbarBuild: string;
  classicToolbarGenFiles: string;
  classicToolbarFolder: string;
  classicToolbarTerminal: string;
  classicToolbarIde: string;
  branchesConnectTaskTracker: string;
  classicMetaUrl: string;
  classicMetaUser: string;
  classicMetaBranch: string;
  classicMetaLastUpdate: string;
  classicMetaWorkspaceState: string;
  classicMetaLocalCommits: string;
  classicStateUpToDate: string;
  classicStateIncoming: string;
  classicStateModified: string;
  classicStateAhead: string;
  classicSendBadgeFileOne: string;
  classicSendBadgeFileFew: string;
  classicSendBadgeFileMany: string;
  classicSendBadgeCommitOne: string;
  classicSendBadgeCommitFew: string;
  classicSendBadgeCommitMany: string;
  classicBranchCreateShort: string;
  classicActionUpdateProject: string;
  classicActionSwitchCommit: string;
  classicActionReview: string;
  classicGroupLocalChanges: string;
  classicActionShowLocalChanges: string;
  classicActionSendLocalChanges: string;
  classicActionExternalAssets: string;
  classicGroupIntegration: string;
  classicActionIntegrateIntoCurrent: string;
  classicActionIntegrateCurrentInto: string;
  classicActionDiffWithBranch: string;
  classicActionResolveConflicts: string;
  classicConflictsBannerHint: string;
  statusBarUpdatePrefix: string;
  statusBarUpdateTooltip: string;
  statusBarVersionTooltip: string;
  branchesWorkflowIntegrateIntoPrompt: string;
  branchesWorkflowIntegrateCurrentPrompt: string;
  branchesWorkflowDiffPrompt: string;

  // Custom Scripts View
  scriptsLoading: string;
  scriptsSubtitle: string;
  scriptsSearchPlaceholder: string;
  scriptsRefresh: string;
  scriptsOpenGlobalFolder: string;
  scriptsOpenProjectFolder: string;
  scriptsOpenFolder: string;
  scriptsGlobalSectionTitle: string;
  scriptsProjectSectionTitle: string;
  scriptsRootGroupLabel: string;
  scriptsEmptyGlobal: string;
  scriptsEmptyProject: string;
  scriptsNoSearchMatches: string;
  scriptsNoProjectSelected: string;
  scriptsRunButton: string;
  scriptsRunningButton: string;
  scriptsBadgeConfirm: string;
  scriptsBadgeRequiresEditorClosed: string;
  scriptsConfirmTitle: string;
  scriptsConfirmBody: string;
  scriptsConfirmEditorGuardNote: string;
  scriptsConfirmSubmit: string;
  scriptsConfirmCancel: string;
  scriptsHintTitle: string;
  scriptsHintBody: string;
  scriptsHintManifestExample: string;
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
    navConflicts: "Conflicts & Review",
    navBranches: "Branches",
    navHistory: "History & Review",
    navWorldPartition: "World Partition",
    navCloneProject: "Clone Project",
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
    settingsDescription:
      "Configure workspace layout, automation, Git & diff tools, task tracker preferences, and update channels.",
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

    changesTitle: "Changes & Commit",
    changesSubtitle: "Inspect working-tree changes, manage Local Ignore, and send commits to server",
    changesNoProject: "Select a project to inspect local changes.",
    changesLoading: "Loading local changes...",
    changesEmptyTitle: "Working tree is clean",
    changesEmptyDescription: "No modified, staged, or untracked files detected in this repository.",
    changesSearchPlaceholder: "Filter files, status, lock owner, or actor label...",
    changesNoMatches: "No files match your filter.",
    changesViewTree: "Tree",
    changesViewFlat: "Grouped List",
    changesSelectAll: "Select all",
    changesDeselectAll: "Clear",
    changesSelectedSummary: "{selected} of {total} selected",
    changesCategoryContent: "Content",
    changesCategorySource: "Source",
    changesCategoryOther: "Other",
    changesCategoryLocalIgnore: "Local Ignore",
    changesStatusModified: "Modified",
    changesStatusAdded: "Added",
    changesStatusDeleted: "Deleted",
    changesStatusRenamed: "Renamed",
    changesStatusCopied: "Copied",
    changesStatusUntracked: "Untracked",
    changesStatusUnmerged: "Conflicted",
    changesStatusStaged: "Staged",
    changesLfsLockedByYou: "Locked by you",
    changesLfsLockedByOther: "Locked by {owner}",
    changesLfsUnknownOwner: "Unknown",
    changesWpLoadingLabel: "Resolving actor...",
    changesWpActorBadge: "Actor",
    changesWpFallbackBadge: "World Partition",
    changesRevealInExplorer: "Open in Explorer",
    changesDiffScopeAria: "Diff scope",
    changesViewModeAria: "File list view mode",
    changesSelectFileAria: "Select {path}",
    changesSelectFolderAria: "Select folder {path}",
    changesSelectGroupAria: "Select group {group}",
    changesPushBranchFirstTime: "Publish branch",
    changesAddLocalIgnore: "Add to Local Ignore",
    changesRemoveLocalIgnore: "Remove from Local Ignore",
    changesLocalIgnoreHint: "Stored in .git/gitquay/ignore — never modifies .gitignore",
    changesLocalIgnoreSelectedWarning:
      "{count} locally ignored file(s) explicitly selected for this commit.",
    changesUnmergedWarning:
      "Unmerged conflict files exist. Resolve conflicts in Conflict & Update Review before committing.",
    changesOpenConflictsView: "Open Conflict Review",
    changesRevertSelected: "Revert Selected",
    changesRevertFile: "Revert",
    changesRevertConfirmTitle: "Confirm Safe Revert",
    changesRevertConfirmDescription:
      "Tracked modifications will be restored to HEAD and untracked files will be permanently deleted. This never uses git stash.",
    changesRevertTrackedListTitle: "Tracked files to revert ({count})",
    changesRevertUntrackedListTitle: "Untracked files to delete ({count})",
    changesRevertConfirmAction: "Revert {count} File(s)",
    changesRevertInProgress: "Reverting...",
    changesDiffSelectFilePrompt: "Select a file from the left pane to preview its diff.",
    changesDiffLoading: "Loading diff preview...",
    changesDiffEmpty: "No textual differences for this diff scope.",
    changesDiffErrorTitle: "Unable to load diff preview",
    changesDiffRetry: "Retry",
    changesDiffTruncated: "Diff output was truncated at 512 KiB for responsiveness.",
    changesDiffScopeHead: "vs HEAD",
    changesDiffScopeStaged: "Staged",
    changesDiffScopeUnstaged: "Unstaged",
    changesDiffOpenExternal: "Open External Diff",
    changesDiffOpening: "Opening diff...",
    changesDiffLaunchedPlugin: "Opened live asset diff in Unreal Editor.",
    changesDiffLaunchedProxy: "Launched Unreal asset diff via gitquay merge-proxy.",
    changesDiffLaunchedExternal: "Launched external diff tool.",
    changesBinaryFileTitle: "Binary File",
    changesBinaryFileDescription:
      "Inline text diff is not available for binary files. Launch an external diff tool instead.",
    changesUassetTitle: "Unreal Engine Binary Asset",
    changesUassetOpenDiff: "Open Diff",
    changesUassetPackagePath: "UE Package",
    changesUassetDiffMode: "Diff Tool",
    changesUassetDiffModeLive: "Live Unreal Editor Plugin",
    changesUassetDiffModeProxy: "Headless gitquay merge-proxy",
    changesUassetActorLabel: "Actor Label",
    changesUassetAssetClass: "Asset Class",
    changesUassetOuterMap: "Level / Outer Map",
    changesCommitSectionTitle: "Commit & Push",
    changesCommitPlaceholder: "Describe your changes...",
    changesCommitAutoPrefixToggle: "Auto-prefix commit message",
    changesCommitPrefixPreview: "Prefix: {prefix}",
    changesCommitAndPush: "Commit & Push",
    changesCommitOnly: "Commit Only",
    changesPushUnpushed: "Push Unpushed",
    changesCommitBusy: "Committing...",
    changesPushBusy: "Pushing...",
    changesCommitSuccess: "Created commit {hash}.",
    changesCommitPushSuccess: "Committed {hash} and pushed to {remote}.",
    changesPushSuccess: "Pushed {count} commit(s) to {remote}.",
    changesLfsUnlockWarningTitle: "Commit succeeded, but LFS unlock reported warnings:",
    changesUnpushedCount: "{count} unpushed",

    conflictsTitle: "Conflict & Update Review",
    conflictsNoProject: "Select a project to inspect active transactions or conflicts.",
    conflictsLoading: "Loading transaction and conflict state...",
    conflictsLoadErrorTitle: "Unable to load update review",
    conflictsEmptyTitle: "No active update or conflicts",
    conflictsEmptyDescription:
      "There is no Zero-Stash transaction awaiting conflict resolution or review for this repository.",
    liveTxBannerBadge: "Update Awaiting Review",
    liveTxBannerTitle: "Update paused for review",
    liveTxBannerDescription:
      "Review the incoming changes and click Apply Update to finalize (including engine post-update hooks), or Cancel & Rollback to restore your exact pre-update state.",
    liveTxOpenReview: "Open Update Review",
    conflictsBackToDashboard: "Back to Dashboard",
    conflictsHeaderPill: "Review ({count})",
    conflictsPhaseIndicatorLabel: "Zero-Stash Transaction Phases",
    conflictsPhase1Title: "Phase 1 — Server Merge Conflicts",
    conflictsPhase1Description:
      "Resolve conflicts between your unpushed local commits and incoming server changes.",
    conflictsPhase2Title: "Phase 2 — Local Re-apply Conflicts",
    conflictsPhase2Description:
      "Resolve conflicts while re-applying your uncommitted working-tree edits onto the updated server branch.",
    conflictsReviewPhaseTitle: "Review & Apply Update",
    conflictsReviewPhaseDescription:
      "All conflicts are resolved. Review the categorized update summary, then click Apply Update or Cancel & Rollback.",
    conflictsRemainingBadge: "{count} conflict(s) remaining",
    conflictsAllResolvedBadge: "All conflicts resolved",
    conflictsSearchPlaceholder: "Filter changed or conflicted files...",
    conflictsNoMatches: "No files match your filter.",
    conflictsCatConflicts: "Conflicts",
    conflictsCatAutoMerged: "Auto-Merged",
    conflictsCatUpdated: "Updated",
    conflictsCatAdded: "Added",
    conflictsCatDeleted: "Deleted",
    conflictsCatRenamed: "Renamed",
    conflictsKindBothModified: "Both Modified",
    conflictsKindBothAdded: "Both Added",
    conflictsKindDeletedByLocal: "Deleted Locally",
    conflictsKindDeletedByServer: "Deleted on Server",
    conflictsKindBothDeleted: "Both Deleted",
    conflictsStatusUnresolved: "Unresolved",
    conflictsStatusResolved: "Resolved",
    conflictsKeepLocal: "Keep Local",
    conflictsUseServer: "Use Server",
    conflictsThreeWayMerge: "3-Way Merge",
    conflictsResolvedManual: "Manual",
    conflictsMergingBusy: "Merging...",
    conflictsBulkKeepLocal: "Keep Local (Bulk)",
    conflictsBulkUseServer: "Use Server (Bulk)",
    conflictsBulkSelectedLabel: "{count} conflict(s) targeted",
    conflictsBulkConfirmTitle: "Confirm Bulk Conflict Resolution",
    conflictsBulkConfirmKeepLocal:
      "Resolve {count} conflicted file(s) by keeping your Local version? Server changes in these files will be overwritten.",
    conflictsBulkConfirmUseServer:
      "Resolve {count} conflicted file(s) by using the Server version? Local changes in these files will be overwritten.",
    conflictsBulkConfirmAction: "Resolve {count} File(s)",
    conflictsContinuePhase2: "Continue to Phase 2",
    conflictsContinueToReview: "Continue to Review",
    conflictsApplyUpdate: "Apply Update",
    conflictsApplyDisabledTooltip:
      "Resolve all remaining conflicts and finish the current phase before applying.",
    conflictsCancelRollback: "Cancel & Rollback",
    conflictsRollbackConfirmTitle: "Cancel & Rollback Transaction",
    conflictsRollbackConfirmDescription:
      "Abort this transaction and restore the repository, working tree, and staging area to their exact pre-operation state (without git stash).",
    conflictsRollbackConfirmAction: "Rollback to Pre-Operation State",
    conflictsMergeResultResolved: "Resolved '{path}' via 3-Way Merge Tool.",
    conflictsMergeResultUnmodified:
      "3-Way Merge Tool exited cleanly, but '{path}' was not modified — conflict remains unresolved.",
    conflictsMergeResultMarkersRemain:
      "'{path}' still contains Git conflict markers — conflict remains unresolved.",
    conflictsMergeResultNonZero:
      "3-Way Merge Tool exited with code {code} — '{path}' remains unresolved.",
    conflictsAppliedSuccess: "Update applied cleanly ({count} file(s) changed).",
    conflictsRolledBackSuccess: "Transaction rolled back to exact pre-operation state.",
    conflictsPreviewTitle: "File Details & Diff",
    conflictsPreviewSelectPrompt: "Select a file from the categorized tree to inspect its details.",
    conflictsPreviewAvailability: "Version Availability",
    conflictsSelectConflictAria: "Select conflict {path}",
    conflictsSideBase: "Base",
    conflictsSideLocal: "Local",
    conflictsSideServer: "Server",
    conflictsSidePresent: "Present",
    conflictsSideAbsent: "Deleted / Absent",

    branchesTitle: "Branches",
    branchesSubtitle: "Browse Favorites, My Tasks, Local, and Remote branches with safe zero-stash workflows",
    branchesNoProject: "Select a project to browse and manage branches.",
    branchesLoading: "Loading repository branches...",
    branchesFilterPlaceholder: "Filter branches, tasks, or commits...",
    branchesFilterClear: "Clear",
    branchesNewBranch: "New Branch",
    branchesCurrentBadge: "Current",
    branchesUpstreamLabel: "Upstream",
    branchesRemoteLabel: "Remote",
    branchesTaskLinkedBadge: "Task",
    branchesMyTasksPlaceholder:
      "Connect a Task Tracker provider in repository settings to see assigned tasks and status badges here.",
    branchesMyTasksCreateBranch: "Create Branch",
    branchesMyTasksNoBranch: "No branch yet",
    branchesEmptyLocal: "No local branches found.",
    branchesEmptyRemotes: "No remote branches found.",
    branchesActionsAria: "Actions for {branch}",
    branchesMenuSwitch: "Switch",
    branchesMenuCreateFrom: "Create Branch from Here...",
    branchesMenuIntegrateIntoCurrent: "Integrate into Current",
    branchesMenuIntegrateCurrentInto: "Integrate Current into...",
    branchesMenuDiffWithCurrent: "Diff with Current",
    branchesMenuReview: "Review",
    branchesMenuFavorite: "Favorite",
    branchesMenuUnfavorite: "Remove Favorite",
    branchesMenuDeleteLocal: "Delete Local",
    branchesMenuOpenTask: "Open Task",
    branchesMenuOpenTaskUnavailable: "No linked task URL available for this branch",
    branchesMenuDeleteCurrentDisabled: "Cannot delete the currently checked-out branch",
    branchesMenuDeleteRemoteDisabled: "Only local branches can be deleted here",
    branchesSelectPrompt: "Select a branch to inspect details, compare changes, or run branch actions.",
    branchesSelectedRefLabel: "Git Ref",
    branchesSelectedOidLabel: "Commit",
    branchesDiffTitle: "Diff with Current",
    branchesDiffModeDirect: "Direct (A..B)",
    branchesDiffModeThreeDot: "Merge-base (A...B)",
    branchesDiffLoading: "Comparing branches...",
    branchesDiffEmpty: "No differences between the selected branch and current HEAD.",
    branchesDiffFilterPlaceholder: "Filter changed files...",
    branchesDiffAheadBehind: "+{ahead} / -{behind}",
    branchesDiffFileCount: "{count} file(s) changed",
    branchesSwitchPreflightTitle: "Confirm Switch Branch",
    branchesSwitchPreflightDescription:
      "Switch from '{current}' to '{target}' via the Zero-Stash Transaction Engine.",
    branchesSwitchPreflightConflictsTitle: "Modified files that may conflict ({count})",
    branchesSwitchPreflightUntrackedTitle: "Untracked files colliding with target branch ({count})",
    branchesSwitchPreflightBlockedTitle: "Blocking pre-flight issues",
    branchesSwitchPreflightCreateTracking: "Creates local tracking branch '{branch}'.",
    branchesSwitchConfirmAction: "Switch Branch",
    branchesSwitchBusy: "Switching...",
    branchesSwitchSuccess: "Switched to branch '{branch}'.",
    branchesIntegrateIntoTitle: "Integrate Branch into Current",
    branchesIntegrateIntoDescription:
      "Integrate '{source}' into '{current}' via the Zero-Stash Transaction Engine (pauses for review before applying).",
    branchesIntegrateAlreadyMerged: "Branch '{source}' is already merged into '{current}'.",
    branchesIntegrateOlderFilesTitle: "Older file warnings ({count})",
    branchesIntegrateOlderFilesDescription:
      "These incoming files have older commit timestamps than your current branch. Review carefully before applying:",
    branchesIntegrateConfirmAction: "Start Integration",
    branchesIntegrateBusy: "Integrating...",
    branchesIntegrateCurrentIntoTitle: "Integrate Current into Remote Branch",
    branchesIntegrateCurrentIntoDescription:
      "Push current branch '{current}' directly to remote branch '{target}' (non-force push).",
    branchesIntegrateCurrentIntoConfirmAction: "Push to '{target}'",
    branchesIntegrateCurrentIntoSuccess: "Integrated '{source}' into '{remote}/{target}'.",
    branchesIntegrateCurrentIntoUpToDate: "Remote branch '{remote}/{target}' is already up to date.",
    branchesDeleteConfirmTitle: "Delete Local Branch",
    branchesDeleteConfirmDescription:
      "Delete local branch '{branch}'? Remote tracking branches on the server are not affected.",
    branchesDeleteForceLabel: "Force delete (-D)",
    branchesDeleteForceHint: "Allow deleting even if the branch has unmerged commits.",
    branchesDeleteConfirmAction: "Delete Branch",
    branchesDeleteBusy: "Deleting...",
    branchesDeleteSuccess: "Deleted local branch '{branch}'.",
    branchesAgeSeconds: "{n}s older",
    branchesAgeMinutes: "{n}m older",
    branchesAgeHours: "{n}h older",
    branchesAgeDays: "{n}d older",

    createBranchTitle: "Create Branch",
    createBranchSubtitle: "Generate a compliant branch name with live branchNaming preview & validation",
    createBranchModeTemplate: "Template",
    createBranchModeCustom: "Custom Name",
    createBranchTemplateLabel: "Naming Template",
    createBranchTaskKeyLabel: "Task Key ({taskKey})",
    createBranchTaskKeyPlaceholder: "e.g. PROJ-123",
    createBranchNameLabel: "Branch Name ({name})",
    createBranchNamePlaceholder: "e.g. fix vehicle crash",
    createBranchNameTransformHint: "Auto-formatted as {transform}",
    createBranchUserLabel: "User Handle ({user})",
    createBranchUserPlaceholder: "e.g. Allex",
    createBranchDateLabel: "Date Override ({date}, optional)",
    createBranchDatePlaceholder: "YYYYMMDD (defaults to today UTC)",
    createBranchCustomNameLabel: "Branch Name",
    createBranchCustomNamePlaceholder: "e.g. feature/my-change",
    createBranchStartPointLabel: "Start Point",
    createBranchStartPointHead: "Current HEAD",
    createBranchCheckoutOption: "Switch to new branch immediately",
    createBranchPushOption: "Push to remote and set upstream",
    createBranchPreviewTitle: "Live Branch Name Preview",
    createBranchPreviewEmpty: "Enter branch details to preview the resulting ref name.",
    createBranchPreviewLoading: "Validating...",
    createBranchPolicyStrict: "Strict mode",
    createBranchPolicySoft: "Soft warning mode",
    createBranchPolicyFreeText: "Git ref validation",
    createBranchValidationHintLabel: "Naming rule",
    createBranchRegexLabel: "Pattern",
    createBranchStatusValid: "Valid branch name",
    createBranchStatusBlocked: "Blocked by naming rules",
    createBranchStatusWarning: "Warning (allowed in soft mode)",
    createBranchSubmit: "Create Branch",
    createBranchSubmitting: "Creating...",
    createBranchSuccess: "Created branch '{branch}'.",
    createBranchSuccessPushed: "Created and pushed branch '{branch}' to {remote}.",
    createBranchFallbackEmptyError: "Branch name must not be empty.",
    createBranchFallbackInvalidRefError: "Invalid Git branch reference format.",

    historyTitle: "History & Review",
    historySubtitle: "Inspect --first-parent commits, review contiguous commit ranges, and safely reset HEAD",
    historyNoProject: "Select a project to browse commit history and code review diffs.",
    historyLoading: "Loading commit history...",
    historyEmptyTitle: "No commits found",
    historyEmptyDescription: "This branch does not have any commits yet.",
    historyBranchSelectorLabel: "Branch",
    historyBranchCurrentHead: "Current HEAD",
    historyFirstParentBadge: "--first-parent",
    historyLoadMore: "Load More Commits",
    historyLoadingMore: "Loading more...",
    historyRangeHint: "Click a commit to inspect, or Shift+Click / use Range to review a contiguous range.",
    historyRangeActiveBadge: "Range: {count} commits",
    historyRangeClear: "Clear Range",
    historyRangeAddCommit: "Range",
    historyRangeStartBadge: "Newest",
    historyRangeEndBadge: "Oldest",
    historyCommitAuthorLabel: "Author",
    historyCommitDateLabel: "Authored",
    historyCommitHashLabel: "Commit",
    historyCommitParentsLabel: "Parents",
    historyCommitRootBadge: "Root Commit",
    historyCommitMergeBadge: "Merge Commit",
    historyRangeReviewTitle: "Contiguous Range Code Review",
    historyRangeCommitsSummary: "{count} commits ({oldest}..{newest})",
    historyRangeBaselineLabel: "Baseline",
    historyChangedFilesTitle: "Changed Files ({count})",
    historyChangedFilesEmpty: "No changed files in this selection.",
    historyChangedFilesFilterPlaceholder: "Filter changed files...",
    historySelectCommitPrompt: "Select a commit from the log to inspect its metadata and file diffs.",
    historyDetailsLoading: "Loading commit changes...",
    historyResetButton: "Reset to Commit...",
    historyResetOnlyCheckedOutTooltip:
      "Reset to Commit is only available when viewing the currently checked-out branch history.",
    historyResetConfirmTitle: "Confirm Safe Reset to Commit",
    historyResetConfirmDescription:
      "Runs 'git reset --mixed' to move the current branch HEAD back to the selected commit.",
    historyResetPreservesNote:
      "Working-tree files are preserved as unstaged changes, while the staging index is reset to the target commit. Any staged-only version that differs from your current working-tree file will be dropped. Never deletes working-tree files and never uses git stash.",
    historyResetBranchLabel: "Current Branch",
    historyResetTargetLabel: "Target Commit",
    historyResetConfirmAction: "Reset (--mixed)",
    historyResetBusy: "Resetting...",
    historyResetSuccess:
      "Reset branch HEAD and staging index to {hash} (--mixed). Working-tree files were preserved.",

    wpTitle: "World Partition Assets",
    wpSubtitle:
      "Searchable async metadata for Unreal Engine __ExternalActors__ and __ExternalObjects__",
    wpNoProject: "Select an Unreal Engine project to inspect World Partition external assets.",
    wpNonUnrealTitle: "Unreal Engine Adapter Required",
    wpNonUnrealDescription:
      "World Partition external asset metadata (__ExternalActors__ / __ExternalObjects__) is available only for Unreal Engine projects using UnrealAdapter.",
    wpLoading: "Scanning working-tree World Partition assets...",
    wpLoadingLabels: "Querying Unreal Editor plugin for actor metadata...",
    wpEmptyTitle: "No World Partition external assets detected",
    wpEmptyDescription:
      "No modified or untracked files under __ExternalActors__ or __ExternalObjects__ were found in the working tree. You can also resolve any package path manually below.",
    wpPluginDisconnectedTitle: "GitQuayEditorPlugin is offline",
    wpPluginDisconnectedDescription:
      "Start Unreal Editor with GitQuayEditorPlugin enabled to resolve Actor Labels, Classes, and Levels automatically. Discovered external asset files are still listed below.",
    wpPluginConnectedBadge: "Plugin Connected",
    wpPluginDisconnectedBadge: "Plugin Offline",
    wpSearchPlaceholder: "Search by file, actor label, class, or level...",
    wpFilterAll: "All",
    wpFilterActors: "External Actors",
    wpFilterObjects: "External Objects",
    wpCountSummary: "Showing {shown} of {total} assets",
    wpNoMatches: "No World Partition assets match your search filter.",
    wpColFile: "File",
    wpColActorLabel: "Actor Label",
    wpColClass: "Class",
    wpColLevel: "Level",
    wpColActions: "Actions",
    wpKindActor: "Actor",
    wpKindObject: "Object",
    wpUnavailable: "—",
    wpLookupLabel: "Lookup external asset path",
    wpLookupPlaceholder: "Content/__ExternalActors__/Maps/Main/A/BC/Actor01.uasset",
    wpLookupButton: "Resolve Path",
    wpLookupInvalidPath:
      "Path must be inside __ExternalActors__ or __ExternalObjects__ (repository-relative).",
    wpOpenDiff: "Open Diff",

    cloneTitle: "Clone Project Wizard",
    cloneSubtitle:
      "Guided 4-step repository setup with SSH key management, smart project root detection, and cancellable download",
    cloneStep1Title: "URL, Folder & Email",
    cloneStep2Title: "SSH Key Setup",
    cloneStep3Title: "Branch & Project Root",
    cloneStep4Title: "Download",
    cloneStepIndicator: "Step {current} of 4",
    cloneUrlLabel: "Repository URL",
    cloneUrlPlaceholder: "git@github.com:studio/MyUnrealGame.git or https://...",
    cloneDetectUrl: "Detect URL",
    cloneDetectingUrl: "Detecting...",
    cloneProtocolLabel: "Protocol",
    cloneProviderLabel: "Provider",
    cloneHostLabel: "Host",
    cloneRepoNameLabel: "Repository",
    cloneSshRequiredBadge: "SSH Key Recommended",
    cloneSshOptionalBadge: "SSH Optional",
    cloneFolderLabel: "Target Folder",
    cloneFolderPlaceholder: "E:/Projects/MyUnrealGame",
    cloneFolderSuggestedHint: "Suggested folder name: {name}",
    cloneUseSuggestedName: "Append /{name}",
    cloneUserNameLabel: "User Name (optional)",
    cloneUserNamePlaceholder: "Developer Name",
    cloneUserEmailLabel: "User Email",
    cloneUserEmailPlaceholder: "developer@studio.com",
    cloneLocalIdentityNote:
      "Written strictly to repository-local .git/config (--local). Your global ~/.gitconfig is never modified.",
    cloneValidationMissingUrl: "Enter a Git repository URL before continuing.",
    cloneValidationMissingFolder: "Enter a destination folder path before continuing.",
    cloneSshOptionalNotice:
      "This URL uses {protocol} and does not require SSH keys. You can inspect or configure SSH keys below, or continue directly to branch selection.",
    cloneSshHostConfigured: "Host '{host}' is configured in ~/.ssh/config",
    cloneSshHostNotConfigured: "Host '{host}' is not configured in ~/.ssh/config yet",
    cloneSshSelectKeyTitle: "Select SSH Key",
    cloneSshUseDefaultKey: "Use system SSH config / ssh-agent default",
    cloneSshUseDefaultKeyHint: "Let OpenSSH pick the key from ~/.ssh/config or your SSH agent.",
    cloneSshConfigureHost: "Configure ~/.ssh/config for {host}",
    cloneSshConfiguringHost: "Updating ~/.ssh/config...",
    cloneSshConfigStatusCreated: "Added Host entry to {path}",
    cloneSshConfigStatusUpdated: "Updated Host entry in {path}",
    cloneSshConfigStatusAlready: "Host entry is already configured in {path}",
    cloneSshGenerateTitle: "Generate New ed25519 Keypair",
    cloneSshConfigureOnGenerate: "Automatically add Host '{host}' to ~/.ssh/config",
    cloneSshOverwriteExisting: "Overwrite existing key with the same filename",
    cloneSshOpenProviderSettings: "Open {provider} SSH Settings",
    cloneBranchesTitle: "Remote Branches (ls-remote)",
    cloneBranchesLoading: "Listing remote branches...",
    cloneBranchesEmpty: "No remote branches were advertised by this repository.",
    cloneBranchesFilterPlaceholder: "Filter remote branches...",
    cloneBranchesDefaultBadge: "Default",
    cloneBranchesRefresh: "Refresh Branches",
    cloneRootsTitle: "Detected Project Roots",
    cloneRootsLoading: "Inspecting repository tree for project roots...",
    cloneRootsEmpty: "No project roots detected yet. Standard repository root will be used.",
    cloneRootsRecommendedBadge: "Recommended",
    cloneRootsInspectedSummary: "Inspected {count} file(s)",
    cloneRootsFileLabel: "Project File",
    cloneRootsPathLabel: "Root",
    cloneOptionsTitle: "Clone Options",
    cloneDepthLabel: "Shallow depth (optional)",
    cloneDepthPlaceholder: "Full history (leave empty)",
    cloneRegisterProjectLabel: "Register cloned repository in GitQuay projects list",
    cloneBack: "Back",
    cloneNext: "Next",
    cloneSkipSsh: "Skip SSH Setup",
    cloneStartButton: "Start Clone",
    cloneDownloadTitle: "Cloning Repository",
    cloneStagePreparing: "Preparing",
    cloneStageCloning: "Cloning",
    cloneStageConfiguring: "Configuring",
    cloneStageDetecting: "Detecting Project",
    cloneStageCompleted: "Completed",
    cloneStageCancelled: "Cancelled",
    cloneStageFailed: "Failed",
    cloneCancelButton: "Cancel Clone",
    cloneCancellingButton: "Cancelling...",
    cloneLiveLogsTitle: "Live Progress Output",
    cloneLiveLogsEmpty: "Waiting for Git progress events...",
    cloneSuccessTitle: "Repository Cloned Successfully",
    cloneSuccessDescription:
      "The repository has been downloaded, configured locally, and is ready to use.",
    cloneSuccessPathLabel: "Local Path",
    cloneSuccessBranchLabel: "Branch",
    cloneSuccessHeadLabel: "HEAD",
    cloneSuccessProjectLabel: "Detected Project",
    cloneOpenProjectButton: "Open Cloned Project",
    cloneAnotherButton: "Clone Another Repository",
    cloneCancelledTitle: "Clone Cancelled",
    cloneCancelledDescription:
      "The clone process was terminated cleanly and temporary staging files were cleaned up.",
    cloneFailedTitle: "Clone Failed",
    cloneRetryButton: "Retry Clone",

    settingsTabGeneral: "General",
    settingsTabGitTools: "Git & Diff Tools",
    settingsTabTaskTracker: "Task Tracker",
    settingsTabUpdates: "Updates",
    settingsSavedToast: "Settings saved",
    settingsSaveButton: "Save Changes",
    settingsSavingButton: "Saving...",
    settingsClearButton: "Clear",
    settingsAutomationSection: "Polling & Automation",
    settingsPollIntervalLabel: "Remote Poll Interval (seconds)",
    settingsPollIntervalHint:
      "Interval for background git ls-remote / fetch polling. Set to 0 to disable background polling.",
    settingsPollDisabledBadge: "Disabled",
    settingsAutoRegenSlnLabel: "Auto-regenerate .sln after updates",
    settingsAutoRegenSlnHint:
      "Automatically regenerate Visual Studio solution files when updates add or remove C++/C# source files.",
    settingsAutoPrefixLabel: "Auto-prefix commit messages",
    settingsAutoPrefixHint:
      "Automatically prepend the active branch or task key (e.g. PROJ-42) to commit messages.",
    settingsLfsSection: "Git LFS Locks Automation",
    settingsLfsUnlockCommitLabel: "Auto-unlock LFS locks on commit",
    settingsLfsUnlockCommitHint:
      "Release standard Git LFS locks on files included in a successful commit.",
    settingsLfsUnlockRevertLabel: "Auto-unlock LFS locks on revert",
    settingsLfsUnlockRevertHint:
      "Release standard Git LFS locks when tracked files are reverted.",
    settingsTraySection: "System Tray & Startup",
    settingsMinimizeToTrayLabel: "Minimize to system tray",
    settingsMinimizeToTrayHint: "Keep GitQuay running in the system tray when closing or minimizing the window.",
    settingsStartMinimizedLabel: "Start minimized",
    settingsStartMinimizedHint: "Start GitQuay minimized to the tray on launch.",
    settingsAutostartLabel: "Launch on system startup",
    settingsAutostartHint: "Automatically start GitQuay when signing into your desktop session.",
    settingsGitSection: "Git Executable",
    settingsGitPathLabel: "Custom Git executable path override",
    settingsGitPathPlaceholder: "Auto-detect managed or system git",
    settingsGitPathHint:
      "Leave empty to use GitQuay's standard resolution order (managed portable Git or system PATH). Global ~/.gitconfig is never mutated.",
    settingsExternalToolsSection: "External Diff, Merge & Text Tools",
    settingsDiffToolLabel: "External Diff Tool",
    settingsDiffToolPlaceholder: "e.g. C:/Program Files/WinMerge/WinMergeU.exe",
    settingsMergeToolLabel: "External 3-Way Merge Tool",
    settingsMergeToolPlaceholder: "e.g. C:/Program Files/KDiff3/kdiff3.exe",
    settingsTextEditorLabel: "External Text Editor",
    settingsTextEditorPlaceholder: "e.g. code --wait",
    settingsExternalToolsHint:
      "Passed per-invocation via git -c overrides. Unreal binary assets (.uasset/.umap) use GitQuayEditorPlugin or gitquay merge-proxy automatically.",
    settingsSshConfigureHostLabel: "Host to configure in ~/.ssh/config",
    settingsSshConfigureHostPlaceholder: "github.com",
    settingsSshConfigureHostAction: "Add to ~/.ssh/config",
    settingsTrackerSection: "Task Tracker & Branch Preferences",
    settingsTrackerDescription:
      "Configure user-level defaults used with repository task tracker integrations and branch naming templates.",
    settingsBranchHandleLabel: "Branch {user} handle override",
    settingsBranchHandlePlaceholder: "Auto (Git user.name or OS username)",
    settingsBranchHandleHint:
      "Overrides the {user} placeholder in branchNaming templates when creating task branches.",
    settingsTrackerRepoSection: "Active Repository Configuration",
    settingsTrackerNoProject:
      "Select a project to inspect its repository-level gitquay.json / dgs.json configuration.",
    settingsTrackerConfigSourceLabel: "Config Source",
    settingsTrackerResolvedHandleLabel: "Resolved {user} Handle",
    settingsTrackerTemplatesCountLabel: "Branch Naming Templates",
    settingsTrackerKeyringNote:
      "Repository task tracker providers (Jira, custom JS providers) are declared in <Repo>/gitquay.json (or legacy dgs.json). API tokens and proxy passwords are stored exclusively in the OS Keyring — never plaintext on disk.",
    settingsTrackerConfigSourceGitQuay: "gitquay.json",
    settingsTrackerConfigSourceLegacyDgs: "dgs.json (legacy fallback)",
    settingsTrackerConfigSourceCached: ".git/gitquay/config.cached.json",
    settingsTrackerConfigSourceDefault: "Default (no repo config file)",
    settingsTrackerProviderTypeLabel: "Provider",
    settingsTrackerProviderNotConfigured:
      "No task tracker provider is configured in this repository's gitquay.json / dgs.json.",
    settingsTrackerHelpLink: "Provider Setup Guide",
    settingsTrackerUserFieldsTitle: "User Settings",
    settingsTrackerSecretBadge: "OS Keyring",
    settingsTrackerSecretStoredBadge: "Stored in OS Keyring",
    settingsTrackerSecretPlaceholder: "Enter secret value (stored in OS Keyring)",
    settingsTrackerSecretKeepPlaceholder: "Stored securely — enter new value to replace",
    settingsTrackerClearSecretButton: "Remove Secret",
    settingsTrackerProxySection: "Repository Proxy (optional)",
    settingsTrackerProxyUrlLabel: "Proxy URL",
    settingsTrackerProxyUrlPlaceholder: "http://proxy.company.internal:8080",
    settingsTrackerProxyUserLabel: "Proxy Username",
    settingsTrackerProxyPasswordLabel: "Proxy Password (OS Keyring)",
    settingsTrackerSaveRepoButton: "Save Repository Tracker Settings",
    settingsUpdatesSection: "Release Channel",
    settingsUpdatesDescription:
      "Select which GitHub Releases update stream GitQuay checks for signed updates.",
    settingsChannelStableTitle: "Stable Channel",
    settingsChannelStableDescription:
      "Recommended for production teams. Verified releases tested across all workflows.",
    settingsChannelQaTitle: "QA / Early Access Channel",
    settingsChannelQaDescription:
      "Pre-release builds for testing upcoming features and fixes before stable rollout.",
    settingsUpdatesSignatureNote:
      "All GitQuay updates are verified with Ed25519 signatures before installation.",

    trackerRefreshTasks: "Refresh Tasks",
    trackerLoadingTasks: "Loading tasks...",
    trackerLoadError: "Failed to load tasks",
    trackerOpenSettings: "Tracker Settings",
    trackerViewDetails: "Details",
    trackerTransitionAction: "Transition...",
    trackerCardLoading: "Loading task details...",
    trackerCardDescriptionTitle: "Description",
    trackerCardNoDescription: "No description provided.",
    trackerCardAssigneeLabel: "Assignee",
    trackerCardReporterLabel: "Reporter",
    trackerCardPriorityLabel: "Priority",
    trackerCardTypeLabel: "Type",
    trackerCardLabelsTitle: "Labels",
    trackerCardChecklistTitle: "Checklist ({done}/{total})",
    trackerCardLinksTitle: "Links",
    trackerCardCommentsTitle: "Comments",
    trackerCardCommentsEmpty: "No comments yet.",
    trackerCardCommentPlaceholder: "Write a comment for {key}...",
    trackerCardAddCommentBtn: "Post Comment",
    trackerCardAddingComment: "Posting...",
    trackerCardCommentAdded: "Comment posted to {key}.",
    trackerCardActionsTitle: "Provider Actions",
    trackerCardActionRunning: "Running...",
    trackerCardActionConfirm: "Run '{action}' on {key}?",
    trackerCardOpenInBrowser: "Open in Browser",
    trackerCardSwitchBranch: "Switch to {branch}",
    trackerTransitionDialogTitle: "Transition Task {key}",
    trackerTransitionDialogSubtitle: "Select a workflow transition and fill any required fields.",
    trackerTransitionLoading: "Loading available transitions...",
    trackerTransitionEmpty: "No workflow transitions are currently available for this task.",
    trackerTransitionSelectLabel: "Target Transition",
    trackerTransitionFieldsTitle: "Transition Fields",
    trackerTransitionRequiredCount: "{count} required field(s)",
    trackerTransitionRequiredError: "{field} is required.",
    trackerTransitionInvalidNumberError: "{field} must be a valid number.",
    trackerTransitionSelectPlaceholder: "Select an option...",
    trackerTransitionSubmit: "Apply Transition",
    trackerTransitionSubmitting: "Transitioning...",
    trackerTransitionSuccess: "Transitioned {key} successfully.",
    trackerTransitionBrowserFallbackHint:
      "Need custom tracker widgets or fields not shown here? Complete the transition directly in your browser.",
    trackerTransitionOpenInBrowser: "Open in Browser",
    trackerTransitionUnavailableError:
      "Requested transition '{id}' is not available for {key}. Select an available transition below or cancel.",
    branchesOpenTaskNoMatch: "No linked task URL was found for branch '{branch}'.",
    settingsTrackerTrustRequiredTitle: "Provider & Destination Approval Required",
    settingsTrackerTrustApprovedBadge: "Approved",
    settingsTrackerTrustApproveBtn: "Approve Provider & Destination",
    settingsTrackerTrustApproving: "Approving...",
    settingsTrackerTrustSourceLabel: "Script Source",
    settingsTrackerTrustShaLabel: "Script SHA-256",
    settingsTrackerTrustOriginsLabel: "Approved Origins",
    settingsTrackerTrustNoOrigins:
      "No HTTP/HTTPS origins configured — declare baseUrl or allowedOrigins in gitquay.json before approving credentials.",
    createBranchTrackerSuggestionLabel: "Tracker suggestion",
    createBranchUseTrackerSuggestion: "Use {branch}",
    mcpBannerBadge: "AI / MCP Request",
    mcpQueueCount: "{count} pending",
    mcpCancelRequest: "Cancel Request",
    mcpCreateBranchBannerTitle: "AI Agent Prepared a New Branch",
    mcpCreateBranchBannerSubtitle:
      "Review the suggested branch name below and click Create Branch to confirm or Cancel to decline.",
    mcpCreateBranchTransitionCheckbox:
      "Transition task {key} to In Progress after creating branch",
    mcpCommitBannerTitle: "AI Agent Prepared a Commit",
    mcpCommitBannerSubtitle:
      "Inspect the pre-selected files ({count}) and commit message below, adjust if needed, then commit or cancel.",
    mcpCommitRecommendedPush: "Recommended: Commit & Push",
    mcpCommitRecommendedOnly: "Recommended: Commit Only",
    mcpCommitPartialLocalBanner:
      "Local commit {hash} was created, but push failed. Retry push to complete or finish to report the local commit.",
    mcpCommitFinishLocalBtn: "Finish as Committed",
    mcpTransitionBannerTitle: "AI Agent Requested Task Transition",
    mcpTransitionBannerSubtitle:
      "Review the target transition and fields for {key}, then confirm or cancel.",
    mcpCommentDialogTitle: "Confirm Task Comment ({key})",
    mcpCommentDialogSubtitle:
      "An AI agent proposed posting the following comment. Edit if needed before posting, or cancel.",
    mcpCommentTextLabel: "Comment Text",
    mcpCommentPostBtn: "Post Comment",
    mcpCommentPosting: "Posting...",
    settingsMcpTitle: "AI / MCP Server Integration",
    settingsMcpDescription:
      "Control confirmation policies when external AI agents invoke task tracker actions via `gitquay mcp`.",
    settingsMcpTransitionPolicyLabel: "Task Status Transitions (transition_task)",
    settingsMcpCommentPolicyLabel: "Task Comments (add_task_comment)",
    settingsMcpPolicyConfirm: "Always confirm in GitQuay (Recommended)",
    settingsMcpPolicyAuto: "Auto-approve without prompt",
    settingsAutostartSyncing: "Checking OS startup status...",
    settingsAutostartEnabledBadge: "OS Enabled",
    settingsAutostartDisabledBadge: "OS Disabled",
    settingsUpdaterEndpointLabel: "Manifest Endpoint",
    settingsUpdaterCheckBtn: "Check for Updates",
    settingsUpdaterChecking: "Checking GitHub Releases...",
    settingsUpdaterUpToDate: "GitQuay v{version} is up to date on the {channel} channel.",
    settingsUpdaterAvailableTitle: "Update Available: v{version}",
    settingsUpdaterPublishedLabel: "Published",
    settingsUpdaterReleaseNotesTitle: "Release Notes",
    settingsUpdaterSignaturePolicyBadge: "Requires {algorithm} signature",
    settingsUpdaterSignatureVerifiedBadge: "Signature verified ({algorithm})",
    settingsUpdaterInstallBtn: "Download & Install Update",
    settingsUpdaterInstalling: "Installing update...",
    settingsUpdaterStageDownloading: "Downloading update ({percent}%)...",
    settingsUpdaterStageDownloadingBytes: "Downloading update...",
    settingsUpdaterStageVerifying: "Verifying Ed25519 signature...",
    settingsUpdaterStageInstalling: "Applying verified update...",
    settingsUpdaterReadyTitle: "Update v{version} Ready",
    settingsUpdaterReadyDescription:
      "The update was cryptographically verified and installed. Restart GitQuay to finish applying it.",
    settingsUpdaterRestartBtn: "Restart GitQuay",
    settingsUpdaterRestarting: "Restarting...",
    settingsUpdaterDesktopOnlyHint:
      "Signed GitHub Releases updates are available in the Tauri desktop app.",
    exitGuardTitle: "Active Operations In Progress",
    exitGuardDescription:
      "Closing GitQuay now may interrupt an in-progress Git or repository operation. Keep GitQuay running until it finishes to avoid leaving work interrupted.",
    exitGuardActiveMutationsTitle: "Active Repository Operations",
    exitGuardActiveClonesSummary: "{count} active repository clone(s) in progress",
    exitGuardKeepRunningBtn: "Keep Running",
    exitGuardQuitAnywayBtn: "Quit Anyway",
    exitGuardQuittingBtn: "Quitting...",
    welcomeTitle: "Welcome to GitQuay",
    welcomeDescription:
      "Add an existing Git repository from disk or clone a remote repository to get started.",
    welcomeAddExistingBtn: "Add Existing Project...",
    welcomeCloneRepoBtn: "Clone Repository...",
    welcomePickingFolder: "Selecting folder...",
    welcomeDesktopPickerNote:
      "Native folder selection is available in the GitQuay desktop application.",
    projectAddMenuAria: "Add or clone project",
    projectAddExisting: "Add Existing Project...",
    projectCloneRepository: "Clone Repository...",
    projectRemoveFromGitQuay: "Remove from GitQuay",
    projectRemoveConfirmTitle: "Remove Project from GitQuay",
    projectRemoveConfirmDescription: "Remove '{name}' from GitQuay's project list?",
    projectRemoveConfirmDiskSafeNote:
      "Your files and Git repository on disk will NOT be modified or deleted. You can add this folder again at any time.",
    projectRemoveConfirmAction: "Remove from List",
    projectRemoveBusy: "Removing...",
    settingsProjectsSection: "Registered Projects",
    settingsProjectsDescription:
      "Manage repositories registered in GitQuay. Removing a project only unregisters it and never deletes files on disk.",
    settingsProjectsEmpty: "No projects registered yet.",
    settingsProjectsRemoveBtn: "Remove",
    classicProjectLabel: "Project",
    classicToolbarOpenFolder: "Open Project Folder",
    classicToolbarScripts: "Scripts",
    classicToolbarPlay: "Play",
    classicToolbarUeEditor: "UE Editor",
    classicToolbarSln: ".sln",
    classicToolbarBuild: "Build",
    classicToolbarGenFiles: "Gen Files",
    classicToolbarFolder: "Folder",
    classicToolbarTerminal: "Terminal",
    classicToolbarIde: "IDE",
    branchesConnectTaskTracker: "Connect task tracker…",
    classicMetaUrl: "URL",
    classicMetaUser: "User",
    classicMetaBranch: "Branch",
    classicMetaLastUpdate: "Last Update",
    classicMetaWorkspaceState: "Workspace State",
    classicMetaLocalCommits: "Local commits",
    classicStateUpToDate: "Up to date",
    classicStateIncoming: "{count} incoming",
    classicStateModified: "{count} modified",
    classicStateAhead: "{count} unpushed",
    classicSendBadgeFileOne: "{count} file",
    classicSendBadgeFileFew: "{count} files",
    classicSendBadgeFileMany: "{count} files",
    classicSendBadgeCommitOne: "{count} commit",
    classicSendBadgeCommitFew: "{count} commits",
    classicSendBadgeCommitMany: "{count} commits",
    classicBranchCreateShort: "Create",
    classicActionUpdateProject: "Update Project from Server",
    classicActionSwitchCommit: "Switch to Commit...",
    classicActionReview: "Review...",
    classicGroupLocalChanges: "Local Changes",
    classicActionShowLocalChanges: "Show Local Changes...",
    classicActionSendLocalChanges: "Send Local Changes to Server...",
    classicActionExternalAssets: "External Assets Viewer...",
    classicGroupIntegration: "Integration",
    classicActionIntegrateIntoCurrent: "Integrate into Current...",
    classicActionIntegrateCurrentInto: "Integrate Current into...",
    classicActionDiffWithBranch: "Diff with Branch...",
    classicActionResolveConflicts: "Resolve Conflicts...",
    classicConflictsBannerHint: "Active zero-stash transaction requires your review or conflict resolution.",
    statusBarUpdatePrefix: "Update",
    statusBarUpdateTooltip: "Version v{version} is available. Click to update.",
    statusBarVersionTooltip: "GitQuay v{version} — click to open Updates settings",
    branchesWorkflowIntegrateIntoPrompt:
      "Select a source branch to integrate into '{current}'.",
    branchesWorkflowIntegrateCurrentPrompt:
      "Select a target branch to integrate '{current}' into.",
    branchesWorkflowDiffPrompt:
      "Select a branch to compare against '{current}'.",

    // Custom Scripts View
    scriptsLoading: "Loading custom scripts...",
    scriptsSubtitle:
      "Run global or project-scoped automation scripts filtered for the active engine adapter and OS.",
    scriptsSearchPlaceholder: "Filter scripts by name, folder, or description...",
    scriptsRefresh: "Refresh",
    scriptsOpenGlobalFolder: "Open Global Folder",
    scriptsOpenProjectFolder: "Open Project Folder",
    scriptsOpenFolder: "Open Scripts Folder",
    scriptsGlobalSectionTitle: "Global Scripts",
    scriptsProjectSectionTitle: "Project Scripts",
    scriptsRootGroupLabel: "General",
    scriptsEmptyGlobal: "No compatible global scripts were found for this project and OS.",
    scriptsEmptyProject:
      "No project scripts found yet. Add scripts inside <Project>/.gitquay/scripts/.",
    scriptsNoSearchMatches: "No scripts match the current filter.",
    scriptsNoProjectSelected: "Select a project to view and run its compatible custom scripts.",
    scriptsRunButton: "Run",
    scriptsRunningButton: "Running...",
    scriptsBadgeConfirm: "Confirm",
    scriptsBadgeRequiresEditorClosed: "Editor closed",
    scriptsConfirmTitle: "Confirm Script Execution",
    scriptsConfirmBody: "Are you sure you want to run '{name}' on '{project}'?",
    scriptsConfirmEditorGuardNote:
      "This script requires the engine editor to be closed before running.",
    scriptsConfirmSubmit: "Run Script",
    scriptsConfirmCancel: "Cancel",
    scriptsHintTitle: "Adding Custom Scripts & Manifest Rules",
    scriptsHintBody:
      "Place project-specific scripts in <Project>/.gitquay/scripts/ or shared scripts in the global scripts folder. Use scripts.json (or a <script>.json sidecar) to filter by adapters, platforms, confirmation prompts, and editor-closed guards. Standardized GITQUAY_* variables are injected automatically.",
    scriptsHintManifestExample:
      '{"version":1,"rules":[{"match":"Tools/**","adapters":["unreal"],"platforms":["windows"],"confirm":true,"requiresEditorClosed":true}]}',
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
    navConflicts: "Конфликты и проверка",
    navBranches: "Ветки",
    navHistory: "История и ревью",
    navWorldPartition: "World Partition",
    navCloneProject: "Клонировать проект",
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
    settingsDescription:
      "Настройка компоновки, автоматизации, инструментов Git и diff, трекера задач и канала обновлений.",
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

    changesTitle: "Изменения и коммит",
    changesSubtitle:
      "Просмотр локальных изменений, управление Local Ignore и отправка коммитов на сервер",
    changesNoProject: "Выберите проект для просмотра локальных изменений.",
    changesLoading: "Загрузка локальных изменений...",
    changesEmptyTitle: "Рабочая копия чиста",
    changesEmptyDescription: "Изменённых, проиндексированных или новых файлов в репозитории нет.",
    changesSearchPlaceholder: "Фильтр по файлу, статусу, блокировке LFS или актору...",
    changesNoMatches: "Нет файлов, подходящих под фильтр.",
    changesViewTree: "Дерево",
    changesViewFlat: "По группам",
    changesSelectAll: "Выбрать все",
    changesDeselectAll: "Снять",
    changesSelectedSummary: "Выбрано {selected} из {total}",
    changesCategoryContent: "Контент (Content)",
    changesCategorySource: "Исходный код (Source)",
    changesCategoryOther: "Прочее (Other)",
    changesCategoryLocalIgnore: "Локальный игнор",
    changesStatusModified: "Изменён",
    changesStatusAdded: "Добавлен",
    changesStatusDeleted: "Удалён",
    changesStatusRenamed: "Переименован",
    changesStatusCopied: "Скопирован",
    changesStatusUntracked: "Неотслеживаемый",
    changesStatusUnmerged: "Конфликт",
    changesStatusStaged: "В индексе",
    changesLfsLockedByYou: "Заблокировано вами",
    changesLfsLockedByOther: "Блокировка: {owner}",
    changesLfsUnknownOwner: "Неизвестно",
    changesWpLoadingLabel: "Загрузка метки актора...",
    changesWpActorBadge: "Актор",
    changesWpFallbackBadge: "World Partition",
    changesRevealInExplorer: "Открыть в проводнике",
    changesDiffScopeAria: "Режим сравнения",
    changesViewModeAria: "Вид списка файлов",
    changesSelectFileAria: "Выбрать {path}",
    changesSelectFolderAria: "Выбрать папку {path}",
    changesSelectGroupAria: "Выбрать группу {group}",
    changesPushBranchFirstTime: "Опубликовать ветку",
    changesAddLocalIgnore: "В локальный игнор",
    changesRemoveLocalIgnore: "Убрать из локального игнора",
    changesLocalIgnoreHint: "Хранится в .git/gitquay/ignore — .gitignore не изменяется",
    changesLocalIgnoreSelectedWarning:
      "Явно выбрано файлов из локального игнора для этого коммита: {count}.",
    changesUnmergedWarning:
      "Есть файлы с неразрешёнными конфликтами. Разрешите их в разделе «Конфликты и проверка» перед коммитом.",
    changesOpenConflictsView: "Открыть разрешение конфликтов",
    changesRevertSelected: "Откатить выбранные",
    changesRevertFile: "Откатить",
    changesRevertConfirmTitle: "Подтвердите безопасный откат",
    changesRevertConfirmDescription:
      "Отслеживаемые файлы будут восстановлены до HEAD, а неотслеживаемые файлы — удалены безвозвратно. git stash не используется.",
    changesRevertTrackedListTitle: "Отслеживаемые файлы для отката ({count})",
    changesRevertUntrackedListTitle: "Неотслеживаемые файлы для удаления ({count})",
    changesRevertConfirmAction: "Откатить файлов: {count}",
    changesRevertInProgress: "Откат...",
    changesDiffSelectFilePrompt: "Выберите файл в левой панели для просмотра diff.",
    changesDiffLoading: "Загрузка diff...",
    changesDiffEmpty: "Для выбранного режима сравнения текстовых отличий нет.",
    changesDiffErrorTitle: "Не удалось загрузить diff",
    changesDiffRetry: "Повторить",
    changesDiffTruncated: "Вывод diff обрезан до 512 КиБ для быстродействия.",
    changesDiffScopeHead: "С HEAD",
    changesDiffScopeStaged: "В индексе",
    changesDiffScopeUnstaged: "В рабочей копии",
    changesDiffOpenExternal: "Внешний diff",
    changesDiffOpening: "Открытие diff...",
    changesDiffLaunchedPlugin: "Открыт живой diff ассета в Unreal Editor.",
    changesDiffLaunchedProxy: "Запущен diff ассета Unreal через gitquay merge-proxy.",
    changesDiffLaunchedExternal: "Запущен внешний инструмент сравнения.",
    changesBinaryFileTitle: "Бинарный файл",
    changesBinaryFileDescription:
      "Текстовый просмотр недоступен для бинарных файлов. Запустите внешний инструмент сравнения.",
    changesUassetTitle: "Бинарный ассет Unreal Engine",
    changesUassetOpenDiff: "Открыть Diff",
    changesUassetPackagePath: "Пакет UE",
    changesUassetDiffMode: "Инструмент сравнения",
    changesUassetDiffModeLive: "Живой плагин Unreal Editor",
    changesUassetDiffModeProxy: "Автономный gitquay merge-proxy",
    changesUassetActorLabel: "Метка актора",
    changesUassetAssetClass: "Класс ассета",
    changesUassetOuterMap: "Уровень / Карта",
    changesCommitSectionTitle: "Коммит и отправка",
    changesCommitPlaceholder: "Опишите внесённые изменения...",
    changesCommitAutoPrefixToggle: "Автопрефикс сообщения коммита",
    changesCommitPrefixPreview: "Префикс: {prefix}",
    changesCommitAndPush: "Закоммитить и отправить",
    changesCommitOnly: "Только коммит",
    changesPushUnpushed: "Отправить локальные",
    changesCommitBusy: "Создание коммита...",
    changesPushBusy: "Отправка...",
    changesCommitSuccess: "Создан коммит {hash}.",
    changesCommitPushSuccess: "Создан коммит {hash} и отправлен в {remote}.",
    changesPushSuccess: "Отправлено коммитов ({count}) в {remote}.",
    changesLfsUnlockWarningTitle: "Коммит выполнен, но разблокировка LFS вернула предупреждения:",
    changesUnpushedCount: "не отправлено: {count}",

    conflictsTitle: "Конфликты и проверка обновления",
    conflictsNoProject: "Выберите проект для просмотра активной транзакции или конфликтов.",
    conflictsLoading: "Загрузка состояния транзакции и конфликтов...",
    conflictsLoadErrorTitle: "Не удалось загрузить проверку обновления",
    conflictsEmptyTitle: "Нет активного обновления или конфликтов",
    conflictsEmptyDescription:
      "Для этого репозитория нет транзакции без stash, ожидающей разрешения конфликтов или подтверждения.",
    liveTxBannerBadge: "Ожидает подтверждения",
    liveTxBannerTitle: "Обновление приостановлено для проверки",
    liveTxBannerDescription:
      "Проверьте входящие изменения и нажмите «Применить обновление» (включая хуки движка) либо «Отменить и откатить» для точного восстановления исходного состояния.",
    liveTxOpenReview: "Открыть проверку обновления",
    conflictsBackToDashboard: "На экран обзора",
    conflictsHeaderPill: "Проверка ({count})",
    conflictsPhaseIndicatorLabel: "Этапы транзакции без stash",
    conflictsPhase1Title: "Этап 1 — Конфликты слияния с сервером",
    conflictsPhase1Description:
      "Разрешите конфликты между вашими неотправленными коммитами и входящими изменениями с сервера.",
    conflictsPhase2Title: "Этап 2 — Конфликты локальных изменений",
    conflictsPhase2Description:
      "Разрешите конфликты при повторном применении ваших незакоммиченных правок поверх обновлённой ветки.",
    conflictsReviewPhaseTitle: "Проверка и применение обновления",
    conflictsReviewPhaseDescription:
      "Все конфликты разрешены. Проверьте список изменений и нажмите «Применить обновление» или «Отменить и откатить».",
    conflictsRemainingBadge: "Осталось конфликтов: {count}",
    conflictsAllResolvedBadge: "Все конфликты разрешены",
    conflictsSearchPlaceholder: "Фильтр изменённых или конфликтных файлов...",
    conflictsNoMatches: "Нет файлов, подходящих под фильтр.",
    conflictsCatConflicts: "Конфликты",
    conflictsCatAutoMerged: "Авто-слияние",
    conflictsCatUpdated: "Обновлено",
    conflictsCatAdded: "Добавлено",
    conflictsCatDeleted: "Удалено",
    conflictsCatRenamed: "Переименовано",
    conflictsKindBothModified: "Изменён с обеих сторон",
    conflictsKindBothAdded: "Добавлен с обеих сторон",
    conflictsKindDeletedByLocal: "Удалён локально",
    conflictsKindDeletedByServer: "Удалён на сервере",
    conflictsKindBothDeleted: "Удалён с обеих сторон",
    conflictsStatusUnresolved: "Не разрешён",
    conflictsStatusResolved: "Разрешён",
    conflictsKeepLocal: "Оставить локальный",
    conflictsUseServer: "Взять с сервера",
    conflictsThreeWayMerge: "3-стороннее слияние",
    conflictsResolvedManual: "Вручную",
    conflictsMergingBusy: "Слияние...",
    conflictsBulkKeepLocal: "Оставить локальные (все)",
    conflictsBulkUseServer: "Взять с сервера (все)",
    conflictsBulkSelectedLabel: "Выбрано конфликтов: {count}",
    conflictsBulkConfirmTitle: "Подтвердите массовое разрешение конфликтов",
    conflictsBulkConfirmKeepLocal:
      "Разрешить конфликты ({count}) в пользу локальной версии? Изменения сервера в этих файлах будут перезаписаны.",
    conflictsBulkConfirmUseServer:
      "Разрешить конфликты ({count}) в пользу версии сервера? Локальные изменения в этих файлах будут перезаписаны.",
    conflictsBulkConfirmAction: "Разрешить файлов: {count}",
    conflictsContinuePhase2: "Перейти к этапу 2",
    conflictsContinueToReview: "Перейти к проверке",
    conflictsApplyUpdate: "Применить обновление",
    conflictsApplyDisabledTooltip:
      "Разрешите все конфликты и завершите текущий этап перед применением обновления.",
    conflictsCancelRollback: "Отменить и откатить",
    conflictsRollbackConfirmTitle: "Отменить и откатить транзакцию",
    conflictsRollbackConfirmDescription:
      "Прервать транзакцию и восстановить репозиторий, рабочую копию и индекс в точное состояние до операции (без git stash).",
    conflictsRollbackConfirmAction: "Откатить к исходному состоянию",
    conflictsMergeResultResolved: "Файл «{path}» разрешён через инструмент 3-стороннего слияния.",
    conflictsMergeResultUnmodified:
      "Инструмент слияния завершился без ошибок, но файл «{path}» не изменился — конфликт остаётся открытым.",
    conflictsMergeResultMarkersRemain:
      "В файле «{path}» остались маркеры конфликта Git — конфликт остаётся открытым.",
    conflictsMergeResultNonZero:
      "Инструмент слияния завершился с кодом {code} — файл «{path}» не разрешён.",
    conflictsAppliedSuccess: "Обновление применено (изменено файлов: {count}).",
    conflictsRolledBackSuccess: "Транзакция откачена к точному исходному состоянию.",
    conflictsPreviewTitle: "Сведения о файле и Diff",
    conflictsPreviewSelectPrompt: "Выберите файл из дерева для просмотра подробностей.",
    conflictsPreviewAvailability: "Наличие версий",
    conflictsSelectConflictAria: "Выбрать конфликт {path}",
    conflictsSideBase: "База",
    conflictsSideLocal: "Локальная",
    conflictsSideServer: "Сервер",
    conflictsSidePresent: "Есть",
    conflictsSideAbsent: "Удалён / нет",

    branchesTitle: "Ветки",
    branchesSubtitle:
      "Просмотр Избранного, Моих задач, Локальных и Удалённых веток с безопасными транзакциями без stash",
    branchesNoProject: "Выберите проект для просмотра и управления ветками.",
    branchesLoading: "Загрузка веток репозитория...",
    branchesFilterPlaceholder: "Фильтр веток, задач или коммитов...",
    branchesFilterClear: "Очистить",
    branchesNewBranch: "Новая ветка",
    branchesCurrentBadge: "Текущая",
    branchesUpstreamLabel: "Отслеживает",
    branchesRemoteLabel: "Сервер",
    branchesTaskLinkedBadge: "Задача",
    branchesMyTasksPlaceholder:
      "Подключите провайдер трекера задач в настройках репозитория, чтобы видеть ваши задачи и статусы здесь.",
    branchesMyTasksCreateBranch: "Создать ветку",
    branchesMyTasksNoBranch: "Ветка не создана",
    branchesEmptyLocal: "Локальные ветки не найдены.",
    branchesEmptyRemotes: "Удалённые ветки не найдены.",
    branchesActionsAria: "Действия для {branch}",
    branchesMenuSwitch: "Переключиться",
    branchesMenuCreateFrom: "Создать ветку отсюда...",
    branchesMenuIntegrateIntoCurrent: "Интегрировать в текущую",
    branchesMenuIntegrateCurrentInto: "Интегрировать текущую в...",
    branchesMenuDiffWithCurrent: "Сравнить с текущей",
    branchesMenuReview: "Код-ревью",
    branchesMenuFavorite: "В избранное",
    branchesMenuUnfavorite: "Убрать из избранного",
    branchesMenuDeleteLocal: "Удалить локальную",
    branchesMenuOpenTask: "Открыть задачу",
    branchesMenuOpenTaskUnavailable: "Для этой ветки нет связанной ссылки на задачу",
    branchesMenuDeleteCurrentDisabled: "Нельзя удалить текущую активную ветку",
    branchesMenuDeleteRemoteDisabled: "Удалять здесь можно только локальные ветки",
    branchesSelectPrompt:
      "Выберите ветку для просмотра сведений, сравнения изменений или выполнения действий.",
    branchesSelectedRefLabel: "Git-ссылка",
    branchesSelectedOidLabel: "Коммит",
    branchesDiffTitle: "Сравнение с текущей",
    branchesDiffModeDirect: "Прямое (A..B)",
    branchesDiffModeThreeDot: "От общей базы (A...B)",
    branchesDiffLoading: "Сравнение веток...",
    branchesDiffEmpty: "Между выбранной веткой и текущим HEAD нет различий.",
    branchesDiffFilterPlaceholder: "Фильтр изменённых файлов...",
    branchesDiffAheadBehind: "+{ahead} / -{behind}",
    branchesDiffFileCount: "Изменено файлов: {count}",
    branchesSwitchPreflightTitle: "Подтвердите переключение ветки",
    branchesSwitchPreflightDescription:
      "Переключиться с «{current}» на «{target}» через транзакционный движок без stash.",
    branchesSwitchPreflightConflictsTitle: "Изменённые файлы с возможными конфликтами ({count})",
    branchesSwitchPreflightUntrackedTitle: "Неотслеживаемые файлы с коллизией ({count})",
    branchesSwitchPreflightBlockedTitle: "Блокирующие проверки",
    branchesSwitchPreflightCreateTracking: "Будет создана локальная отслеживающая ветка «{branch}».",
    branchesSwitchConfirmAction: "Переключить ветку",
    branchesSwitchBusy: "Переключение...",
    branchesSwitchSuccess: "Выполнен переход на ветку «{branch}».",
    branchesIntegrateIntoTitle: "Интеграция ветки в текущую",
    branchesIntegrateIntoDescription:
      "Интегрировать «{source}» в «{current}» через транзакционный движок без stash (с остановкой на проверку перед применением).",
    branchesIntegrateAlreadyMerged: "Ветка «{source}» уже влита в «{current}».",
    branchesIntegrateOlderFilesTitle: "Предупреждения о более старых файлах ({count})",
    branchesIntegrateOlderFilesDescription:
      "У этих входящих файлов дата последнего коммита старше, чем в текущей ветке. Проверьте перед применением:",
    branchesIntegrateConfirmAction: "Начать интеграцию",
    branchesIntegrateBusy: "Интеграция...",
    branchesIntegrateCurrentIntoTitle: "Интеграция текущей ветки в удалённую",
    branchesIntegrateCurrentIntoDescription:
      "Отправить текущую ветку «{current}» напрямую в удалённую ветку «{target}» (без force-push).",
    branchesIntegrateCurrentIntoConfirmAction: "Отправить в «{target}»",
    branchesIntegrateCurrentIntoSuccess: "Ветка «{source}» интегрирована в «{remote}/{target}».",
    branchesIntegrateCurrentIntoUpToDate: "Удалённая ветка «{remote}/{target}» уже актуальна.",
    branchesDeleteConfirmTitle: "Удалить локальную ветку",
    branchesDeleteConfirmDescription:
      "Удалить локальную ветку «{branch}»? Удалённые ветки на сервере затронуты не будут.",
    branchesDeleteForceLabel: "Принудительное удаление (-D)",
    branchesDeleteForceHint: "Разрешить удаление, даже если в ветке есть невлитые коммиты.",
    branchesDeleteConfirmAction: "Удалить ветку",
    branchesDeleteBusy: "Удаление...",
    branchesDeleteSuccess: "Локальная ветка «{branch}» удалена.",
    branchesAgeSeconds: "старше на {n} сек.",
    branchesAgeMinutes: "старше на {n} мин.",
    branchesAgeHours: "старше на {n} ч.",
    branchesAgeDays: "старше на {n} дн.",

    createBranchTitle: "Создать ветку",
    createBranchSubtitle:
      "Формирование имени ветки с предпросмотром и проверкой по правилам branchNaming",
    createBranchModeTemplate: "По шаблону",
    createBranchModeCustom: "Произвольное имя",
    createBranchTemplateLabel: "Шаблон именования",
    createBranchTaskKeyLabel: "Ключ задачи ({taskKey})",
    createBranchTaskKeyPlaceholder: "например, PROJ-123",
    createBranchNameLabel: "Название ветки ({name})",
    createBranchNamePlaceholder: "например, fix vehicle crash",
    createBranchNameTransformHint: "Автоформатирование: {transform}",
    createBranchUserLabel: "Пользователь ({user})",
    createBranchUserPlaceholder: "например, Allex",
    createBranchDateLabel: "Дата ({date}, необязательно)",
    createBranchDatePlaceholder: "YYYYMMDD (по умолчанию сегодня UTC)",
    createBranchCustomNameLabel: "Имя ветки",
    createBranchCustomNamePlaceholder: "например, feature/my-change",
    createBranchStartPointLabel: "Исходная ветка / точка",
    createBranchStartPointHead: "Текущий HEAD",
    createBranchCheckoutOption: "Сразу переключиться на новую ветку",
    createBranchPushOption: "Отправить на сервер и настроить отслеживание",
    createBranchPreviewTitle: "Предпросмотр имени ветки",
    createBranchPreviewEmpty: "Заполните поля, чтобы увидеть итоговое имя ветки.",
    createBranchPreviewLoading: "Проверка...",
    createBranchPolicyStrict: "Строгий режим",
    createBranchPolicySoft: "Мягкий режим (предупреждение)",
    createBranchPolicyFreeText: "Проверка Git-ссылки",
    createBranchValidationHintLabel: "Правило именования",
    createBranchRegexLabel: "Шаблон",
    createBranchStatusValid: "Корректное имя ветки",
    createBranchStatusBlocked: "Заблокировано правилами именования",
    createBranchStatusWarning: "Предупреждение (разрешено в мягком режиме)",
    createBranchSubmit: "Создать ветку",
    createBranchSubmitting: "Создание...",
    createBranchSuccess: "Создана ветка «{branch}».",
    createBranchSuccessPushed: "Создана и отправлена ветка «{branch}» на {remote}.",
    createBranchFallbackEmptyError: "Имя ветки не должно быть пустым.",
    createBranchFallbackInvalidRefError: "Некорректный формат имени Git-ветки.",

    historyTitle: "История и Код-ревью",
    historySubtitle:
      "Просмотр истории --first-parent, ревью диапазона коммитов и безопасный сброс HEAD",
    historyNoProject: "Выберите проект для просмотра истории коммитов и код-ревью.",
    historyLoading: "Загрузка истории коммитов...",
    historyEmptyTitle: "Коммитов пока нет",
    historyEmptyDescription: "В этой ветке ещё нет ни одного коммита.",
    historyBranchSelectorLabel: "Ветка",
    historyBranchCurrentHead: "Текущий HEAD",
    historyFirstParentBadge: "--first-parent",
    historyLoadMore: "Загрузить ещё коммиты",
    historyLoadingMore: "Загрузка...",
    historyRangeHint:
      "Нажмите на коммит для просмотра или используйте Shift+Click / «Диапазон» для непрерывного ревью.",
    historyRangeActiveBadge: "Диапазон: {count} комм.",
    historyRangeClear: "Сбросить диапазон",
    historyRangeAddCommit: "Диапазон",
    historyRangeStartBadge: "Новейший",
    historyRangeEndBadge: "Самый ранний",
    historyCommitAuthorLabel: "Автор",
    historyCommitDateLabel: "Дата",
    historyCommitHashLabel: "Коммит",
    historyCommitParentsLabel: "Родители",
    historyCommitRootBadge: "Корневой коммит",
    historyCommitMergeBadge: "Коммит слияния",
    historyRangeReviewTitle: "Код-ревью диапазона коммитов",
    historyRangeCommitsSummary: "Коммитов: {count} ({oldest}..{newest})",
    historyRangeBaselineLabel: "Базовый коммит",
    historyChangedFilesTitle: "Изменённые файлы ({count})",
    historyChangedFilesEmpty: "В выбранных коммитах нет изменённых файлов.",
    historyChangedFilesFilterPlaceholder: "Фильтр изменённых файлов...",
    historySelectCommitPrompt: "Выберите коммит в списке для просмотра подробностей и diff файлов.",
    historyDetailsLoading: "Загрузка изменений коммита...",
    historyResetButton: "Сбросить к коммиту...",
    historyResetOnlyCheckedOutTooltip:
      "Сброс к коммиту доступен только при просмотре истории текущей активной ветки.",
    historyResetConfirmTitle: "Подтвердите безопасный сброс к коммиту",
    historyResetConfirmDescription:
      "Выполнит «git reset --mixed», переведя указатель HEAD текущей ветки на выбранный коммит.",
    historyResetPreservesNote:
      "Файлы рабочей копии сохраняются как незакоммиченные изменения, а индекс (staging) сбрасывается к целевому коммиту. Отдельно проиндексированные версии, отличающиеся от текущих файлов на диске, будут сброшены. Файлы в рабочей копии не удаляются и git stash не используется.",
    historyResetBranchLabel: "Текущая ветка",
    historyResetTargetLabel: "Целевой коммит",
    historyResetConfirmAction: "Сбросить (--mixed)",
    historyResetBusy: "Сброс...",
    historyResetSuccess:
      "Указатель HEAD и индекс сброшены на {hash} (--mixed). Файлы рабочей копии сохранены.",

    wpTitle: "Ассеты World Partition",
    wpSubtitle:
      "Асинхронная таблица метаданных для Unreal Engine __ExternalActors__ и __ExternalObjects__",
    wpNoProject: "Выберите проект Unreal Engine для просмотра внешних ассетов World Partition.",
    wpNonUnrealTitle: "Требуется адаптер Unreal Engine",
    wpNonUnrealDescription:
      "Таблица метаданных World Partition (__ExternalActors__ / __ExternalObjects__) доступна только для проектов Unreal Engine с адаптером UnrealAdapter.",
    wpLoading: "Поиск файлов World Partition в рабочей копии...",
    wpLoadingLabels: "Запрос метаданных акторов у плагина Unreal Editor...",
    wpEmptyTitle: "Внешние ассеты World Partition не найдены",
    wpEmptyDescription:
      "В рабочей копии нет изменённых или новых файлов в __ExternalActors__ или __ExternalObjects__. Вы также можете запросить метаданные произвольного пути вручную ниже.",
    wpPluginDisconnectedTitle: "Плагин GitQuayEditorPlugin не подключён",
    wpPluginDisconnectedDescription:
      "Запустите Unreal Editor с включённым GitQuayEditorPlugin, чтобы автоматически получить метки акторов, классы и уровни. Найденные файлы ассетов показаны ниже.",
    wpPluginConnectedBadge: "Плагин подключён",
    wpPluginDisconnectedBadge: "Плагин не в сети",
    wpSearchPlaceholder: "Поиск по файлу, метке актора, классу или уровню...",
    wpFilterAll: "Все",
    wpFilterActors: "Внешние акторы",
    wpFilterObjects: "Внешние объекты",
    wpCountSummary: "Показано {shown} из {total} ассетов",
    wpNoMatches: "Нет ассетов World Partition, подходящих под фильтр.",
    wpColFile: "Файл",
    wpColActorLabel: "Метка актора",
    wpColClass: "Класс",
    wpColLevel: "Уровень",
    wpColActions: "Действия",
    wpKindActor: "Актор",
    wpKindObject: "Объект",
    wpUnavailable: "—",
    wpLookupLabel: "Запросить путь внешнего ассета",
    wpLookupPlaceholder: "Content/__ExternalActors__/Maps/Main/A/BC/Actor01.uasset",
    wpLookupButton: "Определить",
    wpLookupInvalidPath:
      "Путь должен находиться внутри __ExternalActors__ или __ExternalObjects__ (относительно репозитория).",
    wpOpenDiff: "Открыть Diff",

    cloneTitle: "Мастер клонирования проекта",
    cloneSubtitle:
      "Пошаговая настройка репозитория: URL, SSH-ключи, выбор ветки и корня проекта, загрузка с прогрессом и отменой",
    cloneStep1Title: "URL, папка и Email",
    cloneStep2Title: "Настройка SSH-ключа",
    cloneStep3Title: "Ветка и корень проекта",
    cloneStep4Title: "Загрузка",
    cloneStepIndicator: "Шаг {current} из 4",
    cloneUrlLabel: "URL репозитория",
    cloneUrlPlaceholder: "git@github.com:studio/MyUnrealGame.git или https://...",
    cloneDetectUrl: "Определить URL",
    cloneDetectingUrl: "Определение...",
    cloneProtocolLabel: "Протокол",
    cloneProviderLabel: "Провайдер",
    cloneHostLabel: "Хост",
    cloneRepoNameLabel: "Репозиторий",
    cloneSshRequiredBadge: "Рекомендуется SSH-ключ",
    cloneSshOptionalBadge: "SSH необязателен",
    cloneFolderLabel: "Целевая папка",
    cloneFolderPlaceholder: "E:/Projects/MyUnrealGame",
    cloneFolderSuggestedHint: "Рекомендуемое имя папки: {name}",
    cloneUseSuggestedName: "Добавить /{name}",
    cloneUserNameLabel: "Имя пользователя (необязательно)",
    cloneUserNamePlaceholder: "Имя разработчика",
    cloneUserEmailLabel: "Email пользователя",
    cloneUserEmailPlaceholder: "developer@studio.com",
    cloneLocalIdentityNote:
      "Записывается строго локально в .git/config (--local). Глобальный ~/.gitconfig не изменяется.",
    cloneValidationMissingUrl: "Укажите URL Git-репозитория перед продолжением.",
    cloneValidationMissingFolder: "Укажите целевую папку для клонирования перед продолжением.",
    cloneSshOptionalNotice:
      "Этот URL использует протокол {protocol} и не требует SSH-ключа. Вы можете настроить SSH ниже или сразу перейти к выбору ветки.",
    cloneSshHostConfigured: "Хост «{host}» уже настроен в ~/.ssh/config",
    cloneSshHostNotConfigured: "Хост «{host}» ещё не настроен в ~/.ssh/config",
    cloneSshSelectKeyTitle: "Выбор SSH-ключа",
    cloneSshUseDefaultKey: "Использовать системный ~/.ssh/config / ssh-agent",
    cloneSshUseDefaultKeyHint: "OpenSSH автоматически выберет ключ из конфигурации или агента.",
    cloneSshConfigureHost: "Настроить ~/.ssh/config для {host}",
    cloneSshConfiguringHost: "Обновление ~/.ssh/config...",
    cloneSshConfigStatusCreated: "Добавлена запись Host в {path}",
    cloneSshConfigStatusUpdated: "Обновлена запись Host в {path}",
    cloneSshConfigStatusAlready: "Запись Host уже настроена в {path}",
    cloneSshGenerateTitle: "Создать новую пару ключей ed25519",
    cloneSshConfigureOnGenerate: "Автоматически добавить Host «{host}» в ~/.ssh/config",
    cloneSshOverwriteExisting: "Перезаписать существующий ключ с таким же именем",
    cloneSshOpenProviderSettings: "Открыть настройки SSH в {provider}",
    cloneBranchesTitle: "Удалённые ветки (ls-remote)",
    cloneBranchesLoading: "Загрузка списка веток с сервера...",
    cloneBranchesEmpty: "Сервер не вернул ни одной удалённой ветки.",
    cloneBranchesFilterPlaceholder: "Фильтр удалённых веток...",
    cloneBranchesDefaultBadge: "По умолчанию",
    cloneBranchesRefresh: "Обновить ветки",
    cloneRootsTitle: "Обнаруженные корни проекта",
    cloneRootsLoading: "Анализ дерева репозитория для поиска проекта...",
    cloneRootsEmpty: "Специфичные файлы проекта не обнаружены. Будет использован корень репозитория.",
    cloneRootsRecommendedBadge: "Рекомендуется",
    cloneRootsInspectedSummary: "Проверено файлов: {count}",
    cloneRootsFileLabel: "Файл проекта",
    cloneRootsPathLabel: "Корень",
    cloneOptionsTitle: "Параметры клонирования",
    cloneDepthLabel: "Глубина истории (--depth, необязательно)",
    cloneDepthPlaceholder: "Полная история (оставьте пустым)",
    cloneRegisterProjectLabel: "Добавить клонированный проект в список проектов GitQuay",
    cloneBack: "Назад",
    cloneNext: "Далее",
    cloneSkipSsh: "Пропустить SSH",
    cloneStartButton: "Начать клонирование",
    cloneDownloadTitle: "Клонирование репозитория",
    cloneStagePreparing: "Подготовка",
    cloneStageCloning: "Клонирование",
    cloneStageConfiguring: "Настройка",
    cloneStageDetecting: "Поиск проекта",
    cloneStageCompleted: "Завершено",
    cloneStageCancelled: "Отменено",
    cloneStageFailed: "Ошибка",
    cloneCancelButton: "Отменить клонирование",
    cloneCancellingButton: "Отмена...",
    cloneLiveLogsTitle: "Журнал загрузки",
    cloneLiveLogsEmpty: "Ожидание событий прогресса от Git...",
    cloneSuccessTitle: "Репозиторий успешно клонирован",
    cloneSuccessDescription:
      "Репозиторий загружен, локальная конфигурация применена, проект готов к работе.",
    cloneSuccessPathLabel: "Локальный путь",
    cloneSuccessBranchLabel: "Ветка",
    cloneSuccessHeadLabel: "Коммит HEAD",
    cloneSuccessProjectLabel: "Найденный проект",
    cloneOpenProjectButton: "Открыть проект",
    cloneAnotherButton: "Клонировать ещё один",
    cloneCancelledTitle: "Клонирование отменено",
    cloneCancelledDescription:
      "Процесс клонирования корректно завершён, временные файлы очищены.",
    cloneFailedTitle: "Ошибка клонирования",
    cloneRetryButton: "Повторить клонирование",

    settingsTabGeneral: "Основные",
    settingsTabGitTools: "Git и инструменты Diff",
    settingsTabTaskTracker: "Трекер задач",
    settingsTabUpdates: "Обновления",
    settingsSavedToast: "Настройки сохранены",
    settingsSaveButton: "Сохранить изменения",
    settingsSavingButton: "Сохранение...",
    settingsClearButton: "Очистить",
    settingsAutomationSection: "Опрос сервера и автоматизация",
    settingsPollIntervalLabel: "Интервал опроса сервера (сек.)",
    settingsPollIntervalHint:
      "Интервал фоновой проверки git ls-remote / fetch. Укажите 0 для отключения фонового опроса.",
    settingsPollDisabledBadge: "Отключено",
    settingsAutoRegenSlnLabel: "Автоматически пересоздавать .sln после обновлений",
    settingsAutoRegenSlnHint:
      "Автоматически генерировать файлы решения Visual Studio, если обновление добавило или удалило исходники C++/C#.",
    settingsAutoPrefixLabel: "Автопрефикс сообщений коммитов",
    settingsAutoPrefixHint:
      "Автоматически добавлять ключ задачи из текущей ветки (например, PROJ-42) в начало сообщения коммита.",
    settingsLfsSection: "Автоматизация блокировок Git LFS",
    settingsLfsUnlockCommitLabel: "Снимать LFS-блокировки при коммите",
    settingsLfsUnlockCommitHint:
      "Автоматически освобождать стандартные блокировки Git LFS для файлов успешного коммита.",
    settingsLfsUnlockRevertLabel: "Снимать LFS-блокировки при откате",
    settingsLfsUnlockRevertHint:
      "Автоматически освобождать стандартные блокировки Git LFS при откате файлов.",
    settingsTraySection: "Системный трей и автозапуск",
    settingsMinimizeToTrayLabel: "Сворачивать в системный трей",
    settingsMinimizeToTrayHint: "Оставлять GitQuay в системном трее при закрытии или сворачивании окна.",
    settingsStartMinimizedLabel: "Запускать свёрнутым",
    settingsStartMinimizedHint: "Запускать GitQuay сразу свёрнутым в трей.",
    settingsAutostartLabel: "Запускать при входе в систему",
    settingsAutostartHint: "Автоматически запускать GitQuay при старте сеанса ОС.",
    settingsGitSection: "Исполняемый файл Git",
    settingsGitPathLabel: "Переопределение пути к Git",
    settingsGitPathPlaceholder: "Автоопределение встроенного или системного git",
    settingsGitPathHint:
      "Оставьте пустым для стандартного порядка поиска (управляемый Git или системный PATH). Глобальный ~/.gitconfig никогда не изменяется.",
    settingsExternalToolsSection: "Внешние инструменты Diff, Merge и редактор",
    settingsDiffToolLabel: "Внешний инструмент Diff",
    settingsDiffToolPlaceholder: "например, C:/Program Files/WinMerge/WinMergeU.exe",
    settingsMergeToolLabel: "Внешний инструмент 3-стороннего слияния",
    settingsMergeToolPlaceholder: "например, C:/Program Files/KDiff3/kdiff3.exe",
    settingsTextEditorLabel: "Внешний текстовый редактор",
    settingsTextEditorPlaceholder: "например, code --wait",
    settingsExternalToolsHint:
      "Передаётся только на время вызова через git -c. Бинарные ассеты Unreal (.uasset/.umap) автоматически используют GitQuayEditorPlugin или gitquay merge-proxy.",
    settingsSshConfigureHostLabel: "Хост для добавления в ~/.ssh/config",
    settingsSshConfigureHostPlaceholder: "github.com",
    settingsSshConfigureHostAction: "Добавить в ~/.ssh/config",
    settingsTrackerSection: "Трекер задач и шаблоны веток",
    settingsTrackerDescription:
      "Пользовательские настройки для интеграции с трекерами задач и шаблонов именования веток.",
    settingsBranchHandleLabel: "Переопределение {user} в шаблонах веток",
    settingsBranchHandlePlaceholder: "Авто (Git user.name или имя пользователя ОС)",
    settingsBranchHandleHint:
      "Переопределяет подстановку {user} в правилах branchNaming при создании веток задач.",
    settingsTrackerRepoSection: "Конфигурация активного репозитория",
    settingsTrackerNoProject:
      "Выберите проект для просмотра настроек репозитория из gitquay.json / dgs.json.",
    settingsTrackerConfigSourceLabel: "Источник конфигурации",
    settingsTrackerResolvedHandleLabel: "Определённый {user}",
    settingsTrackerTemplatesCountLabel: "Шаблоны именования веток",
    settingsTrackerKeyringNote:
      "Провайдеры трекеров задач (Jira и пользовательские JS-провайдеры) задаются в <Repo>/gitquay.json (или dgs.json). API-токены и пароли прокси хранятся исключительно в системном хранилище ключей ОС и никогда не записываются на диск в открытом виде.",
    settingsTrackerConfigSourceGitQuay: "gitquay.json",
    settingsTrackerConfigSourceLegacyDgs: "dgs.json (устаревший fallback)",
    settingsTrackerConfigSourceCached: ".git/gitquay/config.cached.json",
    settingsTrackerConfigSourceDefault: "По умолчанию (файл конфигурации отсутствует)",
    settingsTrackerProviderTypeLabel: "Провайдер",
    settingsTrackerProviderNotConfigured:
      "В gitquay.json / dgs.json этого репозитория не настроен провайдер трекера задач.",
    settingsTrackerHelpLink: "Справка по настройке",
    settingsTrackerUserFieldsTitle: "Пользовательские параметры",
    settingsTrackerSecretBadge: "Хранилище ОС",
    settingsTrackerSecretStoredBadge: "Сохранено в хранилище ОС",
    settingsTrackerSecretPlaceholder: "Введите секрет (сохраняется в хранилище ключей ОС)",
    settingsTrackerSecretKeepPlaceholder: "Сохранено безопасно — введите новое значение для замены",
    settingsTrackerClearSecretButton: "Удалить секрет",
    settingsTrackerProxySection: "Прокси репозитория (необязательно)",
    settingsTrackerProxyUrlLabel: "URL прокси",
    settingsTrackerProxyUrlPlaceholder: "http://proxy.company.internal:8080",
    settingsTrackerProxyUserLabel: "Имя пользователя прокси",
    settingsTrackerProxyPasswordLabel: "Пароль прокси (хранилище ОС)",
    settingsTrackerSaveRepoButton: "Сохранить настройки трекера репозитория",
    settingsUpdatesSection: "Канал обновлений",
    settingsUpdatesDescription:
      "Выберите канал релизов GitHub Releases для получения подписанных обновлений GitQuay.",
    settingsChannelStableTitle: "Стабильный канал (Stable)",
    settingsChannelStableDescription:
      "Рекомендуется для рабочих команд. Проверенные релизы со всеми тестами.",
    settingsChannelQaTitle: "Тестовый канал (QA / Early Access)",
    settingsChannelQaDescription:
      "Предварительные сборки для проверки новых возможностей и исправлений до стабильного релиза.",
    settingsUpdatesSignatureNote:
      "Все обновления GitQuay проверяются криптографической подписью Ed25519 перед установкой.",

    trackerRefreshTasks: "Обновить задачи",
    trackerLoadingTasks: "Загрузка задач...",
    trackerLoadError: "Не удалось загрузить задачи",
    trackerOpenSettings: "Настройки трекера",
    trackerViewDetails: "Подробнее",
    trackerTransitionAction: "Сменить статус...",
    trackerCardLoading: "Загрузка карточки задачи...",
    trackerCardDescriptionTitle: "Описание",
    trackerCardNoDescription: "Описание отсутствует.",
    trackerCardAssigneeLabel: "Исполнитель",
    trackerCardReporterLabel: "Автор",
    trackerCardPriorityLabel: "Приоритет",
    trackerCardTypeLabel: "Тип",
    trackerCardLabelsTitle: "Метки",
    trackerCardChecklistTitle: "Чек-лист ({done}/{total})",
    trackerCardLinksTitle: "Ссылки",
    trackerCardCommentsTitle: "Комментарии",
    trackerCardCommentsEmpty: "Комментариев пока нет.",
    trackerCardCommentPlaceholder: "Напишите комментарий к {key}...",
    trackerCardAddCommentBtn: "Отправить комментарий",
    trackerCardAddingComment: "Отправка...",
    trackerCardCommentAdded: "Комментарий добавлен в {key}.",
    trackerCardActionsTitle: "Действия провайдера",
    trackerCardActionRunning: "Выполнение...",
    trackerCardActionConfirm: "Выполнить «{action}» для {key}?",
    trackerCardOpenInBrowser: "Открыть в браузере",
    trackerCardSwitchBranch: "Переключиться на {branch}",
    trackerTransitionDialogTitle: "Смена статуса {key}",
    trackerTransitionDialogSubtitle: "Выберите переход и заполните обязательные поля.",
    trackerTransitionLoading: "Загрузка доступных переходов...",
    trackerTransitionEmpty: "Для этой задачи сейчас нет доступных переходов.",
    trackerTransitionSelectLabel: "Переход",
    trackerTransitionFieldsTitle: "Поля перехода",
    trackerTransitionRequiredCount: "Обязательных полей: {count}",
    trackerTransitionRequiredError: "Поле «{field}» обязательно для заполнения.",
    trackerTransitionInvalidNumberError: "Поле «{field}» должно быть числом.",
    trackerTransitionSelectPlaceholder: "Выберите значение...",
    trackerTransitionSubmit: "Выполнить переход",
    trackerTransitionSubmitting: "Выполнение...",
    trackerTransitionSuccess: "Статус задачи {key} обновлён.",
    trackerTransitionBrowserFallbackHint:
      "Нужны нестандартные виджеты или поля трекера? Завершите переход напрямую в браузере.",
    trackerTransitionOpenInBrowser: "Открыть в браузере",
    trackerTransitionUnavailableError:
      "Запрошенный переход «{id}» недоступен для {key}. Выберите доступный переход ниже или отмените.",
    branchesOpenTaskNoMatch: "Для ветки «{branch}» не найдена ссылка на задачу.",
    settingsTrackerTrustRequiredTitle: "Требуется подтверждение провайдера и адреса",
    settingsTrackerTrustApprovedBadge: "Подтверждено",
    settingsTrackerTrustApproveBtn: "Подтвердить провайдер и адрес",
    settingsTrackerTrustApproving: "Подтверждение...",
    settingsTrackerTrustSourceLabel: "Источник скрипта",
    settingsTrackerTrustShaLabel: "SHA-256 скрипта",
    settingsTrackerTrustOriginsLabel: "Разрешённые адреса",
    settingsTrackerTrustNoOrigins:
      "HTTP/HTTPS адреса не настроены — укажите baseUrl или allowedOrigins в gitquay.json перед подтверждением учётных данных.",
    createBranchTrackerSuggestionLabel: "Предложение трекера",
    createBranchUseTrackerSuggestion: "Использовать {branch}",
    mcpBannerBadge: "Запрос AI / MCP",
    mcpQueueCount: "В очереди: {count}",
    mcpCancelRequest: "Отменить запрос",
    mcpCreateBranchBannerTitle: "AI-агент подготовил создание ветки",
    mcpCreateBranchBannerSubtitle:
      "Проверьте предложенное имя ветки ниже и нажмите «Создать ветку» для подтверждения или «Отмена».",
    mcpCreateBranchTransitionCheckbox:
      "Перевести задачу {key} в «В работе» после создания ветки",
    mcpCommitBannerTitle: "AI-агент подготовил коммит",
    mcpCommitBannerSubtitle:
      "Проверьте отмеченные файлы ({count}) и текст коммита ниже, скорректируйте при необходимости и подтвердите или отмените.",
    mcpCommitRecommendedPush: "Рекомендовано: Коммит и отправка",
    mcpCommitRecommendedOnly: "Рекомендовано: Только коммит",
    mcpCommitPartialLocalBanner:
      "Локальный коммит {hash} создан, но отправка не удалась. Повторите отправку или завершите, чтобы сообщить о локальном коммите.",
    mcpCommitFinishLocalBtn: "Завершить как коммит",
    mcpTransitionBannerTitle: "AI-агент запросил смену статуса задачи",
    mcpTransitionBannerSubtitle:
      "Проверьте целевой переход и поля для {key}, затем подтвердите или отмените.",
    mcpCommentDialogTitle: "Подтверждение комментария ({key})",
    mcpCommentDialogSubtitle:
      "AI-агент предлагает опубликовать следующий комментарий. Отредактируйте его перед отправкой или отмените.",
    mcpCommentTextLabel: "Текст комментария",
    mcpCommentPostBtn: "Опубликовать комментарий",
    mcpCommentPosting: "Публикация...",
    settingsMcpTitle: "Интеграция AI / MCP-сервера",
    settingsMcpDescription:
      "Настройте политику подтверждения при выполнении действий трекера задач внешними AI-агентами через `gitquay mcp`.",
    settingsMcpTransitionPolicyLabel: "Смена статуса задач (transition_task)",
    settingsMcpCommentPolicyLabel: "Комментарии к задачам (add_task_comment)",
    settingsMcpPolicyConfirm: "Всегда подтверждать в GitQuay (рекомендуется)",
    settingsMcpPolicyAuto: "Одобрять автоматически без запроса",
    settingsAutostartSyncing: "Проверка статуса автозапуска ОС...",
    settingsAutostartEnabledBadge: "Включено в ОС",
    settingsAutostartDisabledBadge: "Отключено в ОС",
    settingsUpdaterEndpointLabel: "URL манифеста",
    settingsUpdaterCheckBtn: "Проверить обновления",
    settingsUpdaterChecking: "Проверка GitHub Releases...",
    settingsUpdaterUpToDate: "GitQuay v{version} актуален для канала {channel}.",
    settingsUpdaterAvailableTitle: "Доступно обновление: v{version}",
    settingsUpdaterPublishedLabel: "Опубликовано",
    settingsUpdaterReleaseNotesTitle: "Что нового",
    settingsUpdaterSignaturePolicyBadge: "Требуется подпись {algorithm}",
    settingsUpdaterSignatureVerifiedBadge: "Подпись проверена ({algorithm})",
    settingsUpdaterInstallBtn: "Скачать и установить обновление",
    settingsUpdaterInstalling: "Установка обновления...",
    settingsUpdaterStageDownloading: "Загрузка обновления ({percent}%)...",
    settingsUpdaterStageDownloadingBytes: "Загрузка обновления...",
    settingsUpdaterStageVerifying: "Проверка подписи Ed25519...",
    settingsUpdaterStageInstalling: "Применение проверенного обновления...",
    settingsUpdaterReadyTitle: "Обновление v{version} установлено",
    settingsUpdaterReadyDescription:
      "Обновление прошло криптографическую проверку и установлено. Перезапустите GitQuay для завершения.",
    settingsUpdaterRestartBtn: "Перезапустить GitQuay",
    settingsUpdaterRestarting: "Перезапуск...",
    settingsUpdaterDesktopOnlyHint:
      "Подписанные обновления GitHub Releases доступны в настольном приложении Tauri.",
    exitGuardTitle: "Выполняются активные операции",
    exitGuardDescription:
      "Закрытие GitQuay сейчас может прервать выполняющуюся операцию Git или репозитория. Рекомендуется дождаться её завершения.",
    exitGuardActiveMutationsTitle: "Активные операции репозитория",
    exitGuardActiveClonesSummary: "Активных клонирований репозиториев: {count}",
    exitGuardKeepRunningBtn: "Продолжить работу",
    exitGuardQuitAnywayBtn: "Выйти всё равно",
    exitGuardQuittingBtn: "Выход...",
    welcomeTitle: "Добро пожаловать в GitQuay",
    welcomeDescription:
      "Добавьте существующий Git-репозиторий с диска или клонируйте удалённый репозиторий для начала работы.",
    welcomeAddExistingBtn: "Добавить существующий проект...",
    welcomeCloneRepoBtn: "Клонировать репозиторий...",
    welcomePickingFolder: "Выбор папки...",
    welcomeDesktopPickerNote:
      "Системный выбор папки доступен в настольном приложении GitQuay.",
    projectAddMenuAria: "Добавить или клонировать проект",
    projectAddExisting: "Добавить существующий проект...",
    projectCloneRepository: "Клонировать репозиторий...",
    projectRemoveFromGitQuay: "Убрать из GitQuay",
    projectRemoveConfirmTitle: "Убрать проект из GitQuay",
    projectRemoveConfirmDescription: "Убрать «{name}» из списка проектов GitQuay?",
    projectRemoveConfirmDiskSafeNote:
      "Файлы и Git-репозиторий на диске НЕ будут изменены или удалены. Вы сможете снова добавить эту папку в любой момент.",
    projectRemoveConfirmAction: "Убрать из списка",
    projectRemoveBusy: "Удаление...",
    settingsProjectsSection: "Зарегистрированные проекты",
    settingsProjectsDescription:
      "Управление репозиториями, добавленными в GitQuay. Удаление убирает проект только из списка и никогда не затрагивает файлы на диске.",
    settingsProjectsEmpty: "Нет добавленных проектов.",
    settingsProjectsRemoveBtn: "Убрать",
    classicProjectLabel: "Проект",
    classicToolbarOpenFolder: "Открыть папку проекта",
    classicToolbarScripts: "Скрипты",
    classicToolbarPlay: "Запуск",
    classicToolbarUeEditor: "UE Editor",
    classicToolbarSln: ".sln",
    classicToolbarBuild: "Сборка",
    classicToolbarGenFiles: "Ген. файлы",
    classicToolbarFolder: "Папка",
    classicToolbarTerminal: "Терминал",
    classicToolbarIde: "IDE",
    branchesConnectTaskTracker: "Подключить трекер задач…",
    classicMetaUrl: "URL",
    classicMetaUser: "Пользователь",
    classicMetaBranch: "Ветка",
    classicMetaLastUpdate: "Обновлено",
    classicMetaWorkspaceState: "Состояние",
    classicMetaLocalCommits: "Локальные коммиты",
    classicStateUpToDate: "Актуально",
    classicStateIncoming: "входящих: {count}",
    classicStateModified: "изменено: {count}",
    classicStateAhead: "не отправлено: {count}",
    classicSendBadgeFileOne: "{count} файл",
    classicSendBadgeFileFew: "{count} файла",
    classicSendBadgeFileMany: "{count} файлов",
    classicSendBadgeCommitOne: "{count} коммит",
    classicSendBadgeCommitFew: "{count} коммита",
    classicSendBadgeCommitMany: "{count} коммитов",
    classicBranchCreateShort: "Создать",
    classicActionUpdateProject: "Обновить проект с сервера",
    classicActionSwitchCommit: "Переключиться на коммит...",
    classicActionReview: "Ревью...",
    classicGroupLocalChanges: "Локальные изменения",
    classicActionShowLocalChanges: "Показать локальные изменения...",
    classicActionSendLocalChanges: "Отправить локальные изменения на сервер...",
    classicActionExternalAssets: "Просмотр внешних ассетов...",
    classicGroupIntegration: "Интеграция",
    classicActionIntegrateIntoCurrent: "Интегрировать в текущую...",
    classicActionIntegrateCurrentInto: "Интегрировать текущую в...",
    classicActionDiffWithBranch: "Сравнить с веткой...",
    classicActionResolveConflicts: "Разрешить конфликты...",
    classicConflictsBannerHint: "Активная транзакция без stash требует проверки или разрешения конфликтов.",
    statusBarUpdatePrefix: "Обновление",
    statusBarUpdateTooltip: "Доступна версия v{version}. Нажмите для обновления.",
    statusBarVersionTooltip: "GitQuay v{version} — нажмите, чтобы открыть настройки обновлений",
    branchesWorkflowIntegrateIntoPrompt:
      "Выберите исходную ветку для интеграции в «{current}».",
    branchesWorkflowIntegrateCurrentPrompt:
      "Выберите целевую ветку, в которую интегрировать «{current}».",
    branchesWorkflowDiffPrompt:
      "Выберите ветку для сравнения с «{current}».",

    // Custom Scripts View
    scriptsLoading: "Загрузка пользовательских скриптов...",
    scriptsSubtitle:
      "Запуск глобальных и проектных скриптов автоматизации с фильтрацией по адаптеру движка и ОС.",
    scriptsSearchPlaceholder: "Фильтр скриптов по названию, папке или описанию...",
    scriptsRefresh: "Обновить",
    scriptsOpenGlobalFolder: "Папка глобальных",
    scriptsOpenProjectFolder: "Папка проекта",
    scriptsOpenFolder: "Открыть папку скриптов",
    scriptsGlobalSectionTitle: "Глобальные скрипты",
    scriptsProjectSectionTitle: "Скрипты проекта",
    scriptsRootGroupLabel: "Общие",
    scriptsEmptyGlobal: "Совместимые глобальные скрипты для этого проекта и ОС не найдены.",
    scriptsEmptyProject:
      "Скрипты проекта пока не добавлены. Разместите их в <Проект>/.gitquay/scripts/.",
    scriptsNoSearchMatches: "Нет скриптов, соответствующих фильтру.",
    scriptsNoProjectSelected: "Выберите проект для просмотра и запуска пользовательских скриптов.",
    scriptsRunButton: "Запустить",
    scriptsRunningButton: "Выполняется...",
    scriptsBadgeConfirm: "Подтверждение",
    scriptsBadgeRequiresEditorClosed: "Закрыть редактор",
    scriptsConfirmTitle: "Подтверждение запуска скрипта",
    scriptsConfirmBody: "Вы уверены, что хотите запустить «{name}» для проекта «{project}»?",
    scriptsConfirmEditorGuardNote:
      "Перед запуском этого скрипта редактор движка должен быть закрыт.",
    scriptsConfirmSubmit: "Запустить скрипт",
    scriptsConfirmCancel: "Отмена",
    scriptsHintTitle: "Добавление скриптов и правила манифеста",
    scriptsHintBody:
      "Размещайте скрипты проекта в <Проект>/.gitquay/scripts/, а общие — в глобальной папке скриптов. Файл scripts.json (или <скрипт>.json рядом со скриптом) задаёт фильтрацию по adapters, platforms, подтверждению запуска и проверке закрытия редактора. Переменные GITQUAY_* передаются автоматически.",
    scriptsHintManifestExample:
      '{"version":1,"rules":[{"match":"Tools/**","adapters":["unreal"],"platforms":["windows"],"confirm":true,"requiresEditorClosed":true}]}',
  },
};
