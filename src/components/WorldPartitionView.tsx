import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type LocalChangeItem,
  type LocalChangesResponse,
  type WorldPartitionLabelItem,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import { isWorldPartitionPath } from "../lib/fileTree";
import { useWorkspace } from "../store/workspaceStore";

type FolderFilter = "all" | "actors" | "objects";
type SortColumn = "file" | "actorLabel" | "assetClass" | "outerMap";
type SortDirection = "asc" | "desc";

const LABEL_QUERY_BATCH_SIZE = 200;

interface WorldPartitionRow {
  path: string;
  kind: "actor" | "object";
  changeItem: LocalChangeItem | null;
  labelItem: WorldPartitionLabelItem | null;
}

function classifyWpKind(path: string): "actor" | "object" {
  const segments = path.replace(/\\/g, "/").split("/");
  if (segments.some((seg) => seg.toLowerCase() === "__externalobjects__")) {
    return "object";
  }
  return "actor";
}

/**
 * Validates and normalizes a manually entered repository-relative World Partition asset path
 * (mirroring backend `validate_repo_relative_path` so absolute Explorer paths, drive prefixes,
 * parent traversals, or `.git` internal paths are rejected before touching inventory batches).
 */
function validateManualWpRepoPath(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /[\0\r\n]/.test(trimmed)) {
    return null;
  }
  // Reject Windows drive-qualified paths (e.g. C:\...) or leading UNC/root slashes (/... or \\...)
  if (/^[a-zA-Z]:/.test(trimmed) || trimmed.startsWith("/") || trimmed.startsWith("\\")) {
    return null;
  }
  const normalized = trimmed.replace(/\\/g, "/").replace(/^\.\//, "");
  if (!normalized || normalized.startsWith("/")) {
    return null;
  }
  const segments = normalized.split("/").filter((s) => s.length > 0);
  if (
    segments.length === 0 ||
    segments.some((s) => s === ".." || s === ".") ||
    segments[0].toLowerCase() === ".git"
  ) {
    return null;
  }
  if (!isWorldPartitionPath(normalized)) {
    return null;
  }
  return segments.join("/");
}

function getChangeBadge(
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

export function WorldPartitionView() {
  const { t } = useI18n();
  const {
    activeProjectId,
    activeProject,
    dashboard,
    projectDataVersion,
    initialLocalChanges,
    pushError,
  } = useWorkspace();

  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  const matchingDashboard = dashboard?.projectId === activeProjectId ? dashboard : null;
  const effectiveAdapterId = matchingDashboard?.adapterId ?? activeProject?.adapterId ?? null;
  const isUnrealProject = effectiveAdapterId === "unreal";
  const dashboardPluginConnected = Boolean(matchingDashboard?.pluginStatus.connected);

  // Full repository inventory of __ExternalActors__ / __ExternalObjects__ (works on clean checkouts)
  const [repoAssetPaths, setRepoAssetPaths] = useState<string[]>([]);
  const [changes, setChanges] = useState<LocalChangesResponse | null>(() =>
    !isTauri() && initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null,
  );
  const [inventoryLoading, setInventoryLoading] = useState(false);

  const [extraPaths, setExtraPaths] = useState<string[]>([]);
  const [lookupInput, setLookupInput] = useState("");
  const [lookupError, setLookupError] = useState<string | null>(null);
  const [lookupBusy, setLookupBusy] = useState(false);

  const [labelsByPath, setLabelsByPath] = useState<Record<string, WorldPartitionLabelItem>>({});
  const [labelsLoading, setLabelsLoading] = useState(false);
  const [pluginConnected, setPluginConnected] = useState<boolean>(dashboardPluginConnected);
  const [refreshNonce, setRefreshNonce] = useState(0);
  const [reconnectNonce, setReconnectNonce] = useState(0);

  const [searchQuery, setSearchQuery] = useState("");
  const [folderFilter, setFolderFilter] = useState<FolderFilter>("all");
  const [sortColumn, setSortColumn] = useState<SortColumn>("file");
  const [sortDirection, setSortDirection] = useState<SortDirection>("asc");

  const [busyActionPath, setBusyActionPath] = useState<string | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);

  const inventoryReqSeqRef = useRef(0);
  const labelsReqSeqRef = useRef(0);
  const prevDashboardPluginConnectedRef = useRef<boolean>(dashboardPluginConnected);

  // Sync plugin connection status when dashboard updates, and automatically requery labels
  // whenever Unreal Editor transitions from offline -> online while this view is open.
  useEffect(() => {
    if (!matchingDashboard) {
      return;
    }
    const nextConnected = matchingDashboard.pluginStatus.connected;
    const wasConnected = prevDashboardPluginConnectedRef.current;
    prevDashboardPluginConnectedRef.current = nextConnected;
    setPluginConnected(nextConnected);
    if (!wasConnected && nextConnected) {
      setReconnectNonce((n) => n + 1);
    }
  }, [matchingDashboard]);

  // Reset per-project state defensively on project switch.
  const prevProjectRef = useRef(activeProjectId);
  useEffect(() => {
    if (prevProjectRef.current === activeProjectId) {
      return;
    }
    prevProjectRef.current = activeProjectId;
    inventoryReqSeqRef.current += 1;
    labelsReqSeqRef.current += 1;
    prevDashboardPluginConnectedRef.current = dashboardPluginConnected;
    setRepoAssetPaths([]);
    setExtraPaths([]);
    setLookupInput("");
    setLookupError(null);
    setLabelsByPath({});
    setLabelsLoading(false);
    setSearchQuery("");
    setFolderFilter("all");
    setActionFeedback(null);
    if (isTauri()) {
      setChanges(null);
    } else {
      setChanges(initialLocalChanges?.projectId === activeProjectId ? initialLocalChanges : null);
    }
  }, [activeProjectId, dashboardPluginConnected, initialLocalChanges]);

  const loadAssetInventory = useCallback(
    async (targetProjectId?: string) => {
      const originProjectId = targetProjectId ?? activeProjectIdRef.current;
      if (!originProjectId || !isUnrealProject || !isTauri()) {
        return;
      }

      const seq = ++inventoryReqSeqRef.current;
      setInventoryLoading(true);
      try {
        // Enumerate full repository World Partition assets (works on clean checkouts) and
        // fetch working-tree changes in parallel for optional status badge enrichment.
        const [assetsRes, changesRes] = await Promise.all([
          commands.listWorldPartitionAssets(originProjectId),
          commands.listLocalChanges(originProjectId).catch(() => null),
        ]);

        if (inventoryReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }

        if (assetsRes.status === "ok") {
          setRepoAssetPaths(assetsRes.data.paths);
          const nextConnected = assetsRes.data.pluginConnected;
          const wasConnected = prevDashboardPluginConnectedRef.current;
          if (!wasConnected && nextConnected) {
            prevDashboardPluginConnectedRef.current = true;
            setReconnectNonce((n) => n + 1);
          }
          setPluginConnected(nextConnected);
        } else {
          const normalized = normalizeIpcError(
            assetsRes.error,
            "world_partition.list_assets",
            "list_world_partition_assets",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
            retryHandler: () => loadAssetInventory(originProjectId),
          });
        }

        if (changesRes && changesRes.status === "ok" && changesRes.data.projectId === originProjectId) {
          setChanges(changesRes.data);
        }
      } catch (err: unknown) {
        if (inventoryReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        const normalized = normalizeIpcError(
          err,
          "world_partition.list_assets",
          "list_world_partition_assets",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
          retryHandler: () => loadAssetInventory(originProjectId),
        });
      } finally {
        if (inventoryReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setInventoryLoading(false);
        }
      }
    },
    [isUnrealProject, pushError],
  );

  useEffect(() => {
    if (!activeProjectId || !isUnrealProject) {
      return;
    }
    void loadAssetInventory(activeProjectId);
  }, [activeProjectId, isUnrealProject, loadAssetInventory, projectDataVersion, refreshNonce]);

  const scopedChanges =
    activeProjectId && changes && changes.projectId === activeProjectId ? changes : null;

  const wpChangeItemsByPath = useMemo(() => {
    const map = new Map<string, LocalChangeItem>();
    for (const item of scopedChanges?.items ?? []) {
      const normalizedPath = item.path.replace(/\\/g, "/");
      if (isWorldPartitionPath(normalizedPath)) {
        map.set(normalizedPath, item);
      }
    }
    return map;
  }, [scopedChanges?.items]);

  const allWpPaths = useMemo(() => {
    const set = new Set<string>(repoAssetPaths);
    // In Tauri mode, `listWorldPartitionAssets` already returns the backend project-scoped
    // inventory (including modified and untracked files under the selected `.uproject` root).
    // `listLocalChanges` covers the entire Git repository and must ONLY annotate rows in the
    // scoped inventory so sibling-project modifications never leak into the active project.
    if (!isTauri()) {
      for (const path of wpChangeItemsByPath.keys()) {
        set.add(path);
      }
    }
    for (const path of extraPaths) {
      set.add(path);
    }
    return Array.from(set).sort();
  }, [repoAssetPaths, wpChangeItemsByPath, extraPaths]);

  const wpPathsKey = useMemo(() => allWpPaths.join("\0"), [allWpPaths]);

  // Asynchronously resolve World Partition actor labels in batches via GitQuayEditorPlugin.
  // Automatically re-runs whenever the path inventory changes, the user clicks Refresh, OR
  // Unreal Editor transitions from offline -> online (`reconnectNonce`).
  useEffect(() => {
    if (!activeProjectId || !isUnrealProject || !wpPathsKey || !isTauri()) {
      setLabelsLoading(false);
      return;
    }

    const originProjectId = activeProjectId;
    const paths = wpPathsKey.split("\0").filter(Boolean);
    const seq = ++labelsReqSeqRef.current;
    setLabelsLoading(true);

    async function fetchBatchedLabels() {
      try {
        for (let offset = 0; offset < paths.length; offset += LABEL_QUERY_BATCH_SIZE) {
          if (labelsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
            return;
          }
          const batch = paths.slice(offset, offset + LABEL_QUERY_BATCH_SIZE);
          const res = await commands.getWorldPartitionLabels({
            projectId: originProjectId,
            paths: batch,
          });
          if (labelsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
            return;
          }
          if (res.status === "ok") {
            setPluginConnected(res.data.pluginConnected);
            prevDashboardPluginConnectedRef.current = res.data.pluginConnected;
            if (!res.data.pluginConnected) {
              // Plugin is offline — stop querying remaining batches until reconnect or manual refresh.
              return;
            }
            setLabelsByPath((prev) => {
              const next = { ...prev };
              for (const item of res.data.items) {
                next[item.path] = item;
              }
              return next;
            });
          } else {
            const normalized = normalizeIpcError(
              res.error,
              "world_partition.labels",
              "get_world_partition_labels",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
            });
            return;
          }
        }
      } catch (err: unknown) {
        if (labelsReqSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        const normalized = normalizeIpcError(
          err,
          "world_partition.labels",
          "get_world_partition_labels",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      } finally {
        if (labelsReqSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setLabelsLoading(false);
        }
      }
    }

    void fetchBatchedLabels();
  }, [activeProjectId, isUnrealProject, wpPathsKey, refreshNonce, reconnectNonce, pushError]);

  const rows: WorldPartitionRow[] = useMemo(
    () =>
      allWpPaths.map((path) => ({
        path,
        kind: classifyWpKind(path),
        changeItem: wpChangeItemsByPath.get(path) ?? null,
        labelItem: labelsByPath[path] ?? null,
      })),
    [allWpPaths, wpChangeItemsByPath, labelsByPath],
  );

  const filteredAndSortedRows = useMemo(() => {
    const query = searchQuery.trim().toLowerCase();
    const filtered = rows.filter((row) => {
      if (folderFilter === "actors" && row.kind !== "actor") return false;
      if (folderFilter === "objects" && row.kind !== "object") return false;
      if (!query) return true;
      const haystack = [
        row.path,
        row.labelItem?.packagePath ?? "",
        row.labelItem?.actorLabel ?? "",
        row.labelItem?.assetClass ?? "",
        row.labelItem?.outerMap ?? "",
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(query);
    });

    const dir = sortDirection === "asc" ? 1 : -1;
    return [...filtered].sort((a, b) => {
      const valA =
        sortColumn === "file"
          ? a.path
          : sortColumn === "actorLabel"
            ? (a.labelItem?.actorLabel ?? "")
            : sortColumn === "assetClass"
              ? (a.labelItem?.assetClass ?? "")
              : (a.labelItem?.outerMap ?? "");
      const valB =
        sortColumn === "file"
          ? b.path
          : sortColumn === "actorLabel"
            ? (b.labelItem?.actorLabel ?? "")
            : sortColumn === "assetClass"
              ? (b.labelItem?.assetClass ?? "")
              : (b.labelItem?.outerMap ?? "");
      const cmp = valA.localeCompare(valB, undefined, { sensitivity: "base" });
      return cmp !== 0 ? cmp * dir : a.path.localeCompare(b.path) * dir;
    });
  }, [rows, folderFilter, searchQuery, sortColumn, sortDirection]);

  const toggleSort = (col: SortColumn) => {
    if (sortColumn === col) {
      setSortDirection((prev) => (prev === "asc" ? "desc" : "asc"));
    } else {
      setSortColumn(col);
      setSortDirection("asc");
    }
  };

  const handleManualLookup = async (e: React.FormEvent) => {
    e.preventDefault();
    const normalized = validateManualWpRepoPath(lookupInput);
    if (!normalized) {
      setLookupError(t.wpLookupInvalidPath);
      return;
    }
    setLookupError(null);

    const originProjectId = activeProjectId;
    if (!originProjectId) {
      return;
    }

    // Isolate manual lookups from inventory batches: validate and resolve this single path first
    // so a backend rejection NEVER pollutes `extraPaths` or breaks subsequent Refresh batches.
    if (isTauri()) {
      setLookupBusy(true);
      try {
        const res = await commands.getWorldPartitionLabels({
          projectId: originProjectId,
          paths: [normalized],
        });
        if (activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (res.status === "error") {
          const normalizedErr = normalizeIpcError(
            res.error,
            "world_partition.manual_lookup",
            "get_world_partition_labels",
          );
          setLookupError(normalizedErr.error.message);
          return;
        }
        setPluginConnected(res.data.pluginConnected);
        prevDashboardPluginConnectedRef.current = res.data.pluginConnected;
        if (res.data.pluginConnected && res.data.items.length > 0) {
          setLabelsByPath((prev) => {
            const next = { ...prev };
            for (const item of res.data.items) {
              next[item.path] = item;
            }
            return next;
          });
        }
        setExtraPaths((prev) => (prev.includes(normalized) ? prev : [...prev, normalized]));
        setLookupInput("");
      } catch (err: unknown) {
        if (activeProjectIdRef.current !== originProjectId) {
          return;
        }
        const normalizedErr = normalizeIpcError(
          err,
          "world_partition.manual_lookup",
          "get_world_partition_labels",
        );
        setLookupError(normalizedErr.error.message);
      } finally {
        if (activeProjectIdRef.current === originProjectId) {
          setLookupBusy(false);
        }
      }
      return;
    }

    setExtraPaths((prev) => (prev.includes(normalized) ? prev : [...prev, normalized]));
    setLookupInput("");
  };

  const handleRefresh = () => {
    setRefreshNonce((n) => n + 1);
  };

  const handleReveal = async (path: string) => {
    if (!activeProjectId || !isTauri()) return;
    setBusyActionPath(path);
    try {
      const res = await commands.revealInExplorer({ projectId: activeProjectId, path });
      if (res.status === "error") {
        const normalized = normalizeIpcError(
          res.error,
          "world_partition.reveal",
          "reveal_in_explorer",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "world_partition.reveal", "reveal_in_explorer");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: activeProjectId,
      });
    } finally {
      setBusyActionPath(null);
    }
  };

  const handleOpenDiff = async (path: string) => {
    if (!activeProjectId || !isTauri()) return;
    setBusyActionPath(path);
    setActionFeedback(null);
    try {
      const res = await commands.launchFileDiff({ projectId: activeProjectId, path });
      if (res.status === "ok") {
        const msg =
          res.data.method === "LIVE_UNREAL_EDITOR_PLUGIN"
            ? t.changesDiffLaunchedPlugin
            : res.data.method === "UNREAL_MERGE_PROXY"
              ? t.changesDiffLaunchedProxy
              : t.changesDiffLaunchedExternal;
        setActionFeedback(msg);
      } else {
        const normalized = normalizeIpcError(res.error, "world_partition.diff", "launch_file_diff");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "world_partition.diff", "launch_file_diff");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: activeProjectId,
      });
    } finally {
      setBusyActionPath(null);
    }
  };

  if (!activeProjectId) {
    return (
      <section
        data-testid="world-partition-no-project"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-8 text-center max-w-xl mx-auto my-6 space-y-2"
      >
        <h2 className="text-lg font-semibold">{t.wpTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)]">{t.wpNoProject}</p>
      </section>
    );
  }

  if (!isUnrealProject) {
    return (
      <section
        data-testid="world-partition-non-unreal"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-8 text-center max-w-xl mx-auto my-6 space-y-2"
      >
        <h2 className="text-lg font-semibold">{t.wpNonUnrealTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)]">{t.wpNonUnrealDescription}</p>
      </section>
    );
  }

  const actorsCount = rows.filter((r) => r.kind === "actor").length;
  const objectsCount = rows.filter((r) => r.kind === "object").length;

  return (
    <div data-testid="world-partition-view" className="space-y-4">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-xl font-semibold tracking-tight">{t.wpTitle}</h2>
            <span
              data-testid="world-partition-plugin-status"
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ${
                pluginConnected
                  ? "bg-[var(--gq-success-soft)] text-[var(--gq-success)]"
                  : "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]"
              }`}
            >
              <span className="h-1.5 w-1.5 rounded-full bg-current" />
              {pluginConnected ? t.wpPluginConnectedBadge : t.wpPluginDisconnectedBadge}
            </span>
          </div>
          <p className="text-sm text-[var(--gq-text-muted)] mt-0.5">{t.wpSubtitle}</p>
        </div>

        <button
          type="button"
          data-testid="world-partition-refresh-btn"
          disabled={inventoryLoading || labelsLoading}
          onClick={handleRefresh}
          className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium cursor-pointer"
        >
          {t.refresh}
        </button>
      </div>

      {/* Disconnected Plugin Banner */}
      {!pluginConnected && (
        <section
          role="status"
          data-testid="world-partition-disconnected-banner"
          className="rounded-xl border border-amber-500/40 bg-[var(--gq-warning-soft)] px-4 py-3 text-xs space-y-1"
        >
          <p className="font-semibold text-[var(--gq-warning)]">{t.wpPluginDisconnectedTitle}</p>
          <p className="text-[var(--gq-text-muted)]">{t.wpPluginDisconnectedDescription}</p>
        </section>
      )}

      {/* Diff Launch Feedback */}
      {actionFeedback && (
        <div
          role="status"
          data-testid="world-partition-feedback"
          className="rounded-lg border border-[var(--gq-accent)]/40 bg-[var(--gq-accent-soft)] px-3.5 py-2 text-xs text-[var(--gq-accent-text)]"
        >
          {actionFeedback}
        </div>
      )}

      {/* Search & Folder Filter Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-3">
        <div className="flex-1 min-w-56">
          <input
            type="search"
            data-testid="world-partition-search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t.wpSearchPlaceholder}
            aria-label={t.wpSearchPlaceholder}
            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs text-[var(--gq-text)] placeholder:text-[var(--gq-text-subtle)] focus:outline-none focus:ring-2 focus:ring-[var(--gq-accent)]"
          />
        </div>

        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={t.wpTitle}>
          {(
            [
              { id: "all", label: `${t.wpFilterAll} (${rows.length})` },
              { id: "actors", label: `${t.wpFilterActors} (${actorsCount})` },
              { id: "objects", label: `${t.wpFilterObjects} (${objectsCount})` },
            ] as Array<{ id: FolderFilter; label: string }>
          ).map((btn) => {
            const active = folderFilter === btn.id;
            return (
              <button
                key={btn.id}
                type="button"
                aria-pressed={active}
                data-testid={`world-partition-filter-${btn.id}`}
                onClick={() => setFolderFilter(btn.id)}
                className={
                  active
                    ? "rounded-md bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-2.5 py-1 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                    : "rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs text-[var(--gq-text-muted)] cursor-pointer"
                }
              >
                {btn.label}
              </button>
            );
          })}
        </div>

        <span className="text-xs font-mono text-[var(--gq-text-subtle)] tabular-nums">
          {t.wpCountSummary
            .replace("{shown}", String(filteredAndSortedRows.length))
            .replace("{total}", String(rows.length))}
        </span>
      </div>

      {/* Loading Indicator */}
      {(inventoryLoading || labelsLoading) && (
        <div
          role="status"
          aria-live="polite"
          data-testid="world-partition-loading"
          className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-2 text-xs text-[var(--gq-text-muted)]"
        >
          {inventoryLoading ? t.wpLoading : t.wpLoadingLabels}
        </div>
      )}

      {/* Table or Empty State */}
      {rows.length === 0 && !inventoryLoading ? (
        <section
          data-testid="world-partition-empty"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-8 text-center space-y-2"
        >
          <h3 className="text-sm font-semibold">{t.wpEmptyTitle}</h3>
          <p className="text-xs text-[var(--gq-text-muted)] max-w-lg mx-auto">
            {t.wpEmptyDescription}
          </p>
        </section>
      ) : (
        <div className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] overflow-hidden">
          <div className="overflow-x-auto">
            <table
              data-testid="world-partition-table"
              className="w-full text-left text-xs border-collapse"
            >
              <thead>
                <tr className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] text-[var(--gq-text-subtle)]">
                  {(
                    [
                      { id: "file", label: t.wpColFile },
                      { id: "actorLabel", label: t.wpColActorLabel },
                      { id: "assetClass", label: t.wpColClass },
                      { id: "outerMap", label: t.wpColLevel },
                    ] as Array<{ id: SortColumn; label: string }>
                  ).map((col) => {
                    const isSorted = sortColumn === col.id;
                    return (
                      <th
                        key={col.id}
                        scope="col"
                        aria-sort={
                          isSorted
                            ? sortDirection === "asc"
                              ? "ascending"
                              : "descending"
                            : "none"
                        }
                        className="px-3.5 py-2.5 font-semibold"
                      >
                        <button
                          type="button"
                          data-testid={`world-partition-sort-${col.id}`}
                          onClick={() => toggleSort(col.id)}
                          className="inline-flex items-center gap-1 hover:text-[var(--gq-text)] cursor-pointer"
                        >
                          <span>{col.label}</span>
                          {isSorted && (
                            <span aria-hidden="true">{sortDirection === "asc" ? "↑" : "↓"}</span>
                          )}
                        </button>
                      </th>
                    );
                  })}
                  <th scope="col" className="px-3.5 py-2.5 font-semibold text-right">
                    {t.wpColActions}
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--gq-border)]">
                {filteredAndSortedRows.length === 0 ? (
                  <tr>
                    <td
                      colSpan={5}
                      data-testid="world-partition-no-matches"
                      className="px-4 py-6 text-center text-[var(--gq-text-muted)]"
                    >
                      {t.wpNoMatches}
                    </td>
                  </tr>
                ) : (
                  filteredAndSortedRows.map((row) => {
                    const badge = row.changeItem ? getChangeBadge(row.changeItem, t) : null;
                    const busy = busyActionPath === row.path;
                    return (
                      <tr
                        key={row.path}
                        data-testid={`world-partition-row-${row.path}`}
                        className="hover:bg-[var(--gq-surface-elevated)]/70"
                      >
                        <td className="px-3.5 py-2.5 align-top">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={
                                row.kind === "actor"
                                  ? "rounded bg-[var(--gq-accent-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--gq-accent-text)]"
                                  : "rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--gq-text-muted)]"
                              }
                            >
                              {row.kind === "actor" ? t.wpKindActor : t.wpKindObject}
                            </span>
                            {badge && (
                              <span
                                title={badge.label}
                                className={`rounded px-1.5 py-0.5 text-[10px] font-mono font-semibold ${badge.className}`}
                              >
                                {badge.code}
                              </span>
                            )}
                            <span className="font-mono text-[var(--gq-text)] break-all">
                              {row.path}
                            </span>
                          </div>
                          {row.labelItem?.packagePath && (
                            <p className="mt-0.5 text-[11px] font-mono text-[var(--gq-text-subtle)] truncate">
                              {row.labelItem.packagePath}
                            </p>
                          )}
                        </td>

                        <td className="px-3.5 py-2.5 align-top font-medium text-[var(--gq-text)]">
                          {row.labelItem?.actorLabel ? (
                            row.labelItem.actorLabel
                          ) : row.labelItem?.error ? (
                            <span className="text-[var(--gq-danger)]">{row.labelItem.error}</span>
                          ) : labelsLoading ? (
                            <span className="text-[var(--gq-text-subtle)]">
                              {t.changesWpLoadingLabel}
                            </span>
                          ) : (
                            <span className="text-[var(--gq-text-subtle)]">{t.wpUnavailable}</span>
                          )}
                        </td>

                        <td className="px-3.5 py-2.5 align-top font-mono text-[var(--gq-text-muted)]">
                          {row.labelItem?.assetClass ?? t.wpUnavailable}
                        </td>

                        <td className="px-3.5 py-2.5 align-top font-mono text-[var(--gq-text-muted)]">
                          {row.labelItem?.outerMap ?? t.wpUnavailable}
                        </td>

                        <td className="px-3.5 py-2.5 align-top text-right whitespace-nowrap">
                          <div className="inline-flex items-center gap-1.5">
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => void handleReveal(row.path)}
                              className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2 py-1 text-[11px] cursor-pointer"
                            >
                              {t.changesRevealInExplorer}
                            </button>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => void handleOpenDiff(row.path)}
                              className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2 py-1 text-[11px] font-medium cursor-pointer"
                            >
                              {t.wpOpenDiff}
                            </button>
                          </div>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Manual External Asset Path Lookup */}
      <form
        onSubmit={(e) => void handleManualLookup(e)}
        data-testid="world-partition-lookup-form"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-2"
      >
        <label className="block text-xs font-medium text-[var(--gq-text)]">
          {t.wpLookupLabel}
        </label>
        <div className="flex flex-wrap items-center gap-2">
          <input
            type="text"
            data-testid="world-partition-lookup-input"
            value={lookupInput}
            onChange={(e) => {
              setLookupInput(e.target.value);
              if (lookupError) setLookupError(null);
            }}
            placeholder={t.wpLookupPlaceholder}
            className="flex-1 min-w-64 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs font-mono text-[var(--gq-text)]"
          />
          <button
            type="submit"
            data-testid="world-partition-lookup-btn"
            disabled={lookupBusy}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
          >
            {t.wpLookupButton}
          </button>
        </div>
        {lookupError && (
          <p role="alert" className="text-xs text-[var(--gq-danger)]">
            {lookupError}
          </p>
        )}
      </form>
    </div>
  );
}
