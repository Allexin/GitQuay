import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type AppError,
  type CodeReviewDiffResponse,
  type CodeReviewFileDiffResponse,
  type CommitDetailsResponse,
  type CommitInfo,
  type HistoryDiffFileItem,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import {
  adaptRangeDiffToFileDiff,
  formatLaunchDiffFeedback,
  getDiffStatusBadge,
} from "../lib/branches";
import { copyTextToClipboard } from "../lib/diagnostics";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";
import { InlineDiffViewer } from "./InlineDiffViewer";

const HISTORY_PAGE_SIZE = 50;
const MAX_HISTORY_LIMIT = 500;

interface ResetConfirmState {
  projectId: string;
  branch: string | null;
  headOid: string | null;
  commit: CommitInfo;
}

interface LoadedLogMeta {
  projectId: string;
  branch: string;
  resolvedOid: string | null;
  resolvedBranch: string | null;
}

function formatRelativeDate(iso: string, t: Messages): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return iso;
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return t.timeJustNow;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return t.timeMinutesAgo.replace("{n}", String(diffMin));
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return t.timeHoursAgo.replace("{n}", String(diffHr));
  const diffDays = Math.floor(diffHr / 24);
  return t.timeDaysAgo.replace("{n}", String(diffDays));
}

function getCategoryLabel(category: HistoryDiffFileItem["category"], t: Messages): string {
  switch (category) {
    case "CONTENT":
      return t.changesCategoryContent;
    case "SOURCE":
      return t.changesCategorySource;
    case "LOCAL_IGNORE":
      return t.changesCategoryLocalIgnore;
    case "OTHER":
    default:
      return t.changesCategoryOther;
  }
}

export function HistoryReviewView() {
  const { t } = useI18n();
  const {
    activeProjectId,
    dashboard,
    branchTree,
    historyBranchTarget,
    openHistoryForBranch,
    projectDataVersion,
    refreshDashboard,
    pushError,
  } = useWorkspace();

  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;
  const dashboardRef = useRef(dashboard);
  dashboardRef.current = dashboard;

  const [selectedBranch, setSelectedBranch] = useState<string>(historyBranchTarget ?? "");
  const [loadedBranch, setLoadedBranch] = useState<string>(historyBranchTarget ?? "");
  const [commits, setCommits] = useState<CommitInfo[]>([]);
  const commitsRef = useRef<CommitInfo[]>(commits);
  commitsRef.current = commits;
  const [hasMore, setHasMore] = useState(false);
  const [loadingLog, setLoadingLog] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);

  // Selection: single commit (anchor === rangeEnd) or contiguous range (anchor !== rangeEnd)
  const [anchorHash, setAnchorHash] = useState<string | null>(null);
  const [rangeEndHash, setRangeEndHash] = useState<string | null>(null);

  // Loaded inspection payload (either single commit details or contiguous range review diff)
  const [commitDetails, setCommitDetails] = useState<CommitDetailsResponse | null>(null);
  const [rangeDiff, setRangeDiff] = useState<CodeReviewDiffResponse | null>(null);
  const [detailsLoading, setDetailsLoading] = useState(false);

  // Changed files & inline diff
  const [fileFilter, setFileFilter] = useState("");
  const [selectedFile, setSelectedFile] = useState<HistoryDiffFileItem | null>(null);
  const [fileDiff, setFileDiff] = useState<CodeReviewFileDiffResponse | null>(null);
  const [fileDiffLoading, setFileDiffLoading] = useState(false);
  const [fileDiffError, setFileDiffError] = useState<AppError | null>(null);
  const [launchingDiff, setLaunchingDiff] = useState(false);
  const [launchFeedback, setLaunchFeedback] = useState<string | null>(null);

  // Copy hash feedback & status banner
  const [hashCopied, setHashCopied] = useState(false);
  const [statusBanner, setStatusBanner] = useState<string | null>(null);

  // Safe Reset to Commit confirmation modal (bound to project, branch, and HEAD OID)
  const [resetTarget, setResetTarget] = useState<ResetConfirmState | null>(null);
  const [resetBusy, setResetBusy] = useState(false);

  // Monotonic sequence guards & tip tracking for preserving pagination/selection on unchanged refreshes.
  // Tip probes own `tipProbeSeqRef` separately from `loadMoreSeqRef` and `contextGenRef` so a
  // routine unchanged-tip refresh never cancels or strands an in-flight Load More pagination request.
  const contextGenRef = useRef(0);
  const logReqSeqRef = useRef(0);
  const loadMoreSeqRef = useRef(0);
  const tipProbeSeqRef = useRef(0);
  const detailsReqSeqRef = useRef(0);
  const fileDiffReqSeqRef = useRef(0);
  const [loadedLogMeta, setLoadedLogMeta] = useState<LoadedLogMeta | null>(null);
  const resolvedTipRef = useRef<LoadedLogMeta | null>(null);
  const lastLoadedKeyRef = useRef<string | null>(null);

  const matchingDashboard = dashboard?.projectId === activeProjectId ? dashboard : null;
  const pluginConnected = Boolean(matchingDashboard?.pluginStatus.connected);
  const currentBranchName = matchingDashboard?.branch.head ?? null;
  const currentHeadOid = matchingDashboard?.branch.oid ?? null;
  const isViewingCheckedOutHistory = Boolean(
    !loadingLog &&
      loadedLogMeta &&
      loadedLogMeta.projectId === activeProjectId &&
      loadedLogMeta.branch === selectedBranch &&
      loadedLogMeta.resolvedOid !== null &&
      currentHeadOid !== null &&
      loadedLogMeta.resolvedOid === currentHeadOid &&
      (selectedBranch === ""
        ? currentBranchName === null ||
          loadedLogMeta.resolvedBranch === null ||
          loadedLogMeta.resolvedBranch === currentBranchName
        : currentBranchName !== null &&
          (selectedBranch === currentBranchName ||
            selectedBranch === `refs/heads/${currentBranchName}`)),
  );

  // Sync branch dropdown when opened via Branches view -> Review
  useEffect(() => {
    setSelectedBranch(historyBranchTarget ?? "");
  }, [historyBranchTarget]);

  // Invalidate an open Reset confirmation immediately if project, checked-out branch, HEAD, or loaded log tip changes
  useEffect(() => {
    if (!resetTarget) return;
    if (
      resetTarget.projectId !== activeProjectId ||
      resetTarget.branch !== currentBranchName ||
      resetTarget.headOid !== currentHeadOid ||
      loadedLogMeta?.resolvedOid !== resetTarget.headOid ||
      !isViewingCheckedOutHistory
    ) {
      setResetTarget(null);
    }
  }, [
    resetTarget,
    activeProjectId,
    currentBranchName,
    currentHeadOid,
    loadedLogMeta?.resolvedOid,
    isViewingCheckedOutHistory,
  ]);

  // Reset per-project or per-branch commit selection immediately so stale hashes are never queried
  // against the newly selected branch while `list_commit_history` is in flight.
  useEffect(() => {
    contextGenRef.current += 1;
    logReqSeqRef.current += 1;
    loadMoreSeqRef.current += 1;
    tipProbeSeqRef.current += 1;
    detailsReqSeqRef.current += 1;
    fileDiffReqSeqRef.current += 1;
    resolvedTipRef.current = null;
    setLoadedLogMeta(null);
    setLoadingMore(false);
    setCommits([]);
    setHasMore(false);
    setAnchorHash(null);
    setRangeEndHash(null);
    setCommitDetails(null);
    setRangeDiff(null);
    setSelectedFile(null);
    setFileDiff(null);
    setFileDiffError(null);
    setLaunchFeedback(null);
    setResetTarget(null);
  }, [activeProjectId, selectedBranch]);

  useEffect(() => {
    setStatusBanner(null);
  }, [activeProjectId]);

  // Escape closes Reset confirmation modal without closing Classic overlay underneath
  useEffect(() => {
    if (!resetTarget) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setResetTarget(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [resetTarget]);

  const loadCommitHistory = useCallback(
    async (options?: {
      skip?: number;
      append?: boolean;
      branchOverride?: string;
      preserveIfTipUnchanged?: boolean;
    }) => {
      const originProjectId = activeProjectIdRef.current;
      if (!originProjectId) return;

      const branchArg =
        options?.branchOverride !== undefined ? options.branchOverride : selectedBranch;
      const skip = options?.skip ?? 0;
      const append = options?.append ?? false;
      const preserveIfTipUnchanged = options?.preserveIfTipUnchanged ?? false;

      if (!isTauri()) {
        // Browser preview: show lastCommit from dashboard if available
        const dash = dashboardRef.current;
        setLoadedBranch(branchArg);
        if (!append && dash?.projectId === originProjectId && dash.lastCommit) {
          const meta: LoadedLogMeta = {
            projectId: originProjectId,
            branch: branchArg,
            resolvedOid: dash.lastCommit.hash,
            resolvedBranch: dash.branch.head ?? null,
          };
          resolvedTipRef.current = meta;
          setLoadedLogMeta(meta);
          setCommits([dash.lastCommit]);
          setHasMore(false);
          setAnchorHash((prev) => prev ?? dash.lastCommit?.hash ?? null);
          setRangeEndHash((prev) => prev ?? dash.lastCommit?.hash ?? null);
        } else if (!append) {
          const meta: LoadedLogMeta = {
            projectId: originProjectId,
            branch: branchArg,
            resolvedOid: null,
            resolvedBranch: null,
          };
          resolvedTipRef.current = meta;
          setLoadedLogMeta(meta);
          setCommits([]);
          setHasMore(false);
        }
        return;
      }

      // On routine background dashboard refreshes (FS_CHANGED / REMOTE_POLLED), check whether the
      // history tip OID actually moved before discarding loaded pages or an active review range.
      // Uses `tipProbeSeqRef` independently so in-flight Load More requests are never cancelled.
      if (
        preserveIfTipUnchanged &&
        !append &&
        commitsRef.current.length > 0 &&
        resolvedTipRef.current &&
        resolvedTipRef.current.projectId === originProjectId &&
        resolvedTipRef.current.branch === branchArg &&
        resolvedTipRef.current.resolvedOid !== null
      ) {
        const dash = dashboardRef.current;
        const dashMatchesProject = dash?.projectId === originProjectId;
        const viewingHead =
          branchArg === "" ||
          (dashMatchesProject &&
            dash.branch.head !== null &&
            (branchArg === dash.branch.head || branchArg === `refs/heads/${dash.branch.head}`));
        if (
          viewingHead &&
          dashMatchesProject &&
          dash.branch.oid === resolvedTipRef.current.resolvedOid &&
          (dash.branch.head === null ||
            resolvedTipRef.current.resolvedBranch === null ||
            dash.branch.head === resolvedTipRef.current.resolvedBranch)
        ) {
          return;
        }

        const probeContextGen = contextGenRef.current;
        const probeSeq = ++tipProbeSeqRef.current;
        try {
          const probe = await commands.listCommitHistory({
            projectId: originProjectId,
            branch: branchArg.trim() || null,
            limit: 1,
            skip: 0,
          });
          if (
            tipProbeSeqRef.current !== probeSeq ||
            contextGenRef.current !== probeContextGen ||
            activeProjectIdRef.current !== originProjectId
          ) {
            return;
          }
          if (
            probe.status === "ok" &&
            probe.data.resolvedOid === resolvedTipRef.current?.resolvedOid &&
            probe.data.commits[0]?.hash === commitsRef.current[0]?.hash &&
            (probe.data.branch ?? null) === (resolvedTipRef.current?.resolvedBranch ?? null)
          ) {
            return;
          }
        } catch {
          // If the lightweight tip probe fails, keep existing loaded history intact.
          return;
        }
      }

      if (append) {
        const pageContextGen = contextGenRef.current;
        const pageSeq = ++loadMoreSeqRef.current;
        const expectedTipOid = resolvedTipRef.current?.resolvedOid ?? null;
        const expectedTipBranch = resolvedTipRef.current?.resolvedBranch ?? null;
        setLoadingMore(true);

        try {
          const res = await commands.listCommitHistory({
            projectId: originProjectId,
            branch: branchArg.trim() || null,
            limit: HISTORY_PAGE_SIZE,
            skip,
          });
          if (
            loadMoreSeqRef.current !== pageSeq ||
            contextGenRef.current !== pageContextGen ||
            activeProjectIdRef.current !== originProjectId
          ) {
            return;
          }
          if (res.status === "ok") {
            const returnedTipOid = res.data.resolvedOid ?? null;
            const returnedTipBranch = res.data.branch ?? null;
            const tipChanged =
              (expectedTipOid !== null && returnedTipOid !== expectedTipOid) ||
              (expectedTipOid === null && commitsRef.current.length > 0) ||
              (expectedTipBranch !== null && returnedTipBranch !== expectedTipBranch);
            if (tipChanged) {
              // The branch ref or HEAD moved between page requests. Discard the stale
              // list rather than mixing commits from different histories, and reload from offset 0.
              resolvedTipRef.current = null;
              setLoadedLogMeta(null);
              setCommits([]);
              setHasMore(false);
              setAnchorHash(null);
              setRangeEndHash(null);
              void loadCommitHistory({
                skip: 0,
                append: false,
                branchOverride: branchArg,
                preserveIfTipUnchanged: false,
              });
              return;
            }
            const incoming = res.data.commits;
            setHasMore(res.data.hasMore);
            setCommits((prev) => {
              const seen = new Set(prev.map((c) => c.hash));
              const next = [...prev];
              for (const commit of incoming) {
                if (!seen.has(commit.hash)) {
                  next.push(commit);
                }
              }
              return next;
            });
          } else {
            const normalized = normalizeIpcError(res.error, "history.log", "list_commit_history");
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
              retryHandler: () => loadCommitHistory(options),
            });
          }
        } catch (err: unknown) {
          if (
            loadMoreSeqRef.current !== pageSeq ||
            contextGenRef.current !== pageContextGen ||
            activeProjectIdRef.current !== originProjectId
          ) {
            return;
          }
          const normalized = normalizeIpcError(err, "history.log", "list_commit_history");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadCommitHistory(options),
          });
        } finally {
          if (
            loadMoreSeqRef.current === pageSeq &&
            contextGenRef.current === pageContextGen &&
            activeProjectIdRef.current === originProjectId
          ) {
            setLoadingMore(false);
          }
        }
        return;
      }

      // Full reload supersedes any in-flight pagination or tip probe
      contextGenRef.current += 1;
      loadMoreSeqRef.current += 1;
      tipProbeSeqRef.current += 1;
      setLoadingMore(false);

      const seq = ++logReqSeqRef.current;
      const requestedLimit = preserveIfTipUnchanged
        ? Math.min(MAX_HISTORY_LIMIT, Math.max(HISTORY_PAGE_SIZE, commitsRef.current.length))
        : HISTORY_PAGE_SIZE;

      setLoadingLog(true);

      try {
        const res = await commands.listCommitHistory({
          projectId: originProjectId,
          branch: branchArg.trim() || null,
          limit: requestedLimit,
          skip,
        });
        if (logReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "ok") {
          const incoming = res.data.commits;
          const meta: LoadedLogMeta = {
            projectId: originProjectId,
            branch: branchArg,
            resolvedOid: res.data.resolvedOid ?? incoming[0]?.hash ?? null,
            resolvedBranch: res.data.branch ?? null,
          };
          setLoadedBranch(branchArg);
          resolvedTipRef.current = meta;
          setLoadedLogMeta(meta);
          setHasMore(res.data.hasMore);
          setCommits(incoming);
          const incomingHashes = new Set(incoming.map((c) => c.hash));
          const firstHash = incoming[0]?.hash ?? null;
          if (preserveIfTipUnchanged) {
            setAnchorHash((prev) => (prev && incomingHashes.has(prev) ? prev : firstHash));
            setRangeEndHash((prev) => (prev && incomingHashes.has(prev) ? prev : firstHash));
          } else {
            setAnchorHash(firstHash);
            setRangeEndHash(firstHash);
          }
        } else {
          resolvedTipRef.current = null;
          setLoadedLogMeta(null);
          setCommits([]);
          setHasMore(false);
          setAnchorHash(null);
          setRangeEndHash(null);
          const normalized = normalizeIpcError(res.error, "history.log", "list_commit_history");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadCommitHistory(options),
          });
        }
      } catch (err: unknown) {
        if (logReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        const normalized = normalizeIpcError(err, "history.log", "list_commit_history");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => loadCommitHistory(options),
        });
      } finally {
        if (logReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setLoadingLog(false);
        }
      }
    },
    [pushError, selectedBranch],
  );

  useEffect(() => {
    if (!activeProjectId) return;
    const loadKey = `${activeProjectId}::${selectedBranch}`;
    const isSameContextRefresh = lastLoadedKeyRef.current === loadKey;
    lastLoadedKeyRef.current = loadKey;
    void loadCommitHistory({
      skip: 0,
      append: false,
      branchOverride: selectedBranch,
      preserveIfTipUnchanged: isSameContextRefresh,
    });
  }, [activeProjectId, selectedBranch, projectDataVersion, loadCommitHistory]);

  // Compute contiguous selected commit range from commits list indices
  const selectedRange = useMemo(() => {
    if (!anchorHash || commits.length === 0) {
      return {
        isRange: false,
        startIdx: -1,
        endIdx: -1,
        newestCommit: null as CommitInfo | null,
        oldestCommit: null as CommitInfo | null,
        commitsInRange: [] as CommitInfo[],
      };
    }
    const anchorIdx = commits.findIndex((c) => c.hash === anchorHash);
    if (anchorIdx < 0) {
      return {
        isRange: false,
        startIdx: -1,
        endIdx: -1,
        newestCommit: null as CommitInfo | null,
        oldestCommit: null as CommitInfo | null,
        commitsInRange: [] as CommitInfo[],
      };
    }
    const endIdxRaw = rangeEndHash ? commits.findIndex((c) => c.hash === rangeEndHash) : anchorIdx;
    const endIdxResolved = endIdxRaw >= 0 ? endIdxRaw : anchorIdx;
    const minIdx = Math.min(anchorIdx, endIdxResolved);
    const maxIdx = Math.max(anchorIdx, endIdxResolved);
    const commitsInRange = commits.slice(minIdx, maxIdx + 1);
    return {
      isRange: minIdx !== maxIdx,
      startIdx: minIdx,
      endIdx: maxIdx,
      newestCommit: commits[minIdx] ?? null,
      oldestCommit: commits[maxIdx] ?? null,
      commitsInRange,
    };
  }, [anchorHash, rangeEndHash, commits]);

  const selectedOldestHash = selectedRange.oldestCommit?.hash ?? null;
  const selectedNewestHash = selectedRange.newestCommit?.hash ?? null;
  const selectedIsRange = selectedRange.isRange;

  // Fetch single-commit details OR contiguous range aggregated Code Review diff
  const loadSelectionDetails = useCallback(async () => {
    const originProjectId = activeProjectIdRef.current;

    if (
      !originProjectId ||
      !selectedOldestHash ||
      !selectedNewestHash ||
      loadedBranch !== selectedBranch
    ) {
      setCommitDetails(null);
      setRangeDiff(null);
      setSelectedFile(null);
      setFileDiff(null);
      setFileDiffError(null);
      return;
    }

    if (!isTauri()) {
      setCommitDetails(null);
      setRangeDiff(null);
      setSelectedFile(null);
      return;
    }

    const seq = ++detailsReqSeqRef.current;
    setDetailsLoading(true);
    setSelectedFile(null);
    setFileDiff(null);
    setFileDiffError(null);
    setLaunchFeedback(null);

    try {
      if (selectedIsRange) {
        const res = await commands.getCodeReviewDiff({
          projectId: originProjectId,
          branch: loadedBranch.trim() || null,
          oldestCommit: selectedOldestHash,
          newestCommit: selectedNewestHash,
        });
        if (detailsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "ok") {
          setCommitDetails(null);
          setRangeDiff(res.data);
          setSelectedFile(res.data.files[0] ?? null);
        } else {
          setRangeDiff(null);
          const normalized = normalizeIpcError(res.error, "review.range", "get_code_review_diff");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: loadSelectionDetails,
          });
        }
      } else {
        const res = await commands.getCommitDetails({
          projectId: originProjectId,
          commit: selectedNewestHash,
        });
        if (detailsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "ok") {
          setRangeDiff(null);
          setCommitDetails(res.data);
          setSelectedFile(res.data.files[0] ?? null);
        } else {
          setCommitDetails(null);
          const normalized = normalizeIpcError(
            res.error,
            "history.commit",
            "get_commit_details",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: loadSelectionDetails,
          });
        }
      }
    } catch (err: unknown) {
      if (detailsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
        return;
      }
      const normalized = normalizeIpcError(
        err,
        selectedIsRange ? "review.range" : "history.commit",
        selectedIsRange ? "get_code_review_diff" : "get_commit_details",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (detailsReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
        setDetailsLoading(false);
      }
    }
  }, [
    loadedBranch,
    pushError,
    selectedBranch,
    selectedIsRange,
    selectedNewestHash,
    selectedOldestHash,
  ]);

  useEffect(() => {
    void loadSelectionDetails();
  }, [loadSelectionDetails]);

  // Fetch inline diff for the selected file across the active single commit or contiguous range
  const loadSelectedFileDiff = useCallback(
    async (file: HistoryDiffFileItem) => {
      const originProjectId = activeProjectIdRef.current;
      if (
        !originProjectId ||
        !selectedOldestHash ||
        !selectedNewestHash ||
        loadedBranch !== selectedBranch ||
        !isTauri()
      ) {
        setFileDiff(null);
        return;
      }

      const seq = ++fileDiffReqSeqRef.current;
      setFileDiffLoading(true);
      setFileDiffError(null);
      setLaunchFeedback(null);

      try {
        const res = await commands.getCodeReviewFileDiff({
          projectId: originProjectId,
          branch: loadedBranch.trim() || null,
          oldestCommit: selectedOldestHash,
          newestCommit: selectedNewestHash,
          path: file.path,
          oldPath: file.oldPath ?? null,
        });
        if (fileDiffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "ok") {
          setFileDiff(res.data);
        } else {
          setFileDiff(null);
          const normalized = normalizeIpcError(
            res.error,
            "review.file.diff",
            "get_code_review_file_diff",
          );
          setFileDiffError(normalized.error);
        }
      } catch (err: unknown) {
        if (fileDiffReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        setFileDiff(null);
        const normalized = normalizeIpcError(
          err,
          "review.file.diff",
          "get_code_review_file_diff",
        );
        setFileDiffError(normalized.error);
      } finally {
        if (fileDiffReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setFileDiffLoading(false);
        }
      }
    },
    [loadedBranch, selectedBranch, selectedNewestHash, selectedOldestHash],
  );

  useEffect(() => {
    if (!selectedFile) {
      setFileDiff(null);
      setFileDiffError(null);
      return;
    }
    void loadSelectedFileDiff(selectedFile);
  }, [selectedFile, loadSelectedFileDiff]);

  const handleLaunchFileDiff = async () => {
    const { oldestCommit, newestCommit } = selectedRange;
    if (!activeProjectId || !oldestCommit || !newestCommit || !selectedFile || !isTauri()) return;
    setLaunchingDiff(true);
    setLaunchFeedback(null);
    try {
      const res = await commands.launchCodeReviewFileDiff({
        projectId: activeProjectId,
        branch: selectedBranch.trim() || null,
        oldestCommit: oldestCommit.hash,
        newestCommit: newestCommit.hash,
        path: selectedFile.path,
        oldPath: selectedFile.oldPath ?? null,
      });
      if (res.status === "ok") {
        setLaunchFeedback(formatLaunchDiffFeedback(res.data.method, t));
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "review.diff.launch",
          "launch_code_review_file_diff",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(
        err,
        "review.diff.launch",
        "launch_code_review_file_diff",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: activeProjectId,
      });
    } finally {
      setLaunchingDiff(false);
    }
  };

  const handleConfirmReset = async () => {
    if (!resetTarget) return;
    const { projectId: originProjectId, branch: expectedBranch, headOid: expectedHeadOid, commit } =
      resetTarget;

    // Require fresh confirmation if project, checked-out branch, HEAD, or loaded log tip changed after opening modal
    if (
      activeProjectIdRef.current !== originProjectId ||
      currentBranchName !== expectedBranch ||
      currentHeadOid !== expectedHeadOid ||
      loadedLogMeta?.resolvedOid !== expectedHeadOid ||
      !isViewingCheckedOutHistory
    ) {
      setResetTarget(null);
      return;
    }

    setResetBusy(true);

    if (!isTauri()) {
      setStatusBanner(t.historyResetSuccess.replace("{hash}", commit.shortHash));
      setResetTarget(null);
      setResetBusy(false);
      return;
    }

    try {
      const res = await commands.resetToCommit({
        projectId: originProjectId,
        targetCommit: commit.hash,
        confirmed: true,
        expectedBranch: expectedBranch ?? null,
        expectedHead: expectedHeadOid ?? null,
      });
      if (res.status === "ok") {
        setResetTarget(null);
        setStatusBanner(t.historyResetSuccess.replace("{hash}", res.data.shortHash));
        await refreshDashboard(originProjectId);
        await loadCommitHistory({
          skip: 0,
          append: false,
          branchOverride: selectedBranch,
          preserveIfTipUnchanged: false,
        });
      } else {
        setResetTarget(null);
        const normalized = normalizeIpcError(res.error, "history.reset", "reset_to_commit");
        // Never attach a blind retryHandler for confirmed reset: retrying after failure must
        // require a fresh explicit confirmation against the current checked-out branch & HEAD.
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      setResetTarget(null);
      const normalized = normalizeIpcError(err, "history.reset", "reset_to_commit");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      setResetBusy(false);
    }
  };

  const handleSelectCommit = (commit: CommitInfo, shiftKey: boolean) => {
    if (shiftKey && anchorHash) {
      setRangeEndHash(commit.hash);
    } else {
      setAnchorHash(commit.hash);
      setRangeEndHash(commit.hash);
    }
  };

  const handleExtendRange = (commit: CommitInfo) => {
    if (!anchorHash) {
      setAnchorHash(commit.hash);
      setRangeEndHash(commit.hash);
    } else {
      setRangeEndHash(commit.hash);
    }
  };

  const handleClearRange = () => {
    if (selectedRange.newestCommit) {
      setAnchorHash(selectedRange.newestCommit.hash);
      setRangeEndHash(selectedRange.newestCommit.hash);
    }
  };

  const handleCopyHash = async (hash: string) => {
    const ok = await copyTextToClipboard(hash);
    if (ok) {
      setHashCopied(true);
      setTimeout(() => setHashCopied(false), 2000);
    }
  };

  const activeChangedFiles: HistoryDiffFileItem[] = useMemo(() => {
    if (selectedRange.isRange) {
      return rangeDiff?.files ?? [];
    }
    return commitDetails?.files ?? [];
  }, [selectedRange.isRange, rangeDiff?.files, commitDetails?.files]);

  const filteredChangedFiles = useMemo(() => {
    const q = fileFilter.trim().toLowerCase();
    if (!q) return activeChangedFiles;
    return activeChangedFiles.filter(
      (f) =>
        f.path.toLowerCase().includes(q) ||
        (f.oldPath ? f.oldPath.toLowerCase().includes(q) : false),
    );
  }, [activeChangedFiles, fileFilter]);

  const branchOptions = useMemo(() => {
    if (!branchTree || branchTree.projectId !== activeProjectId) return [];
    const seen = new Set<string>();
    const options: Array<{ refname: string; label: string }> = [];
    for (const b of [...branchTree.local, ...branchTree.remotes]) {
      if (!seen.has(b.refname)) {
        seen.add(b.refname);
        options.push({ refname: b.refname, label: b.name });
      }
    }
    return options;
  }, [branchTree, activeProjectId]);

  if (!activeProjectId) {
    return (
      <section
        data-testid="history-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-sm text-[var(--gq-text-muted)]"
      >
        {t.historyNoProject}
      </section>
    );
  }

  return (
    <section
      data-testid="history-view"
      className="flex flex-col gap-4 h-full min-h-[540px]"
    >
      {/* Top Header & Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-base font-semibold text-[var(--gq-text)]">{t.historyTitle}</h1>
            <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[11px] text-[var(--gq-text-muted)]">
              {t.historyFirstParentBadge}
            </span>
            {selectedRange.isRange && (
              <span
                data-testid="history-range-badge"
                className="rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-xs font-semibold text-[var(--gq-accent-text)]"
              >
                {t.historyRangeActiveBadge.replace(
                  "{count}",
                  String(selectedRange.commitsInRange.length),
                )}
              </span>
            )}
          </div>
          <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">{t.historySubtitle}</p>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-xs">
          <label className="inline-flex items-center gap-1.5">
            <span className="text-[var(--gq-text-muted)] font-medium">
              {t.historyBranchSelectorLabel}:
            </span>
            <select
              data-testid="history-branch-select"
              value={selectedBranch}
              onChange={(e) => {
                const next = e.target.value;
                setSelectedBranch(next);
                openHistoryForBranch(next || null, activeProjectId);
              }}
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 font-mono text-xs text-[var(--gq-text)]"
            >
              <option value="">
                {currentBranchName
                  ? `${t.historyBranchCurrentHead} (${currentBranchName})`
                  : t.historyBranchCurrentHead}
              </option>
              {selectedBranch &&
                !branchOptions.some((o) => o.refname === selectedBranch) && (
                  <option value={selectedBranch}>{selectedBranch}</option>
                )}
              {branchOptions.map((opt) => (
                <option key={opt.refname} value={opt.refname}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>

          {selectedRange.isRange && (
            <button
              type="button"
              data-testid="history-clear-range-btn"
              onClick={handleClearRange}
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 font-medium text-[var(--gq-text)] cursor-pointer"
            >
              {t.historyRangeClear}
            </button>
          )}

          <button
            type="button"
            disabled={loadingLog}
            onClick={() =>
              void loadCommitHistory({ skip: 0, append: false, branchOverride: selectedBranch })
            }
            className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.refresh}
          </button>
        </div>
      </div>

      {/* Status banner (e.g. after safe reset) */}
      {statusBanner && (
        <div
          role="status"
          data-testid="history-status-banner"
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
      <div className="flex-1 min-h-0 grid grid-cols-1 lg:grid-cols-12 gap-4 overflow-hidden">
        {/* Left Pane: --first-parent Commit Log */}
        <div className="lg:col-span-5 xl:col-span-4 min-h-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden">
          <div className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-[11px] text-[var(--gq-text-muted)]">
            {t.historyRangeHint}
          </div>

          <div className="flex-1 min-h-0 overflow-y-auto p-2 space-y-1">
            {loadingLog && commits.length === 0 ? (
              <div className="p-4 text-xs text-[var(--gq-text-muted)]">{t.historyLoading}</div>
            ) : commits.length === 0 ? (
              <div className="p-5 text-center space-y-1">
                <p className="text-xs font-semibold text-[var(--gq-text)]">{t.historyEmptyTitle}</p>
                <p className="text-xs text-[var(--gq-text-muted)]">{t.historyEmptyDescription}</p>
              </div>
            ) : (
              <ul data-testid="history-commit-list" className="space-y-1">
                {commits.map((commit, index) => {
                  const inRange =
                    selectedRange.startIdx >= 0 &&
                    index >= selectedRange.startIdx &&
                    index <= selectedRange.endIdx;
                  const isNewest = selectedRange.isRange && index === selectedRange.startIdx;
                  const isOldest = selectedRange.isRange && index === selectedRange.endIdx;
                  const isPrimary = !selectedRange.isRange && commit.hash === anchorHash;

                  return (
                    <li
                      key={commit.hash}
                      data-testid={`history-commit-row-${commit.shortHash}`}
                      data-selected={inRange ? "true" : "false"}
                      className={`rounded-lg border px-2.5 py-2 transition-colors ${
                        isPrimary || inRange
                          ? "border-[var(--gq-accent)]/60 bg-[var(--gq-accent-soft)]"
                          : "border-transparent hover:bg-[var(--gq-surface-elevated)]"
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <button
                          type="button"
                          onClick={(e) => handleSelectCommit(commit, e.shiftKey)}
                          className="min-w-0 flex-1 text-left space-y-1 cursor-pointer"
                        >
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="rounded bg-[var(--gq-surface)] px-1.5 py-0.5 font-mono text-[10px] font-semibold text-[var(--gq-accent-text)]">
                              {commit.shortHash}
                            </span>
                            {isNewest && (
                              <span className="rounded bg-[var(--gq-accent)] px-1.5 py-0.2 text-[9px] font-semibold text-white">
                                {t.historyRangeStartBadge}
                              </span>
                            )}
                            {isOldest && (
                              <span className="rounded bg-[var(--gq-accent)] px-1.5 py-0.2 text-[9px] font-semibold text-white">
                                {t.historyRangeEndBadge}
                              </span>
                            )}
                            <span
                              className="text-[10px] text-[var(--gq-text-subtle)] ml-auto"
                              title={commit.authoredAt}
                            >
                              {formatRelativeDate(commit.authoredAt, t)}
                            </span>
                          </div>
                          <p className="text-xs font-medium text-[var(--gq-text)] line-clamp-2">
                            {commit.subject}
                          </p>
                          <p className="text-[11px] text-[var(--gq-text-muted)] truncate">
                            {commit.authorName}
                          </p>
                        </button>

                        {anchorHash && anchorHash !== commit.hash && (
                          <button
                            type="button"
                            data-testid={`history-range-btn-${commit.shortHash}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              handleExtendRange(commit);
                            }}
                            className="shrink-0 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                          >
                            {t.historyRangeAddCommit}
                          </button>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}

            {hasMore && (
              <div className="pt-2 pb-1 px-1">
                <button
                  type="button"
                  data-testid="history-load-more-btn"
                  disabled={loadingMore}
                  onClick={() =>
                    void loadCommitHistory({
                      skip: commits.length,
                      append: true,
                      branchOverride: selectedBranch,
                    })
                  }
                  className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                >
                  {loadingMore ? t.historyLoadingMore : t.historyLoadMore}
                </button>
              </div>
            )}
          </div>
        </div>

        {/* Right Pane: Commit / Range Summary + Changed Files + Inline Diff */}
        <div className="lg:col-span-7 xl:col-span-8 min-h-0 flex flex-col gap-3 overflow-hidden">
          {!selectedRange.newestCommit ? (
            <div className="flex-1 flex items-center justify-center rounded-xl border border-dashed border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-center text-xs text-[var(--gq-text-muted)]">
              {t.historySelectCommitPrompt}
            </div>
          ) : (
            <>
              {/* Commit or Range Metadata Card */}
              <div
                data-testid={
                  selectedRange.isRange ? "history-range-summary" : "history-commit-summary"
                }
                className="shrink-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-2.5 text-xs"
              >
                {selectedRange.isRange ? (
                  <>
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <h2 className="text-sm font-semibold text-[var(--gq-text)]">
                          {t.historyRangeReviewTitle}
                        </h2>
                        <p className="text-xs text-[var(--gq-text-muted)] font-mono mt-0.5">
                          {t.historyRangeCommitsSummary
                            .replace("{count}", String(selectedRange.commitsInRange.length))
                            .replace("{oldest}", selectedRange.oldestCommit?.shortHash ?? "")
                            .replace("{newest}", selectedRange.newestCommit.shortHash)}
                        </p>
                      </div>
                      {rangeDiff?.baseOid && (
                        <span className="rounded bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[11px] text-[var(--gq-text-muted)]">
                          {t.historyRangeBaselineLabel}: {rangeDiff.baseOid.slice(0, 7)}
                        </span>
                      )}
                    </div>
                    <ul className="max-h-24 overflow-y-auto rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2 space-y-1 text-[11px]">
                      {selectedRange.commitsInRange.map((c) => (
                        <li key={c.hash} className="flex items-center gap-2 min-w-0">
                          <span className="shrink-0 font-mono text-[var(--gq-accent-text)]">
                            {c.shortHash}
                          </span>
                          <span className="truncate text-[var(--gq-text)]">{c.subject}</span>
                          <span className="shrink-0 text-[var(--gq-text-subtle)] ml-auto">
                            {c.authorName}
                          </span>
                        </li>
                      ))}
                    </ul>
                  </>
                ) : (
                  <>
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <h2 className="text-sm font-semibold text-[var(--gq-text)]">
                            {selectedRange.newestCommit.subject}
                          </h2>
                          {commitDetails?.isRootCommit && (
                            <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]">
                              {t.historyCommitRootBadge}
                            </span>
                          )}
                          {commitDetails?.isMergeCommit && (
                            <span className="rounded-full bg-[var(--gq-accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-accent-text)]">
                              {t.historyCommitMergeBadge}
                            </span>
                          )}
                        </div>
                        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-[var(--gq-text-muted)]">
                          <span>
                            <span className="text-[var(--gq-text-subtle)]">
                              {t.historyCommitAuthorLabel}:
                            </span>{" "}
                            {selectedRange.newestCommit.authorName} &lt;
                            {selectedRange.newestCommit.authorEmail}&gt;
                          </span>
                          <span>
                            <span className="text-[var(--gq-text-subtle)]">
                              {t.historyCommitDateLabel}:
                            </span>{" "}
                            {selectedRange.newestCommit.authoredAt}
                          </span>
                        </div>
                        <div className="flex flex-wrap items-center gap-2 text-[11px] font-mono text-[var(--gq-text-muted)]">
                          <span>
                            {t.historyCommitHashLabel}: {selectedRange.newestCommit.hash}
                          </span>
                          <button
                            type="button"
                            onClick={() =>
                              void handleCopyHash(selectedRange.newestCommit?.hash ?? "")
                            }
                            className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 font-sans text-[10px] text-[var(--gq-text)] cursor-pointer"
                          >
                            {hashCopied ? t.copied : t.dashboardCopy}
                          </button>
                          {commitDetails && commitDetails.parents.length > 0 && (
                            <span>
                              {t.historyCommitParentsLabel}:{" "}
                              {commitDetails.parents.map((p) => p.slice(0, 7)).join(", ")}
                            </span>
                          )}
                        </div>
                      </div>

                      <button
                        type="button"
                        data-testid="history-reset-commit-btn"
                        disabled={!isViewingCheckedOutHistory}
                        title={
                          !isViewingCheckedOutHistory
                            ? t.historyResetOnlyCheckedOutTooltip
                            : undefined
                        }
                        onClick={() => {
                          if (
                            !isViewingCheckedOutHistory ||
                            !selectedRange.newestCommit ||
                            !loadedLogMeta?.resolvedOid
                          ) {
                            return;
                          }
                          setResetTarget({
                            projectId: activeProjectId,
                            branch: currentBranchName,
                            headOid: loadedLogMeta.resolvedOid,
                            commit: selectedRange.newestCommit,
                          });
                        }}
                        className="shrink-0 rounded-lg border border-amber-500/50 bg-[var(--gq-warning-soft)] hover:opacity-90 disabled:opacity-45 disabled:cursor-not-allowed px-3 py-1.5 text-xs font-semibold text-[var(--gq-warning)] cursor-pointer"
                      >
                        {t.historyResetButton}
                      </button>
                    </div>

                    {selectedRange.newestCommit.body.trim().length > 0 && (
                      <pre className="whitespace-pre-wrap rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 font-sans text-xs text-[var(--gq-text-muted)] max-h-24 overflow-y-auto">
                        {selectedRange.newestCommit.body.trim()}
                      </pre>
                    )}
                  </>
                )}
              </div>

              {/* Changed Files + Inline Diff Split */}
              <div className="flex-1 min-h-0 grid grid-cols-1 xl:grid-cols-12 gap-3 overflow-hidden">
                {/* Changed Files List */}
                <div className="xl:col-span-5 min-h-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden">
                  <div className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 space-y-1.5">
                    <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                      {t.historyChangedFilesTitle.replace(
                        "{count}",
                        String(activeChangedFiles.length),
                      )}
                    </div>
                    <input
                      type="search"
                      value={fileFilter}
                      onChange={(e) => setFileFilter(e.target.value)}
                      placeholder={t.historyChangedFilesFilterPlaceholder}
                      aria-label={t.historyChangedFilesFilterPlaceholder}
                      className="w-full rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2.5 py-1 text-xs text-[var(--gq-text)]"
                    />
                  </div>

                  <div className="flex-1 min-h-0 overflow-y-auto p-1.5">
                    {detailsLoading ? (
                      <div className="p-4 text-xs text-[var(--gq-text-muted)]">
                        {t.historyDetailsLoading}
                      </div>
                    ) : filteredChangedFiles.length === 0 ? (
                      <div className="p-4 text-xs text-[var(--gq-text-muted)]">
                        {t.historyChangedFilesEmpty}
                      </div>
                    ) : (
                      <ul data-testid="history-changed-files" className="space-y-0.5 text-xs">
                        {filteredChangedFiles.map((file) => {
                          const badge = getDiffStatusBadge(file.status, t);
                          const isSelected = selectedFile?.path === file.path;
                          return (
                            <li key={`${file.status}-${file.path}`}>
                              <button
                                type="button"
                                data-testid={`history-file-row-${file.path}`}
                                onClick={() => setSelectedFile(file)}
                                className={`w-full flex items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left cursor-pointer ${
                                  isSelected
                                    ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                                    : "hover:bg-[var(--gq-surface-elevated)] text-[var(--gq-text)]"
                                }`}
                              >
                                <div className="min-w-0 flex items-center gap-1.5">
                                  <span
                                    className={`shrink-0 rounded px-1.5 py-0.2 font-mono text-[10px] font-semibold ${badge.className}`}
                                  >
                                    {badge.code}
                                  </span>
                                  <span
                                    className="font-mono text-[11px] truncate"
                                    title={file.path}
                                  >
                                    {file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}
                                  </span>
                                </div>
                                <span className="shrink-0 rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 text-[10px] text-[var(--gq-text-muted)]">
                                  {file.isBinaryAsset
                                    ? ".uasset"
                                    : getCategoryLabel(file.category, t)}
                                </span>
                              </button>
                            </li>
                          );
                        })}
                      </ul>
                    )}
                  </div>
                </div>

                {/* Inline Text / Engine Asset Diff Viewer */}
                <div className="xl:col-span-7 min-h-0 flex flex-col overflow-hidden">
                  <InlineDiffViewer
                    filePath={selectedFile?.path ?? null}
                    statusLabel={
                      selectedFile ? getDiffStatusBadge(selectedFile.status, t).label : null
                    }
                    isBinaryAsset={selectedFile?.isBinaryAsset ?? false}
                    diff={adaptRangeDiffToFileDiff(fileDiff)}
                    loading={fileDiffLoading}
                    error={fileDiffError}
                    onRetry={
                      selectedFile ? () => void loadSelectedFileDiff(selectedFile) : undefined
                    }
                    showScopeControls={false}
                    onLaunchDiff={selectedFile ? () => void handleLaunchFileDiff() : undefined}
                    launchingDiff={launchingDiff}
                    launchFeedback={launchFeedback}
                    pluginConnected={pluginConnected}
                  />
                </div>
              </div>
            </>
          )}
        </div>
      </div>

      {/* Safe Reset to Commit Confirmation Dialog */}
      {resetTarget && (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="reset-commit-confirm-title"
          data-testid="reset-commit-confirm-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
            <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
              <h3
                id="reset-commit-confirm-title"
                className="text-sm font-semibold text-[var(--gq-text)]"
              >
                {t.historyResetConfirmTitle}
              </h3>
              <p className="text-[var(--gq-text-muted)] mt-0.5">
                {t.historyResetConfirmDescription}
              </p>
            </div>

            <div className="p-5 space-y-3">
              <div className="rounded-lg border border-emerald-500/40 bg-[var(--gq-success-soft)] px-3.5 py-2.5 text-xs text-[var(--gq-success)] font-medium">
                {t.historyResetPreservesNote}
              </div>

              <dl className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <dt className="text-[var(--gq-text-subtle)]">{t.historyResetBranchLabel}</dt>
                  <dd className="font-mono font-semibold text-[var(--gq-text)]">
                    {resetTarget.branch ?? t.branchDetached}
                  </dd>
                </div>
                <div className="flex items-start justify-between gap-2">
                  <dt className="text-[var(--gq-text-subtle)]">{t.historyResetTargetLabel}</dt>
                  <dd className="text-right min-w-0">
                    <span className="font-mono font-semibold text-[var(--gq-accent-text)]">
                      {resetTarget.commit.shortHash}
                    </span>
                    <span className="block text-[var(--gq-text)] truncate max-w-xs">
                      {resetTarget.commit.subject}
                    </span>
                  </dd>
                </div>
              </dl>
            </div>

            <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
              <button
                type="button"
                onClick={() => setResetTarget(null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.dashboardCancel}
              </button>
              <button
                type="button"
                data-testid="reset-commit-confirm-btn"
                disabled={resetBusy}
                onClick={() => void handleConfirmReset()}
                className="rounded-lg bg-amber-600 hover:bg-amber-700 disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
              >
                {resetBusy ? t.historyResetBusy : t.historyResetConfirmAction}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
