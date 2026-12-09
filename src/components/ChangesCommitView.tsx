import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type AppError,
  type ChangeCategory,
  type FileDiffResponse,
  type FileDiffScope,
  type LfsLockItem,
  type LocalChangeItem,
  type LocalChangesResponse,
  type WorldPartitionLabelItem,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import {
  buildChangeFileTree,
  isWorldPartitionPath,
  type FileTreeFolderNode,
  type FileTreeNode,
} from "../lib/fileTree";
import { useWorkspace } from "../store/workspaceStore";
import { InlineDiffViewer } from "./InlineDiffViewer";

type ListDisplayMode = "flat" | "tree";

const CATEGORY_ORDER: ChangeCategory[] = ["CONTENT", "SOURCE", "OTHER", "LOCAL_IGNORE"];

function getCategoryLabel(category: ChangeCategory, t: Messages): string {
  switch (category) {
    case "CONTENT":
      return t.changesCategoryContent;
    case "SOURCE":
      return t.changesCategorySource;
    case "OTHER":
      return t.changesCategoryOther;
    case "LOCAL_IGNORE":
      return t.changesCategoryLocalIgnore;
  }
}

function getStatusBadge(
  item: LocalChangeItem,
  t: Messages,
): { code: string; label: string; className: string } {
  if (item.isUnmerged || item.kind === "UNMERGED") {
    return {
      code: "UU",
      label: t.changesStatusUnmerged,
      className: "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]",
    };
  }
  if (item.isUntracked || item.kind === "UNTRACKED") {
    return {
      code: "??",
      label: t.changesStatusUntracked,
      className: "bg-[var(--gq-success-soft)] text-[var(--gq-success)]",
    };
  }
  if (item.kind === "RENAMED_OR_COPIED") {
    const isCopy = item.indexStatus === "C" || item.worktreeStatus === "C";
    return {
      code: isCopy ? "C" : "R",
      label: isCopy ? t.changesStatusCopied : t.changesStatusRenamed,
      className: "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]",
    };
  }
  if (item.indexStatus === "D" || item.worktreeStatus === "D") {
    return {
      code: "D",
      label: t.changesStatusDeleted,
      className: "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]",
    };
  }
  if (item.indexStatus === "A" || item.worktreeStatus === "A") {
    return {
      code: "A",
      label: t.changesStatusAdded,
      className: "bg-[var(--gq-success-soft)] text-[var(--gq-success)]",
    };
  }
  return {
    code: "M",
    label: t.changesStatusModified,
    className: "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]",
  };
}

function normalizePathKey(path: string): string {
  return path.replace(/\\/g, "/").replace(/^\.\//, "");
}

function hasExistingTrackerPrefix(trimmedMsg: string, trimmedPrefix: string): boolean {
  const msgLower = trimmedMsg.toLowerCase();
  const prefixLower = trimmedPrefix.toLowerCase();

  if (msgLower.startsWith(prefixLower)) {
    const rest = msgLower.slice(prefixLower.length);
    if (rest.length === 0 || !/^[a-z0-9]/.test(rest)) {
      return true;
    }
  }

  const firstToken = trimmedPrefix.split(/\s+/)[0] ?? "";
  const taskKeyMatch = firstToken.match(/([A-Za-z][A-Za-z0-9]*-\d+)/);
  if (taskKeyMatch) {
    const keyLower = taskKeyMatch[1].toLowerCase();
    const unbracketed = msgLower.startsWith("[") ? msgLower.slice(1) : msgLower;
    if (unbracketed.startsWith(keyLower)) {
      const rest = unbracketed.slice(keyLower.length);
      if (rest.length === 0 || /^[\s:\-#\])/\r\n]/.test(rest)) {
        return true;
      }
    }
  }

  return false;
}

function applyTrackerCommitPrefix(message: string, prefix: string | null): string {
  if (!prefix) return message;
  const trimmedPrefix = prefix.trim();
  if (!trimmedPrefix) return message;
  const trimmedMsg = message.trimStart();
  if (hasExistingTrackerPrefix(trimmedMsg, trimmedPrefix)) {
    return message;
  }
  const normalizedPrefix = /\s$/.test(prefix) ? prefix : `${prefix} `;
  return `${normalizedPrefix}${trimmedMsg}`;
}

export function ChangesCommitView() {
  const { t } = useI18n();
  const {
    activeProjectId,
    dashboard,
    lfsLocks,
    projectDataVersion,
    tasksVersion,
    initialLocalChanges,
    initialFileDiffs,
    pushError,
    refreshDashboard,
    refreshLfsLocks,
    setActiveView,
    activeMcpUiRequest,
    mcpCommitInFlight,
    setMcpCommitInFlight,
    mcpPartialCommit,
    setMcpPartialCommit,
    resolveMcpUiRequest,
    cancelActiveMcpUiRequest,
  } = useWorkspace();

  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  const [changes, setChanges] = useState<LocalChangesResponse | null>(() =>
    !isTauri() && initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null,
  );
  const [loading, setLoading] = useState(false);
  const [displayMode, setDisplayMode] = useState<ListDisplayMode>("flat");
  const [searchQuery, setSearchQuery] = useState("");
  const [collapsedCategories, setCollapsedCategories] = useState<Record<string, boolean>>({});
  const [collapsedFolders, setCollapsedFolders] = useState<Record<string, boolean>>({});

  // Checked file paths for commit / revert
  const [checkedPaths, setCheckedPaths] = useState<Set<string>>(() => {
    const initial =
      !isTauri() && initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null;
    if (!initial) return new Set();
    return new Set(initial.items.filter((i) => i.defaultSelected).map((i) => i.path));
  });
  // Tracks paths whose checkbox state was already initialized from defaultSelected so refreshes preserve user choices
  const seenPathsRef = useRef<Set<string>>(
    new Set(
      !isTauri() && initialLocalChanges?.projectId === activeProjectId
        ? initialLocalChanges.items.map((item) => item.path)
        : [],
    ),
  );

  // Selected file for diff preview
  const [selectedPath, setSelectedPath] = useState<string | null>(() => {
    const initial =
      !isTauri() && initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null;
    return initial?.items[0]?.path ?? null;
  });
  const selectedPathRef = useRef<string | null>(selectedPath);
  selectedPathRef.current = selectedPath;
  const [diffScope, setDiffScope] = useState<FileDiffScope>("HEAD");
  const [diffResponse, setDiffResponse] = useState<FileDiffResponse | null>(() => {
    const initial =
      !isTauri() && initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null;
    const firstPath = initial?.items[0]?.path ?? null;
    return firstPath ? (initialFileDiffs[firstPath] ?? null) : null;
  });
  const [diffLoading, setDiffLoading] = useState(false);
  const [launchingDiff, setLaunchingDiff] = useState(false);
  const [diffFeedback, setDiffFeedback] = useState<string | null>(null);

  // World Partition async metadata
  const [wpLabelsByPath, setWpLabelsByPath] = useState<Record<string, WorldPartitionLabelItem>>({});
  const [wpLoading, setWpLoading] = useState(false);

  // Commit & Push state
  const [commitMessage, setCommitMessage] = useState("");
  const [autoPrefixEnabled, setAutoPrefixEnabled] = useState<boolean>(
    () => initialLocalChanges?.autoPrefixEnabled ?? true,
  );
  const [autoPrefixTouched, setAutoPrefixTouched] = useState(false);
  const [commitBusy, setCommitBusy] = useState(false);
  const [pushBusy, setPushBusy] = useState(false);
  const [ignoreBusyPath, setIgnoreBusyPath] = useState<string | null>(null);
  const [revealBusyPath, setRevealBusyPath] = useState<string | null>(null);
  const [statusBanner, setStatusBanner] = useState<string | null>(null);
  const [lfsWarnings, setLfsWarnings] = useState<AppError[]>([]);

  // Guarded Safe Revert confirmation modal
  const [revertConfirmPaths, setRevertConfirmPaths] = useState<string[] | null>(null);
  const [revertBusy, setRevertBusy] = useState(false);

  // Monotonic sequence guards for stale async responses
  const listReqSeqRef = useRef(0);
  const diffReqSeqRef = useRef(0);
  const wpReqSeqRef = useRef(0);
  // Tracks which MCP UI requestId has already pre-filled this view so subsequent user edits aren't clobbered.
  const appliedMcpCommitIdRef = useRef<string | null>(null);
  const appliedMcpDiffIdRef = useRef<string | null>(null);
  // Tracks a pending MCP `show_diff` waiting for `commands.getFileDiff` to finish loading (or fail).
  const pendingShowDiffRef = useRef<{
    requestId: string;
    projectId: string;
    filePath: string;
    wasInChangesList: boolean;
  } | null>(null);
  const activeMcpCommitRef = useRef<{ requestId: string; projectId: string } | null>(null);
  const activeMcpShowDiffRef = useRef<{
    requestId: string;
    projectId: string;
    filePath: string;
  } | null>(null);
  const mcpPartialCommitRef = useRef(mcpPartialCommit);
  mcpPartialCommitRef.current = mcpPartialCommit;
  const currentBranchRef = useRef<string | null>(null);
  const resolveMcpUiRequestRef = useRef(resolveMcpUiRequest);
  resolveMcpUiRequestRef.current = resolveMcpUiRequest;

  const cancelPendingShowDiffIfNeeded = useCallback((nextSelectedPath?: string | null) => {
    const pending = pendingShowDiffRef.current;
    if (!pending) return;
    if (nextSelectedPath && pending.filePath === nextSelectedPath) {
      return;
    }
    pendingShowDiffRef.current = null;
    void resolveMcpUiRequestRef.current(pending.requestId, {
      kind: "SHOW_DIFF",
      status: "cancelled",
      filePath: pending.filePath,
    });
  }, []);

  // If the user leaves the Changes view (unmounts) while an inline `show_diff` fetch is still
  // pending, cancel it cleanly instead of leaving it stuck at the head of the MCP queue.
  useEffect(() => {
    return () => {
      cancelPendingShowDiffIfNeeded();
    };
  }, [cancelPendingShowDiffIfNeeded]);

  // Defensively clear all per-project state on project switch (in addition to keyed remount in SharedViewRouter).
  // Skip the initial mount because useState initializers already seeded state for the initial project;
  // running an unconditional reset in a passive mount effect can race with user clicks under React 19 Suspense.
  const prevResetDepsRef = useRef({ activeProjectId, initialLocalChanges });
  useEffect(() => {
    if (
      prevResetDepsRef.current.activeProjectId === activeProjectId &&
      prevResetDepsRef.current.initialLocalChanges === initialLocalChanges
    ) {
      return;
    }
    prevResetDepsRef.current = { activeProjectId, initialLocalChanges };
    cancelPendingShowDiffIfNeeded();
    listReqSeqRef.current += 1;
    diffReqSeqRef.current += 1;
    wpReqSeqRef.current += 1;
    seenPathsRef.current = new Set();
    setSelectedPath(null);
    setDiffResponse(null);
    setDiffFeedback(null);
    setWpLabelsByPath({});
    setWpLoading(false);
    setCommitMessage("");
    setStatusBanner(null);
    setLfsWarnings([]);
    setRevertConfirmPaths(null);
    setAutoPrefixTouched(false);

    if (isTauri()) {
      setChanges(null);
      setCheckedPaths(new Set());
      return;
    }

    const matchingInitial =
      initialLocalChanges && initialLocalChanges.projectId === activeProjectId
        ? initialLocalChanges
        : null;
    setChanges(matchingInitial);
    if (matchingInitial) {
      const defaults = new Set(
        matchingInitial.items.filter((i) => i.defaultSelected).map((i) => i.path),
      );
      for (const item of matchingInitial.items) {
        seenPathsRef.current.add(item.path);
      }
      setCheckedPaths(defaults);
      setSelectedPath(matchingInitial.items[0]?.path ?? null);
      setAutoPrefixEnabled(matchingInitial.autoPrefixEnabled);
    } else {
      setCheckedPaths(new Set());
    }
  }, [activeProjectId, cancelPendingShowDiffIfNeeded, initialLocalChanges]);

  // Escape inside revert confirmation dialog should close only the confirmation modal
  useEffect(() => {
    if (!revertConfirmPaths) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setRevertConfirmPaths(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [revertConfirmPaths]);

  const loadLocalChanges = useCallback(
    async (targetProjectId?: string) => {
      const originProjectId = targetProjectId ?? activeProjectIdRef.current;
      if (!originProjectId) return;
      if (!isTauri()) {
        return;
      }

      const seq = ++listReqSeqRef.current;
      setLoading(true);
      try {
        const res = await commands.listLocalChanges(originProjectId);
        if (listReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }

        if (res.status === "ok") {
          const data = res.data;
          if (data.projectId !== originProjectId) {
            return;
          }
          setChanges(data);
          if (!autoPrefixTouched) {
            setAutoPrefixEnabled(data.autoPrefixEnabled);
          }

          const currentItemMap = new Map(data.items.map((item) => [item.path, item]));
          const preserveMcpSelection = Boolean(
            activeMcpCommitRef.current &&
              activeMcpCommitRef.current.projectId === originProjectId &&
              appliedMcpCommitIdRef.current === activeMcpCommitRef.current.requestId,
          );
          setCheckedPaths((prev) => {
            const next = new Set<string>();
            for (const item of data.items) {
              if (seenPathsRef.current.has(item.path)) {
                if (prev.has(item.path)) {
                  next.add(item.path);
                }
              } else if (!preserveMcpSelection && item.defaultSelected) {
                next.add(item.path);
              }
            }
            seenPathsRef.current = new Set(data.items.map((item) => item.path));
            return next;
          });

          const pendingShow = pendingShowDiffRef.current;
          if (pendingShow && pendingShow.projectId === originProjectId) {
            if (currentItemMap.has(pendingShow.filePath) || !pendingShow.wasInChangesList) {
              // Keep the MCP-requested diff file selected while its diff loads (updating
              // `wasInChangesList` if it now appears in the working-tree Changes list).
              pendingShow.wasInChangesList = currentItemMap.has(pendingShow.filePath);
              selectedPathRef.current = pendingShow.filePath;
              setSelectedPath(pendingShow.filePath);
            } else {
              // The requested file disappeared from Changes (e.g. reverted externally during fetch);
              // cancel the pending `show_diff` so it never strands the MCP queue.
              const nextSelected = data.items[0]?.path ?? null;
              cancelPendingShowDiffIfNeeded(nextSelected);
              selectedPathRef.current = nextSelected;
              setSelectedPath(nextSelected);
            }
          } else {
            const prevSelected = selectedPathRef.current;
            const nextSelected =
              prevSelected && currentItemMap.has(prevSelected)
                ? prevSelected
                : (data.items[0]?.path ?? null);
            selectedPathRef.current = nextSelected;
            setSelectedPath(nextSelected);
          }
        } else {
          setChanges(null);
          setCheckedPaths(new Set());
          const normalized = normalizeIpcError(res.error, "changes.list", "list_local_changes");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadLocalChanges(originProjectId),
          });
          const pendingShow = activeMcpShowDiffRef.current;
          if (pendingShow && pendingShow.projectId === originProjectId) {
            appliedMcpDiffIdRef.current = pendingShow.requestId;
            pendingShowDiffRef.current = null;
            void resolveMcpUiRequest(pendingShow.requestId, {
              kind: "SHOW_DIFF",
              status: "failed",
              filePath: pendingShow.filePath,
              error: normalized.error.message,
            });
          }
        }
      } catch (err: unknown) {
        if (listReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        setChanges(null);
        setCheckedPaths(new Set());
        const normalized = normalizeIpcError(err, "changes.list", "list_local_changes");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => loadLocalChanges(originProjectId),
        });
        const pendingShow = activeMcpShowDiffRef.current;
        if (pendingShow && pendingShow.projectId === originProjectId) {
          appliedMcpDiffIdRef.current = pendingShow.requestId;
          pendingShowDiffRef.current = null;
          void resolveMcpUiRequest(pendingShow.requestId, {
            kind: "SHOW_DIFF",
            status: "failed",
            filePath: pendingShow.filePath,
            error: normalized.error.message,
          });
        }
      } finally {
        if (listReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setLoading(false);
        }
      }
    },
    [autoPrefixTouched, cancelPendingShowDiffIfNeeded, pushError, resolveMcpUiRequest],
  );

  useEffect(() => {
    if (!activeProjectId) return;
    void loadLocalChanges(activeProjectId);
  }, [activeProjectId, loadLocalChanges, projectDataVersion, tasksVersion]);

  const hasMatchingData = Boolean(
    activeProjectId && changes && changes.projectId === activeProjectId,
  );
  const scopedChanges = hasMatchingData ? changes : null;

  const activeMcpCommit =
    activeMcpUiRequest &&
    activeMcpUiRequest.projectId === activeProjectId &&
    activeMcpUiRequest.payload.kind === "PREPARE_COMMIT"
      ? { requestId: activeMcpUiRequest.requestId, ...activeMcpUiRequest.payload }
      : null;

  activeMcpCommitRef.current = activeMcpCommit
    ? { requestId: activeMcpCommit.requestId, projectId: activeProjectId ?? "" }
    : null;

  const activeMcpShowDiff =
    activeMcpUiRequest &&
    activeMcpUiRequest.projectId === activeProjectId &&
    activeMcpUiRequest.payload.kind === "SHOW_DIFF"
      ? { requestId: activeMcpUiRequest.requestId, ...activeMcpUiRequest.payload }
      : null;

  const activeMcpShowDiffId = activeMcpShowDiff?.requestId ?? null;
  activeMcpShowDiffRef.current = activeMcpShowDiff
    ? {
        requestId: activeMcpShowDiff.requestId,
        projectId: activeProjectId ?? "",
        filePath: activeMcpShowDiff.filePath,
      }
    : null;

  // Apply MCP `prepare_commit` pre-checked files & pre-filled commit message once changes are loaded.
  useEffect(() => {
    if (!activeMcpCommit || !scopedChanges) {
      return;
    }
    if (appliedMcpCommitIdRef.current === activeMcpCommit.requestId) {
      return;
    }
    appliedMcpCommitIdRef.current = activeMcpCommit.requestId;

    const requestedSet = new Set(activeMcpCommit.files.map((p) => normalizePathKey(p)));
    const matchedPaths: string[] = [];
    for (const item of scopedChanges.items) {
      if (requestedSet.has(normalizePathKey(item.path))) {
        matchedPaths.push(item.path);
      }
    }

    seenPathsRef.current = new Set(scopedChanges.items.map((item) => item.path));
    setCheckedPaths(new Set(matchedPaths));
    if (matchedPaths.length > 0) {
      setSelectedPath(matchedPaths[0]);
    }

    const prefix = activeMcpCommit.suggestedPrefix ?? scopedChanges.suggestedCommitPrefix ?? null;
    if (prefix && scopedChanges.autoPrefixEnabled) {
      // Pre-fill the editable commit draft with the applicable tracker prefix (deduplicated)
      // and disable automatic re-prefixing on submit so the user's edited text is sent verbatim.
      setCommitMessage(applyTrackerCommitPrefix(activeMcpCommit.message, prefix));
      setAutoPrefixEnabled(false);
      setAutoPrefixTouched(true);
    } else {
      setCommitMessage(activeMcpCommit.message);
      setAutoPrefixEnabled(scopedChanges.autoPrefixEnabled);
      setAutoPrefixTouched(true);
    }
  }, [activeMcpCommit, scopedChanges]);

  // Apply MCP `show_diff` by selecting the target file; in Tauri mode resolution happens only
  // after `commands.getFileDiff` finishes loading (or reports failure) in the diff effect below.
  useEffect(() => {
    if (!activeMcpShowDiff || !scopedChanges || !activeProjectId) {
      return;
    }
    if (appliedMcpDiffIdRef.current === activeMcpShowDiff.requestId) {
      return;
    }
    appliedMcpDiffIdRef.current = activeMcpShowDiff.requestId;

    const targetNorm = normalizePathKey(activeMcpShowDiff.filePath);
    const matchingItem = scopedChanges.items.find((item) => normalizePathKey(item.path) === targetNorm);
    const chosenPath = matchingItem?.path ?? activeMcpShowDiff.filePath;
    selectedPathRef.current = chosenPath;
    setSelectedPath(chosenPath);

    if (!isTauri()) {
      void resolveMcpUiRequest(activeMcpShowDiff.requestId, {
        kind: "SHOW_DIFF",
        status: "shown",
        filePath: chosenPath,
      });
      return;
    }

    pendingShowDiffRef.current = {
      requestId: activeMcpShowDiff.requestId,
      projectId: activeProjectId,
      filePath: chosenPath,
      wasInChangesList: Boolean(matchingItem),
    };
  }, [activeMcpShowDiff, activeProjectId, resolveMcpUiRequest, scopedChanges]);

  // Async World Partition actor label lookup for __ExternalActors__ / __ExternalObjects__ paths
  const wpPathsKey = useMemo(() => {
    const items = scopedChanges?.items ?? [];
    const wpPaths = items
      .filter((item) => isWorldPartitionPath(item.path))
      .map((item) => item.path)
      .sort();
    return wpPaths.join("\0");
  }, [scopedChanges?.items]);

  const matchingDashboard = dashboard?.projectId === activeProjectId ? dashboard : null;
  const pluginConnected = Boolean(matchingDashboard?.pluginStatus.connected);
  const isUnrealProject = matchingDashboard?.adapterId === "unreal";

  useEffect(() => {
    if (!activeProjectId || !wpPathsKey || !isTauri() || !isUnrealProject || !pluginConnected) {
      setWpLoading(false);
      return;
    }

    const originProjectId = activeProjectId;
    const paths = wpPathsKey.split("\0").filter(Boolean);
    const seq = ++wpReqSeqRef.current;
    setWpLoading(true);

    void commands
      .getWorldPartitionLabels({ projectId: originProjectId, paths })
      .then((res) => {
        if (wpReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        if (res.status === "ok" && res.data.pluginConnected) {
          const map: Record<string, WorldPartitionLabelItem> = {};
          for (const item of res.data.items) {
            map[item.path] = item;
          }
          setWpLabelsByPath(map);
        }
      })
      .catch(() => {
        // Non-fatal: World Partition metadata is optional enrichment.
      })
      .finally(() => {
        if (wpReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setWpLoading(false);
        }
      });
  }, [activeProjectId, wpPathsKey, isUnrealProject, pluginConnected]);

  // Load inline diff when selected file or scope changes
  useEffect(() => {
    setDiffFeedback(null);
    if (!activeProjectId || !hasMatchingData || !selectedPath) {
      setDiffResponse(null);
      setDiffLoading(false);
      return;
    }
    if (!isTauri()) {
      setDiffResponse(initialFileDiffs[selectedPath] ?? null);
      setDiffLoading(false);
      return;
    }

    const originProjectId = activeProjectId;
    const requestedPath = selectedPath;
    const seq = ++diffReqSeqRef.current;
    setDiffLoading(true);
    void commands
      .getFileDiff({
        projectId: originProjectId,
        path: requestedPath,
        scope: diffScope,
      })
      .then((res) => {
        if (diffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        const pendingShow = pendingShowDiffRef.current;
        const matchesPendingShow = Boolean(
          pendingShow &&
            pendingShow.projectId === originProjectId &&
            pendingShow.filePath === requestedPath,
        );
        if (res.status === "ok") {
          setDiffResponse(res.data);
          if (matchesPendingShow && pendingShow) {
            pendingShowDiffRef.current = null;
            void resolveMcpUiRequest(pendingShow.requestId, {
              kind: "SHOW_DIFF",
              status: "shown",
              filePath: requestedPath,
            });
          }
        } else {
          setDiffResponse(null);
          const normalized = normalizeIpcError(res.error, "diff.inline", "get_file_diff");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
          });
          if (matchesPendingShow && pendingShow) {
            pendingShowDiffRef.current = null;
            void resolveMcpUiRequest(pendingShow.requestId, {
              kind: "SHOW_DIFF",
              status: "failed",
              filePath: requestedPath,
              error: normalized.error.message,
            });
          }
        }
      })
      .catch((err: unknown) => {
        if (diffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) return;
        setDiffResponse(null);
        const normalized = normalizeIpcError(err, "diff.inline", "get_file_diff");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
        const pendingShow = pendingShowDiffRef.current;
        if (
          pendingShow &&
          pendingShow.projectId === originProjectId &&
          pendingShow.filePath === requestedPath
        ) {
          pendingShowDiffRef.current = null;
          void resolveMcpUiRequest(pendingShow.requestId, {
            kind: "SHOW_DIFF",
            status: "failed",
            filePath: requestedPath,
            error: normalized.error.message,
          });
        }
      })
      .finally(() => {
        if (diffReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setDiffLoading(false);
        }
      });
  }, [
    activeMcpShowDiffId,
    activeProjectId,
    hasMatchingData,
    initialFileDiffs,
    selectedPath,
    diffScope,
    projectDataVersion,
    pushError,
    resolveMcpUiRequest,
  ]);

  const lfsLockByPath = useMemo(() => {
    const map = new Map<string, LfsLockItem>();
    if (lfsLocks && lfsLocks.projectId === activeProjectId) {
      for (const lock of lfsLocks.locks) {
        map.set(normalizePathKey(lock.path), lock);
      }
    }
    return map;
  }, [activeProjectId, lfsLocks]);

  const allItems = useMemo(() => scopedChanges?.items ?? [], [scopedChanges?.items]);

  const filteredItems = useMemo(() => {
    const query = searchQuery.trim().toLowerCase();
    if (!query) return allItems;
    return allItems.filter((item) => {
      if (item.path.toLowerCase().includes(query)) return true;
      if (item.origPath && item.origPath.toLowerCase().includes(query)) return true;
      const badge = getStatusBadge(item, t);
      if (badge.label.toLowerCase().includes(query) || badge.code.toLowerCase().includes(query)) {
        return true;
      }
      const lock = lfsLockByPath.get(normalizePathKey(item.path));
      if (lock?.owner && lock.owner.toLowerCase().includes(query)) return true;
      const wp = wpLabelsByPath[item.path];
      if (wp?.actorLabel && wp.actorLabel.toLowerCase().includes(query)) return true;
      if (wp?.assetClass && wp.assetClass.toLowerCase().includes(query)) return true;
      if (wp?.outerMap && wp.outerMap.toLowerCase().includes(query)) return true;
      return false;
    });
  }, [allItems, lfsLockByPath, searchQuery, t, wpLabelsByPath]);

  const groupedItems = useMemo(() => {
    const groups: Record<ChangeCategory, LocalChangeItem[]> = {
      CONTENT: [],
      SOURCE: [],
      OTHER: [],
      LOCAL_IGNORE: [],
    };
    for (const item of filteredItems) {
      groups[item.category].push(item);
    }
    return groups;
  }, [filteredItems]);

  const fileTree = useMemo(() => buildChangeFileTree(filteredItems), [filteredItems]);

  const selectedItem = useMemo(
    () => allItems.find((item) => item.path === selectedPath) ?? null,
    [allItems, selectedPath],
  );

  const selectedPathsList = useMemo(
    () => allItems.filter((item) => checkedPaths.has(item.path)).map((item) => item.path),
    [allItems, checkedPaths],
  );

  const checkedIgnoredCount = useMemo(
    () => allItems.filter((item) => item.isLocallyIgnored && checkedPaths.has(item.path)).length,
    [allItems, checkedPaths],
  );

  const togglePathChecked = useCallback((path: string) => {
    setCheckedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      return next;
    });
  }, []);

  const toggleGroupChecked = useCallback((paths: string[]) => {
    setCheckedPaths((prev) => {
      const allSelected = paths.length > 0 && paths.every((p) => prev.has(p));
      const next = new Set(prev);
      for (const p of paths) {
        if (allSelected) {
          next.delete(p);
        } else {
          next.add(p);
        }
      }
      return next;
    });
  }, []);

  const selectAllVisible = useCallback(() => {
    setCheckedPaths((prev) => {
      const next = new Set(prev);
      for (const item of filteredItems) {
        if (!item.isLocallyIgnored && !item.isUnmerged) {
          next.add(item.path);
        }
      }
      return next;
    });
  }, [filteredItems]);

  const deselectAllVisible = useCallback(() => {
    setCheckedPaths((prev) => {
      const next = new Set(prev);
      for (const item of filteredItems) {
        next.delete(item.path);
      }
      return next;
    });
  }, [filteredItems]);

  const handleToggleLocalIgnore = useCallback(
    async (item: LocalChangeItem) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !hasMatchingData) return;
      setIgnoreBusyPath(item.path);
      setStatusBanner(null);
      try {
        if (!isTauri()) {
          setChanges((prev) => {
            if (!prev || prev.projectId !== originProjectId) return prev;
            const nextIgnored = !item.isLocallyIgnored;
            const nextItems = prev.items.map((it) =>
              it.path === item.path
                ? {
                    ...it,
                    isLocallyIgnored: nextIgnored,
                    category: nextIgnored ? ("LOCAL_IGNORE" as const) : ("OTHER" as const),
                    defaultSelected: !nextIgnored && !it.isUnmerged,
                  }
                : it,
            );
            return { ...prev, items: nextItems };
          });
          setCheckedPaths((prev) => {
            const next = new Set(prev);
            if (!item.isLocallyIgnored) {
              next.delete(item.path);
            } else {
              next.add(item.path);
            }
            return next;
          });
          return;
        }

        const res = item.isLocallyIgnored
          ? await commands.removeLocalIgnore({
              projectId: originProjectId,
              paths: [item.path],
            })
          : await commands.addLocalIgnore({
              projectId: originProjectId,
              paths: [item.path],
            });

        if (res.status === "ok") {
          if (activeProjectIdRef.current === originProjectId) {
            seenPathsRef.current.delete(item.path);
            await loadLocalChanges(originProjectId);
          }
        } else {
          const normalized = normalizeIpcError(
            res.error,
            item.isLocallyIgnored ? "local_ignore.remove" : "local_ignore.add",
            item.isLocallyIgnored ? "remove_local_ignore" : "add_local_ignore",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "local_ignore.update", "local_ignore");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      } finally {
        if (activeProjectIdRef.current === originProjectId) {
          setIgnoreBusyPath(null);
        }
      }
    },
    [hasMatchingData, loadLocalChanges, pushError],
  );

  const handleRevealInExplorer = useCallback(
    async (path: string) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !hasMatchingData) return;
      setRevealBusyPath(path);
      try {
        if (!isTauri()) {
          return;
        }
        const res = await commands.revealInExplorer({
          projectId: originProjectId,
          path,
        });
        if (res.status === "error") {
          const normalized = normalizeIpcError(res.error, "changes.reveal", "reveal_in_explorer");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "changes.reveal", "reveal_in_explorer");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      } finally {
        if (activeProjectIdRef.current === originProjectId) {
          setRevealBusyPath(null);
        }
      }
    },
    [hasMatchingData, pushError],
  );

  const handleLaunchFileDiff = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !selectedPath || !hasMatchingData) return;
    setLaunchingDiff(true);
    setDiffFeedback(null);
    try {
      if (!isTauri()) {
        setDiffFeedback(t.changesDiffLaunchedProxy);
        return;
      }
      const res = await commands.launchFileDiff({
        projectId: originProjectId,
        path: selectedPath,
      });
      if (activeProjectIdRef.current !== originProjectId) return;
      if (res.status === "ok") {
        const msg =
          res.data.method === "LIVE_UNREAL_EDITOR_PLUGIN"
            ? t.changesDiffLaunchedPlugin
            : res.data.method === "UNREAL_MERGE_PROXY"
              ? t.changesDiffLaunchedProxy
              : t.changesDiffLaunchedExternal;
        setDiffFeedback(msg);
      } else {
        const normalized = normalizeIpcError(res.error, "diff.launch", "launch_file_diff");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => handleLaunchFileDiff(),
        });
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current !== originProjectId) return;
      const normalized = normalizeIpcError(err, "diff.launch", "launch_file_diff");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setLaunchingDiff(false);
      }
    }
  }, [hasMatchingData, pushError, selectedPath, t]);

  const pushUnpushedForProject = useCallback(
    async (
      targetProjectId?: string,
      guard?: {
        expectedBranch?: string | null;
        expectedCommit?: string | null;
        mcpRequestId?: string | null;
      },
    ) => {
      const originProjectId = targetProjectId ?? activeProjectIdRef.current;
      if (!originProjectId) return;

      const activeBranch = currentBranchRef.current;
      const partial = mcpPartialCommitRef.current;
      const matchingPartial =
        partial &&
        partial.projectId === originProjectId &&
        activeMcpCommitRef.current?.requestId === partial.requestId &&
        (!guard?.mcpRequestId || guard.mcpRequestId === partial.requestId) &&
        (!partial.branch || (guard?.expectedBranch ?? activeBranch) === partial.branch) &&
        (!partial.commitHash ||
          !guard?.expectedCommit ||
          guard.expectedCommit === partial.commitHash)
          ? partial
          : null;

      const effectiveExpectedBranch = guard?.expectedBranch ?? matchingPartial?.branch ?? null;
      const effectiveExpectedCommit = guard?.expectedCommit ?? matchingPartial?.commitHash ?? null;
      const effectiveMcpRequestId = guard?.mcpRequestId ?? matchingPartial?.requestId ?? null;
      const effectiveGuard =
        effectiveExpectedBranch || effectiveExpectedCommit || effectiveMcpRequestId
          ? {
              expectedBranch: effectiveExpectedBranch,
              expectedCommit: effectiveExpectedCommit,
              mcpRequestId: effectiveMcpRequestId,
            }
          : undefined;

      if (matchingPartial) {
        setMcpCommitInFlight(true);
      }
      setPushBusy(true);
      setStatusBanner(null);
      try {
        if (!isTauri()) {
          if (activeProjectIdRef.current === originProjectId) {
            setStatusBanner(
              t.changesPushSuccess.replace("{count}", "1").replace("{remote}", "origin"),
            );
          }
          if (matchingPartial) {
            await resolveMcpUiRequest(matchingPartial.requestId, {
              kind: "COMMIT",
              status: "pushed",
              commitHash: matchingPartial.commitHash,
            });
          }
          return;
        }
        const res = await commands.pushUnpushed({
          projectId: originProjectId,
          setUpstreamIfMissing: true,
          ...(effectiveExpectedBranch ? { expectedBranch: effectiveExpectedBranch } : {}),
          ...(effectiveExpectedCommit ? { expectedCommit: effectiveExpectedCommit } : {}),
        });
        if (res.status === "ok") {
          if (activeProjectIdRef.current === originProjectId) {
            setStatusBanner(
              t.changesPushSuccess
                .replace("{count}", String(res.data.pushedCommits))
                .replace("{remote}", res.data.remote),
            );
            await Promise.all([
              loadLocalChanges(originProjectId),
              refreshDashboard(originProjectId),
            ]);
          } else {
            await refreshDashboard(originProjectId);
          }
          if (
            matchingPartial &&
            (!matchingPartial.branch || res.data.branch === matchingPartial.branch)
          ) {
            await resolveMcpUiRequest(matchingPartial.requestId, {
              kind: "COMMIT",
              status: "pushed",
              commitHash: matchingPartial.commitHash,
            });
          }
        } else {
          const normalized = normalizeIpcError(res.error, "push.send", "push_unpushed");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => pushUnpushedForProject(originProjectId, effectiveGuard),
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "push.send", "push_unpushed");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => pushUnpushedForProject(originProjectId, effectiveGuard),
        });
      } finally {
        if (matchingPartial) {
          setMcpCommitInFlight(false);
        }
        if (activeProjectIdRef.current === originProjectId) {
          setPushBusy(false);
        }
      }
    },
    [
      loadLocalChanges,
      pushError,
      refreshDashboard,
      resolveMcpUiRequest,
      setMcpCommitInFlight,
      t,
    ],
  );

  const handleCommit = useCallback(
    async (pushAfter: boolean) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId || !hasMatchingData) return;
      const trimmedMessage = commitMessage.trim();
      if (!trimmedMessage || selectedPathsList.length === 0) return;
      const pathsSnapshot = [...selectedPathsList];
      const branchSnapshot =
        dashboard && dashboard.projectId === originProjectId && !dashboard.branch.detached
          ? dashboard.branch.head
          : null;

      if (activeMcpCommit) {
        setMcpCommitInFlight(true);
      }
      setCommitBusy(true);
      setStatusBanner(null);
      setLfsWarnings([]);

      try {
        if (!isTauri()) {
          setCommitMessage("");
          setStatusBanner(t.changesCommitSuccess.replace("{hash}", "preview1"));
          if (activeMcpCommit) {
            await resolveMcpUiRequest(activeMcpCommit.requestId, {
              kind: "COMMIT",
              status: pushAfter ? "pushed" : "committed",
              commitHash: "preview1",
            });
          }
          return;
        }

        if (pushAfter) {
          const res = await commands.commitAndPush({
            projectId: originProjectId,
            message: trimmedMessage,
            paths: pathsSnapshot,
            autoPrefix: autoPrefixEnabled,
            setUpstreamIfMissing: true,
          });
          if (res.status === "ok") {
            if (activeProjectIdRef.current === originProjectId) {
              setCommitMessage("");
              setLfsWarnings(res.data.commit.lfsUnlockWarnings ?? []);
              setStatusBanner(
                t.changesCommitPushSuccess
                  .replace("{hash}", res.data.commit.shortHash)
                  .replace("{remote}", res.data.push.remote),
              );
              await Promise.all([
                loadLocalChanges(originProjectId),
                refreshDashboard(originProjectId),
                refreshLfsLocks(originProjectId),
              ]);
            } else {
              await refreshDashboard(originProjectId);
            }
            // Resolve & advance the MCP queue ONLY after finishing cleanup for this request so
            // the next queued same-project commit draft is never cleared.
            if (activeMcpCommit) {
              await resolveMcpUiRequest(activeMcpCommit.requestId, {
                kind: "COMMIT",
                status: "pushed",
                commitHash: res.data.commit.commitHash,
              });
            }
          } else {
            const normalized = normalizeIpcError(res.error, "commit.push", "commit_and_push");
            const commitAlreadyCreated =
              Boolean(normalized.error.technical.committedHash) ||
              normalized.error.stage === "commit_and_push.push";
            const partialBranch = normalized.error.technical.committedBranch ?? branchSnapshot;
            const partialHash = normalized.error.technical.committedHash ?? null;
            const pushRetryGuard = commitAlreadyCreated
              ? {
                  expectedBranch: partialBranch,
                  expectedCommit: partialHash,
                  mcpRequestId: activeMcpCommit?.requestId ?? null,
                }
              : undefined;

            if (commitAlreadyCreated && activeProjectIdRef.current === originProjectId) {
              setCommitMessage("");
            }
            if (commitAlreadyCreated && activeMcpCommit) {
              setMcpPartialCommit({
                requestId: activeMcpCommit.requestId,
                projectId: originProjectId,
                commitHash: partialHash,
                branch: partialBranch,
              });
            }

            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
              // Once a commit exists locally, retrying MUST replay ONLY the push bound to the
              // original branch and commit OID — never re-commit or push an unrelated branch!
              retryHandler: commitAlreadyCreated
                ? () => pushUnpushedForProject(originProjectId, pushRetryGuard)
                : () => {
                    if (activeProjectIdRef.current === originProjectId) {
                      return handleCommit(true);
                    }
                    return undefined;
                  },
            });

            if (activeProjectIdRef.current === originProjectId) {
              await Promise.all([
                loadLocalChanges(originProjectId),
                refreshDashboard(originProjectId),
              ]);
            } else {
              await refreshDashboard(originProjectId);
            }
          }
        } else {
          const res = await commands.commitOnly({
            projectId: originProjectId,
            message: trimmedMessage,
            paths: pathsSnapshot,
            autoPrefix: autoPrefixEnabled,
          });
          if (res.status === "ok") {
            if (activeProjectIdRef.current === originProjectId) {
              setCommitMessage("");
              setLfsWarnings(res.data.lfsUnlockWarnings ?? []);
              setStatusBanner(t.changesCommitSuccess.replace("{hash}", res.data.shortHash));
              await Promise.all([
                loadLocalChanges(originProjectId),
                refreshDashboard(originProjectId),
                refreshLfsLocks(originProjectId),
              ]);
            } else {
              await refreshDashboard(originProjectId);
            }
            if (activeMcpCommit) {
              await resolveMcpUiRequest(activeMcpCommit.requestId, {
                kind: "COMMIT",
                status: "committed",
                commitHash: res.data.commitHash,
              });
            }
          } else {
            const normalized = normalizeIpcError(res.error, "commit.only", "commit_only");
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
              retryHandler: () => {
                if (activeProjectIdRef.current === originProjectId) {
                  return handleCommit(false);
                }
                return undefined;
              },
            });
          }
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(
          err,
          pushAfter ? "commit.push" : "commit.only",
          pushAfter ? "commit_and_push" : "commit_only",
        );
        const commitAlreadyCreated =
          pushAfter &&
          (Boolean(normalized.error.technical.committedHash) ||
            normalized.error.stage === "commit_and_push.push");
        const partialBranch = normalized.error.technical.committedBranch ?? branchSnapshot;
        const partialHash = normalized.error.technical.committedHash ?? null;
        const pushRetryGuard = commitAlreadyCreated
          ? {
              expectedBranch: partialBranch,
              expectedCommit: partialHash,
              mcpRequestId: activeMcpCommit?.requestId ?? null,
            }
          : undefined;
        if (commitAlreadyCreated && activeProjectIdRef.current === originProjectId) {
          setCommitMessage("");
        }
        if (commitAlreadyCreated && activeMcpCommit) {
          setMcpPartialCommit({
            requestId: activeMcpCommit.requestId,
            projectId: originProjectId,
            commitHash: partialHash,
            branch: partialBranch,
          });
        }
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: commitAlreadyCreated
            ? () => pushUnpushedForProject(originProjectId, pushRetryGuard)
            : undefined,
        });
      } finally {
        if (activeMcpCommit) {
          setMcpCommitInFlight(false);
        }
        if (activeProjectIdRef.current === originProjectId) {
          setCommitBusy(false);
        }
      }
    },
    [
      activeMcpCommit,
      autoPrefixEnabled,
      commitMessage,
      dashboard,
      hasMatchingData,
      loadLocalChanges,
      pushError,
      pushUnpushedForProject,
      refreshDashboard,
      refreshLfsLocks,
      resolveMcpUiRequest,
      setMcpCommitInFlight,
      setMcpPartialCommit,
      selectedPathsList,
      t,
    ],
  );

  const handleConfirmRevert = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;
    if (!originProjectId || !hasMatchingData || !revertConfirmPaths || revertConfirmPaths.length === 0) {
      return;
    }
    const pathsToRevert = [...revertConfirmPaths];
    setRevertBusy(true);
    setStatusBanner(null);
    try {
      if (!isTauri()) {
        setChanges((prev) =>
          prev && prev.projectId === originProjectId
            ? { ...prev, items: prev.items.filter((i) => !pathsToRevert.includes(i.path)) }
            : prev,
        );
        setRevertConfirmPaths(null);
        return;
      }

      const res = await commands.revertLocalChanges({
        projectId: originProjectId,
        paths: pathsToRevert,
        confirmed: true,
      });
      if (res.status === "ok") {
        if (activeProjectIdRef.current === originProjectId) {
          setRevertConfirmPaths(null);
          setLfsWarnings(res.data.lfsUnlockWarnings ?? []);
          await Promise.all([
            loadLocalChanges(originProjectId),
            refreshDashboard(originProjectId),
            refreshLfsLocks(originProjectId),
          ]);
        } else {
          await refreshDashboard(originProjectId);
        }
      } else {
        if (activeProjectIdRef.current === originProjectId) {
          setRevertConfirmPaths(null);
        }
        const normalized = normalizeIpcError(res.error, "revert.execute", "revert_local_changes");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current === originProjectId) {
        setRevertConfirmPaths(null);
      }
      const normalized = normalizeIpcError(err, "revert.execute", "revert_local_changes");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (activeProjectIdRef.current === originProjectId) {
        setRevertBusy(false);
      }
    }
  }, [
    hasMatchingData,
    loadLocalChanges,
    pushError,
    refreshDashboard,
    refreshLfsLocks,
    revertConfirmPaths,
  ]);

  const revertPreview = useMemo(() => {
    if (!revertConfirmPaths) return { tracked: [] as string[], untracked: [] as string[] };
    const byPath = new Map(allItems.map((i) => [i.path, i]));
    const tracked: string[] = [];
    const untracked: string[] = [];
    for (const p of revertConfirmPaths) {
      const found = byPath.get(p);
      if (found?.isUntracked) {
        untracked.push(p);
      } else {
        tracked.push(p);
      }
    }
    return { tracked, untracked };
  }, [allItems, revertConfirmPaths]);

  if (!activeProjectId) {
    return (
      <section
        data-testid="changes-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-sm text-[var(--gq-text-muted)]"
      >
        {t.changesNoProject}
      </section>
    );
  }

  const effectiveBranch = scopedChanges?.branch ?? matchingDashboard?.branch ?? null;
  currentBranchRef.current =
    effectiveBranch && !effectiveBranch.detached ? (effectiveBranch.head ?? null) : null;
  const branchAhead = effectiveBranch?.ahead ?? null;
  const canFirstPushWithoutUpstream = Boolean(
    effectiveBranch &&
      !effectiveBranch.detached &&
      !effectiveBranch.initial &&
      !effectiveBranch.upstream &&
      effectiveBranch.head,
  );
  const canPushUnpushed =
    hasMatchingData &&
    !pushBusy &&
    !commitBusy &&
    ((branchAhead !== null && branchAhead > 0) || canFirstPushWithoutUpstream);

  const suggestedPrefix = scopedChanges?.suggestedCommitPrefix ?? null;
  const canCommit =
    hasMatchingData &&
    !commitBusy &&
    !scopedChanges?.hasUnmerged &&
    commitMessage.trim().length > 0 &&
    selectedPathsList.length > 0;

  const renderFileRow = (item: LocalChangeItem, displayLabel: string, indentDepth: number = 0) => {
    const isChecked = checkedPaths.has(item.path);
    const isSelected = selectedPath === item.path;
    const badge = getStatusBadge(item, t);
    const lock = lfsLockByPath.get(normalizePathKey(item.path)) ?? null;
    const wp = wpLabelsByPath[item.path] ?? null;
    const isWpAsset = isWorldPartitionPath(item.path);

    return (
      <div
        key={item.path}
        data-testid={`change-row-${item.path}`}
        style={indentDepth > 0 ? { paddingLeft: `${indentDepth * 14 + 8}px` } : undefined}
        className={`group flex items-start gap-2 rounded-lg px-2 py-1.5 text-xs transition-colors ${
          isSelected
            ? "bg-[var(--gq-accent-soft)] text-[var(--gq-text)]"
            : "hover:bg-[var(--gq-surface-elevated)] text-[var(--gq-text)]"
        }`}
      >
        <input
          type="checkbox"
          checked={isChecked}
          disabled={item.isUnmerged || !hasMatchingData}
          aria-label={t.changesSelectFileAria.replace("{path}", item.path)}
          onChange={() => togglePathChecked(item.path)}
          className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--gq-accent)] cursor-pointer"
        />

        <button
          type="button"
          onClick={() => {
            cancelPendingShowDiffIfNeeded(item.path);
            setSelectedPath(item.path);
          }}
          className="flex-1 min-w-0 text-left space-y-0.5 cursor-pointer"
        >
          <div className="flex items-center gap-1.5 min-w-0">
            <span
              title={badge.label}
              className={`shrink-0 rounded px-1 py-0.2 font-mono text-[10px] font-semibold ${badge.className}`}
            >
              {badge.code}
            </span>
            <span className="font-mono truncate" title={item.path}>
              {item.origPath ? `${item.origPath} → ${displayLabel}` : displayLabel}
            </span>
            {item.staged && !item.isUntracked && (
              <span className="shrink-0 rounded bg-[var(--gq-surface-subtle)] px-1 py-0.2 text-[9px] font-medium text-[var(--gq-text-subtle)]">
                {t.changesStatusStaged}
              </span>
            )}
          </div>

          {(lock || isWpAsset) && (
            <div className="flex flex-wrap items-center gap-1.5 pl-6">
              {lock && (
                <span
                  data-testid={`lfs-lock-badge-${item.path}`}
                  className={
                    lock.isMine
                      ? "inline-flex items-center rounded-full bg-[var(--gq-accent-soft)] px-1.5 py-0.2 text-[10px] font-medium text-[var(--gq-accent-text)]"
                      : "inline-flex items-center rounded-full bg-[var(--gq-warning-soft)] px-1.5 py-0.2 text-[10px] font-medium text-[var(--gq-warning)]"
                  }
                >
                  {lock.isMine
                    ? t.changesLfsLockedByYou
                    : t.changesLfsLockedByOther.replace(
                        "{owner}",
                        lock.owner ?? t.changesLfsUnknownOwner,
                      )}
                </span>
              )}

              {isWpAsset && (
                <span
                  data-testid={`wp-actor-badge-${item.path}`}
                  title={
                    wp
                      ? [wp.actorLabel, wp.assetClass, wp.outerMap].filter(Boolean).join(" · ")
                      : undefined
                  }
                  className="inline-flex items-center rounded-full bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 text-[10px] text-[var(--gq-text-muted)]"
                >
                  {wp?.actorLabel
                    ? `${t.changesWpActorBadge}: ${wp.actorLabel}${wp.assetClass ? ` (${wp.assetClass})` : ""}`
                    : wpLoading
                      ? t.changesWpLoadingLabel
                      : wp?.packagePath ?? t.changesWpFallbackBadge}
                </span>
              )}
            </div>
          )}
        </button>

        <div className="shrink-0 flex items-center gap-1 opacity-90 group-hover:opacity-100">
          <button
            type="button"
            data-testid={`reveal-explorer-${item.path}`}
            disabled={!hasMatchingData || revealBusyPath === item.path}
            title={t.changesRevealInExplorer}
            aria-label={`${t.changesRevealInExplorer} ${item.path}`}
            onClick={() => void handleRevealInExplorer(item.path)}
            className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-1.5 py-0.5 text-[10px] text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
          >
            {t.changesRevealInExplorer}
          </button>
          <button
            type="button"
            disabled={!hasMatchingData || ignoreBusyPath === item.path}
            title={item.isLocallyIgnored ? t.changesRemoveLocalIgnore : t.changesAddLocalIgnore}
            aria-label={`${item.isLocallyIgnored ? t.changesRemoveLocalIgnore : t.changesAddLocalIgnore} ${item.path}`}
            onClick={() => void handleToggleLocalIgnore(item)}
            className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-1.5 py-0.5 text-[10px] text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
          >
            {item.isLocallyIgnored ? t.changesRemoveLocalIgnore : t.changesAddLocalIgnore}
          </button>
          <button
            type="button"
            disabled={!hasMatchingData || revertBusy}
            title={t.changesRevertFile}
            aria-label={`${t.changesRevertFile} ${item.path}`}
            onClick={() => setRevertConfirmPaths([item.path])}
            className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-danger-soft)] hover:text-[var(--gq-danger)] disabled:opacity-50 px-1.5 py-0.5 text-[10px] text-[var(--gq-text-muted)] cursor-pointer"
          >
            {t.changesRevertFile}
          </button>
        </div>
      </div>
    );
  };

  const renderTreeNodes = (nodes: FileTreeNode[], depth: number) =>
    nodes.map((node) => {
      if (node.kind === "file") {
        return renderFileRow(node.item, node.name, depth);
      }
      const folder: FileTreeFolderNode = node;
      const collapsed = Boolean(collapsedFolders[folder.path]);
      const selectablePaths = folder.filePaths.filter((p) => {
        const it = allItems.find((i) => i.path === p);
        return it ? !it.isUnmerged : true;
      });
      const allChecked =
        selectablePaths.length > 0 && selectablePaths.every((p) => checkedPaths.has(p));

      return (
        <div key={folder.id} className="space-y-0.5">
          <div
            style={depth > 0 ? { paddingLeft: `${depth * 14 + 8}px` } : undefined}
            className="flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-elevated)]"
          >
            <input
              type="checkbox"
              checked={allChecked}
              disabled={!hasMatchingData}
              aria-label={t.changesSelectFolderAria.replace("{path}", folder.path)}
              onChange={() => toggleGroupChecked(selectablePaths)}
              className="h-3.5 w-3.5 accent-[var(--gq-accent)] cursor-pointer"
            />
            <button
              type="button"
              onClick={() =>
                setCollapsedFolders((prev) => ({ ...prev, [folder.path]: !prev[folder.path] }))
              }
              className="flex flex-1 items-center gap-1 text-left cursor-pointer"
            >
              <span className="font-mono text-[10px]">{collapsed ? "▸" : "▾"}</span>
              <span className="font-mono text-[var(--gq-text)]">{folder.name}/</span>
              <span className="text-[10px] text-[var(--gq-text-subtle)] tabular-nums">
                ({folder.filePaths.length})
              </span>
            </button>
          </div>
          {!collapsed && renderTreeNodes(folder.children, depth + 1)}
        </div>
      );
    });

  return (
    <div data-testid="changes-view" className="space-y-4">
      {/* Header Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h1 className="text-lg font-semibold tracking-tight">{t.changesTitle}</h1>
          <p className="text-xs text-[var(--gq-text-muted)]">{t.changesSubtitle}</p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {scopedChanges?.branch.head && (
            <span className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2.5 py-1 font-mono text-xs text-[var(--gq-accent-text)]">
              {scopedChanges.branch.head}
            </span>
          )}
          <button
            type="button"
            disabled={loading}
            onClick={() => void loadLocalChanges(activeProjectId)}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium cursor-pointer"
          >
            {t.refresh}
          </button>
        </div>
      </div>

      {/* MCP Human-in-the-Loop Prepare Commit Banner */}
      {activeMcpCommit && (
        <div
          data-testid="mcp-commit-banner"
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)]/50 px-4 py-3 text-xs"
        >
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded-full bg-[var(--gq-accent)] px-2 py-0.5 text-[10px] font-semibold text-white">
                {t.mcpBannerBadge}
              </span>
              <span className="font-semibold text-[var(--gq-text)]">{t.mcpCommitBannerTitle}</span>
              <span className="rounded-full bg-[var(--gq-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-accent-text)]">
                {activeMcpCommit.push ? t.mcpCommitRecommendedPush : t.mcpCommitRecommendedOnly}
              </span>
            </div>
            {mcpPartialCommit && mcpPartialCommit.requestId === activeMcpCommit.requestId ? (
              <p
                data-testid="mcp-commit-partial-notice"
                className="text-[11px] font-medium text-[var(--gq-warning)]"
              >
                {t.mcpCommitPartialLocalBanner.replace(
                  "{hash}",
                  mcpPartialCommit.commitHash ? mcpPartialCommit.commitHash.slice(0, 7) : "HEAD",
                )}
              </p>
            ) : (
              <p className="text-[11px] text-[var(--gq-text-muted)]">
                {t.mcpCommitBannerSubtitle.replace("{count}", String(activeMcpCommit.files.length))}
              </p>
            )}
          </div>

          <button
            type="button"
            data-testid="mcp-commit-cancel-btn"
            disabled={commitBusy || pushBusy || mcpCommitInFlight}
            onClick={() => void cancelActiveMcpUiRequest()}
            className="shrink-0 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {mcpPartialCommit && mcpPartialCommit.requestId === activeMcpCommit.requestId
              ? t.mcpCommitFinishLocalBtn
              : t.mcpCancelRequest}
          </button>
        </div>
      )}

      {/* Unmerged warning */}
      {scopedChanges?.hasUnmerged && (
        <div
          role="alert"
          data-testid="changes-unmerged-warning"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/40 bg-[var(--gq-danger-soft)] px-4 py-2.5 text-xs text-[var(--gq-danger)]"
        >
          <span>{t.changesUnmergedWarning}</span>
          <button
            type="button"
            onClick={() => setActiveView("conflicts")}
            className="rounded-md bg-rose-600 hover:bg-rose-700 px-3 py-1 text-xs font-medium text-white cursor-pointer"
          >
            {t.changesOpenConflictsView}
          </button>
        </div>
      )}

      {/* Split Pane */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 min-h-[540px]">
        {/* Left Pane: Searchable Tree / Grouped Flat List */}
        <section
          aria-label={t.changesTitle}
          className="xl:col-span-5 flex flex-col min-h-[420px] max-h-[680px] rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] overflow-hidden"
        >
          {/* Search & View Toggle */}
          <div className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 space-y-2">
            <div className="flex items-center gap-2">
              <input
                type="search"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={t.changesSearchPlaceholder}
                aria-label={t.changesSearchPlaceholder}
                className="flex-1 min-w-0 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2.5 py-1.5 text-xs text-[var(--gq-text)]"
              />
              <div
                role="group"
                aria-label={t.changesViewModeAria}
                className="inline-flex shrink-0 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] p-0.5 text-[11px]"
              >
                <button
                  type="button"
                  aria-pressed={displayMode === "flat"}
                  onClick={() => setDisplayMode("flat")}
                  className={
                    displayMode === "flat"
                      ? "rounded px-2 py-1 font-semibold bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded px-2 py-1 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {t.changesViewFlat}
                </button>
                <button
                  type="button"
                  aria-pressed={displayMode === "tree"}
                  onClick={() => setDisplayMode("tree")}
                  className={
                    displayMode === "tree"
                      ? "rounded px-2 py-1 font-semibold bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded px-2 py-1 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {t.changesViewTree}
                </button>
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  disabled={!hasMatchingData}
                  onClick={selectAllVisible}
                  className="text-[var(--gq-accent-text)] hover:underline disabled:opacity-45 cursor-pointer"
                >
                  {t.changesSelectAll}
                </button>
                <button
                  type="button"
                  disabled={!hasMatchingData}
                  onClick={deselectAllVisible}
                  className="text-[var(--gq-text-muted)] hover:underline disabled:opacity-45 cursor-pointer"
                >
                  {t.changesDeselectAll}
                </button>
                <span
                  data-testid="changes-selected-summary"
                  className="text-[var(--gq-text-subtle)] tabular-nums"
                >
                  {t.changesSelectedSummary
                    .replace("{selected}", String(selectedPathsList.length))
                    .replace("{total}", String(allItems.length))}
                </span>
              </div>

              <button
                type="button"
                data-testid="changes-revert-selected-btn"
                disabled={!hasMatchingData || selectedPathsList.length === 0 || revertBusy}
                onClick={() => setRevertConfirmPaths(selectedPathsList)}
                className="rounded border border-rose-500/40 bg-[var(--gq-danger-soft)] hover:bg-rose-500/25 disabled:opacity-40 px-2 py-0.5 text-[11px] font-medium text-[var(--gq-danger)] cursor-pointer"
              >
                {t.changesRevertSelected}
              </button>
            </div>
          </div>

          {/* File Items */}
          <div className="flex-1 min-h-0 overflow-y-auto p-2 space-y-3">
            {loading && !hasMatchingData ? (
              <p data-testid="changes-loading" className="p-4 text-xs text-[var(--gq-text-muted)]">
                {t.changesLoading}
              </p>
            ) : !hasMatchingData ? (
              <p className="p-4 text-xs text-[var(--gq-text-muted)]">{t.changesLoading}</p>
            ) : allItems.length === 0 ? (
              <div data-testid="changes-empty-state" className="p-6 text-center space-y-1">
                <p className="text-sm font-semibold">{t.changesEmptyTitle}</p>
                <p className="text-xs text-[var(--gq-text-muted)]">{t.changesEmptyDescription}</p>
              </div>
            ) : filteredItems.length === 0 ? (
              <p className="p-4 text-xs text-[var(--gq-text-muted)]">{t.changesNoMatches}</p>
            ) : displayMode === "flat" ? (
              <div data-testid="changes-flat-list" className="space-y-3">
                {CATEGORY_ORDER.map((category) => {
                  const items = groupedItems[category];
                  if (items.length === 0) return null;
                  const collapsed = Boolean(collapsedCategories[category]);
                  const selectable = items.filter((i) => !i.isUnmerged).map((i) => i.path);
                  const allGroupChecked =
                    selectable.length > 0 && selectable.every((p) => checkedPaths.has(p));

                  return (
                    <div
                      key={category}
                      data-testid={`changes-group-${category}`}
                      className="space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2 rounded-md bg-[var(--gq-surface-elevated)] px-2 py-1 text-[11px]">
                        <div className="flex items-center gap-1.5">
                          <input
                            type="checkbox"
                            checked={allGroupChecked}
                            disabled={!hasMatchingData}
                            aria-label={t.changesSelectGroupAria.replace(
                              "{group}",
                              getCategoryLabel(category, t),
                            )}
                            onChange={() => toggleGroupChecked(selectable)}
                            className="h-3.5 w-3.5 accent-[var(--gq-accent)] cursor-pointer"
                          />
                          <button
                            type="button"
                            onClick={() =>
                              setCollapsedCategories((prev) => ({
                                ...prev,
                                [category]: !prev[category],
                              }))
                            }
                            className="font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] cursor-pointer"
                          >
                            {collapsed ? "▸" : "▾"} {getCategoryLabel(category, t)}
                          </button>
                        </div>
                        <span className="rounded-full bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--gq-text-muted)] tabular-nums">
                          {items.length}
                        </span>
                      </div>

                      {category === "LOCAL_IGNORE" && !collapsed && (
                        <p className="px-2 text-[10px] text-[var(--gq-text-subtle)]">
                          {t.changesLocalIgnoreHint}
                        </p>
                      )}

                      {!collapsed && (
                        <div className="space-y-0.5">
                          {items.map((item) => renderFileRow(item, item.path, 0))}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            ) : (
              <div data-testid="changes-tree-view" className="space-y-0.5">
                {renderTreeNodes(fileTree, 0)}
              </div>
            )}
          </div>
        </section>

        {/* Right Pane: Diff Preview + Commit Panel */}
        <div className="xl:col-span-7 flex flex-col gap-4 min-h-[420px] max-h-[680px]">
          <InlineDiffViewer
            filePath={hasMatchingData ? selectedPath : null}
            statusLabel={selectedItem ? getStatusBadge(selectedItem, t).label : null}
            isBinaryAsset={selectedItem?.isBinaryAsset ?? false}
            diff={hasMatchingData ? diffResponse : null}
            loading={diffLoading}
            scope={diffScope}
            onScopeChange={setDiffScope}
            onLaunchDiff={
              hasMatchingData && selectedPath ? () => void handleLaunchFileDiff() : undefined
            }
            launchingDiff={launchingDiff}
            launchFeedback={diffFeedback}
            lfsLock={
              hasMatchingData && selectedPath
                ? (lfsLockByPath.get(normalizePathKey(selectedPath)) ?? null)
                : null
            }
            wpLabel={hasMatchingData && selectedPath ? (wpLabelsByPath[selectedPath] ?? null) : null}
            pluginConnected={pluginConnected}
          />

          {/* Commit & Push Panel */}
          <section
            data-testid="commit-panel"
            className="shrink-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.changesCommitSectionTitle}
              </h2>

              {suggestedPrefix && (
                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <label className="inline-flex items-center gap-1.5 text-[var(--gq-text-muted)] cursor-pointer">
                    <input
                      type="checkbox"
                      checked={autoPrefixEnabled}
                      onChange={(e) => {
                        setAutoPrefixEnabled(e.target.checked);
                        setAutoPrefixTouched(true);
                      }}
                      className="h-3.5 w-3.5 accent-[var(--gq-accent)]"
                    />
                    <span>{t.changesCommitAutoPrefixToggle}</span>
                  </label>
                  {autoPrefixEnabled && (
                    <span
                      data-testid="commit-prefix-preview"
                      className="rounded bg-[var(--gq-accent-soft)] px-2 py-0.5 font-mono text-[11px] text-[var(--gq-accent-text)]"
                    >
                      {t.changesCommitPrefixPreview.replace("{prefix}", suggestedPrefix)}
                    </span>
                  )}
                </div>
              )}
            </div>

            {checkedIgnoredCount > 0 && (
              <p className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-1.5 text-xs text-[var(--gq-warning)]">
                {t.changesLocalIgnoreSelectedWarning.replace(
                  "{count}",
                  String(checkedIgnoredCount),
                )}
              </p>
            )}

            <textarea
              rows={3}
              value={commitMessage}
              disabled={!hasMatchingData}
              onChange={(e) => setCommitMessage(e.target.value)}
              placeholder={t.changesCommitPlaceholder}
              aria-label={t.changesCommitPlaceholder}
              className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] disabled:opacity-50 px-3 py-2 text-xs text-[var(--gq-text)] resize-y"
            />

            {statusBanner && (
              <div
                data-testid="commit-status-banner"
                className="rounded-lg border border-emerald-500/40 bg-[var(--gq-success-soft)] px-3 py-1.5 text-xs text-[var(--gq-success)]"
              >
                {statusBanner}
              </div>
            )}

            {lfsWarnings.length > 0 && (
              <div className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-2 text-xs text-[var(--gq-warning)] space-y-1">
                <p className="font-semibold">{t.changesLfsUnlockWarningTitle}</p>
                <ul className="list-disc pl-4 space-y-0.5">
                  {lfsWarnings.map((warn, idx) => (
                    <li key={`${warn.stage}-${idx}`}>{warn.message}</li>
                  ))}
                </ul>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-testid="commit-and-push-btn"
                  disabled={!canCommit || pushBusy}
                  onClick={() => void handleCommit(true)}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-white transition-colors cursor-pointer"
                >
                  {commitBusy ? t.changesCommitBusy : t.changesCommitAndPush}
                </button>

                <button
                  type="button"
                  data-testid="commit-only-btn"
                  disabled={!canCommit || pushBusy}
                  onClick={() => void handleCommit(false)}
                  className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-2 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
                >
                  {t.changesCommitOnly}
                </button>
              </div>

              <button
                type="button"
                data-testid="push-unpushed-btn"
                disabled={!canPushUnpushed}
                onClick={() => void pushUnpushedForProject(activeProjectId)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-45 px-3 py-2 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
              >
                <span>{pushBusy ? t.changesPushBusy : t.changesPushUnpushed}</span>
                {branchAhead !== null && branchAhead > 0 ? (
                  <span className="rounded-full bg-[var(--gq-success-soft)] px-1.5 py-0.2 font-mono text-[10px] font-semibold text-[var(--gq-success)] tabular-nums">
                    {t.changesUnpushedCount.replace("{count}", String(branchAhead))}
                  </span>
                ) : canFirstPushWithoutUpstream ? (
                  <span className="rounded-full bg-[var(--gq-accent-soft)] px-1.5 py-0.2 text-[10px] font-medium text-[var(--gq-accent-text)]">
                    {t.changesPushBranchFirstTime}
                  </span>
                ) : null}
              </button>
            </div>
          </section>
        </div>
      </div>

      {/* Guarded Safe Revert Confirmation Modal */}
      {revertConfirmPaths && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="revert-confirm-dialog"
          className="fixed inset-0 z-[60] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl p-5 space-y-4">
            <div className="space-y-1">
              <h3 className="text-base font-semibold text-[var(--gq-text)]">
                {t.changesRevertConfirmTitle}
              </h3>
              <p className="text-xs text-[var(--gq-text-muted)]">
                {t.changesRevertConfirmDescription}
              </p>
            </div>

            <div className="max-h-56 overflow-y-auto space-y-3 text-xs">
              {revertPreview.tracked.length > 0 && (
                <div className="space-y-1">
                  <p className="font-semibold text-[var(--gq-text)]">
                    {t.changesRevertTrackedListTitle.replace(
                      "{count}",
                      String(revertPreview.tracked.length),
                    )}
                  </p>
                  <ul className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2 font-mono space-y-0.5">
                    {revertPreview.tracked.map((path) => (
                      <li key={`t-${path}`} className="truncate">
                        {path}
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {revertPreview.untracked.length > 0 && (
                <div className="space-y-1">
                  <p className="font-semibold text-[var(--gq-danger)]">
                    {t.changesRevertUntrackedListTitle.replace(
                      "{count}",
                      String(revertPreview.untracked.length),
                    )}
                  </p>
                  <ul className="rounded-lg border border-rose-500/30 bg-[var(--gq-danger-soft)] p-2 font-mono space-y-0.5 text-[var(--gq-danger)]">
                    {revertPreview.untracked.map((path) => (
                      <li key={`u-${path}`} className="truncate">
                        {path}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>

            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                disabled={revertBusy}
                onClick={() => setRevertConfirmPaths(null)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="revert-confirm-submit-btn"
                disabled={revertBusy}
                onClick={() => void handleConfirmRevert()}
                className="rounded-md bg-rose-600 hover:bg-rose-700 disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white cursor-pointer"
              >
                {revertBusy
                  ? t.changesRevertInProgress
                  : t.changesRevertConfirmAction.replace(
                      "{count}",
                      String(revertConfirmPaths.length),
                    )}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
