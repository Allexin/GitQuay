import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type AppError,
  type ConflictEntry,
  type ConflictKind,
  type ConflictResolution,
  type FileDiffResponse,
  type ResolvedConflictChoice,
  type TransactionChangeCategory,
  type TransactionReviewItem,
  type TransactionStatusResponse,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";
import { InlineDiffViewer } from "./InlineDiffViewer";

const REVIEW_CATEGORY_ORDER: TransactionChangeCategory[] = [
  "CONFLICTS",
  "AUTO_MERGED",
  "UPDATED",
  "ADDED",
  "DELETED",
  "RENAMED",
];

function getReviewCategoryLabel(cat: TransactionChangeCategory, t: Messages): string {
  switch (cat) {
    case "CONFLICTS":
      return t.conflictsCatConflicts;
    case "AUTO_MERGED":
      return t.conflictsCatAutoMerged;
    case "UPDATED":
      return t.conflictsCatUpdated;
    case "ADDED":
      return t.conflictsCatAdded;
    case "DELETED":
      return t.conflictsCatDeleted;
    case "RENAMED":
      return t.conflictsCatRenamed;
  }
}

function getReviewCategoryBadgeClass(cat: TransactionChangeCategory): string {
  switch (cat) {
    case "CONFLICTS":
      return "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]";
    case "AUTO_MERGED":
      return "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]";
    case "ADDED":
      return "bg-[var(--gq-success-soft)] text-[var(--gq-success)]";
    case "DELETED":
      return "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]";
    case "RENAMED":
      return "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]";
    case "UPDATED":
      return "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]";
  }
}

function getConflictKindLabel(kind: ConflictKind, t: Messages): string {
  switch (kind) {
    case "BOTH_MODIFIED":
      return t.conflictsKindBothModified;
    case "BOTH_ADDED":
      return t.conflictsKindBothAdded;
    case "DELETED_BY_LOCAL":
      return t.conflictsKindDeletedByLocal;
    case "DELETED_BY_SERVER":
      return t.conflictsKindDeletedByServer;
    case "BOTH_DELETED":
      return t.conflictsKindBothDeleted;
  }
}

function getResolutionChoiceLabel(choice: ResolvedConflictChoice, t: Messages): string {
  switch (choice) {
    case "KEEP_LOCAL":
      return t.conflictsKeepLocal;
    case "USE_SERVER":
      return t.conflictsUseServer;
    case "THREE_WAY_MERGE":
      return t.conflictsThreeWayMerge;
    case "MANUAL":
      return t.conflictsResolvedManual;
  }
}

function isBinaryAssetPath(path: string): boolean {
  const lower = path.toLowerCase();
  return lower.endsWith(".uasset") || lower.endsWith(".umap");
}

interface BulkConfirmState {
  resolution: ConflictResolution;
  paths: string[];
}

export function ConflictReviewView() {
  const { t } = useI18n();
  const {
    activeProjectId,
    dashboard,
    projectDataVersion,
    initialTransactionStatus,
    pushError,
    clearLiveTransaction,
    refreshDashboard,
    setActiveView,
  } = useWorkspace();

  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  const [txStatus, setTxStatus] = useState<TransactionStatusResponse | null>(() =>
    !isTauri() && initialTransactionStatus?.projectId === activeProjectId
      ? initialTransactionStatus
      : null,
  );
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<AppError | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [collapsedCategories, setCollapsedCategories] = useState<Record<string, boolean>>({});
  const [selectedConflicts, setSelectedConflicts] = useState<Set<string>>(new Set());
  const [resolvedInSession, setResolvedInSession] = useState<
    Record<string, ResolvedConflictChoice>
  >({});

  // Selected file for inspection/diff
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [diffResponse, setDiffResponse] = useState<FileDiffResponse | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<AppError | null>(null);
  const [diffReloadTick, setDiffReloadTick] = useState(0);
  const [launchingDiff, setLaunchingDiff] = useState(false);
  const [diffFeedback, setDiffFeedback] = useState<string | null>(null);

  // Action busy states & feedback
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const [mergingPath, setMergingPath] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [feedbackBanner, setFeedbackBanner] = useState<{
    tone: "success" | "warning";
    text: string;
  } | null>(null);

  // Confirmation dialogs
  const [bulkConfirm, setBulkConfirm] = useState<BulkConfirmState | null>(null);
  const [rollbackConfirmOpen, setRollbackConfirmOpen] = useState(false);

  const reqSeqRef = useRef(0);
  const diffSeqRef = useRef(0);
  const lastTxIdRef = useRef<string | null>(null);

  // Reset local state when switching projects.
  // Skip initial mount because useState initializers already seeded initial project state;
  // an unconditional mount reset can race with user clicks under React 19 Suspense.
  const prevResetDepsRef = useRef({ activeProjectId, initialTransactionStatus });
  useEffect(() => {
    if (
      prevResetDepsRef.current.activeProjectId === activeProjectId &&
      prevResetDepsRef.current.initialTransactionStatus === initialTransactionStatus
    ) {
      return;
    }
    prevResetDepsRef.current = { activeProjectId, initialTransactionStatus };
    reqSeqRef.current += 1;
    diffSeqRef.current += 1;
    setSelectedConflicts(new Set());
    setResolvedInSession({});
    setSelectedPath(null);
    setLoadError(null);
    setDiffResponse(null);
    setDiffError(null);
    setDiffFeedback(null);
    setFeedbackBanner(null);
    setBulkConfirm(null);
    setRollbackConfirmOpen(false);
    lastTxIdRef.current = null;
    if (isTauri()) {
      setTxStatus(null);
    } else {
      setTxStatus(
        initialTransactionStatus?.projectId === activeProjectId ? initialTransactionStatus : null,
      );
    }
  }, [activeProjectId, initialTransactionStatus]);

  // Escape closes confirmation modal without dismissing ClassicLayout's outer dialog
  useEffect(() => {
    if (!bulkConfirm && !rollbackConfirmOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setBulkConfirm(null);
        setRollbackConfirmOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [bulkConfirm, rollbackConfirmOpen]);

  const loadTransactionState = useCallback(
    async (targetProjectId?: string) => {
      const originProjectId = targetProjectId ?? activeProjectIdRef.current;
      if (!originProjectId) return;
      if (!isTauri()) return;

      const seq = ++reqSeqRef.current;
      setLoading(true);
      setLoadError(null);
      try {
        const res = await commands.getTransactionState(originProjectId);
        if (reqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        if (res.status === "ok") {
          const nextStatus = res.data;
          if (nextStatus.projectId !== originProjectId) return;
          setLoadError(null);
          const nextTxId = nextStatus.activeJournal?.id ?? null;
          if (lastTxIdRef.current !== nextTxId) {
            lastTxIdRef.current = nextTxId;
            setResolvedInSession({});
            setSelectedConflicts(new Set());
          }
          setTxStatus(nextStatus);

          const activeConflictPaths = new Set(nextStatus.conflicts.map((c) => c.path));
          setSelectedConflicts((prev) => {
            const next = new Set<string>();
            for (const p of prev) {
              if (activeConflictPaths.has(p)) {
                next.add(p);
              }
            }
            return next;
          });

          setSelectedPath((prev) => {
            if (
              prev &&
              (activeConflictPaths.has(prev) ||
                (nextStatus.reviewItems ?? []).some((i) => i.path === prev))
            ) {
              return prev;
            }
            return nextStatus.conflicts[0]?.path ?? nextStatus.reviewItems?.[0]?.path ?? null;
          });
        } else {
          setTxStatus(null);
          const normalized = normalizeIpcError(res.error, "tx.status", "get_transaction_state");
          setLoadError(normalized.error);
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadTransactionState(originProjectId),
          });
        }
      } catch (err: unknown) {
        if (reqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        setTxStatus(null);
        const normalized = normalizeIpcError(err, "tx.status", "get_transaction_state");
        setLoadError(normalized.error);
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => loadTransactionState(originProjectId),
        });
      } finally {
        if (reqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setLoading(false);
        }
      }
    },
    [pushError],
  );

  useEffect(() => {
    if (!activeProjectId) return;
    void loadTransactionState(activeProjectId);
  }, [activeProjectId, loadTransactionState, projectDataVersion]);

  const hasMatchingStatus = Boolean(
    activeProjectId && txStatus && txStatus.projectId === activeProjectId,
  );
  const scopedStatus = hasMatchingStatus ? txStatus : null;
  const journal = scopedStatus?.activeJournal ?? null;
  const activeConflicts = useMemo(() => scopedStatus?.conflicts ?? [], [scopedStatus?.conflicts]);

  // Build unified categorized review items, merging active conflicts + backend reviewItems +
  // preserved conflict resolutions (from the persisted journal and current session).
  const allReviewItems = useMemo<TransactionReviewItem[]>(() => {
    const byPath = new Map<string, TransactionReviewItem>();
    const journalResolutions = journal?.resolvedConflicts ?? {};
    const getRecordedResolution = (path: string): ResolvedConflictChoice | null =>
      journalResolutions[path] ?? resolvedInSession[path] ?? null;

    for (const item of scopedStatus?.reviewItems ?? []) {
      const effectiveResolution = item.resolution ?? getRecordedResolution(item.path);
      // Reserve AUTO_MERGED strictly for files merged cleanly by Git without user intervention.
      const normalizedCategory: TransactionChangeCategory =
        effectiveResolution && item.category === "AUTO_MERGED" ? "UPDATED" : item.category;
      byPath.set(item.path, {
        ...item,
        category: normalizedCategory,
        resolution: effectiveResolution,
      });
    }

    // Ensure every active unresolved conflict is present in CONFLICTS category
    for (const conflict of activeConflicts) {
      byPath.set(conflict.path, {
        path: conflict.path,
        oldPath: null,
        category: "CONFLICTS",
        changeCategory: "OTHER",
        isBinaryAsset: isBinaryAssetPath(conflict.path),
        resolved: false,
        resolution: null,
        conflict,
      });
    }

    const inConflictPhase =
      journal?.state === "MERGE_CONFLICTS" || journal?.state === "LOCAL_CONFLICTS";
    const recordedEntries: Array<[string, ResolvedConflictChoice]> = [];
    const seenRecorded = new Set<string>();
    for (const [path, choice] of Object.entries(journalResolutions)) {
      if (choice) {
        recordedEntries.push([path, choice]);
        seenRecorded.add(path);
      }
    }
    for (const [path, choice] of Object.entries(resolvedInSession)) {
      if (!seenRecorded.has(path)) {
        recordedEntries.push([path, choice]);
      }
    }

    // While still inside a conflict phase, keep resolved conflicts visible under CONFLICTS with
    // their chosen resolution so the user can review their picks before clicking Continue.
    // Once in READY_TO_REVIEW, keep backend review items in their actual delta category (with
    // preserved `resolution`) without re-injecting discarded Keep Local paths.
    for (const [resolvedPath, choice] of recordedEntries) {
      if (activeConflicts.some((c) => c.path === resolvedPath)) continue;
      const existing = byPath.get(resolvedPath);
      if (inConflictPhase) {
        byPath.set(resolvedPath, {
          path: resolvedPath,
          oldPath: existing?.oldPath ?? null,
          category: "CONFLICTS",
          changeCategory: existing?.changeCategory ?? "OTHER",
          isBinaryAsset: existing?.isBinaryAsset ?? isBinaryAssetPath(resolvedPath),
          resolved: true,
          resolution: existing?.resolution ?? choice,
          conflict: null,
        });
      } else if (!isTauri() && !existing && choice !== "KEEP_LOCAL") {
        byPath.set(resolvedPath, {
          path: resolvedPath,
          oldPath: null,
          category: "UPDATED",
          changeCategory: "OTHER",
          isBinaryAsset: isBinaryAssetPath(resolvedPath),
          resolved: true,
          resolution: choice,
          conflict: null,
        });
      }
    }

    return Array.from(byPath.values()).sort((a, b) => a.path.localeCompare(b.path));
  }, [activeConflicts, journal?.resolvedConflicts, journal?.state, resolvedInSession, scopedStatus?.reviewItems]);

  const selectedReviewItem = useMemo(
    () => allReviewItems.find((item) => item.path === selectedPath) ?? null,
    [allReviewItems, selectedPath],
  );

  // Load transaction-aware inline diff for selected file
  const journalId = journal?.id ?? null;
  const journalState = journal?.state ?? null;
  const selectedOldPath = selectedReviewItem?.oldPath ?? null;

  useEffect(() => {
    setDiffFeedback(null);
    if (!activeProjectId || !journalId || !selectedPath) {
      setDiffResponse(null);
      setDiffError(null);
      setDiffLoading(false);
      return;
    }
    if (!isTauri()) {
      setDiffError(null);
      setDiffLoading(false);
      return;
    }

    const originProjectId = activeProjectId;
    const seq = ++diffSeqRef.current;
    setDiffLoading(true);
    setDiffError(null);
    void commands
      .getTransactionFileDiff({
        projectId: originProjectId,
        transactionId: journalId,
        path: selectedPath,
        oldPath: selectedOldPath,
      })
      .then((res) => {
        if (diffSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        if (res.status === "ok") {
          setDiffResponse(res.data);
          setDiffError(null);
        } else {
          const normalized = normalizeIpcError(
            res.error,
            "tx.diff.inline",
            "get_transaction_file_diff",
          );
          setDiffResponse(null);
          setDiffError(normalized.error);
        }
      })
      .catch((err: unknown) => {
        if (diffSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          const normalized = normalizeIpcError(
            err,
            "tx.diff.inline",
            "get_transaction_file_diff",
          );
          setDiffResponse(null);
          setDiffError(normalized.error);
        }
      })
      .finally(() => {
        if (diffSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setDiffLoading(false);
        }
      });
  }, [
    activeProjectId,
    journalId,
    journalState,
    selectedPath,
    selectedOldPath,
    projectDataVersion,
    diffReloadTick,
  ]);

  const filteredItems = useMemo(() => {
    const query = searchQuery.trim().toLowerCase();
    if (!query) return allReviewItems;
    return allReviewItems.filter((item) => {
      if (item.path.toLowerCase().includes(query)) return true;
      if (item.oldPath && item.oldPath.toLowerCase().includes(query)) return true;
      if (
        item.conflict &&
        getConflictKindLabel(item.conflict.kind, t).toLowerCase().includes(query)
      ) {
        return true;
      }
      return getReviewCategoryLabel(item.category, t).toLowerCase().includes(query);
    });
  }, [allReviewItems, searchQuery, t]);

  const groupedItems = useMemo(() => {
    const groups: Record<TransactionChangeCategory, TransactionReviewItem[]> = {
      CONFLICTS: [],
      AUTO_MERGED: [],
      UPDATED: [],
      ADDED: [],
      DELETED: [],
      RENAMED: [],
    };
    for (const item of filteredItems) {
      groups[item.category].push(item);
    }
    return groups;
  }, [filteredItems]);

  const unresolvedConflictPaths = useMemo(
    () => activeConflicts.map((c) => c.path),
    [activeConflicts],
  );

  const bulkTargetPaths = useMemo(() => {
    const checked = unresolvedConflictPaths.filter((p) => selectedConflicts.has(p));
    return checked.length > 0 ? checked : unresolvedConflictPaths;
  }, [selectedConflicts, unresolvedConflictPaths]);

  const toggleConflictSelected = useCallback((path: string) => {
    setSelectedConflicts((prev) => {
      const next = new Set(prev);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      return next;
    });
  }, []);

  const handleResolvePaths = useCallback(
    async (paths: string[], resolution: ConflictResolution) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !journal || !hasMatchingStatus || paths.length === 0) return;
      const isSingle = paths.length === 1;
      if (isSingle) {
        setBusyPath(paths[0]);
      } else {
        setActionBusy(true);
      }
      setFeedbackBanner(null);

      try {
        if (!isTauri()) {
          setResolvedInSession((prev) => {
            const next = { ...prev };
            for (const p of paths) next[p] = resolution;
            return next;
          });
          setTxStatus((prev) =>
            prev && prev.projectId === originProjectId
              ? {
                  ...prev,
                  conflicts: prev.conflicts.filter((c) => !paths.includes(c.path)),
                }
              : prev,
          );
          setBulkConfirm(null);
          return;
        }

        const res = await commands.resolveTransactionConflict({
          projectId: originProjectId,
          transactionId: journal.id,
          paths,
          resolution,
        });

        if (res.status === "ok") {
          if (activeProjectIdRef.current === originProjectId) {
            setBulkConfirm(null);
            setResolvedInSession((prev) => {
              const next = { ...prev };
              for (const p of paths) next[p] = resolution;
              return next;
            });
            setTxStatus((prev) =>
              prev && prev.projectId === originProjectId
                ? {
                    ...prev,
                    activeJournal: res.data.journal,
                    conflicts: res.data.conflicts,
                  }
                : prev,
            );
            await Promise.all([
              loadTransactionState(originProjectId),
              refreshDashboard(originProjectId),
            ]);
          } else {
            await refreshDashboard(originProjectId);
          }
        } else {
          if (activeProjectIdRef.current === originProjectId) {
            setBulkConfirm(null);
          }
          const normalized = normalizeIpcError(
            res.error,
            "tx.workflow.resolve",
            "resolve_transaction_conflict",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            transactionId: journal.id,
          });
        }
      } catch (err: unknown) {
        if (activeProjectIdRef.current === originProjectId) {
          setBulkConfirm(null);
        }
        const normalized = normalizeIpcError(
          err,
          "tx.workflow.resolve",
          "resolve_transaction_conflict",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      } finally {
        if (activeProjectIdRef.current === originProjectId) {
          setBusyPath(null);
          setActionBusy(false);
        }
      }
    },
    [hasMatchingStatus, journal, loadTransactionState, pushError, refreshDashboard],
  );

  const handleThreeWayMerge = useCallback(
    async (path: string) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !journal || !hasMatchingStatus) return;
      setMergingPath(path);
      setFeedbackBanner(null);

      try {
        if (!isTauri()) {
          setResolvedInSession((prev) => ({ ...prev, [path]: "THREE_WAY_MERGE" }));
          setTxStatus((prev) =>
            prev && prev.projectId === originProjectId
              ? { ...prev, conflicts: prev.conflicts.filter((c) => c.path !== path) }
              : prev,
          );
          setFeedbackBanner({
            tone: "success",
            text: t.conflictsMergeResultResolved.replace("{path}", path),
          });
          return;
        }

        const res = await commands.launchTransactionMergeTool({
          projectId: originProjectId,
          transactionId: journal.id,
          path,
        });
        if (res.status === "ok") {
          if (activeProjectIdRef.current === originProjectId) {
            const { mergeResult, step } = res.data;
            setTxStatus((prev) =>
              prev && prev.projectId === originProjectId
                ? {
                    ...prev,
                    activeJournal: step.journal,
                    conflicts: step.conflicts,
                  }
                : prev,
            );
            if (mergeResult.resolved) {
              setResolvedInSession((prev) => ({ ...prev, [path]: "THREE_WAY_MERGE" }));
              setFeedbackBanner({
                tone: "success",
                text: t.conflictsMergeResultResolved.replace("{path}", path),
              });
            } else {
              const msg =
                mergeResult.status === "UNMODIFIED"
                  ? t.conflictsMergeResultUnmodified.replace("{path}", path)
                  : mergeResult.status === "CONFLICT_MARKERS_REMAIN"
                    ? t.conflictsMergeResultMarkersRemain.replace("{path}", path)
                    : t.conflictsMergeResultNonZero
                        .replace("{path}", path)
                        .replace("{code}", String(mergeResult.exitCode));
              setFeedbackBanner({ tone: "warning", text: msg });
            }
            await Promise.all([
              loadTransactionState(originProjectId),
              refreshDashboard(originProjectId),
            ]);
          } else {
            await refreshDashboard(originProjectId);
          }
        } else {
          const normalized = normalizeIpcError(
            res.error,
            "tx.workflow.merge_tool",
            "launch_transaction_merge_tool",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            transactionId: journal.id,
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(
          err,
          "tx.workflow.merge_tool",
          "launch_transaction_merge_tool",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      } finally {
        if (activeProjectIdRef.current === originProjectId) {
          setMergingPath(null);
        }
      }
    },
    [hasMatchingStatus, journal, loadTransactionState, pushError, refreshDashboard, t],
  );

  const handleContinueTransaction = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !journal || !hasMatchingStatus) return;
    setActionBusy(true);
    setFeedbackBanner(null);

    try {
      if (!isTauri()) {
        setTxStatus((prev) =>
          prev && prev.projectId === originProjectId && prev.activeJournal
            ? {
                ...prev,
                activeJournal: { ...prev.activeJournal, state: "READY_TO_REVIEW" },
              }
            : prev,
        );
        return;
      }

      const res = await commands.continueTransaction({
        projectId: originProjectId,
        transactionId: journal.id,
      });
      if (res.status === "ok") {
        if (activeProjectIdRef.current === originProjectId) {
          const nextConflictPaths = new Set(res.data.conflicts.map((c) => c.path));
          // Preserve prior resolution choices through READY_TO_REVIEW; only drop paths that
          // re-entered a new conflict phase (e.g. Phase 1 -> Phase 2 conflict on the same file).
          setResolvedInSession((prev) => {
            const next: Record<string, ResolvedConflictChoice> = {};
            for (const [p, choice] of Object.entries(prev)) {
              if (!nextConflictPaths.has(p)) {
                next[p] = choice;
              }
            }
            return next;
          });
          setSelectedConflicts(new Set());
          setTxStatus((prev) =>
            prev && prev.projectId === originProjectId
              ? {
                  ...prev,
                  activeJournal: res.data.journal,
                  conflicts: res.data.conflicts,
                }
              : prev,
          );
          await Promise.all([
            loadTransactionState(originProjectId),
            refreshDashboard(originProjectId),
          ]);
        } else {
          await refreshDashboard(originProjectId);
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "tx.workflow.continue",
          "continue_transaction",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "tx.workflow.continue", "continue_transaction");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
        transactionId: journal.id,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setActionBusy(false);
      }
    }
  }, [hasMatchingStatus, journal, loadTransactionState, pushError, refreshDashboard]);

  const handleApplyUpdate = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !journal || !hasMatchingStatus) return;
    setActionBusy(true);
    setFeedbackBanner(null);

    try {
      if (!isTauri()) {
        setTxStatus((prev) =>
          prev && prev.projectId === originProjectId
            ? { ...prev, activeJournal: null, conflicts: [], reviewItems: [] }
            : prev,
        );
        setFeedbackBanner({
          tone: "success",
          text: t.conflictsAppliedSuccess.replace("{count}", "0"),
        });
        return;
      }

      const res = await commands.applyTransaction({
        projectId: originProjectId,
        transactionId: journal.id,
      });
      if (res.status === "ok") {
        clearLiveTransaction(originProjectId);
        if (res.data.afterUpdateWarning) {
          pushError(res.data.afterUpdateWarning, {
            projectId: originProjectId,
          });
        }
        if (activeProjectIdRef.current === originProjectId) {
          setResolvedInSession({});
          setFeedbackBanner({
            tone: "success",
            text: t.conflictsAppliedSuccess.replace(
              "{count}",
              String(res.data.changedFiles.length),
            ),
          });
          await Promise.all([
            loadTransactionState(originProjectId),
            refreshDashboard(originProjectId),
          ]);
        } else {
          await refreshDashboard(originProjectId);
        }
      } else {
        const normalized = normalizeIpcError(res.error, "tx.workflow.apply", "apply_transaction");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "tx.workflow.apply", "apply_transaction");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
        transactionId: journal.id,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setActionBusy(false);
      }
    }
  }, [clearLiveTransaction, hasMatchingStatus, journal, loadTransactionState, pushError, refreshDashboard, t]);

  const handleConfirmRollback = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !journal || !hasMatchingStatus) return;
    setActionBusy(true);
    setFeedbackBanner(null);

    try {
      if (!isTauri()) {
        setRollbackConfirmOpen(false);
        setTxStatus((prev) =>
          prev && prev.projectId === originProjectId
            ? { ...prev, activeJournal: null, conflicts: [], reviewItems: [] }
            : prev,
        );
        setFeedbackBanner({ tone: "success", text: t.conflictsRolledBackSuccess });
        return;
      }

      const res = await commands.cancelTransaction({
        projectId: originProjectId,
        transactionId: journal.id,
      });
      if (res.status === "ok") {
        clearLiveTransaction(originProjectId);
        if (activeProjectIdRef.current === originProjectId) {
          setRollbackConfirmOpen(false);
          setResolvedInSession({});
          setFeedbackBanner({ tone: "success", text: t.conflictsRolledBackSuccess });
          await Promise.all([
            loadTransactionState(originProjectId),
            refreshDashboard(originProjectId),
          ]);
        } else {
          await refreshDashboard(originProjectId);
        }
      } else {
        if (activeProjectIdRef.current === originProjectId) {
          setRollbackConfirmOpen(false);
        }
        const normalized = normalizeIpcError(res.error, "tx.workflow.cancel", "cancel_transaction");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current === originProjectId) {
        setRollbackConfirmOpen(false);
      }
      const normalized = normalizeIpcError(err, "tx.workflow.cancel", "cancel_transaction");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
        transactionId: journal.id,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setActionBusy(false);
      }
    }
  }, [clearLiveTransaction, hasMatchingStatus, journal, loadTransactionState, pushError, refreshDashboard, t]);

  const handleLaunchTransactionDiff = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !journal || !selectedPath || !hasMatchingStatus) return;
    setLaunchingDiff(true);
    setDiffFeedback(null);
    try {
      if (!isTauri()) {
        setDiffFeedback(t.changesDiffLaunchedProxy);
        return;
      }
      const res = await commands.launchTransactionFileDiff({
        projectId: originProjectId,
        transactionId: journal.id,
        path: selectedPath,
        oldPath: selectedOldPath,
      });
      if (activeProjectIdRef.current !== originProjectId) return;
      if (res.status === "ok") {
        setDiffFeedback(
          res.data.method === "LIVE_UNREAL_EDITOR_PLUGIN"
            ? t.changesDiffLaunchedPlugin
            : res.data.method === "UNREAL_MERGE_PROXY"
              ? t.changesDiffLaunchedProxy
              : t.changesDiffLaunchedExternal,
        );
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "tx.diff.launch",
          "launch_transaction_file_diff",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          transactionId: journal.id,
        });
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current !== originProjectId) return;
      const normalized = normalizeIpcError(err, "tx.diff.launch", "launch_transaction_file_diff");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
        transactionId: journal.id,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setLaunchingDiff(false);
      }
    }
  }, [hasMatchingStatus, journal, pushError, selectedOldPath, selectedPath, t]);

  if (!activeProjectId) {
    return (
      <section
        data-testid="conflicts-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-sm text-[var(--gq-text-muted)]"
      >
        {t.conflictsNoProject}
      </section>
    );
  }

  if (loading && !hasMatchingStatus) {
    return (
      <section
        data-testid="conflicts-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-sm text-[var(--gq-text-muted)]"
      >
        {t.conflictsLoading}
      </section>
    );
  }

  if (!journal) {
    if (loadError) {
      return (
        <section
          data-testid="conflicts-view"
          className="rounded-xl border border-rose-500/40 bg-[var(--gq-danger-soft)] p-6 space-y-4"
        >
          <div role="alert" data-testid="conflicts-load-error" className="space-y-1.5">
            <h1 className="text-lg font-semibold text-[var(--gq-danger)]">
              {t.conflictsLoadErrorTitle}
            </h1>
            <p className="text-sm font-medium text-[var(--gq-text)]">{loadError.title}</p>
            <p className="text-xs text-[var(--gq-text-muted)]">{loadError.message}</p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="conflicts-retry-load-btn"
              onClick={() => void loadTransactionState(activeProjectId)}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-3.5 py-2 text-xs font-semibold text-white cursor-pointer"
            >
              {t.changesDiffRetry}
            </button>
            <button
              type="button"
              onClick={() => setActiveView("dashboard")}
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-2 text-xs font-medium cursor-pointer"
            >
              {t.conflictsBackToDashboard}
            </button>
          </div>
        </section>
      );
    }

    return (
      <section
        data-testid="conflicts-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 space-y-4"
      >
        {feedbackBanner && (
          <div
            data-testid="conflict-feedback-banner"
            className="rounded-lg border border-emerald-500/40 bg-[var(--gq-success-soft)] px-3 py-2 text-xs text-[var(--gq-success)]"
          >
            {feedbackBanner.text}
          </div>
        )}
        <div data-testid="conflicts-empty-state" className="space-y-2">
          <h1 className="text-lg font-semibold">{t.conflictsEmptyTitle}</h1>
          <p className="text-sm text-[var(--gq-text-muted)]">{t.conflictsEmptyDescription}</p>
        </div>
        <button
          type="button"
          onClick={() => setActiveView("dashboard")}
          className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-2 text-xs font-medium cursor-pointer"
        >
          {t.conflictsBackToDashboard}
        </button>
      </section>
    );
  }

  const isPhase1 = journal.state === "MERGE_CONFLICTS";
  const isPhase2 = journal.state === "LOCAL_CONFLICTS";
  const isReadyToReview = journal.state === "READY_TO_REVIEW";
  const showTwoPhaseIndicator = journal.hasLocalChanges || isPhase1 || isPhase2;
  const unresolvedCount = activeConflicts.length;
  const canContinuePhase =
    hasMatchingStatus && (isPhase1 || isPhase2) && unresolvedCount === 0 && !actionBusy;
  const canApplyUpdate =
    hasMatchingStatus && isReadyToReview && unresolvedCount === 0 && !actionBusy;

  const opLabel =
    journal.operation === "pull"
      ? t.txOpPull
      : journal.operation === "integrate"
        ? t.txOpIntegrate
        : t.txOpSwitchBranch;

  const phaseHeadline = isPhase1
    ? t.conflictsPhase1Title
    : isPhase2
      ? t.conflictsPhase2Title
      : t.conflictsReviewPhaseTitle;

  const phaseDescription = isPhase1
    ? t.conflictsPhase1Description
    : isPhase2
      ? t.conflictsPhase2Description
      : t.conflictsReviewPhaseDescription;

  const renderConflictCardDetails = (conflict: ConflictEntry) => (
    <div
      data-testid="conflict-side-availability"
      className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 space-y-2 text-xs"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="font-semibold text-[var(--gq-text)]">
          {t.conflictsPreviewAvailability}
        </span>
        <span className="rounded bg-[var(--gq-danger-soft)] px-2 py-0.5 font-medium text-[var(--gq-danger)]">
          {getConflictKindLabel(conflict.kind, t)}
        </span>
      </div>
      <dl className="grid grid-cols-3 gap-2">
        <div className="rounded bg-[var(--gq-surface)] px-2 py-1.5 border border-[var(--gq-border)]">
          <dt className="text-[10px] uppercase text-[var(--gq-text-subtle)]">
            {t.conflictsSideBase}
          </dt>
          <dd className="font-medium">
            {conflict.hasBase ? t.conflictsSidePresent : t.conflictsSideAbsent}
          </dd>
        </div>
        <div className="rounded bg-[var(--gq-surface)] px-2 py-1.5 border border-[var(--gq-border)]">
          <dt className="text-[10px] uppercase text-[var(--gq-text-subtle)]">
            {t.conflictsSideLocal}
          </dt>
          <dd className="font-medium">
            {conflict.hasLocal ? t.conflictsSidePresent : t.conflictsSideAbsent}
          </dd>
        </div>
        <div className="rounded bg-[var(--gq-surface)] px-2 py-1.5 border border-[var(--gq-border)]">
          <dt className="text-[10px] uppercase text-[var(--gq-text-subtle)]">
            {t.conflictsSideServer}
          </dt>
          <dd className="font-medium">
            {conflict.hasServer ? t.conflictsSidePresent : t.conflictsSideAbsent}
          </dd>
        </div>
      </dl>
    </div>
  );

  const matchingDashboard = dashboard?.projectId === activeProjectId ? dashboard : null;

  return (
    <div data-testid="conflicts-view" className="space-y-4">
      {/* Header & Transaction Context */}
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-lg font-semibold tracking-tight">{t.conflictsTitle}</h1>
            <span className="rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-xs font-medium text-[var(--gq-accent-text)]">
              {opLabel}
            </span>
            <span
              data-testid="conflicts-remaining-badge"
              className={
                unresolvedCount > 0
                  ? "rounded-full bg-[var(--gq-danger-soft)] px-2.5 py-0.5 text-xs font-semibold text-[var(--gq-danger)]"
                  : "rounded-full bg-[var(--gq-success-soft)] px-2.5 py-0.5 text-xs font-semibold text-[var(--gq-success)]"
              }
            >
              {unresolvedCount > 0
                ? t.conflictsRemainingBadge.replace("{count}", String(unresolvedCount))
                : t.conflictsAllResolvedBadge}
            </span>
          </div>
          <p className="text-xs font-mono text-[var(--gq-text-muted)]">
            {journal.originalBranch ?? journal.originalHead.slice(0, 8)} ← {journal.targetRef} ·{" "}
            {t.recoveryTxIdLabel}: {journal.id}
          </p>
        </div>

        <button
          type="button"
          disabled={loading}
          onClick={() => void loadTransactionState(activeProjectId)}
          className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium cursor-pointer"
        >
          {t.refresh}
        </button>
      </div>

      {/* Phase 1 / Phase 2 / Review Stepper */}
      <section
        aria-label={t.conflictsPhaseIndicatorLabel}
        data-testid="conflict-phase-indicator"
        data-active-phase={journal.state}
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
      >
        <div className="grid grid-cols-1 md:grid-cols-3 gap-2">
          {/* Phase 1 */}
          <div
            data-testid="phase-step-1"
            data-status={isPhase1 ? "active" : "completed"}
            className={`rounded-lg border px-3 py-2 text-xs ${
              isPhase1
                ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] font-semibold"
                : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] text-[var(--gq-text-muted)]"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span>{t.conflictsPhase1Title}</span>
              {!isPhase1 && <span className="text-[var(--gq-success)]">✓</span>}
            </div>
          </div>

          {/* Phase 2 (shown prominently for 2-phase transactions) */}
          {showTwoPhaseIndicator && (
            <div
              data-testid="phase-step-2"
              data-status={isPhase2 ? "active" : isReadyToReview ? "completed" : "pending"}
              className={`rounded-lg border px-3 py-2 text-xs ${
                isPhase2
                  ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] font-semibold"
                  : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] text-[var(--gq-text-muted)]"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span>{t.conflictsPhase2Title}</span>
                {isReadyToReview && <span className="text-[var(--gq-success)]">✓</span>}
              </div>
            </div>
          )}

          {/* Review & Apply */}
          <div
            data-testid="phase-step-review"
            data-status={isReadyToReview ? "active" : "pending"}
            className={`rounded-lg border px-3 py-2 text-xs ${
              isReadyToReview
                ? "border-emerald-500/60 bg-[var(--gq-success-soft)] text-[var(--gq-success)] font-semibold"
                : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] text-[var(--gq-text-muted)]"
            }`}
          >
            {t.conflictsReviewPhaseTitle}
          </div>
        </div>

        <div className="space-y-0.5">
          <p className="text-sm font-semibold text-[var(--gq-text)]">{phaseHeadline}</p>
          <p className="text-xs text-[var(--gq-text-muted)]">{phaseDescription}</p>
        </div>
      </section>

      {feedbackBanner && (
        <div
          data-testid="conflict-feedback-banner"
          className={
            feedbackBanner.tone === "success"
              ? "rounded-xl border border-emerald-500/40 bg-[var(--gq-success-soft)] px-4 py-2.5 text-xs text-[var(--gq-success)]"
              : "rounded-xl border border-amber-500/40 bg-[var(--gq-warning-soft)] px-4 py-2.5 text-xs text-[var(--gq-warning)]"
          }
        >
          {feedbackBanner.text}
        </div>
      )}

      {/* Bulk Resolve Toolbar (visible when unresolved conflicts exist) */}
      {unresolvedCount > 0 && (
        <div
          data-testid="conflict-bulk-toolbar"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-2.5 text-xs"
        >
          <span className="font-medium text-[var(--gq-text-muted)]">
            {t.conflictsBulkSelectedLabel.replace("{count}", String(bulkTargetPaths.length))}
          </span>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="bulk-keep-local-btn"
              disabled={!hasMatchingStatus || actionBusy || bulkTargetPaths.length === 0}
              onClick={() =>
                setBulkConfirm({ resolution: "KEEP_LOCAL", paths: bulkTargetPaths })
              }
              className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
            >
              {t.conflictsBulkKeepLocal}
            </button>
            <button
              type="button"
              data-testid="bulk-use-server-btn"
              disabled={!hasMatchingStatus || actionBusy || bulkTargetPaths.length === 0}
              onClick={() =>
                setBulkConfirm({ resolution: "USE_SERVER", paths: bulkTargetPaths })
              }
              className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
            >
              {t.conflictsBulkUseServer}
            </button>
          </div>
        </div>
      )}

      {/* Main Split: Categorized Change Tree + Right Inspection Pane */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 min-h-[420px]">
        {/* Categorized Change & Conflict Tree */}
        <section
          aria-label={t.conflictsTitle}
          data-testid="conflict-categorized-tree"
          className="xl:col-span-7 flex flex-col max-h-[600px] rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] overflow-hidden"
        >
          <div className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3">
            <input
              type="search"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t.conflictsSearchPlaceholder}
              aria-label={t.conflictsSearchPlaceholder}
              className="w-full rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2.5 py-1.5 text-xs text-[var(--gq-text)]"
            />
          </div>

          <div className="flex-1 min-h-0 overflow-y-auto p-2.5 space-y-3">
            {filteredItems.length === 0 ? (
              <p className="p-4 text-xs text-[var(--gq-text-muted)]">{t.conflictsNoMatches}</p>
            ) : (
              REVIEW_CATEGORY_ORDER.map((category) => {
                const items = groupedItems[category];
                if (items.length === 0) return null;
                const collapsed = Boolean(collapsedCategories[category]);

                return (
                  <div
                    key={category}
                    data-testid={`review-category-${category}`}
                    className="space-y-1.5"
                  >
                    <button
                      type="button"
                      onClick={() =>
                        setCollapsedCategories((prev) => ({
                          ...prev,
                          [category]: !prev[category],
                        }))
                      }
                      className="w-full flex items-center justify-between gap-2 rounded-md bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs cursor-pointer"
                    >
                      <span className="font-semibold uppercase tracking-wider text-[11px] text-[var(--gq-text-subtle)]">
                        {collapsed ? "▸" : "▾"} {getReviewCategoryLabel(category, t)}
                      </span>
                      <span
                        className={`rounded-full px-2 py-0.2 font-mono text-[10px] font-semibold tabular-nums ${getReviewCategoryBadgeClass(category)}`}
                      >
                        {items.length}
                      </span>
                    </button>

                    {!collapsed && (
                      <div className="space-y-1">
                        {items.map((item) => {
                          const isSelected = selectedPath === item.path;
                          const isUnresolvedConflict =
                            item.category === "CONFLICTS" && !item.resolved && item.conflict;
                          const rowBusy = busyPath === item.path || mergingPath === item.path;

                          return (
                            <div
                              key={`${category}-${item.path}`}
                              data-testid={`review-item-${item.path}`}
                              className={`rounded-lg border px-2.5 py-2 text-xs space-y-2 transition-colors ${
                                isSelected
                                  ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50"
                                  : "border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-elevated)]"
                              }`}
                            >
                              <div className="flex items-start justify-between gap-2">
                                <div className="flex items-start gap-2 min-w-0 flex-1">
                                  {isUnresolvedConflict && (
                                    <input
                                      type="checkbox"
                                      checked={selectedConflicts.has(item.path)}
                                      aria-label={t.conflictsSelectConflictAria.replace(
                                        "{path}",
                                        item.path,
                                      )}
                                      onChange={() => toggleConflictSelected(item.path)}
                                      className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--gq-accent)] cursor-pointer"
                                    />
                                  )}

                                  <button
                                    type="button"
                                    onClick={() => setSelectedPath(item.path)}
                                    className="min-w-0 flex-1 text-left cursor-pointer"
                                  >
                                    <p className="font-mono font-medium text-[var(--gq-text)] break-all">
                                      {item.oldPath ? `${item.oldPath} → ${item.path}` : item.path}
                                    </p>
                                    {item.conflict && (
                                      <p className="text-[11px] text-[var(--gq-text-muted)]">
                                        {getConflictKindLabel(item.conflict.kind, t)}
                                      </p>
                                    )}
                                  </button>
                                </div>

                                <span
                                  data-testid={`review-status-${item.path}`}
                                  data-resolution={item.resolution ?? undefined}
                                  className={
                                    isUnresolvedConflict
                                      ? "shrink-0 rounded-full bg-[var(--gq-danger-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-danger)]"
                                      : "shrink-0 rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]"
                                  }
                                >
                                  {isUnresolvedConflict
                                    ? t.conflictsStatusUnresolved
                                    : item.resolution
                                      ? `${t.conflictsStatusResolved} · ${getResolutionChoiceLabel(item.resolution, t)}`
                                      : t.conflictsStatusResolved}
                                </span>
                              </div>

                              {/* Explicit Keep Local / Use Server / 3-Way Merge controls */}
                              {isUnresolvedConflict && (
                                <div className="flex flex-wrap items-center gap-1.5 pl-5">
                                  <button
                                    type="button"
                                    data-testid={`keep-local-${item.path}`}
                                    disabled={!hasMatchingStatus || rowBusy || actionBusy}
                                    onClick={() => void handleResolvePaths([item.path], "KEEP_LOCAL")}
                                    className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-accent-soft)] hover:text-[var(--gq-accent-text)] disabled:opacity-50 px-2.5 py-1 text-[11px] font-medium cursor-pointer"
                                  >
                                    {t.conflictsKeepLocal}
                                  </button>

                                  <button
                                    type="button"
                                    data-testid={`use-server-${item.path}`}
                                    disabled={!hasMatchingStatus || rowBusy || actionBusy}
                                    onClick={() => void handleResolvePaths([item.path], "USE_SERVER")}
                                    className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-accent-soft)] hover:text-[var(--gq-accent-text)] disabled:opacity-50 px-2.5 py-1 text-[11px] font-medium cursor-pointer"
                                  >
                                    {t.conflictsUseServer}
                                  </button>

                                  <button
                                    type="button"
                                    data-testid={`three-way-merge-${item.path}`}
                                    disabled={!hasMatchingStatus || rowBusy || actionBusy}
                                    onClick={() => void handleThreeWayMerge(item.path)}
                                    className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-2.5 py-1 text-[11px] font-medium text-white cursor-pointer"
                                  >
                                    {mergingPath === item.path
                                      ? t.conflictsMergingBusy
                                      : t.conflictsThreeWayMerge}
                                  </button>
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </section>

        {/* Right Pane: Selected File Metadata & Transaction-Aware Diff Preview */}
        <div className="xl:col-span-5 flex flex-col gap-3 max-h-[600px]">
          {selectedReviewItem?.conflict && renderConflictCardDetails(selectedReviewItem.conflict)}

          <InlineDiffViewer
            filePath={selectedPath}
            statusLabel={
              selectedReviewItem
                ? getReviewCategoryLabel(selectedReviewItem.category, t)
                : null
            }
            isBinaryAsset={selectedReviewItem?.isBinaryAsset ?? false}
            diff={diffResponse}
            loading={diffLoading}
            error={diffError}
            onRetry={selectedPath ? () => setDiffReloadTick((n) => n + 1) : undefined}
            showScopeControls={false}
            onLaunchDiff={selectedPath ? () => void handleLaunchTransactionDiff() : undefined}
            launchingDiff={launchingDiff}
            launchFeedback={diffFeedback}
            pluginConnected={Boolean(matchingDashboard?.pluginStatus.connected)}
          />
        </div>
      </div>

      {/* Footer Actions: Continue / Apply Update / Cancel & Rollback */}
      <footer
        data-testid="conflict-footer-actions"
        className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-3"
      >
        <button
          type="button"
          data-testid="cancel-rollback-btn"
          disabled={!hasMatchingStatus || actionBusy}
          onClick={() => setRollbackConfirmOpen(true)}
          className="rounded-lg border border-rose-500/50 bg-[var(--gq-danger-soft)] hover:bg-rose-500/25 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-[var(--gq-danger)] cursor-pointer"
        >
          {t.conflictsCancelRollback}
        </button>

        <div className="flex flex-wrap items-center gap-2">
          {(isPhase1 || isPhase2) && (
            <button
              type="button"
              data-testid="continue-phase-btn"
              disabled={!canContinuePhase}
              onClick={() => void handleContinueTransaction()}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-45 px-4 py-2 text-xs font-semibold text-white cursor-pointer"
            >
              {isPhase1 && journal.hasLocalChanges
                ? t.conflictsContinuePhase2
                : t.conflictsContinueToReview}
            </button>
          )}

          <button
            type="button"
            data-testid="apply-update-btn"
            disabled={!canApplyUpdate}
            title={!canApplyUpdate ? t.conflictsApplyDisabledTooltip : undefined}
            onClick={() => void handleApplyUpdate()}
            className="rounded-lg bg-emerald-600 hover:bg-emerald-700 disabled:opacity-45 px-4 py-2 text-xs font-semibold text-white cursor-pointer"
          >
            {t.conflictsApplyUpdate}
          </button>
        </div>
      </footer>

      {/* Bulk Resolve Confirmation Modal */}
      {bulkConfirm && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="bulk-resolve-confirm-dialog"
          className="fixed inset-0 z-[60] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl p-5 space-y-4">
            <div className="space-y-1">
              <h3 className="text-base font-semibold text-[var(--gq-text)]">
                {t.conflictsBulkConfirmTitle}
              </h3>
              <p className="text-xs text-[var(--gq-text-muted)]">
                {(bulkConfirm.resolution === "KEEP_LOCAL"
                  ? t.conflictsBulkConfirmKeepLocal
                  : t.conflictsBulkConfirmUseServer
                ).replace("{count}", String(bulkConfirm.paths.length))}
              </p>
            </div>

            <ul className="max-h-48 overflow-y-auto rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 font-mono text-xs space-y-1">
              {bulkConfirm.paths.map((path) => (
                <li key={path} className="truncate">
                  {path}
                </li>
              ))}
            </ul>

            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                disabled={actionBusy}
                onClick={() => setBulkConfirm(null)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="bulk-resolve-confirm-submit-btn"
                disabled={actionBusy}
                onClick={() => void handleResolvePaths(bulkConfirm.paths, bulkConfirm.resolution)}
                className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white cursor-pointer"
              >
                {t.conflictsBulkConfirmAction.replace(
                  "{count}",
                  String(bulkConfirm.paths.length),
                )}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Cancel & Rollback Confirmation Modal */}
      {rollbackConfirmOpen && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="rollback-confirm-dialog"
          className="fixed inset-0 z-[60] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl p-5 space-y-4">
            <div className="space-y-1">
              <h3 className="text-base font-semibold text-[var(--gq-text)]">
                {t.conflictsRollbackConfirmTitle}
              </h3>
              <p className="text-xs text-[var(--gq-text-muted)]">
                {t.conflictsRollbackConfirmDescription}
              </p>
            </div>

            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                disabled={actionBusy}
                onClick={() => setRollbackConfirmOpen(false)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="rollback-confirm-submit-btn"
                disabled={actionBusy}
                onClick={() => void handleConfirmRollback()}
                className="rounded-md bg-rose-600 hover:bg-rose-700 disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white cursor-pointer"
              >
                {t.conflictsRollbackConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
