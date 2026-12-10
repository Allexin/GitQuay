import { isTauri } from "@tauri-apps/api/core";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  commands,
  events,
  type AppError,
  type AppInfo,
  type AppSettings,
  type BranchTreeResponse,
  type CloneProgressEvent,
  type CloneRepositoryRequest,
  type CloneRepositoryResult,
  type CloneStage,
  type EngineAction,
  type FileDiffResponse,
  type GitProgress,
  type Language,
  type LfsLocksResponse,
  type LocalChangesResponse,
  type McpUiOutcome,
  type McpUiRequestEvent,
  type OperationProgressEvent,
  type OperationStatus,
  type ProjectDashboardResponse,
  type ProjectEntry,
  type RecoveryAction,
  type TaskTrackerCapabilities,
  type ThemeMode,
  type TransactionStatusResponse,
  type UiLayout,
  type UpdateCheckResult,
} from "../bindings";
import { detectInitialLocale, I18nProvider, MESSAGES, type Locale } from "../i18n";
import { loadAppInfo } from "../lib/appInfo";
import type { TaskTrackerBranchItem } from "../lib/branches";
import {
  buildDiagnosticBundle,
  copyTextToClipboard,
  redactSecrets,
  type DiagnosticLogSnapshot,
  type DiagnosticOperationSnapshot,
} from "../lib/diagnostics";
import { normalizeIpcError } from "../lib/errors";
import { applyThemeToDocument, type ResolvedTheme } from "../lib/theme";

export type WorkspaceView =
  | "dashboard"
  | "changes"
  | "conflicts"
  | "branches"
  | "history"
  | "world-partition"
  | "clone"
  | "scripts"
  | "project-settings"
  | "settings";

export interface BranchViewState {
  filterQuery: string;
  collapsedSections: Record<string, boolean>;
  selectedRefname: string | null;
  selectedTaskKey: string | null;
  scrollTop: number;
}

export type PendingBranchAction =
  | "integrate-into-current"
  | "integrate-current-into"
  | "diff-with-branch";

export interface TrackedOperation extends DiagnosticOperationSnapshot {
  titleKey?: string | null;
  phaseKey?: string | null;
  messageKey?: string | null;
  messageParams?: Partial<Record<string, string>>;
  cancellable: boolean;
  kind: "project" | "clone";
  stopping?: boolean;
}

export interface StructuredErrorEntry {
  id: string;
  error: AppError;
  isFallback: boolean;
  createdAt: string;
  projectId: string | null;
  transactionId?: string | null;
  retryHandler?: () => Promise<void> | void;
}

export interface ProjectLfsState {
  data: LfsLocksResponse | null;
  loading: boolean;
  error: AppError | null;
}

export type CloneDownloadStatus = "running" | "completed" | "cancelled" | "failed";

export interface ActiveCloneSession {
  cloneId: string;
  request: CloneRepositoryRequest;
  status: CloneDownloadStatus;
  stage: CloneStage;
  backendRegistered: boolean;
  cancelRequested: boolean;
  progress: GitProgress | null;
  message: string | null;
  liveLogs: string[];
  result: CloneRepositoryResult | null;
  error: AppError | null;
}

export const DEFAULT_APP_SETTINGS: AppSettings = {
  version: 1,
  theme: "dark",
  language: "en",
  uiLayout: null,
  externalTools: {
    diffTool: null,
    mergeTool: null,
    textEditor: null,
  },
  gitPathOverride: null,
  remotePollIntervalSecs: 60,
  autoRegenSln: true,
  lfsAutoUnlockOnCommit: false,
  lfsAutoUnlockOnRevert: false,
  tray: {
    minimizeToTray: false,
    startMinimized: false,
    autostart: false,
  },
  updateChannel: "stable",
  mcp: {
    taskTransitionPolicy: "always_confirm",
    taskCommentPolicy: "always_confirm",
  },
};

export interface McpPartialCommitState {
  requestId: string;
  projectId: string;
  commitHash: string | null;
  branch: string | null;
}

export interface WorkspaceInitialState {
  appInfo?: AppInfo | null;
  isDemoMode?: boolean;
  updateCheck?: UpdateCheckResult | null;
  locale?: Locale;
  settings?: Partial<AppSettings>;
  projects?: ProjectEntry[];
  activeProjectId?: string | null;
  dashboard?: ProjectDashboardResponse | null;
  dashboardsByProject?: Record<string, ProjectDashboardResponse>;
  branchTree?: BranchTreeResponse | null;
  branchTreesByProject?: Record<string, BranchTreeResponse>;
  myTasks?: TaskTrackerBranchItem[];
  trackerCapabilities?: TaskTrackerCapabilities | null;
  trackerConfigured?: boolean;
  lfsLocks?: LfsLocksResponse | null;
  lfsLocksByProject?: Record<string, LfsLocksResponse>;
  lfsLocksError?: AppError | null;
  localChanges?: LocalChangesResponse | null;
  initialFileDiffs?: Record<string, FileDiffResponse>;
  transactionStatus?: TransactionStatusResponse | null;
  activeView?: WorkspaceView;
  settingsSection?: string | null;
  errors?: StructuredErrorEntry[];
  operations?: TrackedOperation[];
  logs?: DiagnosticLogSnapshot[];
  drawerOpen?: boolean;
  mcpUiRequests?: McpUiRequestEvent[];
}

export interface WorkspaceContextValue {
  // App & shell metadata
  loading: boolean;
  appInfo: AppInfo | null;
  isDesktopRuntime: boolean;
  isDemoMode: boolean;
  updateCheck: UpdateCheckResult | null;
  setUpdateCheck: (result: UpdateCheckResult | null) => void;
  beginUpdateCheck: () => number;
  commitUpdateCheck: (generation: number, result: UpdateCheckResult) => boolean;
  isUpdateCheckCurrent: (generation: number) => boolean;
  openSettingsTab: (tab: string) => void;

  // Settings, layout, theme, locale & load-error guard
  settings: AppSettings;
  settingsLoadError: AppError | null;
  settingsLocked: boolean;
  retryLoadSettings: () => Promise<void>;
  resetSettingsToDefaults: () => Promise<void>;
  projectsLoadError: AppError | null;
  retryLoadProjects: () => Promise<void>;
  reloadProjects: (selectProjectId?: string) => Promise<boolean>;
  layout: UiLayout | null;
  themeMode: ThemeMode;
  resolvedTheme: ResolvedTheme;
  locale: Locale;
  updateSettings: (updater: (current: AppSettings) => AppSettings) => Promise<boolean>;
  setLayout: (layout: UiLayout | null) => Promise<void>;
  setThemeMode: (theme: ThemeMode) => Promise<void>;
  setLocale: (locale: Locale) => Promise<void>;

  // Navigation & Projects (shared across Classic & Modern layouts)
  activeView: WorkspaceView;
  setActiveView: (view: WorkspaceView) => void;
  settingsSection: string | null;
  setSettingsSection: (section: string | null) => void;
  projects: ProjectEntry[];
  activeProjectId: string | null;
  activeProject: ProjectEntry | null;
  selectProject: (projectId: string) => void;
  addingExistingProject: boolean;
  addExistingProject: () => Promise<ProjectEntry | null>;
  removingProjectId: string | null;
  removeProject: (projectId: string) => Promise<boolean>;
  openProjectFolder: (targetProjectId?: string) => Promise<void>;

  // Project-scoped Dashboard, Branch Tree & LFS Locks
  dashboard: ProjectDashboardResponse | null;
  dashboardLoading: boolean;
  dashboardStale: boolean;
  branchTree: BranchTreeResponse | null;
  branchTreesByProject: Record<string, BranchTreeResponse>;
  branchViewStates: Map<string, BranchViewState>;
  myTasks: TaskTrackerBranchItem[];
  myTasksByProject: Record<string, TaskTrackerBranchItem[]>;
  trackerCapabilities: TaskTrackerCapabilities | null;
  trackerConfigured: boolean;
  trackerLoading: boolean;
  trackerError: AppError | null;
  tasksVersion: number;
  refreshTasks: (targetProjectId?: string, options?: { force?: boolean }) => Promise<void>;
  historyBranchTarget: string | null;
  openHistoryForBranch: (branchRef?: string | null, targetProjectId?: string) => void;
  branchDiffTarget: string | null;
  openBranchDiff: (branchRef: string, targetProjectId?: string) => void;
  clearBranchDiffTarget: () => void;
  pendingBranchAction: PendingBranchAction | null;
  openBranchWorkflow: (action: PendingBranchAction, targetProjectId?: string) => void;
  clearPendingBranchAction: (targetProjectId?: string) => void;
  lfsLocks: LfsLocksResponse | null;
  lfsLocksLoading: boolean;
  lfsLocksError: AppError | null;
  projectDataVersion: number;
  initialLocalChanges: LocalChangesResponse | null;
  initialFileDiffs: Record<string, FileDiffResponse>;
  initialTransactionStatus: TransactionStatusResponse | null;
  refreshDashboard: (targetProjectId?: string, options?: { coalesce?: boolean }) => Promise<void>;
  refreshLfsLocks: (targetProjectId?: string) => Promise<void>;

  // Primary Dashboard & Inline Edit Actions (explicitly project-scoped)
  updateFromServer: (targetProjectId?: string) => Promise<void>;
  sendToServer: (targetProjectId?: string) => Promise<void>;
  integrateBranch: () => void;
  openSwitchBranch: () => void;
  saveUserEmail: (email: string, targetProjectId?: string) => Promise<boolean>;
  saveRemoteUrl: (
    remoteUrl: string,
    remoteName?: string | null,
    targetProjectId?: string,
  ) => Promise<boolean>;
  runAdapterAction: (action: EngineAction, targetProjectId?: string) => Promise<void>;
  toggleFavoriteBranch: (branchName: string, targetProjectId?: string) => Promise<void>;
  quickSwitchBranch: (targetRef: string, targetProjectId?: string) => Promise<void>;

  // Recovery & Error Management (explicitly project- and transaction-scoped)
  errors: StructuredErrorEntry[];
  pushError: (
    error: AppError,
    options?: {
      isFallback?: boolean;
      projectId?: string | null;
      transactionId?: string | null;
      retryHandler?: () => Promise<void> | void;
    },
  ) => void;
  dismissError: (id: string) => void;
  markLiveTransaction: (projectId: string, transactionId: string) => void;
  clearLiveTransaction: (projectId: string) => void;
  isLiveTransaction: (projectId: string, transactionId: string) => boolean;
  rollbackTransaction: (transactionId?: string | null, targetProjectId?: string) => Promise<void>;
  resumeTransaction: (targetProjectId?: string) => Promise<void>;
  markTransactionResolved: (transactionId: string, targetProjectId?: string) => Promise<void>;
  abortExternalGitState: (targetProjectId?: string) => Promise<void>;
  executeRecoveryAction: (action: RecoveryAction, entry: StructuredErrorEntry) => Promise<void>;
  recoveryBusy: boolean;

  // Operation Progress & Diagnostics Drawer
  operations: TrackedOperation[];
  logs: DiagnosticLogSnapshot[];
  drawerOpen: boolean;
  setDrawerOpen: (open: boolean) => void;
  toggleDrawer: () => void;
  applyOperationProgress: (event: OperationProgressEvent) => void;
  stopOperation: (operationId: string) => Promise<void>;
  clearFinishedOperations: () => void;
  copyDiagnosticBundle: (extraError?: AppError) => Promise<boolean>;
  diagnosticBundleCopied: boolean;

  // Persistent Clone Session (survives navigation and Classic/Modern layout switches)
  activeCloneSession: ActiveCloneSession | null;
  startClone: (request: Omit<CloneRepositoryRequest, "cloneId">) => Promise<void>;
  cancelActiveClone: () => Promise<void>;
  resetActiveClone: () => void;

  // Built-in MCP Server Human-in-the-Loop UI Queue
  activeMcpUiRequest: McpUiRequestEvent | null;
  mcpPendingCount: number;
  mcpCommitInFlight: boolean;
  setMcpCommitInFlight: (busy: boolean) => void;
  mcpPartialCommit: McpPartialCommitState | null;
  setMcpPartialCommit: (partial: McpPartialCommitState | null) => void;
  enqueueMcpUiRequest: (event: McpUiRequestEvent) => void;
  resolveMcpUiRequest: (requestId: string, outcome: McpUiOutcome) => Promise<void>;
  cancelActiveMcpUiRequest: () => Promise<void>;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

let nextIdSeq = 1;
function makeId(prefix: string): string {
  nextIdSeq += 1;
  return `${prefix}-${Date.now()}-${nextIdSeq}`;
}

function mapCloneStageToStatus(stage: CloneProgressEvent["stage"]): OperationStatus {
  switch (stage) {
    case "COMPLETED":
      return "COMPLETED";
    case "CANCELLED":
      return "CANCELLED";
    case "FAILED":
      return "FAILED";
    default:
      return "RUNNING";
  }
}

function mapCloneStageToPhaseKey(stage: CloneProgressEvent["stage"]): string {
  switch (stage) {
    case "PREPARING":
      return "phase.preparing";
    case "CLONING":
      return "phase.cloning";
    case "CONFIGURING":
      return "phase.configuring";
    case "DETECTING_PROJECT":
      return "phase.detecting_project";
    case "COMPLETED":
      return "phase.completed";
    case "CANCELLED":
      return "phase.cancelled";
    case "FAILED":
      return "phase.failed";
  }
}

export interface WorkspaceProviderProps {
  initialState?: WorkspaceInitialState;
  children: ReactNode;
}

export function WorkspaceProvider({ initialState, children }: WorkspaceProviderProps) {
  const initialLocaleValue: Locale =
    initialState?.locale ?? initialState?.settings?.language ?? detectInitialLocale();

  const [settings, setSettings] = useState<AppSettings>(() => ({
    ...DEFAULT_APP_SETTINGS,
    ...initialState?.settings,
    language: initialLocaleValue as Language,
  }));
  const settingsRef = useRef<AppSettings>(settings);
  settingsRef.current = settings;
  // Last settings snapshot confirmed persisted (or loaded from disk); failures reconcile against this.
  const confirmedSettingsRef = useRef<AppSettings>(settings);
  // Strict FIFO serialization queue so overlapping settings saves never clobber or rollback to unconfirmed drafts.
  const settingsWriteInFlightRef = useRef(false);
  const pendingSettingsQueueRef = useRef<
    Array<{
      updater: (current: AppSettings) => AppSettings;
      options?: { forceUnlock?: boolean };
      resolve: (ok: boolean) => void;
    }>
  >([]);

  // Persistent Clone Project Wizard download session (survives navigation & overlay closes).
  const [activeCloneSession, setActiveCloneSession] = useState<ActiveCloneSession | null>(null);
  const activeCloneSessionRef = useRef<ActiveCloneSession | null>(null);
  const updateActiveCloneSession = useCallback(
    (updater: (prev: ActiveCloneSession | null) => ActiveCloneSession | null) => {
      const next = updater(activeCloneSessionRef.current);
      activeCloneSessionRef.current = next;
      setActiveCloneSession(next);
      return next;
    },
    [],
  );
  const cloneCancelInFlightIdRef = useRef<string | null>(null);
  const cloneCancelRetryTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const [settingsLoadError, setSettingsLoadError] = useState<AppError | null>(null);
  const [settingsLocked, setSettingsLocked] = useState(false);
  const settingsLockedRef = useRef(false);
  settingsLockedRef.current = settingsLocked;

  const [projectsLoadError, setProjectsLoadError] = useState<AppError | null>(null);

  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() =>
    applyThemeToDocument(initialState?.settings?.theme ?? DEFAULT_APP_SETTINGS.theme ?? "dark"),
  );
  const [loading, setLoading] = useState(true);
  const [appInfo, setAppInfo] = useState<AppInfo | null>(initialState?.appInfo ?? null);
  const [isDesktopRuntime, setIsDesktopRuntime] = useState(false);
  const isDemoMode = Boolean(initialState?.isDemoMode);
  const [updateCheck, setUpdateCheckState] = useState<UpdateCheckResult | null>(
    initialState?.updateCheck ?? null,
  );
  const updateCheckGenRef = useRef(0);
  const setUpdateCheck = useCallback((result: UpdateCheckResult | null) => {
    updateCheckGenRef.current += 1;
    setUpdateCheckState(result);
  }, []);
  const beginUpdateCheck = useCallback((): number => {
    updateCheckGenRef.current += 1;
    setUpdateCheckState(null);
    return updateCheckGenRef.current;
  }, []);
  const commitUpdateCheck = useCallback((generation: number, result: UpdateCheckResult): boolean => {
    if (
      updateCheckGenRef.current !== generation ||
      result.channel !== (settingsRef.current.updateChannel ?? "stable")
    ) {
      return false;
    }
    setUpdateCheckState(result);
    return true;
  }, []);
  const isUpdateCheckCurrent = useCallback(
    (generation: number): boolean => updateCheckGenRef.current === generation,
    [],
  );
  const [addingExistingProject, setAddingExistingProject] = useState(false);
  const [removingProjectId, setRemovingProjectId] = useState<string | null>(null);

  const [activeView, setActiveView] = useState<WorkspaceView>(
    initialState?.activeView ?? "dashboard",
  );
  const [settingsSection, setSettingsSection] = useState<string | null>(
    initialState?.settingsSection ?? null,
  );
  const [projects, setProjects] = useState<ProjectEntry[]>(initialState?.projects ?? []);
  const [activeProjectId, setActiveProjectId] = useState<string | null>(
    initialState?.activeProjectId ?? initialState?.projects?.[0]?.id ?? null,
  );
  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  // Built-in MCP Human-in-the-Loop UI request queue (FIFO across Classic & Modern layouts)
  const [mcpUiQueue, setMcpUiQueue] = useState<McpUiRequestEvent[]>(
    () => initialState?.mcpUiRequests ?? [],
  );
  const mcpUiQueueRef = useRef<McpUiRequestEvent[]>(mcpUiQueue);
  mcpUiQueueRef.current = mcpUiQueue;
  const activeMcpUiRequest = mcpUiQueue[0] ?? null;
  const handledMcpRoutingIdRef = useRef<string | null>(null);

  const [mcpCommitInFlight, setMcpCommitInFlightState] = useState(false);
  const mcpCommitInFlightRef = useRef(false);
  const setMcpCommitInFlight = useCallback((busy: boolean) => {
    mcpCommitInFlightRef.current = busy;
    setMcpCommitInFlightState(busy);
  }, []);

  const [mcpPartialCommit, setMcpPartialCommitState] = useState<McpPartialCommitState | null>(null);
  const mcpPartialCommitRef = useRef<McpPartialCommitState | null>(null);
  const setMcpPartialCommit = useCallback((partial: McpPartialCommitState | null) => {
    mcpPartialCommitRef.current = partial;
    setMcpPartialCommitState(partial);
  }, []);
  // Deduplicates concurrent resolution calls for the same MCP requestId while IPC is in flight.
  const resolvingMcpRequestIdsRef = useRef<Set<string>>(new Set());

  // Strictly project-scoped state maps so switching projects never leaks prior project state.
  const [dashboardsByProject, setDashboardsByProject] = useState<
    Record<string, ProjectDashboardResponse>
  >(() => ({
    ...(initialState?.dashboardsByProject ?? {}),
    ...(initialState?.dashboard
      ? { [initialState.dashboard.projectId]: initialState.dashboard }
      : {}),
  }));
  const dashboardsByProjectRef = useRef(dashboardsByProject);
  dashboardsByProjectRef.current = dashboardsByProject;

  const [dashboardLoadingByProject, setDashboardLoadingByProject] = useState<
    Record<string, boolean>
  >({});

  const branchViewStates = useRef(new Map<string, BranchViewState>()).current;
  const [branchTreesByProject, setBranchTreesByProject] = useState<
    Record<string, BranchTreeResponse>
  >(() => ({
    ...(initialState?.branchTreesByProject ?? {}),
    ...(initialState?.branchTree
      ? { [initialState.branchTree.projectId]: initialState.branchTree }
      : {}),
  }));

  const [myTasksByProject, setMyTasksByProject] = useState<Record<string, TaskTrackerBranchItem[]>>(
    () => {
      const pid =
        initialState?.activeProjectId ??
        initialState?.dashboard?.projectId ??
        initialState?.branchTree?.projectId ??
        initialState?.projects?.[0]?.id ??
        null;
      if (!pid || !initialState?.myTasks) {
        return {};
      }
      return { [pid]: initialState.myTasks };
    },
  );

  const [trackerCapabilitiesByProject, setTrackerCapabilitiesByProject] = useState<
    Record<string, TaskTrackerCapabilities | null>
  >(() => {
    const pid =
      initialState?.activeProjectId ??
      initialState?.dashboard?.projectId ??
      initialState?.branchTree?.projectId ??
      initialState?.projects?.[0]?.id ??
      null;
    if (!pid || !initialState?.trackerCapabilities) {
      return {};
    }
    return { [pid]: initialState.trackerCapabilities };
  });

  const [trackerConfiguredByProject, setTrackerConfiguredByProject] = useState<
    Record<string, boolean>
  >(() => {
    const pid =
      initialState?.activeProjectId ??
      initialState?.dashboard?.projectId ??
      initialState?.branchTree?.projectId ??
      initialState?.projects?.[0]?.id ??
      null;
    if (!pid || initialState?.trackerConfigured === undefined) {
      return {};
    }
    return { [pid]: initialState.trackerConfigured };
  });

  const [trackerLoadingByProject, setTrackerLoadingByProject] = useState<Record<string, boolean>>(
    {},
  );
  const [trackerErrorByProject, setTrackerErrorByProject] = useState<
    Record<string, AppError | null>
  >({});
  const [tasksVersionByProject, setTasksVersionByProject] = useState<Record<string, number>>({});
  const tasksReqSeqRef = useRef<Map<string, number>>(new Map());
  const inFlightTasksByProjectRef = useRef<Map<string, Promise<void>>>(new Map());
  const lastTasksFetchedAtRef = useRef<Map<string, number>>(new Map());

  const [historyBranchTargetByProject, setHistoryBranchTargetByProject] = useState<
    Record<string, string | null>
  >({});

  const [branchDiffTargetByProject, setBranchDiffTargetByProject] = useState<
    Record<string, string | null>
  >({});
  const [pendingBranchActionByProject, setPendingBranchActionByProject] = useState<
    Record<string, PendingBranchAction | null>
  >({});

  const [lfsByProject, setLfsByProject] = useState<Record<string, ProjectLfsState>>(() => {
    const seeded: Record<string, ProjectLfsState> = {};
    if (initialState?.lfsLocksByProject) {
      for (const [key, data] of Object.entries(initialState.lfsLocksByProject)) {
        seeded[key] = { data, loading: false, error: null };
      }
    }
    const pid = initialState?.lfsLocks?.projectId ?? initialState?.dashboard?.projectId ?? null;
    if (pid && (initialState?.lfsLocks || initialState?.lfsLocksError)) {
      seeded[pid] = {
        data: initialState?.lfsLocks ?? null,
        loading: false,
        error: initialState?.lfsLocksError ?? null,
      };
    }
    return seeded;
  });

  // Per-project request sequence guards prevent stale/deferred IPC responses from overwriting newer state.
  const dashboardReqSeqRef = useRef<Map<string, number>>(new Map());
  const inFlightDashboardByProjectRef = useRef<Map<string, Promise<void>>>(new Map());
  const inFlightDashboardGenRef = useRef<Map<string, number>>(new Map());
  const pendingDashboardRefreshRef = useRef<Set<string>>(new Set());
  const dashboardYieldTimersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  const lfsReqSeqRef = useRef<Map<string, number>>(new Map());
  // Monotonic per-project invalidation generation bumped on every markProjectStale so an
  // already in-flight refresh started before an invalidation can never publish stale data or
  // clear the stale flag when its deferred promises resolve.
  const invalidationGenRef = useRef<Map<string, number>>(new Map());
  // Tracks cached projects whose snapshot is stale (pending or failed refresh after a background update).
  // Kept in both state (so RecoveryBanner disables stale controls) and ref (for synchronous checks).
  const [staleByProject, setStaleByProject] = useState<Record<string, boolean>>({});
  const staleByProjectRef = useRef<Record<string, boolean>>({});
  const [dataVersionByProject, setDataVersionByProject] = useState<Record<string, number>>({});
  // Tracks transactions initiated or explicitly resumed in this live UI session so a normal
  // interactive review (MERGE_CONFLICTS / LOCAL_CONFLICTS / READY_TO_REVIEW) is distinguished
  // from an interrupted crash discovered on startup (which shows Mark as Manually Resolved).
  const [liveTransactionIdsByProject, setLiveTransactionIdsByProject] = useState<
    Record<string, string>
  >({});

  const markLiveTransaction = useCallback((projectId: string, transactionId: string) => {
    setLiveTransactionIdsByProject((prev) =>
      prev[projectId] === transactionId ? prev : { ...prev, [projectId]: transactionId },
    );
  }, []);

  const clearLiveTransaction = useCallback((projectId: string) => {
    setLiveTransactionIdsByProject((prev) => {
      if (!(projectId in prev)) return prev;
      const next = { ...prev };
      delete next[projectId];
      return next;
    });
  }, []);

  const isLiveTransaction = useCallback(
    (projectId: string, transactionId: string) =>
      liveTransactionIdsByProject[projectId] === transactionId,
    [liveTransactionIdsByProject],
  );

  const bumpProjectDataVersion = useCallback((projectId: string) => {
    setDataVersionByProject((prev) => ({
      ...prev,
      [projectId]: (prev[projectId] ?? 0) + 1,
    }));
  }, []);

  const markProjectStale = useCallback(
    (projectId: string, options?: { external?: boolean }) => {
      const nextGen = (invalidationGenRef.current.get(projectId) ?? 0) + 1;
      invalidationGenRef.current.set(projectId, nextGen);
      if (!staleByProjectRef.current[projectId]) {
        staleByProjectRef.current = { ...staleByProjectRef.current, [projectId]: true };
      }
      setStaleByProject((prev) => (prev[projectId] ? prev : { ...prev, [projectId]: true }));
      // If a refresh is already in flight for this project when an external invalidation arrives
      // (even after switching to another tab), queue a trailing rerun so discarding the stale
      // response never strands the project without fresh data. Internal error-handling callers
      // leave `external` unset so failed refreshes never auto-retry themselves.
      if (options?.external && inFlightDashboardByProjectRef.current.has(projectId)) {
        pendingDashboardRefreshRef.current.add(projectId);
      }
    },
    [],
  );

  const clearProjectStale = useCallback((projectId: string) => {
    if (staleByProjectRef.current[projectId]) {
      const next = { ...staleByProjectRef.current };
      delete next[projectId];
      staleByProjectRef.current = next;
    }
    setStaleByProject((prev) => {
      if (!prev[projectId]) return prev;
      const next = { ...prev };
      delete next[projectId];
      return next;
    });
  }, []);

  const [errors, setErrors] = useState<StructuredErrorEntry[]>(initialState?.errors ?? []);
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  const [operations, setOperations] = useState<TrackedOperation[]>(
    initialState?.operations ?? [],
  );
  const operationsRef = useRef(operations);
  operationsRef.current = operations;

  const [logs, setLogs] = useState<DiagnosticLogSnapshot[]>(initialState?.logs ?? []);
  const [drawerOpen, setDrawerOpen] = useState<boolean>(initialState?.drawerOpen ?? false);
  const [diagnosticBundleCopied, setDiagnosticBundleCopied] = useState(false);
  const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const locale: Locale = settings.language ?? "en";
  const localeRef = useRef<Locale>(locale);
  localeRef.current = locale;
  const layout: UiLayout | null = settings.uiLayout ?? null;
  const themeMode: ThemeMode = settings.theme ?? "dark";

  const dashboard = activeProjectId ? (dashboardsByProject[activeProjectId] ?? null) : null;
  const dashboardLoading = activeProjectId
    ? Boolean(dashboardLoadingByProject[activeProjectId])
    : false;
  const dashboardStale = activeProjectId ? Boolean(staleByProject[activeProjectId]) : false;
  const branchTree = activeProjectId ? (branchTreesByProject[activeProjectId] ?? null) : null;
  const myTasks = useMemo(() => {
    if (!activeProjectId) return [];
    if (activeProjectId in myTasksByProject) {
      return myTasksByProject[activeProjectId];
    }
    if (
      initialState?.myTasks &&
      (!initialState.activeProjectId || initialState.activeProjectId === activeProjectId)
    ) {
      return initialState.myTasks;
    }
    return [];
  }, [activeProjectId, myTasksByProject, initialState?.myTasks, initialState?.activeProjectId]);
  const trackerCapabilities = useMemo(() => {
    if (!activeProjectId) return null;
    if (activeProjectId in trackerCapabilitiesByProject) {
      return trackerCapabilitiesByProject[activeProjectId];
    }
    if (
      initialState?.trackerCapabilities &&
      (!initialState.activeProjectId || initialState.activeProjectId === activeProjectId)
    ) {
      return initialState.trackerCapabilities;
    }
    return null;
  }, [
    activeProjectId,
    trackerCapabilitiesByProject,
    initialState?.trackerCapabilities,
    initialState?.activeProjectId,
  ]);
  const trackerConfigured = activeProjectId
    ? (trackerConfiguredByProject[activeProjectId] ?? Boolean(initialState?.trackerConfigured))
    : false;
  const trackerLoading = activeProjectId ? Boolean(trackerLoadingByProject[activeProjectId]) : false;
  const trackerError = activeProjectId ? (trackerErrorByProject[activeProjectId] ?? null) : null;
  const tasksVersion = activeProjectId ? (tasksVersionByProject[activeProjectId] ?? 0) : 0;
  const historyBranchTarget = activeProjectId
    ? (historyBranchTargetByProject[activeProjectId] ?? null)
    : null;
  const branchDiffTarget = activeProjectId
    ? (branchDiffTargetByProject[activeProjectId] ?? null)
    : null;
  const pendingBranchAction = activeProjectId
    ? (pendingBranchActionByProject[activeProjectId] ?? null)
    : null;
  const currentLfsState = activeProjectId ? lfsByProject[activeProjectId] : undefined;
  const lfsLocks = currentLfsState?.data ?? null;
  const lfsLocksLoading = currentLfsState?.loading ?? false;
  const lfsLocksError = currentLfsState?.error ?? null;
  const projectDataVersion = activeProjectId ? (dataVersionByProject[activeProjectId] ?? 0) : 0;
  const initialLocalChanges =
    initialState?.localChanges &&
    (!activeProjectId || initialState.localChanges.projectId === activeProjectId)
      ? initialState.localChanges
      : null;
  const initialFileDiffs = useMemo(
    () =>
      initialState?.initialFileDiffs &&
      (!initialState?.localChanges ||
        !activeProjectId ||
        initialState.localChanges.projectId === activeProjectId)
        ? initialState.initialFileDiffs
        : {},
    [activeProjectId, initialState?.initialFileDiffs, initialState?.localChanges],
  );
  const initialTransactionStatus =
    initialState?.transactionStatus &&
    (!activeProjectId || initialState.transactionStatus.projectId === activeProjectId)
      ? initialState.transactionStatus
      : null;

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  useEffect(() => {
    const effective = applyThemeToDocument(themeMode);
    setResolvedTheme(effective);
  }, [themeMode]);

  useEffect(() => {
    return () => {
      if (copiedTimerRef.current) {
        clearTimeout(copiedTimerRef.current);
      }
      if (cloneCancelRetryTimerRef.current) {
        clearTimeout(cloneCancelRetryTimerRef.current);
      }
      for (const timer of dashboardYieldTimersRef.current.values()) {
        clearTimeout(timer);
      }
      dashboardYieldTimersRef.current.clear();
    };
  }, []);

  const appendLog = useCallback(
    (level: DiagnosticLogSnapshot["level"], text: string, operationId: string | null = null) => {
      setLogs((prev) => [
        ...prev.slice(-199),
        {
          id: makeId("log"),
          timestamp: new Date().toISOString(),
          operationId,
          level,
          text: redactSecrets(text),
        },
      ]);
    },
    [],
  );

  const pushError = useCallback(
    (
      error: AppError,
      options?: {
        isFallback?: boolean;
        projectId?: string | null;
        transactionId?: string | null;
        retryHandler?: () => Promise<void> | void;
      },
    ) => {
      const originProjectId =
        options && "projectId" in options
          ? (options.projectId ?? null)
          : activeProjectIdRef.current;
      // Never infer transactionId from the currently cached dashboard: if an earlier operation's
      // error arrives after the dashboard advances to a newer transaction, falling back to the
      // cache would bind the old error to the newer transaction. Unscoped errors remain unscoped.
      const originTxId = options?.transactionId ?? null;

      const entry: StructuredErrorEntry = {
        id: makeId("err"),
        error,
        isFallback: options?.isFallback ?? false,
        createdAt: new Date().toISOString(),
        projectId: originProjectId,
        transactionId: originTxId,
        retryHandler: options?.retryHandler,
      };
      setErrors((prev) => [entry, ...prev.slice(0, 9)]);
      appendLog("error", `[${error.stage}] ${error.title}: ${error.message}`);
    },
    [appendLog],
  );

  const dismissError = useCallback((id: string) => {
    setErrors((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const applyOperationProgress = useCallback((event: OperationProgressEvent) => {
    const sanitizedMessage = event.message ? redactSecrets(event.message) : null;
    const sanitizedLog = event.logLine ? redactSecrets(event.logLine) : null;
    const sanitizedParams: Partial<Record<string, string>> = {};
    if (event.messageParams) {
      for (const [k, v] of Object.entries(event.messageParams)) {
        if (typeof v === "string") {
          sanitizedParams[k] = redactSecrets(v);
        }
      }
    }

    setOperations((prev) => {
      const existingIdx = prev.findIndex((op) => op.id === event.operationId);
      const existing = existingIdx >= 0 ? prev[existingIdx] : undefined;
      const isTerminal = event.status !== "RUNNING";
      const next: TrackedOperation = {
        id: event.operationId,
        projectId: event.projectId ?? existing?.projectId ?? null,
        title: redactSecrets(event.title),
        titleKey: event.titleKey ?? existing?.titleKey ?? null,
        stage: event.stage,
        phase: event.phase ? redactSecrets(event.phase) : null,
        phaseKey: event.phaseKey ?? null,
        percent: event.percent ?? null,
        message: sanitizedMessage,
        messageKey: event.messageKey ?? null,
        messageParams: sanitizedParams,
        status: event.status,
        cancellable: isTerminal ? false : event.cancellable,
        kind: event.stage.startsWith("clone") ? "clone" : (existing?.kind ?? "project"),
        updatedAt: event.timestamp,
        stopping: isTerminal ? false : (existing?.stopping ?? false),
      };
      if (existingIdx >= 0) {
        const updated = [...prev];
        updated[existingIdx] = next;
        return updated;
      }
      return [next, ...prev.slice(0, 19)];
    });

    if (sanitizedLog) {
      setLogs((prev) => [
        ...prev.slice(-199),
        {
          id: makeId("log"),
          timestamp: event.timestamp,
          operationId: event.operationId,
          level:
            event.status === "FAILED"
              ? "error"
              : event.status === "CANCELLED"
                ? "warn"
                : "info",
          text: sanitizedLog,
        },
      ]);
    }
  }, []);

  const executeSingleSettingsWrite = useCallback(
    async (
      updater: (current: AppSettings) => AppSettings,
      options?: { forceUnlock?: boolean },
    ): Promise<boolean> => {
      if (settingsLockedRef.current && !options?.forceUnlock) {
        return false;
      }
      const baseConfirmed = confirmedSettingsRef.current;
      const nextSettings = updater(baseConfirmed);
      if ((nextSettings.updateChannel ?? "stable") !== (baseConfirmed.updateChannel ?? "stable")) {
        setUpdateCheck(null);
      }
      settingsRef.current = nextSettings;
      setSettings(nextSettings);
      if (!isTauri()) {
        confirmedSettingsRef.current = nextSettings;
        return true;
      }
      try {
        const result = await commands.saveAppSettings(nextSettings);
        if (result.status === "error") {
          settingsRef.current = confirmedSettingsRef.current;
          setSettings(confirmedSettingsRef.current);
          const normalized = normalizeIpcError(
            result.error,
            "settings.save",
            "save_app_settings",
          );
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
          return false;
        }
        const confirmedSettings =
          result.data && typeof result.data === "object" ? result.data : nextSettings;
        confirmedSettingsRef.current = confirmedSettings;
        settingsRef.current = confirmedSettings;
        setSettings(confirmedSettings);
        return true;
      } catch (err: unknown) {
        settingsRef.current = confirmedSettingsRef.current;
        setSettings(confirmedSettingsRef.current);
        const normalized = normalizeIpcError(err, "settings.save", "save_app_settings");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return false;
      }
    },
    [pushError, setUpdateCheck],
  );

  const persistSettings = useCallback(
    (
      updater: (current: AppSettings) => AppSettings,
      options?: { forceUnlock?: boolean },
    ): Promise<boolean> => {
      if (!isTauri()) {
        if (settingsLockedRef.current && !options?.forceUnlock) {
          return Promise.resolve(false);
        }
        const baseConfirmed = confirmedSettingsRef.current;
        const nextSettings = updater(baseConfirmed);
        if ((nextSettings.updateChannel ?? "stable") !== (baseConfirmed.updateChannel ?? "stable")) {
          setUpdateCheck(null);
        }
        confirmedSettingsRef.current = nextSettings;
        settingsRef.current = nextSettings;
        setSettings(nextSettings);
        return Promise.resolve(true);
      }

      if (settingsWriteInFlightRef.current) {
        return new Promise<boolean>((resolve) => {
          pendingSettingsQueueRef.current.push({ updater, options, resolve });
        });
      }

      settingsWriteInFlightRef.current = true;
      // Execute the first write synchronously up to its first await so idle UI updates apply immediately.
      const firstPromise = executeSingleSettingsWrite(updater, options);
      void firstPromise.finally(() => {
        const drainNext = async () => {
          while (pendingSettingsQueueRef.current.length > 0) {
            const nextItem = pendingSettingsQueueRef.current.shift()!;
            const ok = await executeSingleSettingsWrite(nextItem.updater, nextItem.options);
            nextItem.resolve(ok);
          }
          settingsWriteInFlightRef.current = false;
        };
        void drainNext();
      });
      return firstPromise;
    },
    [executeSingleSettingsWrite, setUpdateCheck],
  );

  const loadSettingsFromBackend = useCallback(async (): Promise<boolean> => {
    if (!isTauri()) {
      return true;
    }
    try {
      const settingsRes = await commands.getAppSettings();
      if (settingsRes.status === "ok") {
        const merged: AppSettings = {
          ...settingsRes.data,
          language:
            initialState?.locale ??
            settingsRes.data.language ??
            settingsRef.current.language ??
            "en",
          ...initialState?.settings,
        };
        confirmedSettingsRef.current = merged;
        settingsRef.current = merged;
        setSettings(merged);
        setSettingsLoadError(null);
        setSettingsLocked(false);
        settingsLockedRef.current = false;
        return true;
      }
      const normalized = normalizeIpcError(
        settingsRes.error,
        "settings.load",
        "get_app_settings",
      );
      setSettingsLoadError(normalized.error);
      setSettingsLocked(true);
      settingsLockedRef.current = true;
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      return false;
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.load", "get_app_settings");
      setSettingsLoadError(normalized.error);
      setSettingsLocked(true);
      settingsLockedRef.current = true;
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      return false;
    }
  }, [initialState?.locale, initialState?.settings, pushError]);

  const loadProjectsFromBackend = useCallback(
    async (selectProjectId?: string): Promise<boolean> => {
      if (!isTauri()) {
        if (selectProjectId) {
          activeProjectIdRef.current = selectProjectId;
          setActiveProjectId(selectProjectId);
        }
        return true;
      }
      try {
        const projectsRes = await commands.listProjects();
        if (projectsRes.status === "ok") {
          const loadedProjects = projectsRes.data.projects ?? [];
          setProjects(loadedProjects);
          setProjectsLoadError(null);
          if (selectProjectId && loadedProjects.some((p) => p.id === selectProjectId)) {
            activeProjectIdRef.current = selectProjectId;
            setActiveProjectId(selectProjectId);
          } else {
            setActiveProjectId((curr) => {
              const next =
                curr && loadedProjects.some((p) => p.id === curr)
                  ? curr
                  : (loadedProjects[0]?.id ?? null);
              activeProjectIdRef.current = next;
              return next;
            });
          }
          return true;
        }
        const normalized = normalizeIpcError(projectsRes.error, "projects.load", "list_projects");
        setProjectsLoadError(normalized.error);
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: null,
          retryHandler: () => {
            void loadProjectsFromBackend(selectProjectId);
          },
        });
        return false;
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "projects.load", "list_projects");
        setProjectsLoadError(normalized.error);
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: null,
          retryHandler: () => {
            void loadProjectsFromBackend(selectProjectId);
          },
        });
        return false;
      }
    },
    [pushError],
  );

  const retryLoadSettings = useCallback(async () => {
    await loadSettingsFromBackend();
  }, [loadSettingsFromBackend]);

  const resetSettingsToDefaults = useCallback(async () => {
    setSettingsLoadError(null);
    setSettingsLocked(false);
    settingsLockedRef.current = false;
    await persistSettings(
      () => ({
        ...DEFAULT_APP_SETTINGS,
        language: localeRef.current,
      }),
      { forceUnlock: true },
    );
  }, [persistSettings]);

  const retryLoadProjects = useCallback(async () => {
    await loadProjectsFromBackend();
  }, [loadProjectsFromBackend]);

  const reloadProjects = useCallback(
    async (selectProjectId?: string) => {
      return loadProjectsFromBackend(selectProjectId);
    },
    [loadProjectsFromBackend],
  );

  const updateSettings = useCallback(
    async (updater: (current: AppSettings) => AppSettings): Promise<boolean> => {
      return persistSettings(updater);
    },
    [persistSettings],
  );

  const setLayout = useCallback(
    async (nextLayout: UiLayout | null) => {
      await persistSettings((curr) => ({ ...curr, uiLayout: nextLayout }));
    },
    [persistSettings],
  );

  const setThemeMode = useCallback(
    async (nextTheme: ThemeMode) => {
      await persistSettings((curr) => ({ ...curr, theme: nextTheme }));
    },
    [persistSettings],
  );

  const setLocale = useCallback(
    async (nextLocale: Locale) => {
      await persistSettings((curr) => ({ ...curr, language: nextLocale }));
    },
    [persistSettings],
  );

  const openSettingsTab = useCallback((tab: string) => {
    setSettingsSection(tab);
    setActiveView("settings");
  }, []);

  // Initial bootstrap: app info, settings, projects registry, and silent non-blocking update check
  useEffect(() => {
    let active = true;

    async function bootstrap() {
      const infoResult = await loadAppInfo();
      if (!active) return;

      setAppInfo(infoResult.isDesktopRuntime ? infoResult.info : (initialState?.appInfo ?? infoResult.info));
      setIsDesktopRuntime(infoResult.isDesktopRuntime);

      if (infoResult.error) {
        pushError(infoResult.error, { isFallback: infoResult.isFallbackError, projectId: null });
      }

      if (infoResult.isDesktopRuntime) {
        await Promise.all([loadSettingsFromBackend(), loadProjectsFromBackend()]);
      }

      if (active) {
        setLoading(false);
      }

      // Silent non-blocking update check on desktop startup (offline/network errors are ignored).
      // Invalidated immediately if the user switches channels or triggers any manual updater action.
      if (active && infoResult.isDesktopRuntime && initialState?.updateCheck === undefined) {
        const startupGen = ++updateCheckGenRef.current;
        void (async () => {
          try {
            const res = await commands.checkForUpdates(null);
            if (
              active &&
              updateCheckGenRef.current === startupGen &&
              res.status === "ok" &&
              res.data &&
              typeof res.data === "object" &&
              typeof res.data.updateAvailable === "boolean" &&
              res.data.channel === (settingsRef.current.updateChannel ?? "stable")
            ) {
              setUpdateCheckState(res.data);
            }
          } catch {
            // Silently ignore offline/network errors on startup.
          }
        })();
      }
    }

    void bootstrap();
    return () => {
      active = false;
    };
    // Run once on mount; initialState overrides are intended for initial boot.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const refreshLfsLocks = useCallback(async (targetProjectId?: string) => {
    const projectId = targetProjectId ?? activeProjectIdRef.current;
    if (!projectId || !isTauri()) {
      return;
    }

    const seq = (lfsReqSeqRef.current.get(projectId) ?? 0) + 1;
    lfsReqSeqRef.current.set(projectId, seq);

    setLfsByProject((prev) => ({
      ...prev,
      [projectId]: {
        data: prev[projectId]?.data ?? null,
        loading: true,
        error: prev[projectId]?.error ?? null,
      },
    }));

    try {
      const res = await commands.listLfsLocks({
        projectId,
        verify: true,
      });
      if (lfsReqSeqRef.current.get(projectId) !== seq) {
        return;
      }
      if (res.status === "ok") {
        setLfsByProject((prev) => ({
          ...prev,
          [projectId]: {
            data: res.data,
            loading: false,
            error: null,
          },
        }));
      } else {
        const normalized = normalizeIpcError(res.error, "lfs.locks.list", "list_lfs_locks");
        setLfsByProject((prev) => ({
          ...prev,
          [projectId]: {
            data: prev[projectId]?.data ?? null,
            loading: false,
            error: normalized.error,
          },
        }));
      }
    } catch (err: unknown) {
      if (lfsReqSeqRef.current.get(projectId) !== seq) {
        return;
      }
      const normalized = normalizeIpcError(err, "lfs.locks.list", "list_lfs_locks");
      setLfsByProject((prev) => ({
        ...prev,
        [projectId]: {
          data: prev[projectId]?.data ?? null,
          loading: false,
          error: normalized.error,
        },
      }));
    }
  }, []);

  const PASSIVE_TRACKER_REFRESH_COOLDOWN_MS = 60_000;

  const refreshTasks = useCallback(
    async (targetProjectId?: string, options?: { force?: boolean }) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId || !isTauri()) {
        return;
      }

      const force = Boolean(options?.force);

      // Coalesce overlapping refreshes for the same project so file edits / remote polls never
      // pile up background tracker requests that could contend with Git mutations.
      if (!force) {
        const existingPromise = inFlightTasksByProjectRef.current.get(projectId);
        if (existingPromise) {
          return existingPromise;
        }
        const lastFetchedAt = lastTasksFetchedAtRef.current.get(projectId);
        if (
          lastFetchedAt !== undefined &&
          Date.now() - lastFetchedAt < PASSIVE_TRACKER_REFRESH_COOLDOWN_MS
        ) {
          return;
        }
      }

      const seq = (tasksReqSeqRef.current.get(projectId) ?? 0) + 1;
      tasksReqSeqRef.current.set(projectId, seq);
      setTrackerLoadingByProject((prev) => ({ ...prev, [projectId]: true }));

      let runPromise: Promise<void> | null = null;
      runPromise = (async () => {
        try {
          const res = await commands.fetchTrackerTasks(projectId);
          if (tasksReqSeqRef.current.get(projectId) !== seq) {
            return;
          }
          if (res.status === "ok") {
            lastTasksFetchedAtRef.current.set(projectId, Date.now());
            // Guard against unmocked `null` responses in unit tests that do not mock fetch_tracker_tasks.
            if (res.data && typeof res.data === "object" && Array.isArray(res.data.tasks)) {
              setTrackerConfiguredByProject((prev) => ({
                ...prev,
                [projectId]: res.data.configured,
              }));
              setTrackerCapabilitiesByProject((prev) => ({
                ...prev,
                [projectId]: res.data.configured ? res.data.capabilities : null,
              }));
              setMyTasksByProject((prev) => ({
                ...prev,
                [projectId]: res.data.tasks.map((item) => ({
                  key: item.key,
                  title: item.title ?? null,
                  taskType: item.taskType ?? null,
                  branchHint: item.branchHint ?? null,
                  statusLabel: item.statusLabel,
                  statusCategory: item.statusCategory ?? "custom",
                  priority: item.priority ?? null,
                  url: item.url ?? null,
                })),
              }));
              setTrackerErrorByProject((prev) => ({ ...prev, [projectId]: null }));
              setTasksVersionByProject((prev) => ({
                ...prev,
                [projectId]: (prev[projectId] ?? 0) + 1,
              }));
            }
          } else {
            lastTasksFetchedAtRef.current.set(projectId, Date.now());
            const normalized = normalizeIpcError(
              res.error,
              "tracker.fetch_tasks",
              "fetch_tracker_tasks",
            );
            setTrackerConfiguredByProject((prev) => ({ ...prev, [projectId]: true }));
            setTrackerErrorByProject((prev) => ({ ...prev, [projectId]: normalized.error }));
          }
        } catch (err: unknown) {
          if (tasksReqSeqRef.current.get(projectId) !== seq) {
            return;
          }
          lastTasksFetchedAtRef.current.set(projectId, Date.now());
          const normalized = normalizeIpcError(err, "tracker.fetch_tasks", "fetch_tracker_tasks");
          setTrackerErrorByProject((prev) => ({ ...prev, [projectId]: normalized.error }));
        } finally {
          if (runPromise && inFlightTasksByProjectRef.current.get(projectId) === runPromise) {
            inFlightTasksByProjectRef.current.delete(projectId);
          }
          if (tasksReqSeqRef.current.get(projectId) === seq) {
            setTrackerLoadingByProject((prev) => ({ ...prev, [projectId]: false }));
          }
        }
      })();

      inFlightTasksByProjectRef.current.set(projectId, runPromise);
      return runPromise;
    },
    [],
  );

  const refreshDashboard = useCallback(
    async (targetProjectId?: string, options?: { coalesce?: boolean }) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId || !isTauri()) {
        return;
      }

      // Coalesce overlapping dashboard refreshes per projectId: at most 1 in-flight refresh plus
      // at most 1 queued trailing rerun if requested/invalidated during flight.
      const existingPromise = inFlightDashboardByProjectRef.current.get(projectId);
      if (existingPromise) {
        if (!options?.coalesce) pendingDashboardRefreshRef.current.add(projectId);
        return existingPromise;
      }

      const pendingYieldTimer = dashboardYieldTimersRef.current.get(projectId);
      if (pendingYieldTimer) {
        clearTimeout(pendingYieldTimer);
        dashboardYieldTimersRef.current.delete(projectId);
      }

      const seq = (dashboardReqSeqRef.current.get(projectId) ?? 0) + 1;
      dashboardReqSeqRef.current.set(projectId, seq);

      setDashboardLoadingByProject((prev) => ({ ...prev, [projectId]: true }));

      const runSinglePass = async (): Promise<void> => {
        const startGen = invalidationGenRef.current.get(projectId) ?? 0;
        inFlightDashboardGenRef.current.set(projectId, startGen);

        try {
          // Wait for BOTH IPC calls to settle before releasing the slot or starting any trailing
          // rerun so an early rejection on one call can never overlap with a still-pending sibling.
          const [dashSettled, branchSettled] = await Promise.allSettled([
            commands.getProjectDashboard(projectId),
            commands.listBranchTree(projectId),
          ]);

          // Discard stale responses/errors if this project was removed/superseded OR invalidated
          // while in flight.
          const invalidatedDuringFlight =
            (invalidationGenRef.current.get(projectId) ?? 0) !== startGen;
          if (dashboardReqSeqRef.current.get(projectId) !== seq || invalidatedDuringFlight) {
            return;
          }

          const branchRes = branchSettled.status === "fulfilled"
            ? branchSettled.value
            : { status: "error" as const, error: branchSettled.reason as unknown };
          if (branchRes.status === "ok") {
            setBranchTreesByProject((prev) => ({ ...prev, [projectId]: branchRes.data }));
          }

          if (dashSettled.status === "rejected") {
            throw dashSettled.reason;
          }
          const dashRes = dashSettled.value;

          if (dashRes.status === "ok") {
            setDashboardsByProject((prev) => ({ ...prev, [projectId]: dashRes.data }));
            const activeTxId = dashRes.data.activeTransaction?.id ?? null;
            setLiveTransactionIdsByProject((prev) => {
              const existing = prev[projectId];
              if (!existing || existing === activeTxId) return prev;
              const next = { ...prev };
              delete next[projectId];
              return next;
            });
            clearProjectStale(projectId);
            bumpProjectDataVersion(projectId);
            if (dashRes.data.lfsLocksEnabled) {
              void refreshLfsLocks(projectId);
            } else {
              setLfsByProject((prev) => ({
                ...prev,
                [projectId]: { data: null, loading: false, error: null },
              }));
            }
            void refreshTasks(projectId);
          } else {
            markProjectStale(projectId);
            const normalized = normalizeIpcError(
              dashRes.error,
              "dashboard.load",
              "get_project_dashboard",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId,
              retryHandler: () => refreshDashboard(projectId),
            });
          }

          if (dashRes.status === "ok" && branchRes.status === "error") {
            const normalized = normalizeIpcError(branchRes.error, "branch.list", "list_branch_tree");
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId,
              retryHandler: () => refreshDashboard(projectId),
            });
          }
        } catch (err: unknown) {
          const invalidatedDuringFlight =
            (invalidationGenRef.current.get(projectId) ?? 0) !== startGen;
          if (dashboardReqSeqRef.current.get(projectId) !== seq || invalidatedDuringFlight) {
            return;
          }
          markProjectStale(projectId);
          const normalized = normalizeIpcError(err, "dashboard.load", "get_project_dashboard");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            retryHandler: () => refreshDashboard(projectId),
          });
        }
      };

      const MAX_TRAILING_RERUNS = 8;
      let shouldYieldAndContinue = false;
      let runPromise: Promise<void> | null = null;
      runPromise = (async () => {
        try {
          let trailingReruns = 0;
          while (true) {
            pendingDashboardRefreshRef.current.delete(projectId);
            await runSinglePass();

            if (dashboardReqSeqRef.current.get(projectId) !== seq) {
              pendingDashboardRefreshRef.current.delete(projectId);
              break;
            }
            if (!pendingDashboardRefreshRef.current.has(projectId)) {
              break;
            }
            trailingReruns += 1;
            if (trailingReruns > MAX_TRAILING_RERUNS) {
              // Yield after the per-cycle cap while preserving `pendingDashboardRefreshRef`
              // so a final invalidation during the last allowed pass still runs a fresh refresh.
              shouldYieldAndContinue = true;
              break;
            }
          }
        } finally {
          if (runPromise && inFlightDashboardByProjectRef.current.get(projectId) === runPromise) {
            inFlightDashboardByProjectRef.current.delete(projectId);
            inFlightDashboardGenRef.current.delete(projectId);
          }
          if (dashboardReqSeqRef.current.get(projectId) === seq) {
            if (shouldYieldAndContinue && pendingDashboardRefreshRef.current.has(projectId)) {
              const existingTimer = dashboardYieldTimersRef.current.get(projectId);
              if (existingTimer) {
                clearTimeout(existingTimer);
              }
              const timer = setTimeout(() => {
                dashboardYieldTimersRef.current.delete(projectId);
                if (
                  dashboardReqSeqRef.current.get(projectId) === seq &&
                  pendingDashboardRefreshRef.current.has(projectId)
                ) {
                  void refreshDashboard(projectId);
                }
              }, 0);
              dashboardYieldTimersRef.current.set(projectId, timer);
            } else {
              setDashboardLoadingByProject((prev) => ({ ...prev, [projectId]: false }));
            }
          }
        }
      })();

      inFlightDashboardByProjectRef.current.set(projectId, runPromise);
      return runPromise;
    },
    [
      bumpProjectDataVersion,
      clearProjectStale,
      markProjectStale,
      pushError,
      refreshLfsLocks,
      refreshTasks,
    ],
  );

  const clearCloneCancelRetry = useCallback(() => {
    if (cloneCancelRetryTimerRef.current) {
      clearTimeout(cloneCancelRetryTimerRef.current);
      cloneCancelRetryTimerRef.current = null;
    }
  }, []);

  const dispatchCloneCancel = useCallback(
    async (cloneId: string, attempt: number = 0) => {
      const current = activeCloneSessionRef.current;
      if (!current || current.cloneId !== cloneId || current.status !== "running") {
        clearCloneCancelRetry();
        return;
      }
      if (cloneCancelInFlightIdRef.current === cloneId) {
        return;
      }
      const startedBeforeRegistration = !current.backendRegistered;
      cloneCancelInFlightIdRef.current = cloneId;
      let retryImmediately = false;
      let scheduleRetryDelayMs: number | null = null;
      try {
        const res = await commands.cancelClone(cloneId);
        const latest = activeCloneSessionRef.current;
        if (!latest || latest.cloneId !== cloneId || latest.status !== "running") {
          clearCloneCancelRetry();
          return;
        }
        if (res.status === "error") {
          clearCloneCancelRetry();
          updateActiveCloneSession((prev) =>
            prev && prev.cloneId === cloneId ? { ...prev, cancelRequested: false } : prev,
          );
          setOperations((prev) =>
            prev.map((op) => (op.id === cloneId ? { ...op, stopping: false } : op)),
          );
          const normalized = normalizeIpcError(res.error, "clone.cancel", "cancel_clone");
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
          return;
        }
        if (res.data.cancelled) {
          clearCloneCancelRetry();
          appendLog("warn", `Stop requested for clone '${cloneId}'.`, cloneId);
          return;
        }
        // Backend returned `cancelled: false`.
        // If this cancel call started BEFORE backend registered the clone ID (or backend still has
        // not registered it), NEVER drop the cancel request:
        // - If the first CloneProgressEvent arrived while this pre-registration call was in flight,
        //   immediately re-dispatch a fresh post-registration cancel attempt once we clear in-flight.
        // - Otherwise keep retrying with bounded backoff until registration or a terminal result.
        if (latest.cancelRequested && (!latest.backendRegistered || startedBeforeRegistration)) {
          clearCloneCancelRetry();
          if (latest.backendRegistered) {
            retryImmediately = true;
          } else {
            scheduleRetryDelayMs = attempt < 4 ? 50 : attempt < 10 ? 100 : 250;
          }
          return;
        }
        // Backend was already registered BEFORE this call started and still refused cancellation
        // (e.g., passed into non-cancellable finalize).
        clearCloneCancelRetry();
        updateActiveCloneSession((prev) =>
          prev && prev.cloneId === cloneId && prev.status === "running"
            ? { ...prev, cancelRequested: false }
            : prev,
        );
        setOperations((prev) =>
          prev.map((op) =>
            op.id === cloneId && op.status === "RUNNING"
              ? { ...op, stopping: false, cancellable: false }
              : op,
          ),
        );
      } catch (err: unknown) {
        clearCloneCancelRetry();
        updateActiveCloneSession((prev) =>
          prev && prev.cloneId === cloneId ? { ...prev, cancelRequested: false } : prev,
        );
        setOperations((prev) =>
          prev.map((op) => (op.id === cloneId ? { ...op, stopping: false } : op)),
        );
        const normalized = normalizeIpcError(err, "clone.cancel", "cancel_clone");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      } finally {
        if (cloneCancelInFlightIdRef.current === cloneId) {
          cloneCancelInFlightIdRef.current = null;
        }
        if (retryImmediately) {
          void dispatchCloneCancel(cloneId, 0);
        } else if (scheduleRetryDelayMs !== null) {
          cloneCancelRetryTimerRef.current = setTimeout(() => {
            cloneCancelRetryTimerRef.current = null;
            void dispatchCloneCancel(cloneId, attempt + 1);
          }, scheduleRetryDelayMs);
        }
      }
    },
    [appendLog, clearCloneCancelRetry, pushError, updateActiveCloneSession],
  );

  const cancelActiveClone = useCallback(async () => {
    const session = activeCloneSessionRef.current;
    if (!session || session.status !== "running" || session.cancelRequested) {
      return;
    }
    const cloneId = session.cloneId;
    updateActiveCloneSession((prev) =>
      prev && prev.cloneId === cloneId ? { ...prev, cancelRequested: true } : prev,
    );
    setOperations((prev) =>
      prev.map((op) => (op.id === cloneId ? { ...op, stopping: true } : op)),
    );

    if (!isTauri()) {
      updateActiveCloneSession((prev) =>
        prev && prev.cloneId === cloneId
          ? { ...prev, status: "cancelled", stage: "CANCELLED", cancelRequested: false }
          : prev,
      );
      applyOperationProgress({
        operationId: cloneId,
        projectId: null,
        title: "Clone Repository",
        titleKey: "op.clone",
        stage: "clone.cancelled",
        phase: "Cancelled",
        phaseKey: "phase.cancelled",
        percent: null,
        message: "Clone cancelled.",
        messageKey: null,
        messageParams: {},
        logLine: "Clone cancelled.",
        cancellable: false,
        status: "CANCELLED",
        timestamp: new Date().toISOString(),
      });
      return;
    }

    await dispatchCloneCancel(cloneId, 0);
  }, [applyOperationProgress, dispatchCloneCancel, updateActiveCloneSession]);

  const startClone = useCallback(
    async (requestWithoutId: Omit<CloneRepositoryRequest, "cloneId">) => {
      clearCloneCancelRetry();
      cloneCancelInFlightIdRef.current = null;
      const cloneId = makeId("clone");
      const fullRequest: CloneRepositoryRequest = {
        ...requestWithoutId,
        cloneId,
      };
      const initialSession: ActiveCloneSession = {
        cloneId,
        request: fullRequest,
        status: "running",
        stage: "PREPARING",
        backendRegistered: false,
        cancelRequested: false,
        progress: null,
        message: null,
        liveLogs: [],
        result: null,
        error: null,
      };
      updateActiveCloneSession(() => initialSession);

      applyOperationProgress({
        operationId: cloneId,
        projectId: null,
        title: "Clone Repository",
        titleKey: "op.clone",
        stage: "clone.preparing",
        phase: "Preparing",
        phaseKey: "phase.preparing",
        percent: null,
        message: `Cloning ${redactSecrets(fullRequest.url)}...`,
        messageKey: null,
        messageParams: {},
        logLine: `Starting clone into ${fullRequest.destinationDir}`,
        cancellable: true,
        status: "RUNNING",
        timestamp: new Date().toISOString(),
      });

      if (!isTauri()) {
        const previewResult: CloneRepositoryResult = {
          cloneId,
          repoPath: fullRequest.destinationDir,
          branch: fullRequest.branch ?? "main",
          headOid: "1111111111111111111111111111111111111111",
          detectedProject: fullRequest.adapterId
            ? {
                adapterId: fullRequest.adapterId,
                projectName: fullRequest.destinationDir.split(/[\\/]/).pop() || "Repository",
                projectRoot: fullRequest.destinationDir,
                projectFile: fullRequest.projectFile ?? null,
                engineAssociation: null,
                metadata: {},
              }
            : null,
          registeredProjectId: fullRequest.registerProject ? "proj-cloned-preview" : null,
          progressEventsCount: 1,
        };
        updateActiveCloneSession((prev) =>
          prev && prev.cloneId === cloneId
            ? {
                ...prev,
                status: "completed",
                stage: "COMPLETED",
                backendRegistered: true,
                cancelRequested: false,
                result: previewResult,
              }
            : prev,
        );
        applyOperationProgress({
          operationId: cloneId,
          projectId: null,
          title: "Clone Repository",
          titleKey: "op.clone",
          stage: "clone.completed",
          phase: "Completed",
          phaseKey: "phase.completed",
          percent: 100,
          message: "Repository cloned.",
          messageKey: null,
          messageParams: {},
          logLine: "Browser preview clone completed.",
          cancellable: false,
          status: "COMPLETED",
          timestamp: new Date().toISOString(),
        });
        return;
      }

      try {
        const res = await commands.cloneRepository(fullRequest);
        clearCloneCancelRetry();
        if (activeCloneSessionRef.current?.cloneId !== cloneId) {
          return;
        }
        if (res.status === "ok") {
          updateActiveCloneSession((prev) =>
            prev && prev.cloneId === cloneId
              ? {
                  ...prev,
                  status: "completed",
                  stage: "COMPLETED",
                  backendRegistered: true,
                  cancelRequested: false,
                  result: res.data,
                  error: null,
                }
              : prev,
          );
          const currentOp = operationsRef.current.find((o) => o.id === cloneId);
          if (!currentOp || currentOp.status === "RUNNING") {
            applyOperationProgress({
              operationId: cloneId,
              projectId: null,
              title: "Clone Repository",
              titleKey: "op.clone",
              stage: "clone.completed",
              phase: "Completed",
              phaseKey: "phase.completed",
              percent: 100,
              message: "Repository cloned successfully.",
              messageKey: null,
              messageParams: {},
              logLine: null,
              cancellable: false,
              status: "COMPLETED",
              timestamp: new Date().toISOString(),
            });
          }
          if (res.data.registeredProjectId) {
            await loadProjectsFromBackend(res.data.registeredProjectId);
          }
        } else {
          const normalized = normalizeIpcError(res.error, "clone.execute", "clone_repository");
          const isCancelled = normalized.error.category === "CANCELLED";
          updateActiveCloneSession((prev) =>
            prev && prev.cloneId === cloneId
              ? {
                  ...prev,
                  status: isCancelled ? "cancelled" : "failed",
                  stage: isCancelled ? "CANCELLED" : "FAILED",
                  cancelRequested: false,
                  error: isCancelled ? null : normalized.error,
                }
              : prev,
          );
          const currentOp = operationsRef.current.find((o) => o.id === cloneId);
          if (!currentOp || currentOp.status === "RUNNING") {
            applyOperationProgress({
              operationId: cloneId,
              projectId: null,
              title: "Clone Repository",
              titleKey: "op.clone",
              stage: normalized.error.stage,
              phase: isCancelled ? "Cancelled" : "Failed",
              phaseKey: isCancelled ? "phase.cancelled" : "phase.failed",
              percent: null,
              message: normalized.error.message,
              messageKey: null,
              messageParams: {},
              logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
              cancellable: false,
              status: isCancelled ? "CANCELLED" : "FAILED",
              timestamp: new Date().toISOString(),
            });
          }
          if (!isCancelled) {
            pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
          }
        }
      } catch (err: unknown) {
        clearCloneCancelRetry();
        if (activeCloneSessionRef.current?.cloneId !== cloneId) {
          return;
        }
        const normalized = normalizeIpcError(err, "clone.execute", "clone_repository");
        const isCancelled = normalized.error.category === "CANCELLED";
        updateActiveCloneSession((prev) =>
          prev && prev.cloneId === cloneId
            ? {
                ...prev,
                status: isCancelled ? "cancelled" : "failed",
                stage: isCancelled ? "CANCELLED" : "FAILED",
                cancelRequested: false,
                error: isCancelled ? null : normalized.error,
              }
            : prev,
        );
        const currentOp = operationsRef.current.find((o) => o.id === cloneId);
        if (!currentOp || currentOp.status === "RUNNING") {
          applyOperationProgress({
            operationId: cloneId,
            projectId: null,
            title: "Clone Repository",
            titleKey: "op.clone",
            stage: normalized.error.stage,
            phase: isCancelled ? "Cancelled" : "Failed",
            phaseKey: isCancelled ? "phase.cancelled" : "phase.failed",
            percent: null,
            message: normalized.error.message,
            messageKey: null,
            messageParams: {},
            logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
            cancellable: false,
            status: isCancelled ? "CANCELLED" : "FAILED",
            timestamp: new Date().toISOString(),
          });
        }
        if (!isCancelled) {
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        }
      }
    },
    [
      applyOperationProgress,
      clearCloneCancelRetry,
      loadProjectsFromBackend,
      pushError,
      updateActiveCloneSession,
    ],
  );

  const resetActiveClone = useCallback(() => {
    if (activeCloneSessionRef.current?.status === "running") {
      return;
    }
    clearCloneCancelRetry();
    updateActiveCloneSession(() => null);
  }, [clearCloneCancelRetry, updateActiveCloneSession]);

  // Subscribe to backend OperationProgressEvent, CloneProgressEvent, and live ProjectUpdateEvent streams.
  useEffect(() => {
    if (!isTauri()) {
      return;
    }

    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const register = (promise: Promise<() => void>) => {
      void promise
        .then((unlisten) => {
          if (disposed) {
            unlisten();
          } else {
            unlisteners.push(unlisten);
          }
        })
        .catch(() => {
          // Ignore in non-event-capable test mocks.
        });
    };

    register(
      events.operationProgressEvent.listen((ev) => {
        if (!disposed) {
          applyOperationProgress(ev.payload);
        }
      }),
    );

    register(
      events.cloneProgressEvent.listen((ev) => {
        if (disposed) return;
        const payload = ev.payload;
        const isTerminal =
          payload.stage === "COMPLETED" ||
          payload.stage === "CANCELLED" ||
          payload.stage === "FAILED";

        applyOperationProgress({
          operationId: payload.cloneId,
          projectId: null,
          title: "Clone Repository",
          titleKey: "op.clone",
          stage: `clone.${payload.stage.toLowerCase()}`,
          phase: payload.progress?.phase ?? payload.stage,
          phaseKey: mapCloneStageToPhaseKey(payload.stage),
          percent: payload.progress?.percent ?? null,
          message: payload.message ?? payload.progress?.raw ?? null,
          messageKey: null,
          messageParams: {},
          logLine: payload.progress?.raw ?? payload.message ?? null,
          cancellable: !isTerminal,
          status: mapCloneStageToStatus(payload.stage),
          timestamp: new Date().toISOString(),
        });

        const currentSession = activeCloneSessionRef.current;
        if (currentSession && currentSession.cloneId === payload.cloneId) {
          const nextMsg = payload.message ?? payload.progress?.raw ?? null;
          const cleanMsg = nextMsg ? redactSecrets(nextMsg) : null;
          const nextStatus: CloneDownloadStatus =
            payload.stage === "COMPLETED"
              ? "completed"
              : payload.stage === "CANCELLED"
                ? "cancelled"
                : payload.stage === "FAILED"
                  ? "failed"
                  : currentSession.status;

          updateActiveCloneSession((prev) => {
            if (!prev || prev.cloneId !== payload.cloneId) return prev;
            return {
              ...prev,
              backendRegistered: true,
              stage: payload.stage,
              status: nextStatus,
              cancelRequested: isTerminal ? false : prev.cancelRequested,
              progress: payload.progress ?? prev.progress,
              message: cleanMsg ?? prev.message,
              liveLogs: cleanMsg ? [...prev.liveLogs.slice(-99), cleanMsg] : prev.liveLogs,
            };
          });

          // If user clicked Cancel before backend finished registering cloneId, immediately re-dispatch cancel now!
          if (!isTerminal && currentSession.cancelRequested && !currentSession.backendRegistered) {
            void dispatchCloneCancel(payload.cloneId, 0);
          }
          if (isTerminal) {
            clearCloneCancelRetry();
          }
        }
      }),
    );

    register(
      events.projectUpdateEvent.listen((ev) => {
        if (disposed) return;
        const currentPid = activeProjectIdRef.current;
        const eventPid = ev.payload.projectId ?? null;

        if (eventPid === null) {
          // Global plugin status update: mark all cached and in-flight projects stale until refreshed.
          const affected = new Set<string>([
            ...Object.keys(dashboardsByProjectRef.current),
            ...dashboardReqSeqRef.current.keys(),
          ]);
          for (const pid of affected) {
            markProjectStale(pid, { external: true });
          }
          if (currentPid) {
            if (!affected.has(currentPid)) {
              markProjectStale(currentPid, { external: true });
            }
            void refreshDashboard(currentPid);
          }
          return;
        }

        markProjectStale(eventPid, { external: true });
        if (eventPid === currentPid) {
          void refreshDashboard(currentPid);
        }
      }),
    );

    register(
      events.mcpUiRequestEvent.listen((ev) => {
        if (disposed) return;
        setMcpUiQueue((prev) =>
          prev.some((item) => item.requestId === ev.payload.requestId)
            ? prev
            : [...prev, ev.payload],
        );
      }),
    );

    register(
      events.mcpUiCancelledEvent.listen((ev) => {
        if (disposed) return;
        if (mcpPartialCommitRef.current?.requestId === ev.payload.requestId) {
          setMcpPartialCommit(null);
        }
        setMcpUiQueue((prev) => prev.filter((item) => item.requestId !== ev.payload.requestId));
      }),
    );

    // Hydrate any pending MCP UI requests that arrived before the frontend mounted.
    void commands
      .listPendingMcpUiRequests()
      .then((res) => {
        if (disposed || res.status !== "ok" || res.data.length === 0) return;
        setMcpUiQueue((prev) => {
          const existing = new Set(prev.map((item) => item.requestId));
          const additions = res.data.filter((item) => !existing.has(item.requestId));
          return additions.length > 0 ? [...prev, ...additions] : prev;
        });
      })
      .catch(() => {
        // Non-fatal in mock/non-MCP test harnesses.
      });

    return () => {
      disposed = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [
    applyOperationProgress,
    clearCloneCancelRetry,
    dispatchCloneCancel,
    markProjectStale,
    refreshDashboard,
    updateActiveCloneSession,
  ]);

  // Automatically load dashboard for newly selected project when uncached OR marked stale.
  useEffect(() => {
    if (!activeProjectId || !isTauri()) {
      return;
    }
    const isStale = Boolean(staleByProjectRef.current[activeProjectId]);
    if (dashboardsByProjectRef.current[activeProjectId] && !isStale) {
      return;
    }
    if (
      inFlightDashboardByProjectRef.current.has(activeProjectId) &&
      inFlightDashboardGenRef.current.get(activeProjectId) ===
        (invalidationGenRef.current.get(activeProjectId) ?? 0)
    ) {
      return;
    }
    void refreshDashboard(activeProjectId);
  }, [activeProjectId, refreshDashboard]);

  const selectProject = useCallback((projectId: string) => {
    activeProjectIdRef.current = projectId;
    setActiveProjectId(projectId);
  }, []);

  const addExistingProject = useCallback(async (): Promise<ProjectEntry | null> => {
    if (!isTauri()) {
      return null;
    }
    setAddingExistingProject(true);
    try {
      const pickRes = await commands.pickDirectory(
        MESSAGES[localeRef.current].projectAddExisting,
      );
      if (pickRes.status === "error") {
        const normalized = normalizeIpcError(
          pickRes.error,
          "projects.pick_directory",
          "pick_directory",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return null;
      }
      if (!pickRes.data) {
        return null;
      }

      const addRes = await commands.addExistingProject(pickRes.data);
      if (addRes.status === "ok") {
        const entry = addRes.data;
        await loadProjectsFromBackend(entry.id);
        setActiveView((curr) => (curr === "clone" ? "dashboard" : curr));
        void refreshDashboard(entry.id, { coalesce: true });
        return entry;
      }

      const normalized = normalizeIpcError(
        addRes.error,
        "projects.add_existing",
        "add_existing_project",
      );
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      return null;
    } catch (err: unknown) {
      const normalized = normalizeIpcError(
        err,
        "projects.add_existing",
        "add_existing_project",
      );
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      return null;
    } finally {
      setAddingExistingProject(false);
    }
  }, [loadProjectsFromBackend, pushError, refreshDashboard]);

  const removeProject = useCallback(
    async (projectId: string): Promise<boolean> => {
      if (!projectId) return false;
      setRemovingProjectId(projectId);
      const cleanupLocalProjectCache = (nextProjects: ProjectEntry[]) => {
        // Invalidate all in-flight async requests for the removed project so late responses
        // can never publish state or push errors after removal.
        dashboardReqSeqRef.current.set(
          projectId,
          (dashboardReqSeqRef.current.get(projectId) ?? 0) + 1,
        );
        lfsReqSeqRef.current.set(projectId, (lfsReqSeqRef.current.get(projectId) ?? 0) + 1);
        tasksReqSeqRef.current.set(projectId, (tasksReqSeqRef.current.get(projectId) ?? 0) + 1);
        invalidationGenRef.current.set(
          projectId,
          (invalidationGenRef.current.get(projectId) ?? 0) + 1,
        );
        const pendingYieldTimer = dashboardYieldTimersRef.current.get(projectId);
        if (pendingYieldTimer) {
          clearTimeout(pendingYieldTimer);
          dashboardYieldTimersRef.current.delete(projectId);
        }
        inFlightDashboardByProjectRef.current.delete(projectId);
        inFlightDashboardGenRef.current.delete(projectId);
        pendingDashboardRefreshRef.current.delete(projectId);
        inFlightTasksByProjectRef.current.delete(projectId);
        lastTasksFetchedAtRef.current.delete(projectId);

        const omitKey = <T,>(prev: Record<string, T>): Record<string, T> => {
          if (!(projectId in prev)) return prev;
          const next = { ...prev };
          delete next[projectId];
          return next;
        };

        setProjects(nextProjects);
        setDashboardsByProject(omitKey);
        setDashboardLoadingByProject(omitKey);
        setBranchTreesByProject(omitKey);
        branchViewStates.delete(`compact:${projectId}`);
        branchViewStates.delete(`full:${projectId}`);
        setLfsByProject(omitKey);
        setMyTasksByProject(omitKey);
        setTrackerCapabilitiesByProject(omitKey);
        setTrackerConfiguredByProject(omitKey);
        setTrackerLoadingByProject(omitKey);
        setTrackerErrorByProject(omitKey);
        setTasksVersionByProject(omitKey);
        setHistoryBranchTargetByProject(omitKey);
        setBranchDiffTargetByProject(omitKey);
        setPendingBranchActionByProject(omitKey);
        setDataVersionByProject(omitKey);
        clearLiveTransaction(projectId);
        clearProjectStale(projectId);
        // Purge all project-scoped errors and retry/recovery handlers for the removed project.
        setErrors((prev) => prev.filter((entry) => entry.projectId !== projectId));
        if (mcpPartialCommitRef.current?.projectId === projectId) {
          setMcpPartialCommit(null);
        }
        setActiveProjectId((curr) => {
          const next =
            curr && curr !== projectId && nextProjects.some((p) => p.id === curr)
              ? curr
              : (nextProjects[0]?.id ?? null);
          activeProjectIdRef.current = next;
          return next;
        });
      };

      try {
        if (!isTauri()) {
          const nextProjects = projects.filter((p) => p.id !== projectId);
          cleanupLocalProjectCache(nextProjects);
          return true;
        }

        const res = await commands.removeProject(projectId);
        if (res.status === "ok") {
          const nextProjects = res.data.projects ?? [];
          cleanupLocalProjectCache(nextProjects);
          return true;
        }

        const normalized = normalizeIpcError(res.error, "projects.remove", "remove_project");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return false;
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "projects.remove", "remove_project");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return false;
      } finally {
        setRemovingProjectId((curr) => (curr === projectId ? null : curr));
      }
    },
    [branchViewStates, clearLiveTransaction, clearProjectStale, projects, pushError, setMcpPartialCommit],
  );

  const openProjectFolder = useCallback(
    async (targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId || !isTauri()) {
        return;
      }
      try {
        const res = await commands.revealInExplorer({ projectId, path: "." });
        if (res.status === "error") {
          const normalized = normalizeIpcError(
            res.error,
            "project.open_folder",
            "reveal_in_explorer",
          );
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "project.open_folder", "reveal_in_explorer");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
      }
    },
    [pushError],
  );

  const updateFromServer = useCallback(
    async (targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      const opId = makeId("pull");
      applyOperationProgress({
        operationId: opId,
        projectId,
        title: "Update from Server",
        titleKey: "op.pull",
        stage: "pull.prepare",
        phase: "Preparing",
        phaseKey: "phase.preparing",
        percent: 5,
        message: "Inspecting branch and upstream tracking status...",
        messageKey: "msg.pull.preparing",
        messageParams: {},
        logLine: "Starting Update from Server...",
        cancellable: true,
        status: "RUNNING",
        timestamp: new Date().toISOString(),
      });
      setDrawerOpen(true);

      if (!isTauri()) {
        applyOperationProgress({
          operationId: opId,
          projectId,
          title: "Update from Server",
          titleKey: "op.pull",
          stage: "pull.done",
          phase: "Completed",
          phaseKey: "phase.completed",
          percent: 100,
          message: "Update from server applied cleanly.",
          messageKey: "msg.pull.applied",
          messageParams: {},
          logLine: "Browser preview pull complete.",
          cancellable: false,
          status: "COMPLETED",
          timestamp: new Date().toISOString(),
        });
        return;
      }

      try {
        const res = await commands.pullFromServer({
          projectId,
          operationId: opId,
          fetchFirst: true,
          autoFinalize: false,
        });
        if (res.status === "ok") {
          const stepState = res.data.step?.journal.state ?? null;
          const pausedConflicts = res.data.step?.conflicts.length ?? 0;
          const isPausedForReview = !res.data.upToDate && !res.data.finalized && Boolean(res.data.step);
          // If backend did not emit a terminal event (e.g. in unit-test mocks), settle cleanly.
          const currentOp = operationsRef.current.find((o) => o.id === opId);
          if (!currentOp || currentOp.status === "RUNNING") {
            const hasConflicts =
              stepState === "MERGE_CONFLICTS" || stepState === "LOCAL_CONFLICTS";
            applyOperationProgress({
              operationId: opId,
              projectId,
              title: "Update from Server",
              titleKey: "op.pull",
              stage: "pull.done",
              phase: res.data.upToDate
                ? "Up to date"
                : hasConflicts
                  ? "Merging"
                  : isPausedForReview
                    ? "Ready to Review"
                    : "Completed",
              phaseKey: res.data.upToDate
                ? "phase.up_to_date"
                : hasConflicts
                  ? "phase.merging"
                  : "phase.completed",
              percent: 100,
              message: res.data.upToDate
                ? "Repository is already up to date with server."
                : hasConflicts
                  ? `Update paused with ${pausedConflicts} conflict(s) awaiting resolution.`
                  : isPausedForReview
                    ? "Update ready to review — click Apply or Cancel & Rollback."
                    : "Update from server applied cleanly.",
              messageKey: res.data.upToDate
                ? "msg.pull.up_to_date"
                : hasConflicts
                  ? "msg.pull.conflicts"
                  : isPausedForReview
                    ? "msg.pull.ready_to_review"
                    : "msg.pull.applied",
              messageParams: hasConflicts ? { count: String(pausedConflicts) } : {},
              logLine: null,
              cancellable: false,
              status: "COMPLETED",
              timestamp: new Date().toISOString(),
            });
          }
          const pausedInReviewOrConflict =
            !res.data.finalized &&
            res.data.step &&
            (res.data.step.journal.state === "MERGE_CONFLICTS" ||
              res.data.step.journal.state === "LOCAL_CONFLICTS" ||
              res.data.step.journal.state === "READY_TO_REVIEW");
          if (pausedInReviewOrConflict && res.data.step) {
            markLiveTransaction(projectId, res.data.step.journal.id);
          }
          await refreshDashboard(projectId);
          if (pausedInReviewOrConflict && activeProjectIdRef.current === projectId) {
            setActiveView("conflicts");
          }
        } else {
          const normalized = normalizeIpcError(res.error, "pull.execute", "pull_from_server");
          const isCancelled = normalized.error.category === "CANCELLED";
          const currentOp = operationsRef.current.find((o) => o.id === opId);
          if (!currentOp || currentOp.status === "RUNNING") {
            applyOperationProgress({
              operationId: opId,
              projectId,
              title: "Update from Server",
              titleKey: "op.pull",
              stage: normalized.error.stage,
              phase: isCancelled ? "Cancelled" : "Failed",
              phaseKey: isCancelled ? "phase.cancelled" : "phase.failed",
              percent: null,
              message: normalized.error.message,
              messageKey: isCancelled ? "msg.pull.cancelled" : null,
              messageParams: {},
              logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
              cancellable: false,
              status: isCancelled ? "CANCELLED" : "FAILED",
              timestamp: new Date().toISOString(),
            });
          }
          if (!isCancelled) {
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId,
              retryHandler: () => updateFromServer(projectId),
            });
          }
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "pull.execute", "pull_from_server");
        const isCancelled = normalized.error.category === "CANCELLED";
        applyOperationProgress({
          operationId: opId,
          projectId,
          title: "Update from Server",
          titleKey: "op.pull",
          stage: normalized.error.stage,
          phase: isCancelled ? "Cancelled" : "Failed",
          phaseKey: isCancelled ? "phase.cancelled" : "phase.failed",
          percent: null,
          message: normalized.error.message,
          messageKey: isCancelled ? "msg.pull.cancelled" : null,
          messageParams: {},
          logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
          cancellable: false,
          status: isCancelled ? "CANCELLED" : "FAILED",
          timestamp: new Date().toISOString(),
        });
        if (!isCancelled) {
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            retryHandler: () => updateFromServer(projectId),
          });
        }
      }
    },
    [applyOperationProgress, markLiveTransaction, pushError, refreshDashboard],
  );

  const sendToServer = useCallback(
    async (targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      const targetDash = dashboardsByProjectRef.current[projectId];
      if (
        targetDash &&
        targetDash.modifiedCount === 0 &&
        (targetDash.branch.ahead ?? 0) > 0 &&
        isTauri()
      ) {
        const opId = makeId("push");
        applyOperationProgress({
          operationId: opId,
          projectId,
          title: "Send to Server",
          titleKey: "op.push",
          stage: "push.send",
          phase: "Pushing",
          phaseKey: "phase.pushing",
          percent: 30,
          message: "Pushing unpushed commits to server...",
          messageKey: "msg.push.pushing",
          messageParams: {},
          logLine: "git push --porcelain --progress",
          cancellable: false,
          status: "RUNNING",
          timestamp: new Date().toISOString(),
        });
        try {
          const res = await commands.pushUnpushed({
            projectId,
            setUpstreamIfMissing: true,
          });
          if (res.status === "ok") {
            applyOperationProgress({
              operationId: opId,
              projectId,
              title: "Send to Server",
              titleKey: "op.push",
              stage: "push.done",
              phase: "Completed",
              phaseKey: "phase.completed",
              percent: 100,
              message: "Commits pushed to server.",
              messageKey: "msg.push.pushed",
              messageParams: {},
              logLine: `Pushed ${res.data.pushedCommits} commit(s) to ${res.data.remote}.`,
              cancellable: false,
              status: "COMPLETED",
              timestamp: new Date().toISOString(),
            });
            await refreshDashboard(projectId);
          } else {
            const normalized = normalizeIpcError(res.error, "push.send", "push_unpushed");
            applyOperationProgress({
              operationId: opId,
              projectId,
              title: "Send to Server",
              titleKey: "op.push",
              stage: normalized.error.stage,
              phase: "Failed",
              phaseKey: "phase.failed",
              percent: null,
              message: normalized.error.message,
              messageKey: null,
              messageParams: {},
              logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
              cancellable: false,
              status: "FAILED",
              timestamp: new Date().toISOString(),
            });
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId,
              retryHandler: () => sendToServer(projectId),
            });
          }
        } catch (err: unknown) {
          const normalized = normalizeIpcError(err, "push.send", "push_unpushed");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            retryHandler: () => sendToServer(projectId),
          });
        }
        return;
      }

      setActiveView("changes");
    },
    [applyOperationProgress, markLiveTransaction, pushError, refreshDashboard],
  );

  const integrateBranch = useCallback(() => {
    setActiveView("branches");
  }, []);

  const openSwitchBranch = useCallback(() => {
    setActiveView("branches");
  }, []);

  const openHistoryForBranch = useCallback((branchRef?: string | null, targetProjectId?: string) => {
    const projectId = targetProjectId ?? activeProjectIdRef.current;
    if (projectId) {
      setHistoryBranchTargetByProject((prev) => ({
        ...prev,
        [projectId]: branchRef ?? null,
      }));
    }
    setActiveView("history");
  }, []);

  const openBranchDiff = useCallback((branchRef: string, targetProjectId?: string) => {
    const projectId = targetProjectId ?? activeProjectIdRef.current;
    if (projectId) {
      setBranchDiffTargetByProject((prev) => ({
        ...prev,
        [projectId]: branchRef,
      }));
    }
    setActiveView("branches");
  }, []);

  const clearBranchDiffTarget = useCallback(() => {
    const projectId = activeProjectIdRef.current;
    if (!projectId) return;
    setBranchDiffTargetByProject((prev) => {
      if (!prev[projectId]) return prev;
      return { ...prev, [projectId]: null };
    });
  }, []);

  const openBranchWorkflow = useCallback(
    (action: PendingBranchAction, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (projectId) {
        if (projectId !== activeProjectIdRef.current) {
          activeProjectIdRef.current = projectId;
          setActiveProjectId(projectId);
        }
        setPendingBranchActionByProject((prev) => ({ ...prev, [projectId]: action }));
      }
      setActiveView("branches");
    },
    [],
  );

  const clearPendingBranchAction = useCallback((targetProjectId?: string) => {
    const projectId = targetProjectId ?? activeProjectIdRef.current;
    if (!projectId) return;
    setPendingBranchActionByProject((prev) => {
      if (!prev[projectId]) return prev;
      return { ...prev, [projectId]: null };
    });
  }, []);

  const saveUserEmail = useCallback(
    async (email: string, targetProjectId?: string): Promise<boolean> => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return false;
      const trimmed = email.trim();
      if (!trimmed) return false;

      if (!isTauri()) {
        setDashboardsByProject((prev) =>
          prev[projectId] ? { ...prev, [projectId]: { ...prev[projectId], userEmail: trimmed } } : prev,
        );
        return true;
      }

      try {
        const res = await commands.updateRepoIdentity({
          projectId,
          userEmail: trimmed,
        });
        if (res.status === "ok") {
          setDashboardsByProject((prev) =>
            prev[projectId]
              ? {
                  ...prev,
                  [projectId]: {
                    ...prev[projectId],
                    userEmail: res.data.userEmail ?? trimmed,
                    userName: res.data.userName ?? prev[projectId].userName,
                  },
                }
              : prev,
          );
          return true;
        }
        const normalized = normalizeIpcError(
          res.error,
          "dashboard.identity",
          "update_repo_identity",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        return false;
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "dashboard.identity", "update_repo_identity");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        return false;
      }
    },
    [pushError],
  );

  const saveRemoteUrl = useCallback(
    async (
      remoteUrl: string,
      remoteName?: string | null,
      targetProjectId?: string,
    ): Promise<boolean> => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return false;
      const trimmed = remoteUrl.trim();
      if (!trimmed) return false;
      const resolvedRemoteName =
        remoteName ?? dashboardsByProjectRef.current[projectId]?.remoteName ?? "origin";

      if (!isTauri()) {
        setDashboardsByProject((prev) =>
          prev[projectId]
            ? {
                ...prev,
                [projectId]: {
                  ...prev[projectId],
                  remoteUrl: trimmed,
                  remoteName: resolvedRemoteName,
                },
              }
            : prev,
        );
        return true;
      }

      try {
        const res = await commands.updateRepoRemoteUrl({
          projectId,
          remoteName: resolvedRemoteName,
          remoteUrl: trimmed,
        });
        if (res.status === "ok") {
          setDashboardsByProject((prev) =>
            prev[projectId]
              ? {
                  ...prev,
                  [projectId]: {
                    ...prev[projectId],
                    remoteName: res.data.remoteName,
                    remoteUrl: res.data.remoteUrl,
                  },
                }
              : prev,
          );
          return true;
        }
        const normalized = normalizeIpcError(
          res.error,
          "dashboard.remote",
          "update_repo_remote_url",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        return false;
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "dashboard.remote", "update_repo_remote_url");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        return false;
      }
    },
    [pushError],
  );

  const runAdapterAction = useCallback(
    async (action: EngineAction, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId || !action.enabled) return;
      const opId = makeId("adapter");
      const msgParams = { action: action.label, actionKey: action.i18NKey };
      applyOperationProgress({
        operationId: opId,
        projectId,
        title: action.label,
        titleKey: action.i18NKey,
        stage: `adapter.${action.id}`,
        phase: "Running",
        phaseKey: "phase.running",
        percent: 25,
        message: `Running ${action.label}...`,
        messageKey: "msg.adapter.running",
        messageParams: msgParams,
        logLine: `Executing engine action '${action.id}'`,
        cancellable: false,
        status: "RUNNING",
        timestamp: new Date().toISOString(),
      });

      if (!isTauri()) {
        applyOperationProgress({
          operationId: opId,
          projectId,
          title: action.label,
          titleKey: action.i18NKey,
          stage: `adapter.${action.id}`,
          phase: "Completed",
          phaseKey: "phase.completed",
          percent: 100,
          message: `${action.label} completed.`,
          messageKey: "msg.adapter.completed",
          messageParams: msgParams,
          logLine: `Engine action '${action.id}' finished.`,
          cancellable: false,
          status: "COMPLETED",
          timestamp: new Date().toISOString(),
        });
        return;
      }

      try {
        const res = await commands.executeAdapterAction(projectId, action.id);
        if (res.status === "ok") {
          applyOperationProgress({
            operationId: opId,
            projectId,
            title: action.label,
            titleKey: action.i18NKey,
            stage: `adapter.${action.id}`,
            phase: "Completed",
            phaseKey: "phase.completed",
            percent: 100,
            message: `${action.label} completed.`,
            messageKey: "msg.adapter.completed",
            messageParams: msgParams,
            logLine: `Engine action '${action.id}' succeeded.`,
            cancellable: false,
            status: "COMPLETED",
            timestamp: new Date().toISOString(),
          });
        } else {
          const normalized = normalizeIpcError(
            res.error,
            `adapter.${action.id}`,
            "execute_adapter_action",
          );
          applyOperationProgress({
            operationId: opId,
            projectId,
            title: action.label,
            titleKey: action.i18NKey,
            stage: normalized.error.stage,
            phase: "Failed",
            phaseKey: "phase.failed",
            percent: null,
            message: normalized.error.message,
            messageKey: null,
            messageParams: {},
            logLine: `[${normalized.error.stage}] ${normalized.error.message}`,
            cancellable: false,
            status: "FAILED",
            timestamp: new Date().toISOString(),
          });
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            retryHandler: () => runAdapterAction(action, projectId),
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(
          err,
          `adapter.${action.id}`,
          "execute_adapter_action",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId,
          retryHandler: () => runAdapterAction(action, projectId),
        });
      }
    },
    [applyOperationProgress, pushError],
  );

  const toggleFavoriteBranch = useCallback(
    async (branchName: string, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      if (!isTauri()) {
        setBranchTreesByProject((prev) => {
          const tree = prev[projectId];
          if (!tree) return prev;
          const isFav = tree.favoriteNames.includes(branchName);
          const nextFavNames = isFav
            ? tree.favoriteNames.filter((n) => n !== branchName)
            : [...tree.favoriteNames, branchName];
          const local = tree.local.map((b) =>
            b.name === branchName ? { ...b, isFavorite: !isFav } : b,
          );
          const remotes = tree.remotes.map((b) =>
            b.name === branchName ? { ...b, isFavorite: !isFav } : b,
          );
          const favorites = [...local, ...remotes].filter((b) => b.isFavorite);
          return {
            ...prev,
            [projectId]: { ...tree, local, remotes, favorites, favoriteNames: nextFavNames },
          };
        });
        return;
      }

      try {
        const res = await commands.toggleFavoriteBranch({
          projectId,
          branchName,
        });
        if (res.status === "ok") {
          await refreshDashboard(projectId);
        } else {
          const normalized = normalizeIpcError(
            res.error,
            "branch.favorite",
            "toggle_favorite_branch",
          );
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "branch.favorite", "toggle_favorite_branch");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
      }
    },
    [pushError, refreshDashboard],
  );

  const quickSwitchBranch = useCallback(
    async (targetRef: string, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      if (!isTauri()) {
        const shortName = targetRef
          .replace(/^refs\/heads\//, "")
          .replace(/^refs\/remotes\//, "");
        setDashboardsByProject((prev) =>
          prev[projectId]
            ? {
                ...prev,
                [projectId]: {
                  ...prev[projectId],
                  branch: { ...prev[projectId].branch, head: shortName, detached: false },
                },
              }
            : prev,
        );
        return;
      }

      try {
        const res = await commands.switchBranch({
          projectId,
          targetBranch: targetRef,
          autoFinalize: true,
        });
        if (res.status === "ok") {
          const pausedInReviewOrConflict =
            !res.data.finalized &&
            (res.data.step.journal.state === "MERGE_CONFLICTS" ||
              res.data.step.journal.state === "LOCAL_CONFLICTS" ||
              res.data.step.journal.state === "READY_TO_REVIEW");
          if (pausedInReviewOrConflict) {
            markLiveTransaction(projectId, res.data.step.journal.id);
          }
          await refreshDashboard(projectId);
          if (pausedInReviewOrConflict && activeProjectIdRef.current === projectId) {
            setActiveView("conflicts");
          }
        } else {
          const normalized = normalizeIpcError(res.error, "branch.switch", "switch_branch");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            retryHandler: () => quickSwitchBranch(targetRef, projectId),
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "branch.switch", "switch_branch");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId,
          retryHandler: () => quickSwitchBranch(targetRef, projectId),
        });
      }
    },
    [markLiveTransaction, pushError, refreshDashboard],
  );

  const rollbackTransaction = useCallback(
    async (transactionId?: string | null, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      setRecoveryBusy(true);
      try {
        if (!isTauri()) {
          setDashboardsByProject((prev) =>
            prev[projectId]
              ? {
                  ...prev,
                  [projectId]: {
                    ...prev[projectId],
                    recovery: { kind: "CLEAN" },
                    activeTransaction: null,
                    conflictsCount: 0,
                  },
                }
              : prev,
          );
          return;
        }
        const res = await commands.cancelTransaction({
          projectId,
          transactionId: transactionId ?? null,
        });
        if (res.status === "ok") {
          clearLiveTransaction(projectId);
          await refreshDashboard(projectId);
        } else {
          const normalized = normalizeIpcError(res.error, "tx.rollback", "cancel_transaction");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            transactionId,
            retryHandler: () => rollbackTransaction(transactionId, projectId),
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "tx.rollback", "cancel_transaction");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId,
          transactionId,
        });
      } finally {
        setRecoveryBusy(false);
      }
    },
    [clearLiveTransaction, pushError, refreshDashboard],
  );

  const resumeTransaction = useCallback(
    async (targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      setRecoveryBusy(true);
      try {
        if (!isTauri()) {
          setActiveView("conflicts");
          return;
        }
        const res = await commands.resumeTransaction(projectId);
        if (res.status === "ok") {
          const pausedInReviewOrConflict =
            res.data.journal.state === "MERGE_CONFLICTS" ||
            res.data.journal.state === "LOCAL_CONFLICTS" ||
            res.data.journal.state === "READY_TO_REVIEW";
          if (pausedInReviewOrConflict) {
            markLiveTransaction(projectId, res.data.journal.id);
          }
          await refreshDashboard(projectId);
          if (pausedInReviewOrConflict && activeProjectIdRef.current === projectId) {
            setActiveView("conflicts");
          }
        } else {
          const normalized = normalizeIpcError(res.error, "tx.resume", "resume_transaction");
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "tx.resume", "resume_transaction");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
      } finally {
        setRecoveryBusy(false);
      }
    },
    [markLiveTransaction, pushError, refreshDashboard],
  );

  const markTransactionResolved = useCallback(
    async (transactionId: string, targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      setRecoveryBusy(true);
      try {
        if (!isTauri()) {
          setDashboardsByProject((prev) =>
            prev[projectId]
              ? {
                  ...prev,
                  [projectId]: {
                    ...prev[projectId],
                    recovery: { kind: "CLEAN" },
                    activeTransaction: null,
                    conflictsCount: 0,
                  },
                }
              : prev,
          );
          return;
        }
        const res = await commands.markTransactionManuallyResolved({
          projectId,
          transactionId,
        });
        if (res.status === "ok") {
          clearLiveTransaction(projectId);
          await refreshDashboard(projectId);
        } else {
          const normalized = normalizeIpcError(
            res.error,
            "tx.mark_resolved",
            "mark_transaction_manually_resolved",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId,
            transactionId,
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(
          err,
          "tx.mark_resolved",
          "mark_transaction_manually_resolved",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId,
          transactionId,
        });
      } finally {
        setRecoveryBusy(false);
      }
    },
    [clearLiveTransaction, pushError, refreshDashboard],
  );

  const abortExternalGitState = useCallback(
    async (targetProjectId?: string) => {
      const projectId = targetProjectId ?? activeProjectIdRef.current;
      if (!projectId) return;
      setRecoveryBusy(true);
      try {
        if (!isTauri()) {
          setDashboardsByProject((prev) =>
            prev[projectId]
              ? { ...prev, [projectId]: { ...prev[projectId], recovery: { kind: "CLEAN" } } }
              : prev,
          );
          return;
        }
        const res = await commands.abortExternalGitState(projectId);
        if (res.status === "ok") {
          await refreshDashboard(projectId);
        } else {
          const normalized = normalizeIpcError(
            res.error,
            "tx.external_abort",
            "abort_external_git_state",
          );
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(
          err,
          "tx.external_abort",
          "abort_external_git_state",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId });
      } finally {
        setRecoveryBusy(false);
      }
    },
    [pushError, refreshDashboard],
  );

  const copyDiagnosticBundle = useCallback(
    async (extraError?: AppError): Promise<boolean> => {
      const errorList = extraError
        ? [extraError, ...errors.map((e) => e.error).filter((e) => e !== extraError)]
        : errors.map((e) => e.error);

      const bundle = buildDiagnosticBundle({
        appInfo,
        activeProjectId,
        activeBranch: dashboard?.branch.head ?? null,
        operations: operations.map((op) => ({
          id: op.id,
          projectId: op.projectId,
          title: op.title,
          stage: op.stage,
          phase: op.phase,
          percent: op.percent,
          message: op.message,
          status: op.status,
          updatedAt: op.updatedAt,
        })),
        logs,
        errors: errorList,
      });

      const ok = await copyTextToClipboard(bundle);
      if (ok) {
        setDiagnosticBundleCopied(true);
        if (copiedTimerRef.current) {
          clearTimeout(copiedTimerRef.current);
        }
        copiedTimerRef.current = setTimeout(() => {
          setDiagnosticBundleCopied(false);
        }, 2500);
      }
      return ok;
    },
    [activeProjectId, appInfo, dashboard?.branch.head, errors, logs, operations],
  );

  const stopOperation = useCallback(
    async (operationId: string) => {
      if (
        activeCloneSessionRef.current?.cloneId === operationId &&
        activeCloneSessionRef.current.status === "running"
      ) {
        await cancelActiveClone();
        return;
      }

      const target = operationsRef.current.find((op) => op.id === operationId);
      if (!target || target.status !== "RUNNING" || !target.cancellable || target.stopping) {
        return;
      }

      setOperations((prev) =>
        prev.map((op) => (op.id === operationId ? { ...op, stopping: true } : op)),
      );

      if (!isTauri()) {
        const now = new Date().toISOString();
        setOperations((prev) =>
          prev.map((op) =>
            op.id === operationId
              ? {
                  ...op,
                  status: "CANCELLED",
                  phaseKey: "phase.cancelled",
                  cancellable: false,
                  stopping: false,
                  updatedAt: now,
                }
              : op,
          ),
        );
        appendLog("warn", `Cancelled "${target.title}".`, operationId);
        return;
      }

      try {
        const res = await commands.cancelOperation(operationId);
        if (res.status === "error") {
          const normalized = normalizeIpcError(res.error, "operation.cancel", "cancel_operation");
          setOperations((prev) =>
            prev.map((op) => (op.id === operationId ? { ...op, stopping: false } : op)),
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: target.projectId,
          });
          return;
        }

        if (!res.data.cancelled) {
          const t = MESSAGES[localeRef.current];
          setOperations((prev) =>
            prev.map((op) =>
              op.id === operationId && op.status === "RUNNING"
                ? { ...op, stopping: false, cancellable: false }
                : op,
            ),
          );
          appendLog("warn", t.operationCancelRefused, operationId);
          return;
        }

        // Accepted by backend: stay in `stopping: true` until the backend emits the terminal
        // `OperationProgressEvent` / `CloneProgressEvent` or command promise settles.
        appendLog("warn", `Stop requested for "${target.title}".`, operationId);
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "operation.cancel", "cancel_operation");
        setOperations((prev) =>
          prev.map((op) => (op.id === operationId ? { ...op, stopping: false } : op)),
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: target.projectId,
        });
      }
    },
    [appendLog, cancelActiveClone, pushError],
  );

  const clearFinishedOperations = useCallback(() => {
    setOperations((prev) => prev.filter((op) => op.status === "RUNNING"));
  }, []);

  const executeRecoveryAction = useCallback(
    async (action: RecoveryAction, entry: StructuredErrorEntry) => {
      const originProjectId = entry.projectId ?? activeProjectIdRef.current ?? undefined;
      const t = MESSAGES[localeRef.current];

      switch (action.kind) {
        case "RETRY":
          dismissError(entry.id);
          if (entry.retryHandler) {
            await entry.retryHandler();
          } else if (originProjectId) {
            await refreshDashboard(originProjectId);
          }
          break;
        case "UPDATE_FROM_SERVER":
          dismissError(entry.id);
          await updateFromServer(originProjectId);
          break;
        case "ROLLBACK_TRANSACTION": {
          dismissError(entry.id);
          // Require the exact transaction ID captured when this error originated so an old
          // error can NEVER retarget or roll back a newer transaction in the same project.
          if (!entry.transactionId) {
            if (originProjectId) {
              setActiveProjectId(originProjectId);
              activeProjectIdRef.current = originProjectId;
              setActiveView("dashboard");
              void refreshDashboard(originProjectId);
            }
            pushError(
              {
                category: "TRANSACTION_FAILED",
                stage: "recovery.rollback.unscoped",
                title: t.recoveryRollbackStaleTitle,
                message: t.recoveryRollbackStaleMessage,
                technical: {
                  command: null,
                  exitCode: null,
                  stdoutTail: null,
                  stderrTail: null,
                  filePath: null,
                  lockingProcess: null,
                  lockingProcesses: [],
                },
                recoveryActions: [],
                recoverable: true,
              },
              { projectId: entry.projectId, transactionId: null },
            );
            break;
          }
          await rollbackTransaction(entry.transactionId, originProjectId);
          break;
        }
        case "COPY_DIAGNOSTIC_BUNDLE":
          await copyDiagnosticBundle(entry.error);
          break;
        case "FOCUS_EDITOR": {
          if (!isTauri()) {
            return;
          }
          try {
            const res = await commands.focusEditorWindow(action.pid ?? null);
            if (res.status === "error") {
              const normalized = normalizeIpcError(
                res.error,
                "recovery.focus_editor",
                "focus_editor_window",
              );
              pushError(normalized.error, {
                isFallback: normalized.isFallback,
                projectId: entry.projectId,
              });
            } else if (!res.data) {
              pushError(
                {
                  category: "PLATFORM",
                  stage: "recovery.focus_editor",
                  title: t.focusEditorNotFoundTitle,
                  message: t.focusEditorNotFoundMessage.replace(
                    "{process}",
                    action.processName || "Editor",
                  ),
                  technical: {
                    command: "focus_editor_window",
                    exitCode: null,
                    stdoutTail: null,
                    stderrTail: null,
                    filePath: null,
                    lockingProcess: action.pid
                      ? `${action.processName} (PID ${action.pid})`
                      : action.processName,
                    lockingProcesses: [],
                  },
                  recoveryActions: [{ kind: "RETRY" }],
                  recoverable: true,
                },
                { projectId: entry.projectId },
              );
            } else {
              appendLog("info", `Focused editor window (${action.processName}).`);
            }
          } catch (err: unknown) {
            const normalized = normalizeIpcError(
              err,
              "recovery.focus_editor",
              "focus_editor_window",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: entry.projectId,
            });
          }
          break;
        }
        case "OPEN_SETTINGS":
          if (action.section === "task-tracker" && originProjectId) {
            selectProject(originProjectId);
            setActiveView("project-settings");
            break;
          }
          setSettingsSection(action.section ?? null);
          setActiveView("settings");
          break;
        case "OPEN_SSH_KEY_MANAGER":
          setSettingsSection("ssh");
          setActiveView("settings");
          break;
        case "COPY_SSH_PUBLIC_KEY": {
          if (!isTauri()) {
            return;
          }
          try {
            const keysRes = await commands.listSshKeys(null);
            if (keysRes.status === "error") {
              const normalized = normalizeIpcError(
                keysRes.error,
                "recovery.ssh_copy",
                "list_ssh_keys",
              );
              pushError(normalized.error, {
                isFallback: normalized.isFallback,
                projectId: entry.projectId,
              });
              return;
            }
            const keyWithPub = keysRes.data.keys.find((k) => k.publicKeyText);
            if (keyWithPub?.publicKeyText) {
              await copyTextToClipboard(keyWithPub.publicKeyText);
              appendLog("info", `Copied SSH public key '${keyWithPub.name}'.`);
            } else {
              pushError(
                {
                  category: "GIT_AUTH_SSH",
                  stage: "recovery.ssh_copy",
                  title: t.sshNoPublicKeyTitle,
                  message: t.sshNoPublicKeyMessage,
                  technical: {
                    command: "list_ssh_keys",
                    exitCode: null,
                    stdoutTail: null,
                    stderrTail: null,
                    filePath: keysRes.data.sshDir,
                    lockingProcess: null,
                    lockingProcesses: [],
                  },
                  recoveryActions: [{ kind: "OPEN_SSH_KEY_MANAGER" }],
                  recoverable: true,
                },
                { projectId: entry.projectId },
              );
            }
          } catch (err: unknown) {
            const normalized = normalizeIpcError(err, "recovery.ssh_copy", "list_ssh_keys");
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: entry.projectId,
            });
          }
          break;
        }
        case "TRUST_REPOSITORY": {
          if (!isTauri()) {
            dismissError(entry.id);
            return;
          }
          try {
            const res = await commands.trustRepository(action.repoPath);
            if (res.status === "ok") {
              appendLog(
                "info",
                `Added per-invocation safe.directory trust for '${action.repoPath}'.`,
              );
              dismissError(entry.id);
              if (entry.retryHandler) {
                await entry.retryHandler();
              } else if (originProjectId) {
                await refreshDashboard(originProjectId);
              }
            } else {
              const normalized = normalizeIpcError(
                res.error,
                "recovery.trust_repository",
                "trust_repository",
              );
              pushError(normalized.error, {
                isFallback: normalized.isFallback,
                projectId: entry.projectId,
              });
            }
          } catch (err: unknown) {
            const normalized = normalizeIpcError(
              err,
              "recovery.trust_repository",
              "trust_repository",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: entry.projectId,
            });
          }
          break;
        }
        case "OPEN_URL":
          if (/^https?:\/\//i.test(action.url) && typeof window !== "undefined") {
            window.open(action.url, "_blank", "noopener,noreferrer");
          }
          break;
      }
    },
    [
      appendLog,
      copyDiagnosticBundle,
      dismissError,
      pushError,
      refreshDashboard,
      rollbackTransaction,
      selectProject,
      updateFromServer,
    ],
  );

  const toggleDrawer = useCallback(() => {
    setDrawerOpen((prev) => !prev);
  }, []);

  const enqueueMcpUiRequest = useCallback((event: McpUiRequestEvent) => {
    setMcpUiQueue((prev) =>
      prev.some((item) => item.requestId === event.requestId) ? prev : [...prev, event],
    );
  }, []);

  const resolveMcpUiRequest = useCallback(
    async (requestId: string, outcome: McpUiOutcome) => {
      if (resolvingMcpRequestIdsRef.current.has(requestId)) {
        return;
      }
      resolvingMcpRequestIdsRef.current.add(requestId);
      try {
        if (isTauri()) {
          try {
            await commands.resolveMcpUiRequest({ requestId, outcome });
          } catch (err: unknown) {
            const normalized = normalizeIpcError(err, "mcp.ui.resolve", "resolve_mcp_ui_request");
            pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
          }
        }
      } finally {
        if (mcpPartialCommitRef.current?.requestId === requestId) {
          setMcpPartialCommit(null);
        }
        // Advance the MCP queue only after the IPC call completes so the next queued request
        // cannot pre-fill a mounted view while the previous request is still finishing cleanup.
        setMcpUiQueue((prev) => prev.filter((item) => item.requestId !== requestId));
        resolvingMcpRequestIdsRef.current.delete(requestId);
      }
    },
    [pushError, setMcpPartialCommit],
  );

  const cancelActiveMcpUiRequest = useCallback(async () => {
    const current = mcpUiQueueRef.current[0];
    if (!current) return;
    if (current.payload.kind === "PREPARE_COMMIT" && mcpCommitInFlightRef.current) {
      return;
    }
    let outcome: McpUiOutcome;
    switch (current.payload.kind) {
      case "PREPARE_CREATE_BRANCH":
        outcome = {
          kind: "CREATE_BRANCH",
          status: "cancelled",
          branchName: current.payload.branchName,
        };
        break;
      case "PREPARE_COMMIT": {
        const partial = mcpPartialCommitRef.current;
        if (partial && partial.requestId === current.requestId) {
          outcome = {
            kind: "COMMIT",
            status: "committed",
            commitHash: partial.commitHash,
          };
        } else {
          outcome = {
            kind: "COMMIT",
            status: "cancelled",
          };
        }
        break;
      }
      case "SHOW_DIFF":
        outcome = {
          kind: "SHOW_DIFF",
          status: "cancelled",
          filePath: current.payload.filePath,
        };
        break;
      case "TRANSITION_TASK":
        outcome = {
          kind: "TRANSITION_TASK",
          status: "cancelled",
          taskKey: current.payload.taskKey,
          transitionId: current.payload.transitionId,
        };
        break;
      case "ADD_TASK_COMMENT":
        outcome = {
          kind: "ADD_TASK_COMMENT",
          status: "cancelled",
          taskKey: current.payload.taskKey,
        };
        break;
    }
    await resolveMcpUiRequest(current.requestId, outcome);
  }, [resolveMcpUiRequest]);

  // Automatically switch project & navigate to the appropriate view when a new MCP UI request becomes active.
  useEffect(() => {
    if (!activeMcpUiRequest) {
      handledMcpRoutingIdRef.current = null;
      return;
    }
    if (handledMcpRoutingIdRef.current === activeMcpUiRequest.requestId) {
      return;
    }
    handledMcpRoutingIdRef.current = activeMcpUiRequest.requestId;

    const targetProjectId = activeMcpUiRequest.projectId;
    if (targetProjectId && activeProjectIdRef.current !== targetProjectId) {
      if (projects.some((p) => p.id === targetProjectId) || !isTauri()) {
        selectProject(targetProjectId);
      } else {
        void loadProjectsFromBackend(targetProjectId);
      }
    }

    if (
      activeMcpUiRequest.payload.kind === "PREPARE_COMMIT" ||
      activeMcpUiRequest.payload.kind === "SHOW_DIFF"
    ) {
      setActiveView("changes");
    }
  }, [activeMcpUiRequest, loadProjectsFromBackend, projects, selectProject]);

  const activeProject = useMemo(
    () => projects.find((p) => p.id === activeProjectId) ?? null,
    [projects, activeProjectId],
  );

  const value = useMemo<WorkspaceContextValue>(
    () => ({
      loading,
      appInfo,
      isDesktopRuntime,
      isDemoMode,
      updateCheck,
      setUpdateCheck,
      beginUpdateCheck,
      commitUpdateCheck,
      isUpdateCheckCurrent,
      openSettingsTab,
      settings,
      settingsLoadError,
      settingsLocked,
      retryLoadSettings,
      resetSettingsToDefaults,
      projectsLoadError,
      retryLoadProjects,
      reloadProjects,
      layout,
      themeMode,
      resolvedTheme,
      locale,
      updateSettings,
      setLayout,
      setThemeMode,
      setLocale,
      activeView,
      setActiveView,
      settingsSection,
      setSettingsSection,
      projects,
      activeProjectId,
      activeProject,
      selectProject,
      addingExistingProject,
      addExistingProject,
      removingProjectId,
      removeProject,
      openProjectFolder,
      dashboard,
      dashboardLoading,
      dashboardStale,
      branchTree,
      branchTreesByProject,
      branchViewStates,
      myTasks,
      myTasksByProject,
      trackerCapabilities,
      trackerConfigured,
      trackerLoading,
      trackerError,
      tasksVersion,
      refreshTasks,
      historyBranchTarget,
      openHistoryForBranch,
      branchDiffTarget,
      openBranchDiff,
      clearBranchDiffTarget,
      pendingBranchAction,
      openBranchWorkflow,
      clearPendingBranchAction,
      lfsLocks,
      lfsLocksLoading,
      lfsLocksError,
      projectDataVersion,
      initialLocalChanges,
      initialFileDiffs,
      initialTransactionStatus,
      refreshDashboard,
      refreshLfsLocks,
      updateFromServer,
      sendToServer,
      integrateBranch,
      openSwitchBranch,
      saveUserEmail,
      saveRemoteUrl,
      runAdapterAction,
      toggleFavoriteBranch,
      quickSwitchBranch,
      errors,
      pushError,
      dismissError,
      markLiveTransaction,
      clearLiveTransaction,
      isLiveTransaction,
      rollbackTransaction,
      resumeTransaction,
      markTransactionResolved,
      abortExternalGitState,
      executeRecoveryAction,
      recoveryBusy,
      operations,
      logs,
      drawerOpen,
      setDrawerOpen,
      toggleDrawer,
      applyOperationProgress,
      stopOperation,
      clearFinishedOperations,
      copyDiagnosticBundle,
      diagnosticBundleCopied,
      activeCloneSession,
      startClone,
      cancelActiveClone,
      resetActiveClone,
      activeMcpUiRequest,
      mcpPendingCount: mcpUiQueue.length,
      mcpCommitInFlight,
      setMcpCommitInFlight,
      mcpPartialCommit,
      setMcpPartialCommit,
      enqueueMcpUiRequest,
      resolveMcpUiRequest,
      cancelActiveMcpUiRequest,
    }),
    [
      loading,
      appInfo,
      isDesktopRuntime,
      isDemoMode,
      updateCheck,
      setUpdateCheck,
      beginUpdateCheck,
      commitUpdateCheck,
      isUpdateCheckCurrent,
      openSettingsTab,
      settings,
      settingsLoadError,
      settingsLocked,
      retryLoadSettings,
      resetSettingsToDefaults,
      projectsLoadError,
      retryLoadProjects,
      reloadProjects,
      layout,
      themeMode,
      resolvedTheme,
      locale,
      updateSettings,
      setLayout,
      setThemeMode,
      setLocale,
      activeView,
      settingsSection,
      projects,
      activeProjectId,
      activeProject,
      selectProject,
      addingExistingProject,
      addExistingProject,
      removingProjectId,
      removeProject,
      openProjectFolder,
      dashboard,
      dashboardLoading,
      dashboardStale,
      branchTree,
      branchTreesByProject,
      branchViewStates,
      myTasks,
      myTasksByProject,
      trackerCapabilities,
      trackerConfigured,
      trackerLoading,
      trackerError,
      tasksVersion,
      refreshTasks,
      historyBranchTarget,
      openHistoryForBranch,
      branchDiffTarget,
      openBranchDiff,
      clearBranchDiffTarget,
      pendingBranchAction,
      openBranchWorkflow,
      clearPendingBranchAction,
      lfsLocks,
      lfsLocksLoading,
      lfsLocksError,
      projectDataVersion,
      initialLocalChanges,
      initialFileDiffs,
      initialTransactionStatus,
      refreshDashboard,
      refreshLfsLocks,
      updateFromServer,
      sendToServer,
      integrateBranch,
      openSwitchBranch,
      saveUserEmail,
      saveRemoteUrl,
      runAdapterAction,
      toggleFavoriteBranch,
      quickSwitchBranch,
      errors,
      pushError,
      dismissError,
      markLiveTransaction,
      clearLiveTransaction,
      isLiveTransaction,
      rollbackTransaction,
      resumeTransaction,
      markTransactionResolved,
      abortExternalGitState,
      executeRecoveryAction,
      recoveryBusy,
      operations,
      logs,
      drawerOpen,
      toggleDrawer,
      applyOperationProgress,
      stopOperation,
      clearFinishedOperations,
      copyDiagnosticBundle,
      diagnosticBundleCopied,
      activeCloneSession,
      startClone,
      cancelActiveClone,
      resetActiveClone,
      activeMcpUiRequest,
      mcpUiQueue.length,
      mcpCommitInFlight,
      setMcpCommitInFlight,
      mcpPartialCommit,
      setMcpPartialCommit,
      enqueueMcpUiRequest,
      resolveMcpUiRequest,
      cancelActiveMcpUiRequest,
    ],
  );

  return (
    <I18nProvider locale={locale} setLocale={(next) => void setLocale(next)}>
      <WorkspaceContext.Provider value={value}>{children}</WorkspaceContext.Provider>
    </I18nProvider>
  );
}

export function useWorkspace(): WorkspaceContextValue {
  const ctx = useContext(WorkspaceContext);
  if (!ctx) {
    throw new Error("useWorkspace must be used within a WorkspaceProvider");
  }
  return ctx;
}
