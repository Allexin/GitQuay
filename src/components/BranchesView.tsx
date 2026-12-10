import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type AppError,
  type BranchDiffFileItem,
  type BranchDiffResponse,
  type BranchFileDiffResponse,
  type BranchItem,
  type CreateBranchResult,
  type IntegratePreflightResult,
  type SwitchBranchPreflightResult,
} from "../bindings";
import { useI18n } from "../i18n";
import {
  adaptRangeDiffToFileDiff,
  filterBranchItems,
  filterTaskItems,
  findLinkedTaskForBranch,
  findMatchingBranchForTask,
  formatAgeDelta,
  formatLaunchDiffFeedback,
  getDiffStatusBadge,
  getTaskStatusBadgeClass,
  groupBranchesByPath,
  type BranchFolder,
  isSafeHttpUrl,
  openSafeExternalUrl,
  type TaskTrackerBranchItem,
} from "../lib/branches";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { InlineDiffViewer } from "./InlineDiffViewer";
import { TaskCard } from "./TaskCard";
import { TaskTransitionDialog } from "./TaskTransitionDialog";

export interface BranchesViewProps {
  /** Compact sidebar mode used in Classic Layout's right-split branch tree pane. */
  compact?: boolean;
}

interface BranchContextMenuState {
  branch: BranchItem;
  x: number;
  y: number;
}

interface CreateDialogState {
  open: boolean;
  startPoint: string | null;
  taskKey: string | null;
  taskType: string | null;
  task: TaskTrackerBranchItem | null;
}

interface TransitionDialogState {
  projectId: string;
  task: TaskTrackerBranchItem;
  taskUrl: string | null;
}

interface SwitchPreflightModalState {
  projectId: string;
  branch: BranchItem;
  preflight: SwitchBranchPreflightResult;
}

interface IntegrateIntoModalState {
  projectId: string;
  branch: BranchItem;
  preflight: IntegratePreflightResult;
}

interface IntegrateCurrentModalState {
  projectId: string;
  currentBranch: string | null;
  branch: BranchItem;
}

interface DeleteBranchModalState {
  projectId: string;
  branch: BranchItem;
}

export function BranchesView({ compact = false }: BranchesViewProps) {
  const { t } = useI18n();
  const {
    activeProjectId,
    dashboard,
    branchTree: effectiveTree,
    branchViewStates,
    dashboardLoading: loadingTree,
    myTasks,
    trackerCapabilities,
    trackerConfigured,
    trackerLoading,
    trackerError,
    refreshTasks,
    branchDiffTarget,
    openBranchDiff,
    clearBranchDiffTarget,
    pendingBranchAction,
    clearPendingBranchAction,
    openHistoryForBranch,
    refreshDashboard,
    toggleFavoriteBranch,
    markLiveTransaction,
    setActiveView,
    pushError,
  } = useWorkspace();

  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  const viewStateKey = `${compact ? "compact" : "full"}:${activeProjectId}`;
  const cachedView = branchViewStates.get(viewStateKey);
  const [filterQuery, setFilterQuery] = useState(cachedView?.filterQuery ?? "");
  const [collapsedSections, setCollapsedSections] = useState(cachedView?.collapsedSections ?? {});
  const [selectedRefname, setSelectedRefname] = useState(cachedView?.selectedRefname ?? null);
  const [selectedTaskKey, setSelectedTaskKey] = useState(cachedView?.selectedTaskKey ?? null);
  const treeScrollRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (treeScrollRef.current) {
      treeScrollRef.current.scrollTop = branchViewStates.get(viewStateKey)?.scrollTop ?? 0;
    }
  }, [branchViewStates, viewStateKey]);

  useLayoutEffect(() => {
    if (!activeProjectId) return;
    branchViewStates.set(viewStateKey, {
      filterQuery,
      collapsedSections,
      selectedRefname,
      selectedTaskKey,
      scrollTop: branchViewStates.get(viewStateKey)?.scrollTop ?? 0,
    });
  }, [activeProjectId, branchViewStates, viewStateKey, filterQuery, collapsedSections, selectedRefname, selectedTaskKey]);
  const [taskDetailsRefreshSeq, setTaskDetailsRefreshSeq] = useState(0);
  const [transitionDialog, setTransitionDialog] = useState<TransitionDialogState | null>(null);
  const [statusBanner, setStatusBanner] = useState<string | null>(null);

  // Context menu
  const [contextMenu, setContextMenu] = useState<BranchContextMenuState | null>(null);

  // Dialogs
  const [createDialog, setCreateDialog] = useState<CreateDialogState>({
    open: false,
    startPoint: null,
    taskKey: null,
    taskType: null,
    task: null,
  });
  const [deleteTarget, setDeleteTarget] = useState<DeleteBranchModalState | null>(null);
  const [deleteForce, setDeleteForce] = useState(false);
  const [deleteBusy, setDeleteBusy] = useState(false);

  const [switchModal, setSwitchModal] = useState<SwitchPreflightModalState | null>(null);
  const [switchBusy, setSwitchBusy] = useState(false);

  const [integrateIntoModal, setIntegrateIntoModal] = useState<IntegrateIntoModalState | null>(
    null,
  );
  const [integrateIntoBusy, setIntegrateIntoBusy] = useState(false);

  const [integrateCurrentTarget, setIntegrateCurrentTarget] =
    useState<IntegrateCurrentModalState | null>(null);
  const [integrateCurrentBusy, setIntegrateCurrentBusy] = useState(false);

  // Branch diff panel (full mode)
  const [diffTargetRef, setDiffTargetRef] = useState<string | null>(null);
  const [diffThreeDot, setDiffThreeDot] = useState(false);
  const [branchDiff, setBranchDiff] = useState<BranchDiffResponse | null>(null);
  const [branchDiffLoading, setBranchDiffLoading] = useState(false);
  const [diffFileFilter, setDiffFileFilter] = useState("");
  const [selectedDiffFile, setSelectedDiffFile] = useState<BranchDiffFileItem | null>(null);
  const [fileDiffResponse, setFileDiffResponse] = useState<BranchFileDiffResponse | null>(null);
  const [fileDiffLoading, setFileDiffLoading] = useState(false);
  const [fileDiffError, setFileDiffError] = useState<AppError | null>(null);
  const [launchingDiff, setLaunchingDiff] = useState(false);
  const [launchFeedback, setLaunchFeedback] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const branchDiffReqSeqRef = useRef(0);
  const fileDiffReqSeqRef = useRef(0);
  const switchPreflightSeqRef = useRef(0);
  const integratePreflightSeqRef = useRef(0);
  const workflowConsumedAtRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      branchDiffReqSeqRef.current += 1;
      fileDiffReqSeqRef.current += 1;
      switchPreflightSeqRef.current += 1;
      integratePreflightSeqRef.current += 1;
      if (!compact) {
        clearPendingBranchAction(activeProjectIdRef.current ?? undefined);
      }
    };
  }, [clearPendingBranchAction, compact]);

  // Clear project-scoped view state and invalidate in-flight preflights when activeProjectId changes.
  // Skip initial mount so passive mount effects cannot wipe interactions opened immediately after first paint.
  const prevProjectIdRef = useRef<string | null>(activeProjectId);
  useEffect(() => {
    if (prevProjectIdRef.current === activeProjectId) {
      return;
    }
    prevProjectIdRef.current = activeProjectId;
    branchDiffReqSeqRef.current += 1;
    fileDiffReqSeqRef.current += 1;
    switchPreflightSeqRef.current += 1;
    integratePreflightSeqRef.current += 1;
    setSelectedRefname(null);
    setSelectedTaskKey(null);
    setTransitionDialog(null);
    setContextMenu(null);
    setStatusBanner(null);
    setDiffTargetRef(null);
    setBranchDiff(null);
    setSelectedDiffFile(null);
    setFileDiffResponse(null);
    setFileDiffError(null);
    setLaunchFeedback(null);
    setDeleteTarget(null);
    setDeleteBusy(false);
    setSwitchModal(null);
    setSwitchBusy(false);
    setIntegrateIntoModal(null);
    setIntegrateIntoBusy(false);
    setIntegrateCurrentTarget(null);
    setIntegrateCurrentBusy(false);
    setCreateDialog({ open: false, startPoint: null, taskKey: null, taskType: null, task: null });
  }, [activeProjectId]);

  const requestedTreeProject = useRef<string | null>(null);
  useEffect(() => {
    if (!activeProjectId || requestedTreeProject.current === activeProjectId) return;
    requestedTreeProject.current = activeProjectId;
    if (!effectiveTree) void refreshDashboard(activeProjectId, { coalesce: true });
  }, [activeProjectId, effectiveTree, refreshDashboard]);

  // Honor branchDiffTarget when opened from Classic compact tree
  useEffect(() => {
    if (compact || !branchDiffTarget) return;
    setSelectedRefname(branchDiffTarget);
    setDiffTargetRef(branchDiffTarget);
    clearBranchDiffTarget();
  }, [compact, branchDiffTarget, clearBranchDiffTarget]);

  // Close context menu on outside click or Escape
  useEffect(() => {
    if (!contextMenu) return;
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('[data-testid="branch-context-menu"]')) return;
      setContextMenu(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setContextMenu(null);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [contextMenu]);

  // Capture Escape for local confirmation modals
  const hasConfirmModal = Boolean(deleteTarget || switchModal || integrateIntoModal || integrateCurrentTarget);
  useEffect(() => {
    if (!hasConfirmModal) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setDeleteTarget(null);
        setSwitchModal(null);
        setIntegrateIntoModal(null);
        setIntegrateCurrentTarget(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [hasConfirmModal]);

  const allBranches = useMemo(() => {
    if (!effectiveTree) return [];
    return [...effectiveTree.local, ...effectiveTree.remotes];
  }, [effectiveTree]);

  const selectedBranch = useMemo(() => {
    if (!selectedRefname) return null;
    return allBranches.find((b) => b.refname === selectedRefname) ?? null;
  }, [allBranches, selectedRefname]);

  const selectedTask = useMemo(() => {
    if (!selectedTaskKey) return null;
    return myTasks.find((task) => task.key === selectedTaskKey) ?? null;
  }, [myTasks, selectedTaskKey]);

  const filteredFavorites = useMemo(
    () => filterBranchItems(effectiveTree?.favorites ?? [], filterQuery),
    [effectiveTree?.favorites, filterQuery],
  );
  const filteredTasks = useMemo(
    () => filterTaskItems(myTasks, filterQuery),
    [myTasks, filterQuery],
  );
  const filteredLocal = useMemo(
    () => filterBranchItems(effectiveTree?.local ?? [], filterQuery),
    [effectiveTree?.local, filterQuery],
  );
  const filteredRemotes = useMemo(
    () => filterBranchItems(effectiveTree?.remotes ?? [], filterQuery),
    [effectiveTree?.remotes, filterQuery],
  );

  const matchingDashboard = dashboard?.projectId === activeProjectId ? dashboard : null;
  const pluginConnected = Boolean(matchingDashboard?.pluginStatus.connected);
  const currentBranchName = effectiveTree?.currentBranch ?? matchingDashboard?.branch.head ?? null;
  const currentHeadOid = effectiveTree?.headOid ?? matchingDashboard?.branch.oid ?? null;
  const currentHeadKey = `${currentBranchName ?? ""}@${currentHeadOid ?? ""}`;

  // Load branch diff when diffTargetRef, diffThreeDot, or current HEAD changes (full view only)
  const loadBranchDiff = useCallback(
    async (targetBranch: string, threeDot: boolean) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || compact) return;
      if (!isTauri()) {
        setBranchDiff(null);
        return;
      }

      const seq = ++branchDiffReqSeqRef.current;
      setBranchDiffLoading(true);
      setSelectedDiffFile(null);
      setFileDiffResponse(null);
      setFileDiffError(null);
      setLaunchFeedback(null);

      try {
        const res = await commands.diffWithBranch({
          projectId: originProjectId,
          targetBranch,
          threeDot,
        });
        if (
          !mountedRef.current ||
          branchDiffReqSeqRef.current !== seq ||
          activeProjectIdRef.current !== originProjectId
        ) {
          return;
        }
        if (res.status === "ok") {
          setBranchDiff(res.data);
          setSelectedDiffFile(res.data.files[0] ?? null);
        } else {
          setBranchDiff(null);
          const normalized = normalizeIpcError(res.error, "branch.diff", "diff_with_branch");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadBranchDiff(targetBranch, threeDot),
          });
        }
      } catch (err: unknown) {
        if (
          !mountedRef.current ||
          branchDiffReqSeqRef.current !== seq ||
          activeProjectIdRef.current !== originProjectId
        ) {
          return;
        }
        setBranchDiff(null);
        const normalized = normalizeIpcError(err, "branch.diff", "diff_with_branch");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => loadBranchDiff(targetBranch, threeDot),
        });
      } finally {
        if (
          mountedRef.current &&
          branchDiffReqSeqRef.current === seq &&
          activeProjectIdRef.current === originProjectId
        ) {
          setBranchDiffLoading(false);
        }
      }
    },
    [compact, pushError],
  );

  useEffect(() => {
    if (compact || !diffTargetRef) return;
    void loadBranchDiff(diffTargetRef, diffThreeDot);
  }, [compact, diffTargetRef, diffThreeDot, currentHeadKey, loadBranchDiff]);

  // Load inline file diff for the selected file inside branch diff
  const loadBranchFileInlineDiff = useCallback(
    async (targetBranch: string, threeDot: boolean, file: BranchDiffFileItem) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !isTauri()) {
        setFileDiffResponse(null);
        return;
      }

      const seq = ++fileDiffReqSeqRef.current;
      setFileDiffLoading(true);
      setFileDiffError(null);
      setLaunchFeedback(null);

      try {
        const res = await commands.getBranchFileDiff({
          projectId: originProjectId,
          targetBranch,
          threeDot,
          path: file.path,
          oldPath: file.oldPath ?? null,
        });
        if (fileDiffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "ok") {
          setFileDiffResponse(res.data);
        } else {
          setFileDiffResponse(null);
          const normalized = normalizeIpcError(
            res.error,
            "branch.diff.file",
            "get_branch_file_diff",
          );
          setFileDiffError(normalized.error);
        }
      } catch (err: unknown) {
        if (fileDiffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        setFileDiffResponse(null);
        const normalized = normalizeIpcError(err, "branch.diff.file", "get_branch_file_diff");
        setFileDiffError(normalized.error);
      } finally {
        if (fileDiffReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setFileDiffLoading(false);
        }
      }
    },
    [],
  );

  useEffect(() => {
    if (compact || !diffTargetRef || !selectedDiffFile) {
      setFileDiffResponse(null);
      setFileDiffError(null);
      return;
    }
    void loadBranchFileInlineDiff(diffTargetRef, diffThreeDot, selectedDiffFile);
  }, [compact, diffTargetRef, diffThreeDot, selectedDiffFile, loadBranchFileInlineDiff]);

  const handleLaunchBranchFileDiff = async () => {
    if (!activeProjectId || !diffTargetRef || !selectedDiffFile || !isTauri()) return;
    setLaunchingDiff(true);
    setLaunchFeedback(null);
    try {
      const res = await commands.launchBranchFileDiff({
        projectId: activeProjectId,
        targetBranch: diffTargetRef,
        threeDot: diffThreeDot,
        path: selectedDiffFile.path,
        oldPath: selectedDiffFile.oldPath ?? null,
      });
      if (res.status === "ok") {
        setLaunchFeedback(formatLaunchDiffFeedback(res.data.method, t));
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "branch.diff.launch",
          "launch_branch_file_diff",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "branch.diff.launch", "launch_branch_file_diff");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: activeProjectId,
      });
    } finally {
      setLaunchingDiff(false);
    }
  };

  // --- Branch Workflow Actions ---

  const executeSwitchBranch = async (
    originProjectId: string,
    targetRef: string,
    displayBranchName: string,
    allowWhileEditorRunning = false,
  ) => {
    if (!originProjectId || activeProjectIdRef.current !== originProjectId) return;
    setSwitchBusy(true);
    setStatusBanner(null);

    if (!isTauri()) {
      setStatusBanner(t.branchesSwitchSuccess.replace("{branch}", displayBranchName));
      setSwitchModal(null);
      setSwitchBusy(false);
      return;
    }

    try {
      const res = await commands.switchBranch({
        projectId: originProjectId,
        targetBranch: targetRef,
        autoFinalize: true,
        allowWhileEditorRunning,
      });
      if (res.status === "ok") {
        const pausedInReviewOrConflict =
          !res.data.finalized &&
          (res.data.step.journal.state === "MERGE_CONFLICTS" ||
            res.data.step.journal.state === "LOCAL_CONFLICTS" ||
            res.data.step.journal.state === "READY_TO_REVIEW");
        // Always update workspace state for the originating project even if the user navigated away.
        if (pausedInReviewOrConflict) {
          markLiveTransaction(originProjectId, res.data.step.journal.id);
        }
        await refreshDashboard(originProjectId);
        // Only apply local component UI updates and automatic navigation when still mounted on the same project.
        if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
          setSwitchModal(null);
          if (!pausedInReviewOrConflict) {
            setStatusBanner(t.branchesSwitchSuccess.replace("{branch}", res.data.resolvedBranch));
          }
          if (pausedInReviewOrConflict) {
            setActiveView("conflicts");
          }
        }
      } else {
        const normalized = normalizeIpcError(res.error, "branch.switch", "switch_branch");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "branch.switch", "switch_branch");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
        setSwitchBusy(false);
      }
    }
  };

  const handleStartSwitchBranch = async (branch: BranchItem) => {
    setContextMenu(null);
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || branch.isCurrent) return;
    if (!isTauri()) {
      await executeSwitchBranch(originProjectId, branch.refname, branch.branchName);
      return;
    }

    const seq = ++switchPreflightSeqRef.current;
    setSwitchBusy(true);
    try {
      const res = await commands.preflightSwitchBranch({
        projectId: originProjectId,
        targetBranch: branch.refname,
      });
      // Discard stale preflight results if component unmounted, a newer preflight ran, or project changed
      if (
        !mountedRef.current ||
        switchPreflightSeqRef.current !== seq ||
        activeProjectIdRef.current !== originProjectId
      ) {
        return;
      }
      if (res.status === "ok") {
        const pre = res.data;
        if (pre.projectId !== originProjectId || pre.alreadyOnTarget) {
          setSwitchBusy(false);
          return;
        }
        const needsConfirmation =
          !pre.canSwitch ||
          pre.potentiallyConflictingPaths.length > 0 ||
          pre.collidingUntrackedPaths.length > 0 ||
          pre.blockingIssues.length > 0;
        if (needsConfirmation) {
          setSwitchModal({ projectId: originProjectId, branch, preflight: pre });
          setSwitchBusy(false);
          return;
        }
        await executeSwitchBranch(originProjectId, pre.targetBranch, pre.resolvedLocalBranch);
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "branch.switch.preflight",
          "preflight_switch_branch",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
        setSwitchBusy(false);
      }
    } catch (err: unknown) {
      if (
        !mountedRef.current ||
        switchPreflightSeqRef.current !== seq ||
        activeProjectIdRef.current !== originProjectId
      ) {
        return;
      }
      const normalized = normalizeIpcError(
        err,
        "branch.switch.preflight",
        "preflight_switch_branch",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
      setSwitchBusy(false);
    }
  };

  const handleStartIntegrateIntoCurrent = async (branch: BranchItem) => {
    setContextMenu(null);
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || branch.isCurrent) return;
    if (!isTauri()) {
      setStatusBanner(
        t.branchesIntegrateIntoDescription
          .replace("{source}", branch.name)
          .replace("{current}", effectiveTree?.currentBranch ?? "HEAD"),
      );
      return;
    }

    const seq = ++integratePreflightSeqRef.current;
    setIntegrateIntoBusy(true);
    try {
      const res = await commands.preflightIntegrateBranch({
        projectId: originProjectId,
        sourceBranch: branch.refname,
        checkOlderFiles: true,
      });
      // Discard stale preflight results if component unmounted, a newer preflight ran, or project changed
      if (
        !mountedRef.current ||
        integratePreflightSeqRef.current !== seq ||
        activeProjectIdRef.current !== originProjectId
      ) {
        return;
      }
      if (res.status === "ok") {
        if (res.data.projectId !== originProjectId) {
          return;
        }
        setIntegrateIntoModal({ projectId: originProjectId, branch, preflight: res.data });
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "branch.integrate.preflight",
          "preflight_integrate_branch",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      if (
        !mountedRef.current ||
        integratePreflightSeqRef.current !== seq ||
        activeProjectIdRef.current !== originProjectId
      ) {
        return;
      }
      const normalized = normalizeIpcError(
        err,
        "branch.integrate.preflight",
        "preflight_integrate_branch",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (
        mountedRef.current &&
        integratePreflightSeqRef.current === seq &&
        activeProjectIdRef.current === originProjectId
      ) {
        setIntegrateIntoBusy(false);
      }
    }
  };

  const handleConfirmIntegrateIntoCurrent = async () => {
    if (!integrateIntoModal || !isTauri()) return;
    const { projectId: originProjectId, preflight } = integrateIntoModal;
    if (activeProjectIdRef.current !== originProjectId) {
      setIntegrateIntoModal(null);
      return;
    }
    setIntegrateIntoBusy(true);
    try {
      const res = await commands.integrateBranchIntoCurrent({
        projectId: originProjectId,
        sourceBranch: preflight.sourceBranch,
        checkOlderFiles: true,
        autoFinalize: false,
      });
      if (res.status === "ok") {
        const pausedInReviewOrConflict =
          !res.data.finalized &&
          (res.data.step.journal.state === "MERGE_CONFLICTS" ||
            res.data.step.journal.state === "LOCAL_CONFLICTS" ||
            res.data.step.journal.state === "READY_TO_REVIEW");
        // Always update workspace state for the originating project even if the user navigated away.
        if (pausedInReviewOrConflict) {
          markLiveTransaction(originProjectId, res.data.step.journal.id);
        }
        await refreshDashboard(originProjectId);
        // Only apply local component UI updates and automatic navigation when still mounted on the same project.
        if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
          setIntegrateIntoModal(null);
          if (pausedInReviewOrConflict) {
            setActiveView("conflicts");
          }
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "branch.integrate.into_current",
          "integrate_branch_into_current",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(
        err,
        "branch.integrate.into_current",
        "integrate_branch_into_current",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
        setIntegrateIntoBusy(false);
      }
    }
  };

  const handleConfirmIntegrateCurrentInto = async () => {
    if (!integrateCurrentTarget) return;
    const { projectId: originProjectId, branch } = integrateCurrentTarget;
    if (activeProjectIdRef.current !== originProjectId) {
      setIntegrateCurrentTarget(null);
      return;
    }
    setIntegrateCurrentBusy(true);

    if (!isTauri()) {
      setStatusBanner(
        t.branchesIntegrateCurrentIntoSuccess
          .replace("{source}", integrateCurrentTarget.currentBranch ?? "HEAD")
          .replace("{remote}", branch.remoteName ?? "origin")
          .replace("{target}", branch.branchName),
      );
      setIntegrateCurrentTarget(null);
      setIntegrateCurrentBusy(false);
      return;
    }

    try {
      const res = await commands.integrateCurrentIntoBranch({
        projectId: originProjectId,
        targetBranch: branch.name,
        remote: branch.remoteName ?? null,
        confirmed: true,
      });
      if (res.status === "ok") {
        await refreshDashboard(originProjectId);
        if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
          setIntegrateCurrentTarget(null);
          setStatusBanner(
            res.data.upToDate
              ? t.branchesIntegrateCurrentIntoUpToDate
                  .replace("{remote}", res.data.remote)
                  .replace("{target}", res.data.targetBranch)
              : t.branchesIntegrateCurrentIntoSuccess
                  .replace("{source}", res.data.sourceBranch)
                  .replace("{remote}", res.data.remote)
                  .replace("{target}", res.data.targetBranch),
          );
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "branch.integrate.current_into",
          "integrate_current_into_branch",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(
        err,
        "branch.integrate.current_into",
        "integrate_current_into_branch",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
        setIntegrateCurrentBusy(false);
      }
    }
  };

  const handleConfirmDeleteLocal = async () => {
    if (!deleteTarget) return;
    const { projectId: originProjectId, branch: target } = deleteTarget;
    if (activeProjectIdRef.current !== originProjectId) {
      setDeleteTarget(null);
      return;
    }
    setDeleteBusy(true);

    if (!isTauri()) {
      setStatusBanner(t.branchesDeleteSuccess.replace("{branch}", target.branchName));
      setDeleteTarget(null);
      setDeleteForce(false);
      setDeleteBusy(false);
      return;
    }

    try {
      const res = await commands.deleteLocalBranch({
        projectId: originProjectId,
        branchName: target.branchName,
        force: deleteForce,
      });
      if (res.status === "ok") {
        await refreshDashboard(originProjectId);
        if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
          setDeleteTarget(null);
          setDeleteForce(false);
          setStatusBanner(t.branchesDeleteSuccess.replace("{branch}", res.data.branchName));
          if (selectedRefname === target.refname) {
            setSelectedRefname(null);
          }
          if (diffTargetRef === target.refname) {
            setDiffTargetRef(null);
            setBranchDiff(null);
          }
        }
      } else {
        const normalized = normalizeIpcError(res.error, "branch.delete", "delete_local_branch");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "branch.delete", "delete_local_branch");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (mountedRef.current && activeProjectIdRef.current === originProjectId) {
        setDeleteBusy(false);
      }
    }
  };

  const selectBranchRow = (refname: string) => {
    setSelectedTaskKey(null);
    setSelectedRefname(refname);
    if (diffTargetRef && diffTargetRef !== refname) {
      branchDiffReqSeqRef.current += 1;
      fileDiffReqSeqRef.current += 1;
      setDiffTargetRef(null);
      setBranchDiff(null);
      setSelectedDiffFile(null);
      setFileDiffResponse(null);
      setFileDiffError(null);
      setLaunchFeedback(null);
    }
  };

  // Explicit primary-click target selection for pending Classic workflows (integrate/diff).
  // Kept strictly separate from `selectBranchRow` so right-click context menus never consume
  // or trigger pending workflows, and sets `workflowConsumedAtRef` so a double-click cannot
  // fire a second branch-switch action after click 1 consumes the requested workflow.
  const handleBranchRowPrimaryClick = (branch: BranchItem) => {
    selectBranchRow(branch.refname);

    if (!compact && pendingBranchAction) {
      if (pendingBranchAction === "diff-with-branch") {
        workflowConsumedAtRef.current = Date.now();
        clearPendingBranchAction(activeProjectId ?? undefined);
        setDiffTargetRef(branch.refname);
      } else if (pendingBranchAction === "integrate-into-current" && !branch.isCurrent) {
        workflowConsumedAtRef.current = Date.now();
        clearPendingBranchAction(activeProjectId ?? undefined);
        void handleStartIntegrateIntoCurrent(branch);
      } else if (pendingBranchAction === "integrate-current-into" && !branch.isCurrent) {
        workflowConsumedAtRef.current = Date.now();
        clearPendingBranchAction(activeProjectId ?? undefined);
        if (activeProjectId) {
          setIntegrateCurrentTarget({
            projectId: activeProjectId,
            currentBranch: currentBranchName,
            branch,
          });
        }
      }
    }
  };

  const selectTaskRow = (task: TaskTrackerBranchItem) => {
    setSelectedRefname(null);
    setSelectedTaskKey(task.key);
    if (compact) {
      setActiveView("branches");
    }
  };

  const handleOpenTaskForBranch = async (
    branch: BranchItem,
    linkedTask: TaskTrackerBranchItem | null,
  ) => {
    if (isSafeHttpUrl(linkedTask?.url)) {
      openSafeExternalUrl(linkedTask.url);
      return;
    }
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !isTauri() || !trackerCapabilities?.getTaskUrlForBranch) {
      return;
    }
    try {
      const res = await commands.getTrackerTaskUrl({
        projectId: originProjectId,
        branchName: branch.branchName,
      });
      if (activeProjectIdRef.current !== originProjectId) return;
      if (res.status === "ok") {
        if (isSafeHttpUrl(res.data.url)) {
          openSafeExternalUrl(res.data.url);
        } else {
          setStatusBanner(t.branchesOpenTaskNoMatch.replace("{branch}", branch.branchName));
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "tracker.task_url",
          "get_tracker_task_url",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current !== originProjectId) return;
      const normalized = normalizeIpcError(err, "tracker.task_url", "get_tracker_task_url");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    }
  };

  const handleTriggerDiffWithCurrent = (branch: BranchItem) => {
    setContextMenu(null);
    if (compact) {
      openBranchDiff(branch.refname, activeProjectId ?? undefined);
      return;
    }
    setSelectedRefname(branch.refname);
    setDiffTargetRef(branch.refname);
  };

  const handleTriggerReview = (branch: BranchItem) => {
    setContextMenu(null);
    openHistoryForBranch(branch.refname, activeProjectId ?? undefined);
  };

  const handleBranchCreated = async (result: CreateBranchResult) => {
    setStatusBanner(
      result.pushed && result.remote
        ? t.createBranchSuccessPushed
            .replace("{branch}", result.branchName)
            .replace("{remote}", result.remote)
        : t.createBranchSuccess.replace("{branch}", result.branchName),
    );
    if (activeProjectId) {
      await refreshDashboard(activeProjectId);
    }
  };

  const openContextMenuForBranch = (branch: BranchItem, x: number, y: number) => {
    selectBranchRow(branch.refname);
    const maxW = typeof window !== "undefined" ? window.innerWidth - 230 : x;
    const maxH = typeof window !== "undefined" ? window.innerHeight - 320 : y;
    setContextMenu({
      branch,
      x: Math.max(8, Math.min(x, Math.max(8, maxW))),
      y: Math.max(8, Math.min(y, Math.max(8, maxH))),
    });
  };

  const filtering = filterQuery.trim().length > 0;
  const isCollapsed = (key: string, expandedByDefault: boolean) =>
    collapsedSections[filtering ? `search:${key}` : key] ?? !(filtering || expandedByDefault);

  const toggleSection = (key: string, expandedByDefault: boolean) => {
    const stateKey = filtering ? `search:${key}` : key;
    setCollapsedSections((prev) => ({ ...prev, [stateKey]: !isCollapsed(key, expandedByDefault) }));
  };

  const filteredDiffFiles = useMemo(() => {
    const files = branchDiff?.files ?? [];
    const q = diffFileFilter.trim().toLowerCase();
    if (!q) return files;
    return files.filter(
      (f) =>
        f.path.toLowerCase().includes(q) ||
        (f.oldPath ? f.oldPath.toLowerCase().includes(q) : false),
    );
  }, [branchDiff?.files, diffFileFilter]);

  const renderBranchRow = (branch: BranchItem, sectionPrefix: string, label = branch.name) => {
    const linkedTask = findLinkedTaskForBranch(branch, myTasks);
    const isSelected = selectedRefname === branch.refname;
    return (
      <li
        key={`${sectionPrefix}-${branch.refname}`}
        data-testid={`branch-row-${sectionPrefix}-${branch.name}`}
        onContextMenu={(e) => {
          e.preventDefault();
          openContextMenuForBranch(branch, e.clientX, e.clientY);
        }}
        className={`group flex items-center justify-between gap-1 transition-colors ${
          compact ? "rounded px-1.5 h-[26px]" : "rounded-lg px-2 py-1.5 gap-1.5"
        } ${
          isSelected
            ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
            : "hover:bg-[var(--gq-surface-elevated)] text-[var(--gq-text)]"
        }`}
      >
        <button
          type="button"
          aria-pressed={isSelected}
          onClick={() => handleBranchRowPrimaryClick(branch)}
          onDoubleClick={() => {
            if (
              branch.isCurrent ||
              (!compact && pendingBranchAction !== null) ||
              Date.now() - workflowConsumedAtRef.current < 600 ||
              integrateIntoBusy ||
              Boolean(integrateIntoModal) ||
              Boolean(integrateCurrentTarget)
            ) {
              return;
            }
            void handleStartSwitchBranch(branch);
          }}
          className="min-w-0 flex-1 flex items-center gap-1.5 text-left cursor-pointer"
        >
          <span
            className={`font-mono text-xs truncate leading-none ${
              branch.isCurrent
                ? "font-semibold text-[var(--gq-accent-text)]"
                : branch.kind === "REMOTE"
                  ? "text-[var(--gq-text-muted)]"
                  : ""
            }`}
            title={branch.name}
          >
            {branch.isCurrent ? `● ${label}` : label}
          </span>
          {branch.isCurrent && (
            <span className="shrink-0 rounded bg-[var(--gq-accent-soft)] px-1.5 py-0 text-[10px] leading-4 font-semibold text-[var(--gq-accent-text)]">
              {t.branchesCurrentBadge}
            </span>
          )}
          {branch.taskKey && (
            <span className="shrink-0 rounded bg-[var(--gq-surface-subtle)] px-1 py-0 text-[10px] leading-4 font-mono text-[var(--gq-text-muted)]">
              {branch.taskKey}
            </span>
          )}
          {linkedTask && (
            <span
              className={`shrink-0 rounded px-1.5 py-0 text-[10px] leading-4 font-medium ${getTaskStatusBadgeClass(linkedTask.statusCategory)}`}
            >
              {linkedTask.statusLabel}
            </span>
          )}
        </button>

        <div className="shrink-0 flex items-center gap-0.5">
          {!branch.isCurrent && (
            <button
              type="button"
              data-testid={`branch-switch-btn-${sectionPrefix}-${branch.name}`}
              disabled={switchBusy}
              aria-label={`${t.branchesMenuSwitch} ${branch.name}`}
              onClick={(e) => {
                e.stopPropagation();
                void handleStartSwitchBranch(branch);
              }}
              className="opacity-0 pointer-events-none group-hover:opacity-100 group-hover:pointer-events-auto group-focus-within:opacity-100 group-focus-within:pointer-events-auto focus:opacity-100 focus:pointer-events-auto rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:border-[var(--gq-accent)]/60 hover:bg-[var(--gq-accent-soft)] hover:text-[var(--gq-accent-text)] disabled:opacity-40 px-1.5 h-5 text-[10px] font-medium text-[var(--gq-text-muted)] transition-opacity cursor-pointer"
            >
              {t.branchesMenuSwitch}
            </button>
          )}

          <button
            type="button"
            aria-label={
              branch.isFavorite
                ? `${t.branchesMenuUnfavorite} ${branch.name}`
                : `${t.branchesMenuFavorite} ${branch.name}`
            }
            onClick={(e) => {
              e.stopPropagation();
              void toggleFavoriteBranch(branch.name, activeProjectId ?? undefined);
            }}
            className={
              branch.isFavorite
                ? "px-1 h-5 inline-flex items-center text-amber-500 hover:opacity-80 cursor-pointer"
                : "px-1 h-5 inline-flex items-center text-[var(--gq-text-muted)] opacity-85 group-hover:opacity-100 group-focus-within:opacity-100 hover:text-amber-500 dark:hover:text-amber-400 cursor-pointer"
            }
          >
            {branch.isFavorite ? "★" : "☆"}
          </button>

          <button
            type="button"
            aria-label={t.branchesActionsAria.replace("{branch}", branch.name)}
            data-testid={`branch-actions-btn-${sectionPrefix}-${branch.name}`}
            onClick={(e) => {
              e.stopPropagation();
              const rect = e.currentTarget.getBoundingClientRect();
              openContextMenuForBranch(branch, rect.right - 200, rect.bottom + 4);
            }}
            className="rounded px-1 h-5 inline-flex items-center text-xs text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
          >
            ⋯
          </button>
        </div>
      </li>
    );
  };

  const renderTaskRow = (task: TaskTrackerBranchItem) => {
    const matchedBranch = findMatchingBranchForTask(task, effectiveTree);
    const hasUrl = isSafeHttpUrl(task.url);
    const isSelected = selectedTaskKey === task.key;
    const canTransition = Boolean(
      trackerCapabilities?.getTransitions && trackerCapabilities?.transitionTask,
    );

    if (compact) {
      return (
        <li
          key={`task-${task.key}`}
          data-testid={`branch-task-row-${task.key}`}
          className={`rounded-md border px-2 py-1 space-y-0.5 transition-colors ${
            isSelected
              ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/40"
              : "border-[var(--gq-border)]/70 bg-[var(--gq-surface-elevated)]/80 hover:border-[var(--gq-border-strong)]"
          }`}
        >
          <button
            type="button"
            data-testid={`branch-task-select-${task.key}`}
            onClick={() => selectTaskRow(task)}
            className="w-full flex items-center justify-between gap-1.5 text-left cursor-pointer min-w-0"
          >
            <div className="flex items-center gap-1.5 min-w-0 flex-1">
              <span className="font-mono text-[11px] font-semibold text-[var(--gq-text)] shrink-0">
                {task.key}
              </span>
              {task.title && (
                <span
                  className="text-[11px] text-[var(--gq-text-muted)] truncate min-w-0"
                  title={task.title}
                >
                  {task.title}
                </span>
              )}
            </div>
            <span
              data-testid={`task-status-badge-${task.key}`}
              className={`rounded px-1.5 py-0 text-[10px] leading-4 font-semibold shrink-0 ${getTaskStatusBadgeClass(task.statusCategory)}`}
            >
              {task.statusLabel}
            </span>
          </button>

          <div className="flex items-center justify-between gap-1.5 text-[10px] leading-4">
            {matchedBranch ? (
              <button
                type="button"
                onClick={() => void handleStartSwitchBranch(matchedBranch)}
                className="font-mono text-[var(--gq-accent-text)] hover:underline truncate cursor-pointer min-w-0"
              >
                {matchedBranch.name}
              </button>
            ) : (
              <span className="text-[var(--gq-text-subtle)] truncate">
                {t.branchesMyTasksNoBranch}
              </span>
            )}

            <div className="flex items-center gap-1 shrink-0">
              {!matchedBranch && (
                <button
                  type="button"
                  onClick={() =>
                    setCreateDialog({
                      open: true,
                      startPoint: null,
                      taskKey: task.key,
                      taskType: task.taskType ?? null,
                      task,
                    })
                  }
                  className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0 text-[10px] leading-4 font-medium text-[var(--gq-text)] cursor-pointer"
                >
                  {t.branchesMyTasksCreateBranch}
                </button>
              )}
              {canTransition && activeProjectId && (
                <button
                  type="button"
                  data-testid={`branch-task-transition-${task.key}`}
                  onClick={() =>
                    setTransitionDialog({
                      projectId: activeProjectId,
                      task,
                      taskUrl: task.url ?? null,
                    })
                  }
                  className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0 text-[10px] leading-4 font-medium text-[var(--gq-text)] cursor-pointer"
                >
                  {t.trackerTransitionAction}
                </button>
              )}
              {hasUrl && (
                <button
                  type="button"
                  onClick={() => openSafeExternalUrl(task.url)}
                  className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0 text-[10px] leading-4 font-medium text-[var(--gq-accent-text)] cursor-pointer"
                >
                  {t.branchesMenuOpenTask}
                </button>
              )}
            </div>
          </div>
        </li>
      );
    }

    return (
      <li
        key={`task-${task.key}`}
        data-testid={`branch-task-row-${task.key}`}
        className={`rounded-lg border px-2.5 py-2 space-y-1.5 transition-colors ${
          isSelected
            ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/40"
            : "border-[var(--gq-border)]/70 bg-[var(--gq-surface-elevated)] hover:border-[var(--gq-border-strong)]"
        }`}
      >
        <button
          type="button"
          data-testid={`branch-task-select-${task.key}`}
          onClick={() => selectTaskRow(task)}
          className="w-full text-left cursor-pointer"
        >
          <div className="flex items-start justify-between gap-2">
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="font-mono text-xs font-semibold text-[var(--gq-text)]">
                  {task.key}
                </span>
                <span
                  data-testid={`task-status-badge-${task.key}`}
                  className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${getTaskStatusBadgeClass(task.statusCategory)}`}
                >
                  {task.statusLabel}
                </span>
              </div>
              {task.title && (
                <p
                  className="text-[11px] text-[var(--gq-text-muted)] truncate mt-0.5"
                  title={task.title}
                >
                  {task.title}
                </p>
              )}
            </div>
          </div>
        </button>

        <div className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]">
          {matchedBranch ? (
            <button
              type="button"
              onClick={() => void handleStartSwitchBranch(matchedBranch)}
              className="font-mono text-[var(--gq-accent-text)] hover:underline truncate cursor-pointer"
            >
              {matchedBranch.name}
            </button>
          ) : (
            <span className="text-[var(--gq-text-subtle)]">{t.branchesMyTasksNoBranch}</span>
          )}

          <div className="flex flex-wrap items-center gap-1.5">
            {!matchedBranch && (
              <button
                type="button"
                onClick={() =>
                  setCreateDialog({
                    open: true,
                    startPoint: null,
                    taskKey: task.key,
                    taskType: task.taskType ?? null,
                    task,
                  })
                }
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.branchesMyTasksCreateBranch}
              </button>
            )}
            {canTransition && activeProjectId && (
              <button
                type="button"
                data-testid={`branch-task-transition-${task.key}`}
                onClick={() =>
                  setTransitionDialog({
                    projectId: activeProjectId,
                    task,
                    taskUrl: task.url ?? null,
                  })
                }
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.trackerTransitionAction}
              </button>
            )}
            {hasUrl && (
              <button
                type="button"
                onClick={() => openSafeExternalUrl(task.url)}
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-accent-text)] cursor-pointer"
              >
                {t.branchesMenuOpenTask}
              </button>
            )}
          </div>
        </div>
      </li>
    );
  };


  const localTree = useMemo(() => groupBranchesByPath(filteredLocal), [filteredLocal]);
  const remoteTree = useMemo(() => groupBranchesByPath(filteredRemotes), [filteredRemotes]);

  useLayoutEffect(() => {
    if (!effectiveTree?.currentBranch) return;
    const folders = effectiveTree.currentBranch.split("/").slice(0, -1);
    const openedPath = ["local"];
    for (const folder of folders) {
      openedPath.push(`${openedPath.at(-1)}/${folder}`);
    }
    setCollapsedSections((prev) => {
      if (openedPath.every((key) => key in prev)) return prev;
      const next = { ...prev };
      for (const key of openedPath) next[key] ??= false;
      return next;
    });
  }, [effectiveTree?.currentBranch]);

  const renderBranchFolder = (folder: BranchFolder, section: string, path: string) => (
    <ul className={compact ? "space-y-px" : "space-y-0.5"}>
      {[...folder.folders].map(([name, child]) => {
        const childPath = `${path}/${name}`;
        const collapsed = isCollapsed(childPath, child.containsCurrent);
        return (
          <li key={childPath}>
            <button
              type="button"
              aria-expanded={!collapsed}
              title={childPath.slice(section.length + 1)}
              onClick={() => toggleSection(childPath, child.containsCurrent)}
              className="w-full min-w-0 truncate rounded px-2 py-1 text-left font-mono text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-elevated)] cursor-pointer"
            >
              <span aria-hidden="true">{collapsed ? "? " : "? "}</span>{name}
            </button>
            {!collapsed && (
              <div className="ml-2 border-l border-[var(--gq-border)] pl-2">
                {renderBranchFolder(child, section, childPath)}
              </div>
            )}
          </li>
        );
      })}
      {folder.branches.map((branch) =>
        renderBranchRow(branch, section, branch.name.slice(branch.name.lastIndexOf("/") + 1)),
      )}
    </ul>
  );

  const renderCategorizedTree = () => (
    <div
      ref={treeScrollRef}
      data-testid="branch-tree-scroll"
      onScroll={(event) => {
        const state = branchViewStates.get(viewStateKey);
        if (state) state.scrollTop = event.currentTarget.scrollTop;
      }}
      className={
        compact
          ? "flex-1 min-h-0 overflow-y-auto p-1.5 space-y-2 text-xs"
          : "flex-1 min-h-0 overflow-y-auto p-3 space-y-4 text-xs"
      }
    >
      {loadingTree && !effectiveTree && (
        <p role="status" className="px-1 text-[var(--gq-text-muted)]">{t.branchesLoading}</p>
      )}
      {/* Favorites */}
      <section data-testid="branch-section-favorites" className="space-y-0.5">
        <button
          type="button"
          aria-expanded={!isCollapsed("favorites", false)}
          onClick={() => toggleSection("favorites", false)}
          className="w-full flex items-center justify-between px-1 text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
        >
          <span>
            {isCollapsed("favorites", false) ? "▸" : "▾"} {t.branchSectionFavorites}
          </span>
          <span className="font-mono tabular-nums text-[var(--gq-text-muted)]">
            {filteredFavorites.length}
          </span>
        </button>
        {!isCollapsed("favorites", false) && (
          filteredFavorites.length === 0 ? (
            <p className="text-[var(--gq-text-subtle)] py-0.5 pl-3">
              {filterQuery.trim() ? t.branchNoMatches : t.sidebarFavoritesEmpty}
            </p>
          ) : (
            <ul className={compact ? "space-y-px" : "space-y-0.5"}>
              {filteredFavorites.map((b) => renderBranchRow(b, "fav"))}
            </ul>
          )
        )}
      </section>

      {/* My Tasks */}
      <section data-testid="branch-section-my-tasks" className="space-y-1">
        <div className="flex items-center justify-between gap-2 px-1">
          <button
            type="button"
            aria-expanded={!isCollapsed("myTasks", true)}
            onClick={() => toggleSection("myTasks", true)}
            className="flex-1 flex items-center justify-between text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
          >
            <span>
              {isCollapsed("myTasks", true) ? "▸" : "▾"} {t.branchSectionMyTasks}
            </span>
            <span className="font-mono tabular-nums text-[var(--gq-text-muted)]">
              {filteredTasks.length}
            </span>
          </button>
          {activeProjectId && (
            <button
              type="button"
              data-testid="branch-connect-tracker-link"
              onClick={() => setActiveView("project-settings")}
              className="shrink-0 px-1 text-[11px] text-[var(--gq-accent-text)] hover:underline cursor-pointer"
            >
              {trackerConfigured ? t.trackerOpenSettings : t.branchesConnectTaskTracker}
            </button>
          )}
          {trackerConfigured && activeProjectId && (
            <button
              type="button"
              data-testid="branch-my-tasks-refresh-btn"
              disabled={trackerLoading}
              title={t.trackerRefreshTasks}
              onClick={() => void refreshTasks(activeProjectId, { force: true })}
              className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-1.5 py-0.5 text-[10px] text-[var(--gq-text-muted)] cursor-pointer"
            >
              ↻
            </button>
          )}
        </div>
        {!isCollapsed("myTasks", true) && (
          trackerLoading && filteredTasks.length === 0 ? (
            <p className="text-[var(--gq-text-subtle)] py-0.5 pl-3">{t.trackerLoadingTasks}</p>
          ) : trackerError && filteredTasks.length === 0 ? (
            <div
              data-testid="branch-my-tasks-error"
              className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] p-2.5 space-y-1.5 text-[11px]"
            >
              <p className="font-semibold text-[var(--gq-danger)]">{t.trackerLoadError}</p>
              <p className="text-[var(--gq-text-muted)]">{trackerError.message}</p>
              <div className="flex flex-wrap gap-1.5">
                {activeProjectId && (
                  <button
                    type="button"
                    onClick={() => void refreshTasks(activeProjectId, { force: true })}
                    className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2 py-0.5 text-[10px] font-medium cursor-pointer"
                  >
                    {t.trackerRefreshTasks}
                  </button>
                )}
              </div>
            </div>
          ) : filteredTasks.length === 0 ? (
            <p
              data-testid="branch-my-tasks-empty"
              className="text-[var(--gq-text-subtle)] py-0.5 pl-3 leading-relaxed"
            >
              {filterQuery.trim() ? t.branchNoMatches : t.branchesMyTasksPlaceholder}
            </p>
          ) : (
            <ul className={compact ? "space-y-1" : "space-y-1.5"}>
              {filteredTasks.map(renderTaskRow)}
            </ul>
          )
        )}
      </section>

      {/* Local */}
      <section data-testid="branch-section-local" className="space-y-0.5">
        <button
          type="button"
          aria-expanded={!isCollapsed("local", localTree.containsCurrent)}
          onClick={() => toggleSection("local", localTree.containsCurrent)}
          className="w-full flex items-center justify-between px-1 text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
        >
          <span>
            {isCollapsed("local", localTree.containsCurrent) ? "▸" : "▾"} {t.branchSectionLocal}
          </span>
          <span className="font-mono tabular-nums text-[var(--gq-text-muted)]">
            {filteredLocal.length}
          </span>
        </button>
        {!isCollapsed("local", localTree.containsCurrent) && (
          filteredLocal.length === 0 ? (
            <p className="text-[var(--gq-text-subtle)] py-0.5 pl-3">
              {filterQuery.trim() ? t.branchNoMatches : t.branchesEmptyLocal}
            </p>
          ) : (
            renderBranchFolder(localTree, "local", "local")
          )
        )}
      </section>

      {/* Remotes */}
      <section data-testid="branch-section-remotes" className="space-y-0.5">
        <button
          type="button"
          aria-expanded={!isCollapsed("remotes", remoteTree.containsCurrent)}
          onClick={() => toggleSection("remotes", remoteTree.containsCurrent)}
          className="w-full flex items-center justify-between px-1 text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
        >
          <span>
            {isCollapsed("remotes", remoteTree.containsCurrent) ? "▸" : "▾"} {t.branchSectionRemotes}
          </span>
          <span className="font-mono tabular-nums text-[var(--gq-text-muted)]">
            {filteredRemotes.length}
          </span>
        </button>
        {!isCollapsed("remotes", remoteTree.containsCurrent) && (
          filteredRemotes.length === 0 ? (
            <p className="text-[var(--gq-text-subtle)] py-0.5 pl-3">
              {filterQuery.trim() ? t.branchNoMatches : t.branchesEmptyRemotes}
            </p>
          ) : (
            renderBranchFolder(remoteTree, "remote", "remote")
          )
        )}
      </section>

    </div>
  );

  // Context Menu Overlay
  const renderContextMenu = () => {
    if (!contextMenu) return null;
    const { branch, x, y } = contextMenu;
    const linkedTask = findLinkedTaskForBranch(branch, myTasks);
    const hasTaskUrl =
      isSafeHttpUrl(linkedTask?.url) || Boolean(trackerCapabilities?.getTaskUrlForBranch);
    const canDeleteLocal = branch.kind === "LOCAL" && !branch.isCurrent;
    const deleteDisabledReason =
      branch.kind !== "LOCAL"
        ? t.branchesMenuDeleteRemoteDisabled
        : branch.isCurrent
          ? t.branchesMenuDeleteCurrentDisabled
          : undefined;

    return (
      <div
        role="menu"
        aria-label={t.branchesActionsAria.replace("{branch}", branch.name)}
        data-testid="branch-context-menu"
        style={{ left: `${x}px`, top: `${y}px` }}
        className="fixed z-50 w-56 rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl py-1.5 text-xs"
      >
        <div className="px-3 py-1.5 border-b border-[var(--gq-border)] font-mono text-[11px] font-semibold text-[var(--gq-accent-text)] truncate">
          {branch.name}
        </div>

        <button
          type="button"
          role="menuitem"
          disabled={branch.isCurrent || switchBusy}
          onClick={() => void handleStartSwitchBranch(branch)}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
        >
          {t.branchesMenuSwitch}
        </button>

        <button
          type="button"
          role="menuitem"
          onClick={() => {
            setContextMenu(null);
            setCreateDialog({
              open: true,
              startPoint: branch.refname,
              taskKey: branch.taskKey ?? null,
              taskType: linkedTask?.taskType ?? null,
              task: linkedTask ?? null,
            });
          }}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] cursor-pointer"
        >
          {t.branchesMenuCreateFrom}
        </button>

        <div className="my-1 border-t border-[var(--gq-border)]" />

        <button
          type="button"
          role="menuitem"
          disabled={branch.isCurrent || integrateIntoBusy}
          onClick={() => void handleStartIntegrateIntoCurrent(branch)}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
        >
          {t.branchesMenuIntegrateIntoCurrent}
        </button>

        <button
          type="button"
          role="menuitem"
          disabled={branch.isCurrent}
          onClick={() => {
            setContextMenu(null);
            if (!activeProjectId) return;
            setIntegrateCurrentTarget({
              projectId: activeProjectId,
              currentBranch: currentBranchName,
              branch,
            });
          }}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
        >
          {t.branchesMenuIntegrateCurrentInto}
        </button>

        <div className="my-1 border-t border-[var(--gq-border)]" />

        <button
          type="button"
          role="menuitem"
          onClick={() => handleTriggerDiffWithCurrent(branch)}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] cursor-pointer"
        >
          {t.branchesMenuDiffWithCurrent}
        </button>

        <button
          type="button"
          role="menuitem"
          onClick={() => handleTriggerReview(branch)}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] cursor-pointer"
        >
          {t.branchesMenuReview}
        </button>

        <button
          type="button"
          role="menuitem"
          onClick={() => {
            setContextMenu(null);
            void toggleFavoriteBranch(branch.name, activeProjectId ?? undefined);
          }}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] cursor-pointer"
        >
          {branch.isFavorite ? t.branchesMenuUnfavorite : t.branchesMenuFavorite}
        </button>

        <button
          type="button"
          role="menuitem"
          disabled={!hasTaskUrl}
          title={hasTaskUrl ? linkedTask?.url ?? undefined : t.branchesMenuOpenTaskUnavailable}
          onClick={() => {
            setContextMenu(null);
            void handleOpenTaskForBranch(branch, linkedTask);
          }}
          className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
        >
          {t.branchesMenuOpenTask}
        </button>

        <div className="my-1 border-t border-[var(--gq-border)]" />

        <button
          type="button"
          role="menuitem"
          disabled={!canDeleteLocal}
          title={deleteDisabledReason}
          onClick={() => {
            setContextMenu(null);
            if (!activeProjectId) return;
            setDeleteForce(false);
            setDeleteTarget({ projectId: activeProjectId, branch });
          }}
          className="w-full px-3 py-1.5 text-left text-[var(--gq-danger)] hover:bg-[var(--gq-danger-soft)] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
        >
          {t.branchesMenuDeleteLocal}
        </button>
      </div>
    );
  };

  // Shared Modals (Create Branch, Switch Pre-flight, Integrate Confirmations, Delete Local)
  const renderModals = () => (
    <>
      {activeProjectId && (
        <CreateBranchDialog
          open={createDialog.open}
          projectId={activeProjectId}
          initialStartPoint={createDialog.startPoint}
          availableStartPoints={allBranches}
          initialTaskKey={createDialog.taskKey}
          initialTaskType={createDialog.taskType}
          initialTask={createDialog.task}
          onClose={() =>
            setCreateDialog({
              open: false,
              startPoint: null,
              taskKey: null,
              taskType: null,
              task: null,
            })
          }
          onCreated={handleBranchCreated}
        />
      )}

      {transitionDialog && (
        <TaskTransitionDialog
          open={true}
          projectId={transitionDialog.projectId}
          taskKey={transitionDialog.task.key}
          taskTitle={transitionDialog.task.title ?? null}
          taskUrl={transitionDialog.taskUrl}
          currentStatusLabel={transitionDialog.task.statusLabel}
          onClose={() => setTransitionDialog(null)}
          onTransitioned={async (result) => {
            setStatusBanner(
              result.message ??
                t.trackerTransitionSuccess.replace("{key}", transitionDialog.task.key),
            );
            setTaskDetailsRefreshSeq((prev) => prev + 1);
            await refreshTasks(transitionDialog.projectId, { force: true });
          }}
        />
      )}

      {/* Switch Branch Pre-flight Modal */}
      {switchModal && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="switch-preflight-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
            <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
              <h3 className="text-sm font-semibold text-[var(--gq-text)]">
                {t.branchesSwitchPreflightTitle}
              </h3>
              <p className="text-[var(--gq-text-muted)] mt-0.5">
                {t.branchesSwitchPreflightDescription
                  .replace("{current}", switchModal.preflight.currentBranch ?? t.branchDetached)
                  .replace("{target}", switchModal.branch.name)}
              </p>
            </div>
            <div className="p-5 space-y-3 max-h-[60vh] overflow-y-auto">
              {switchModal.preflight.willCreateTrackingBranch && (
                <p className="rounded-lg bg-[var(--gq-accent-soft)] px-3 py-2 text-[var(--gq-accent-text)]">
                  {t.branchesSwitchPreflightCreateTracking.replace(
                    "{branch}",
                    switchModal.preflight.resolvedLocalBranch,
                  )}
                </p>
              )}

              {switchModal.preflight.blockingIssues.length > 0 && (
                <div className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] p-3 space-y-1.5">
                  <p className="font-semibold text-[var(--gq-danger)]">
                    {t.branchesSwitchPreflightBlockedTitle}
                  </p>
                  {switchModal.preflight.blockingIssues.map((issue, idx) => (
                    <div key={`${idx}-${issue.stage}`} className="text-[var(--gq-text)]">
                      <span className="font-semibold">{issue.title}:</span> {issue.message}
                    </div>
                  ))}
                </div>
              )}

              {switchModal.preflight.potentiallyConflictingPaths.length > 0 && (
                <div className="space-y-1">
                  <p className="font-semibold text-[var(--gq-warning)]">
                    {t.branchesSwitchPreflightConflictsTitle.replace(
                      "{count}",
                      String(switchModal.preflight.potentiallyConflictingPaths.length),
                    )}
                  </p>
                  <ul className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2 font-mono text-[11px] space-y-0.5">
                    {switchModal.preflight.potentiallyConflictingPaths.map((p) => (
                      <li key={p} className="truncate">
                        {p}
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {switchModal.preflight.collidingUntrackedPaths.length > 0 && (
                <div className="space-y-1">
                  <p className="font-semibold text-[var(--gq-warning)]">
                    {t.branchesSwitchPreflightUntrackedTitle.replace(
                      "{count}",
                      String(switchModal.preflight.collidingUntrackedPaths.length),
                    )}
                  </p>
                  <ul className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2 font-mono text-[11px] space-y-0.5">
                    {switchModal.preflight.collidingUntrackedPaths.map((p) => (
                      <li key={p} className="truncate">
                        {p}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
              <button
                type="button"
                onClick={() => setSwitchModal(null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="switch-preflight-confirm-btn"
                disabled={!switchModal.preflight.canSwitch || switchBusy}
                onClick={() =>
                  void executeSwitchBranch(
                    switchModal.projectId,
                    switchModal.preflight.targetBranch,
                    switchModal.preflight.resolvedLocalBranch,
                  )
                }
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
              >
                {switchBusy ? t.branchesSwitchBusy : t.branchesSwitchConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Integrate Branch into Current Modal */}
      {integrateIntoModal && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="integrate-into-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
            <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
              <h3 className="text-sm font-semibold text-[var(--gq-text)]">
                {t.branchesIntegrateIntoTitle}
              </h3>
              <p className="text-[var(--gq-text-muted)] mt-0.5">
                {t.branchesIntegrateIntoDescription
                  .replace("{source}", integrateIntoModal.branch.name)
                  .replace("{current}", integrateIntoModal.preflight.currentBranch ?? t.branchDetached)}
              </p>
            </div>
            <div className="p-5 space-y-3 max-h-[60vh] overflow-y-auto">
              {integrateIntoModal.preflight.alreadyMerged && (
                <p className="rounded-lg bg-[var(--gq-success-soft)] px-3 py-2 text-[var(--gq-success)] font-medium">
                  {t.branchesIntegrateAlreadyMerged
                    .replace("{source}", integrateIntoModal.branch.name)
                    .replace(
                      "{current}",
                      integrateIntoModal.preflight.currentBranch ?? t.branchDetached,
                    )}
                </p>
              )}

              {integrateIntoModal.preflight.blockingIssues.length > 0 && (
                <div className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] p-3 space-y-1.5">
                  <p className="font-semibold text-[var(--gq-danger)]">
                    {t.branchesSwitchPreflightBlockedTitle}
                  </p>
                  {integrateIntoModal.preflight.blockingIssues.map((issue, idx) => (
                    <div key={`${idx}-${issue.stage}`} className="text-[var(--gq-text)]">
                      <span className="font-semibold">{issue.title}:</span> {issue.message}
                    </div>
                  ))}
                </div>
              )}

              {integrateIntoModal.preflight.olderFileWarnings.length > 0 && (
                <div
                  data-testid="integrate-older-files-warning"
                  className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] p-3 space-y-2"
                >
                  <p className="font-semibold text-[var(--gq-warning)]">
                    {t.branchesIntegrateOlderFilesTitle.replace(
                      "{count}",
                      String(integrateIntoModal.preflight.olderFileWarnings.length),
                    )}
                  </p>
                  <p className="text-[var(--gq-text-muted)]">
                    {t.branchesIntegrateOlderFilesDescription}
                  </p>
                  <ul className="space-y-1 font-mono text-[11px]">
                    {integrateIntoModal.preflight.olderFileWarnings.map((warn) => (
                      <li
                        key={warn.path}
                        className="flex items-center justify-between gap-2 rounded bg-[var(--gq-surface)] px-2 py-1"
                      >
                        <span className="truncate text-[var(--gq-text)]">{warn.path}</span>
                        <span className="shrink-0 text-[var(--gq-warning)]">
                          {formatAgeDelta(warn.ageDeltaSecs, t)}
                        </span>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
              <button
                type="button"
                onClick={() => setIntegrateIntoModal(null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="integrate-into-confirm-btn"
                disabled={
                  !integrateIntoModal.preflight.canIntegrate ||
                  integrateIntoModal.preflight.alreadyMerged ||
                  integrateIntoBusy
                }
                onClick={() => void handleConfirmIntegrateIntoCurrent()}
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
              >
                {integrateIntoBusy ? t.branchesIntegrateBusy : t.branchesIntegrateConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Integrate Current into Remote Branch Modal */}
      {integrateCurrentTarget && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="integrate-current-into-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
            <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
              <h3 className="text-sm font-semibold text-[var(--gq-text)]">
                {t.branchesIntegrateCurrentIntoTitle}
              </h3>
            </div>
            <div className="p-5 space-y-2 text-[var(--gq-text-muted)]">
              <p>
                {t.branchesIntegrateCurrentIntoDescription
                  .replace("{current}", integrateCurrentTarget.currentBranch ?? t.branchDetached)
                  .replace("{target}", integrateCurrentTarget.branch.name)}
              </p>
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
              <button
                type="button"
                onClick={() => setIntegrateCurrentTarget(null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="integrate-current-into-confirm-btn"
                disabled={integrateCurrentBusy}
                onClick={() => void handleConfirmIntegrateCurrentInto()}
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
              >
                {integrateCurrentBusy
                  ? t.branchesIntegrateBusy
                  : t.branchesIntegrateCurrentIntoConfirmAction.replace(
                      "{target}",
                      integrateCurrentTarget.branch.branchName,
                    )}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Delete Local Branch Confirmation Modal */}
      {deleteTarget && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="delete-branch-confirm-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
            <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
              <h3 className="text-sm font-semibold text-[var(--gq-danger)]">
                {t.branchesDeleteConfirmTitle}
              </h3>
            </div>
            <div className="p-5 space-y-3">
              <p className="text-[var(--gq-text)]">
                {t.branchesDeleteConfirmDescription.replace(
                  "{branch}",
                  deleteTarget.branch.branchName,
                )}
              </p>
              <label className="flex items-start gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 cursor-pointer select-none">
                <input
                  type="checkbox"
                  data-testid="delete-branch-force-checkbox"
                  checked={deleteForce}
                  onChange={(e) => setDeleteForce(e.target.checked)}
                  className="mt-0.5"
                />
                <span>
                  <span className="block font-semibold text-[var(--gq-text)]">
                    {t.branchesDeleteForceLabel}
                  </span>
                  <span className="block text-[11px] text-[var(--gq-text-muted)]">
                    {t.branchesDeleteForceHint}
                  </span>
                </span>
              </label>
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="delete-branch-confirm-btn"
                disabled={deleteBusy}
                onClick={() => void handleConfirmDeleteLocal()}
                className="rounded-lg bg-rose-600 hover:bg-rose-700 disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
              >
                {deleteBusy ? t.branchesDeleteBusy : t.branchesDeleteConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );

  // --- Compact Mode (Classic Layout Left-Split Branch Tree Slot) ---
  if (compact) {
    return (
      <>
        <aside
          aria-label={t.classicBranchTreeTitle}
          data-testid="classic-branch-tree-slot"
          className="md:col-span-5 min-h-0 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden"
        >
          <div className="p-2 border-b border-[var(--gq-border)] flex items-center gap-1.5">
            <input
              type="search"
              value={filterQuery}
              onChange={(e) => setFilterQuery(e.target.value)}
              placeholder={t.classicBranchFilterPlaceholder}
              aria-label={t.classicBranchFilterPlaceholder}
              className="flex-1 min-w-0 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2 py-1 text-xs text-[var(--gq-text)]"
            />
            {activeProjectId && (
              <button
                type="button"
                data-testid="classic-create-branch-btn"
                title={t.branchesNewBranch}
                onClick={() =>
                  setCreateDialog({
                    open: true,
                    startPoint: null,
                    taskKey: null,
                    taskType: null,
                    task: null,
                  })
                }
                className="shrink-0 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2 py-1 text-[11px] font-medium text-[var(--gq-text)] cursor-pointer"
              >
                + {t.branchesNewBranch}
              </button>
            )}
          </div>

          {statusBanner && (
            <div className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-success-soft)] px-2.5 py-1 text-[11px] text-[var(--gq-success)]">
              {statusBanner}
            </div>
          )}

          {renderCategorizedTree()}
        </aside>
        {renderContextMenu()}
        {renderModals()}
      </>
    );
  }

  // --- Full Branches View (Modern Full-Pane & Classic Overlay) ---
  if (!activeProjectId) {
    return (
      <section
        data-testid="branches-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-sm text-[var(--gq-text-muted)]"
      >
        {t.branchesNoProject}
      </section>
    );
  }

  const selectedLinkedTask = selectedBranch ? findLinkedTaskForBranch(selectedBranch, myTasks) : null;
  const selectedHasTaskUrl = isSafeHttpUrl(selectedLinkedTask?.url);
  const selectedCanDelete = Boolean(
    selectedBranch && selectedBranch.kind === "LOCAL" && !selectedBranch.isCurrent,
  );

  return (
    <section
      data-testid="branches-view"
      className="flex flex-col gap-4 h-full min-h-[540px]"
    >
      {/* Header Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-base font-semibold text-[var(--gq-text)]">{t.branchesTitle}</h1>
            {currentBranchName && (
              <span className="rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 font-mono text-xs font-semibold text-[var(--gq-accent-text)]">
                {currentBranchName}
              </span>
            )}
          </div>
          <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">{t.branchesSubtitle}</p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            data-testid="create-branch-open-btn"
            onClick={() =>
              setCreateDialog({
                open: true,
                startPoint: null,
                taskKey: null,
                taskType: null,
                task: null,
              })
            }
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-3.5 py-1.5 text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            + {t.branchesNewBranch}
          </button>

          <button
            type="button"
            disabled={loadingTree}
            onClick={() => void refreshDashboard(activeProjectId)}
            className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.refresh}
          </button>
        </div>
      </div>

      {/* Contextual workflow banner when launched from Classic Integration / Diff buttons */}
      {pendingBranchAction && (
        <div
          role="status"
          data-testid="branch-workflow-banner"
          data-workflow={pendingBranchAction}
          className="flex items-center justify-between gap-2 rounded-lg border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)] px-3 py-2 text-xs text-[var(--gq-accent-text)]"
        >
          <span className="font-medium">
            {pendingBranchAction === "integrate-into-current"
              ? t.branchesWorkflowIntegrateIntoPrompt.replace(
                  "{current}",
                  currentBranchName ?? "HEAD",
                )
              : pendingBranchAction === "integrate-current-into"
                ? t.branchesWorkflowIntegrateCurrentPrompt.replace(
                    "{current}",
                    currentBranchName ?? "HEAD",
                  )
                : t.branchesWorkflowDiffPrompt.replace("{current}", currentBranchName ?? "HEAD")}
          </span>
          <button
            type="button"
            onClick={() => clearPendingBranchAction(activeProjectId ?? undefined)}
            className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--gq-text)] cursor-pointer shrink-0"
          >
            {t.dashboardCancel}
          </button>
        </div>
      )}

      {/* Status feedback banner */}
      {statusBanner && (
        <div
          role="status"
          data-testid="branches-status-banner"
          className="flex items-center justify-between gap-2 rounded-xl border border-emerald-500/40 bg-[var(--gq-success-soft)] px-4 py-2 text-xs text-[var(--gq-success)]"
        >
          <span>{statusBanner}</span>
          <button
            type="button"
            onClick={() => setStatusBanner(null)}
            className="text-[11px] underline cursor-pointer"
          >
            {t.errorDismiss}
          </button>
        </div>
      )}

      {/* Main Split Pane */}
      <div className="flex-1 min-h-0 grid grid-cols-1 lg:grid-cols-12 gap-4">
        {/* Left Pane: Filterable Categorized Branch Tree */}
        <div className="lg:col-span-5 xl:col-span-4 min-h-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden">
          <div className="p-3 border-b border-[var(--gq-border)] flex items-center gap-2">
            <input
              type="search"
              data-testid="branch-filter-input"
              value={filterQuery}
              onChange={(e) => setFilterQuery(e.target.value)}
              placeholder={t.branchesFilterPlaceholder}
              aria-label={t.branchesFilterPlaceholder}
              className="flex-1 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs text-[var(--gq-text)]"
            />
            {filterQuery && (
              <button
                type="button"
                onClick={() => setFilterQuery("")}
                className="rounded-md border border-[var(--gq-border)] px-2 py-1 text-[11px] text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
              >
                {t.branchesFilterClear}
              </button>
            )}
          </div>

          {renderCategorizedTree()}
        </div>

        {/* Right Pane: Task Details Card OR Branch Details, Quick Actions & Diff with Current */}
        <div className="lg:col-span-7 xl:col-span-8 min-h-0 flex flex-col gap-3 overflow-hidden">
          {selectedTask ? (
            <TaskCard
              key={`${activeProjectId}:${selectedTask.key}`}
              projectId={activeProjectId}
              task={selectedTask}
              capabilities={trackerCapabilities}
              matchedBranch={findMatchingBranchForTask(selectedTask, effectiveTree)}
              refreshTrigger={taskDetailsRefreshSeq}
              onSwitchBranch={(branch) => void handleStartSwitchBranch(branch)}
              onCreateBranch={(task) =>
                setCreateDialog({
                  open: true,
                  startPoint: null,
                  taskKey: task.key,
                  taskType: task.taskType ?? null,
                  task,
                })
              }
              onOpenTransition={(task, taskUrl) =>
                setTransitionDialog({
                  projectId: activeProjectId,
                  task,
                  taskUrl: taskUrl ?? task.url ?? null,
                })
              }
              onTaskMutated={() => refreshTasks(activeProjectId, { force: true })}
            />
          ) : !selectedBranch ? (
            <div className="flex-1 flex items-center justify-center rounded-xl border border-dashed border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-center text-xs text-[var(--gq-text-muted)]">
              {t.branchesSelectPrompt}
            </div>
          ) : (
            <>
              {/* Selected Branch Summary & Quick Action Bar */}
              <div
                data-testid="selected-branch-card"
                className="shrink-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
              >
                <div className="flex flex-wrap items-start justify-between gap-2">
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="font-mono text-sm font-semibold text-[var(--gq-text)] break-all">
                        {selectedBranch.name}
                      </h2>
                      {selectedBranch.isCurrent && (
                        <span className="rounded-full bg-[var(--gq-accent-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-accent-text)]">
                          {t.branchesCurrentBadge}
                        </span>
                      )}
                      {selectedBranch.taskKey && (
                        <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[10px] text-[var(--gq-text-muted)]">
                          {t.branchesTaskLinkedBadge}: {selectedBranch.taskKey}
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-3 text-[11px] text-[var(--gq-text-muted)] font-mono">
                      <span>
                        {t.branchesSelectedOidLabel}: {selectedBranch.oid.slice(0, 7)}
                      </span>
                      {selectedBranch.upstream && (
                        <span>
                          {t.branchesUpstreamLabel}: {selectedBranch.upstream}
                        </span>
                      )}
                      {selectedBranch.remoteName && (
                        <span>
                          {t.branchesRemoteLabel}: {selectedBranch.remoteName}
                        </span>
                      )}
                    </div>
                  </div>
                </div>

                {/* Action buttons mirroring context menu */}
                <div className="flex flex-wrap items-center gap-1.5 text-xs">
                  <button
                    type="button"
                    disabled={selectedBranch.isCurrent || switchBusy}
                    onClick={() => void handleStartSwitchBranch(selectedBranch)}
                    className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-45 px-2.5 py-1 font-medium text-white cursor-pointer"
                  >
                    {t.branchesMenuSwitch}
                  </button>

                  <button
                    type="button"
                    onClick={() =>
                      setCreateDialog({
                        open: true,
                        startPoint: selectedBranch.refname,
                        taskKey: selectedBranch.taskKey ?? null,
                        taskType: selectedLinkedTask?.taskType ?? null,
                        task: selectedLinkedTask ?? null,
                      })
                    }
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {t.branchesMenuCreateFrom}
                  </button>

                  <button
                    type="button"
                    disabled={selectedBranch.isCurrent || integrateIntoBusy}
                    onClick={() => void handleStartIntegrateIntoCurrent(selectedBranch)}
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-45 px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {t.branchesMenuIntegrateIntoCurrent}
                  </button>

                  <button
                    type="button"
                    disabled={selectedBranch.isCurrent}
                    onClick={() =>
                      setIntegrateCurrentTarget({
                        projectId: activeProjectId,
                        currentBranch: currentBranchName,
                        branch: selectedBranch,
                      })
                    }
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-45 px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {t.branchesMenuIntegrateCurrentInto}
                  </button>

                  <button
                    type="button"
                    onClick={() => handleTriggerDiffWithCurrent(selectedBranch)}
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {t.branchesMenuDiffWithCurrent}
                  </button>

                  <button
                    type="button"
                    onClick={() => handleTriggerReview(selectedBranch)}
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {t.branchesMenuReview}
                  </button>

                  <button
                    type="button"
                    onClick={() => void toggleFavoriteBranch(selectedBranch.name, activeProjectId)}
                    className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium cursor-pointer"
                  >
                    {selectedBranch.isFavorite
                      ? t.branchesMenuUnfavorite
                      : t.branchesMenuFavorite}
                  </button>

                  {selectedLinkedTask && (
                    <button
                      type="button"
                      data-testid="selected-branch-view-task-btn"
                      onClick={() => selectTaskRow(selectedLinkedTask)}
                      className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium text-[var(--gq-text)] cursor-pointer"
                    >
                      {t.trackerViewDetails} ({selectedLinkedTask.key})
                    </button>
                  )}

                  {selectedLinkedTask &&
                    trackerCapabilities?.getTransitions &&
                    trackerCapabilities?.transitionTask && (
                      <button
                        type="button"
                        data-testid="selected-branch-transition-task-btn"
                        onClick={() =>
                          setTransitionDialog({
                            projectId: activeProjectId,
                            task: selectedLinkedTask,
                            taskUrl: selectedLinkedTask.url ?? null,
                          })
                        }
                        className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium text-[var(--gq-text)] cursor-pointer"
                      >
                        {t.trackerTransitionAction}
                      </button>
                    )}

                  {(selectedHasTaskUrl || Boolean(trackerCapabilities?.getTaskUrlForBranch)) && (
                    <button
                      type="button"
                      data-testid="selected-branch-open-task-btn"
                      onClick={() => void handleOpenTaskForBranch(selectedBranch, selectedLinkedTask)}
                      className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium text-[var(--gq-accent-text)] cursor-pointer"
                    >
                      {t.branchesMenuOpenTask}
                    </button>
                  )}

                  {selectedCanDelete && (
                    <button
                      type="button"
                      onClick={() => {
                        setDeleteForce(false);
                        setDeleteTarget({ projectId: activeProjectId, branch: selectedBranch });
                      }}
                      className="rounded-md border border-rose-500/40 bg-[var(--gq-danger-soft)] hover:opacity-90 px-2.5 py-1 font-medium text-[var(--gq-danger)] cursor-pointer"
                    >
                      {t.branchesMenuDeleteLocal}
                    </button>
                  )}
                </div>
              </div>

              {/* Diff with Current Area (strictly tied to the selected branch and refreshed on HEAD changes) */}
              {diffTargetRef && diffTargetRef === selectedBranch.refname && (
                <div
                  data-testid="branch-diff-panel"
                  className="flex-1 min-h-0 flex flex-col gap-3 overflow-hidden"
                >
                  {/* Diff Controls Header */}
                  <div className="shrink-0 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-3.5 py-2 text-xs">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-[var(--gq-text)]">
                        {t.branchesDiffTitle}
                      </span>
                      <span
                        data-testid="branch-diff-refs-label"
                        className="rounded bg-[var(--gq-accent-soft)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--gq-accent-text)]"
                      >
                        {currentBranchName ?? branchDiff?.baseRef ?? "HEAD"} ↔ {selectedBranch.name}
                      </span>
                      {branchDiff && (
                        <>
                          <span className="rounded bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[11px] text-[var(--gq-text-muted)]">
                            {t.branchesDiffAheadBehind
                              .replace("{ahead}", String(branchDiff.aheadBehind.ahead))
                              .replace("{behind}", String(branchDiff.aheadBehind.behind))}
                          </span>
                          <span className="text-[var(--gq-text-subtle)]">
                            {t.branchesDiffFileCount.replace(
                              "{count}",
                              String(branchDiff.totalCount),
                            )}
                          </span>
                        </>
                      )}
                    </div>

                    <div className="inline-flex rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-0.5 text-[11px]">
                      <button
                        type="button"
                        aria-pressed={!diffThreeDot}
                        onClick={() => setDiffThreeDot(false)}
                        className={
                          !diffThreeDot
                            ? "rounded px-2 py-0.5 font-semibold bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] cursor-pointer"
                            : "rounded px-2 py-0.5 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                        }
                      >
                        {t.branchesDiffModeDirect}
                      </button>
                      <button
                        type="button"
                        aria-pressed={diffThreeDot}
                        onClick={() => setDiffThreeDot(true)}
                        className={
                          diffThreeDot
                            ? "rounded px-2 py-0.5 font-semibold bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] cursor-pointer"
                            : "rounded px-2 py-0.5 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                        }
                      >
                        {t.branchesDiffModeThreeDot}
                      </button>
                    </div>
                  </div>

                  {branchDiffLoading ? (
                    <div className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 text-xs text-[var(--gq-text-muted)]">
                      {t.branchesDiffLoading}
                    </div>
                  ) : !branchDiff || branchDiff.files.length === 0 ? (
                    <div className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 text-xs text-[var(--gq-text-muted)]">
                      {t.branchesDiffEmpty}
                    </div>
                  ) : (
                    <div className="flex-1 min-h-0 grid grid-cols-1 xl:grid-cols-12 gap-3 overflow-hidden">
                      {/* Changed files list */}
                      <div className="xl:col-span-5 min-h-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden">
                        <div className="p-2 border-b border-[var(--gq-border)]">
                          <input
                            type="search"
                            value={diffFileFilter}
                            onChange={(e) => setDiffFileFilter(e.target.value)}
                            placeholder={t.branchesDiffFilterPlaceholder}
                            aria-label={t.branchesDiffFilterPlaceholder}
                            className="w-full rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1 text-xs text-[var(--gq-text)]"
                          />
                        </div>
                        <ul className="flex-1 overflow-y-auto p-1.5 space-y-0.5 text-xs">
                          {filteredDiffFiles.map((file) => {
                            const badge = getDiffStatusBadge(file.status, t);
                            const isActive = selectedDiffFile?.path === file.path;
                            return (
                              <li key={`${file.status}-${file.path}`}>
                                <button
                                  type="button"
                                  onClick={() => setSelectedDiffFile(file)}
                                  className={`w-full flex items-center gap-2 rounded-md px-2 py-1.5 text-left cursor-pointer ${
                                    isActive
                                      ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                                      : "hover:bg-[var(--gq-surface-elevated)] text-[var(--gq-text)]"
                                  }`}
                                >
                                  <span
                                    className={`shrink-0 rounded px-1.5 py-0.2 font-mono text-[10px] font-semibold ${badge.className}`}
                                  >
                                    {badge.code}
                                  </span>
                                  <span className="font-mono text-[11px] truncate" title={file.path}>
                                    {file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}
                                  </span>
                                </button>
                              </li>
                            );
                          })}
                        </ul>
                      </div>

                      {/* Inline Diff Preview */}
                      <div className="xl:col-span-7 min-h-0 flex flex-col overflow-hidden">
                        <InlineDiffViewer
                          filePath={selectedDiffFile?.path ?? null}
                          statusLabel={
                            selectedDiffFile
                              ? getDiffStatusBadge(selectedDiffFile.status, t).label
                              : null
                          }
                          isBinaryAsset={selectedDiffFile?.isBinaryAsset ?? false}
                          diff={adaptRangeDiffToFileDiff(fileDiffResponse)}
                          loading={fileDiffLoading}
                          error={fileDiffError}
                          onRetry={
                            diffTargetRef && selectedDiffFile
                              ? () =>
                                  void loadBranchFileInlineDiff(
                                    diffTargetRef,
                                    diffThreeDot,
                                    selectedDiffFile,
                                  )
                              : undefined
                          }
                          showScopeControls={false}
                          onLaunchDiff={
                            selectedDiffFile ? () => void handleLaunchBranchFileDiff() : undefined
                          }
                          launchingDiff={launchingDiff}
                          launchFeedback={launchFeedback}
                          pluginConnected={pluginConnected}
                        />
                      </div>
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </div>

      {renderContextMenu()}
      {renderModals()}
    </section>
  );
}
