import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type CustomScriptsResponse,
  type ScriptDescriptor,
  type ScriptKind,
  type ScriptScope,
} from "../bindings";
import { localizeAdapterName, useI18n } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";

let scriptOpCounter = 1;

function nextScriptOperationId(projectId: string): string {
  scriptOpCounter += 1;
  return `script-${projectId}-${Date.now()}-${scriptOpCounter}`;
}

function formatGroupTitle(group: string | null | undefined, rootLabel: string): string {
  if (!group || !group.trim()) {
    return rootLabel;
  }
  return group
    .split("/")
    .map((part) => part.trim())
    .filter(Boolean)
    .join(" / ");
}

function kindBadgeLabel(kind: ScriptKind): string {
  switch (kind) {
    case "BATCH":
      return ".bat";
    case "POWER_SHELL":
      return ".ps1";
    case "SHELL":
      return ".sh";
  }
}

interface ScriptGroupBucket {
  key: string;
  label: string;
  rawGroup: string | null;
  scripts: ScriptDescriptor[];
}

function groupScriptsBySubfolder(
  scripts: ScriptDescriptor[],
  rootLabel: string,
): ScriptGroupBucket[] {
  const buckets = new Map<string, ScriptGroupBucket>();
  for (const script of scripts) {
    const rawGroup = script.group?.trim() || null;
    const key = rawGroup ?? "__root__";
    const existing = buckets.get(key);
    if (existing) {
      existing.scripts.push(script);
    } else {
      buckets.set(key, {
        key,
        label: formatGroupTitle(rawGroup, rootLabel),
        rawGroup,
        scripts: [script],
      });
    }
  }
  return Array.from(buckets.values()).sort((a, b) => {
    if (a.rawGroup === null && b.rawGroup !== null) return -1;
    if (a.rawGroup !== null && b.rawGroup === null) return 1;
    return a.label.toLowerCase().localeCompare(b.label.toLowerCase());
  });
}

function buildDemoScriptsResponse(
  projectId: string,
  repoPath: string,
  adapterId: string,
  platform: string,
): CustomScriptsResponse {
  const isWindows = platform === "windows";
  const globalDir = isWindows ? "C:/Users/Dev/AppData/Roaming/GitQuay/scripts" : "~/.config/GitQuay/scripts";
  const projectDir = `${repoPath.replace(/\\/g, "/").replace(/\/+$/, "")}/.gitquay/scripts`;
  const scripts: ScriptDescriptor[] = [];

  if (isWindows) {
    scripts.push({
      id: "global:OpenTerminal.bat",
      name: "Open Terminal",
      fileName: "OpenTerminal.bat",
      relativePath: "OpenTerminal.bat",
      group: null,
      description: "Opens Git Bash (beside Git) or PowerShell/cmd in the project directory.",
      adapters: ["*"],
      platforms: ["windows"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "demo-open-terminal-win",
      path: `${globalDir}/OpenTerminal.bat`,
      scope: "GLOBAL",
      kind: "BATCH",
    });

    if (adapterId === "unreal") {
      scripts.push(
        {
          id: "global:CompileProjectSource/BuildSolution_Win64Development.bat",
          name: "Build Solution (Win64 Development)",
          fileName: "BuildSolution_Win64Development.bat",
          relativePath: "CompileProjectSource/BuildSolution_Win64Development.bat",
          group: "CompileProjectSource",
          description: "Compiles the Unreal Editor target in Win64 Development configuration.",
          adapters: ["unreal"],
          platforms: ["windows"],
          confirm: false,
          requiresEditorClosed: false,
          fingerprint: "demo-build-win64-dev",
          path: `${globalDir}/CompileProjectSource/BuildSolution_Win64Development.bat`,
          scope: "GLOBAL",
          kind: "BATCH",
        },
        {
          id: "global:Misc/GenerateProjectFiles.bat",
          name: "Generate Project Files",
          fileName: "GenerateProjectFiles.bat",
          relativePath: "Misc/GenerateProjectFiles.bat",
          group: "Misc",
          description: "Regenerates Visual Studio project and solution files using UnrealBuildTool.",
          adapters: ["unreal"],
          platforms: ["windows"],
          confirm: false,
          requiresEditorClosed: false,
          fingerprint: "demo-gen-project-files",
          path: `${globalDir}/Misc/GenerateProjectFiles.bat`,
          scope: "GLOBAL",
          kind: "BATCH",
        },
        {
          id: "global:Misc/CleanIntermediateFiles.bat",
          name: "Clean Intermediate Files",
          fileName: "CleanIntermediateFiles.bat",
          relativePath: "Misc/CleanIntermediateFiles.bat",
          group: "Misc",
          description:
            "Deletes Plugins/*/Intermediate, Intermediate, DerivedDataCache, Saved, Binaries, .vs, Build, Script, and *.sln inside the project directory.",
          adapters: ["unreal"],
          platforms: ["windows"],
          confirm: true,
          requiresEditorClosed: true,
          fingerprint: "demo-clean-intermediate",
          path: `${globalDir}/Misc/CleanIntermediateFiles.bat`,
          scope: "GLOBAL",
          kind: "BATCH",
        },
        {
          id: "global:Package/Shipping/Win64/PackageClient.bat",
          name: "Package Client (Win64 Shipping)",
          fileName: "PackageClient.bat",
          relativePath: "Package/Shipping/Win64/PackageClient.bat",
          group: "Package/Shipping/Win64",
          description: "Builds, cooks, packages, and archives the Win64 Shipping client target.",
          adapters: ["unreal"],
          platforms: ["windows"],
          confirm: false,
          requiresEditorClosed: false,
          fingerprint: "demo-package-client",
          path: `${globalDir}/Package/Shipping/Win64/PackageClient.bat`,
          scope: "GLOBAL",
          kind: "BATCH",
        },
      );
    }
  } else {
    scripts.push({
      id: "global:OpenTerminal.sh",
      name: "Open Terminal",
      fileName: "OpenTerminal.sh",
      relativePath: "OpenTerminal.sh",
      group: null,
      description: "Opens the system terminal in the project directory.",
      adapters: ["*"],
      platforms: ["linux", "macos"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "demo-open-terminal-unix",
      path: `${globalDir}/OpenTerminal.sh`,
      scope: "GLOBAL",
      kind: "SHELL",
    });
  }

  return {
    projectId,
    adapterId,
    platform,
    globalScriptsDir: globalDir,
    projectScriptsDir: projectDir,
    scripts,
  };
}

export function ScriptsView() {
  const { t } = useI18n();
  const {
    appInfo,
    activeProjectId,
    activeProject,
    dashboard,
    operations,
    applyOperationProgress,
    setDrawerOpen,
    pushError,
    refreshDashboard,
  } = useWorkspace();

  const [response, setResponse] = useState<CustomScriptsResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [runningScriptId, setRunningScriptId] = useState<string | null>(null);
  const [confirmScript, setConfirmScript] = useState<ScriptDescriptor | null>(null);

  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);
  const operationsRef = useRef(operations);
  operationsRef.current = operations;
  const responseRef = useRef<CustomScriptsResponse | null>(response);
  responseRef.current = response;
  const previewMetaRef = useRef({
    repoPath: dashboard?.repoPath ?? activeProject?.path ?? ".",
    adapterId: dashboard?.adapterId ?? activeProject?.adapterId ?? "generic",
    os: appInfo?.os ?? "windows",
  });
  previewMetaRef.current = {
    repoPath: dashboard?.repoPath ?? activeProject?.path ?? ".",
    adapterId: dashboard?.adapterId ?? activeProject?.adapterId ?? "generic",
    os: appInfo?.os ?? "windows",
  };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const effectiveAdapterId =
    response?.adapterId ?? dashboard?.adapterId ?? activeProject?.adapterId ?? "generic";
  const effectivePlatform = response?.platform ?? appInfo?.os ?? "windows";
  const projectName = dashboard?.projectName ?? activeProject?.name ?? activeProjectId ?? "";
  const localizedAdapter = localizeAdapterName(
    effectiveAdapterId,
    dashboard?.adapterDisplayName ?? effectiveAdapterId,
    t,
  );

  const loadScripts = useCallback(async (): Promise<CustomScriptsResponse | null> => {
    if (!activeProjectId) {
      setResponse(null);
      return null;
    }

    if (!isTauri()) {
      const { repoPath, adapterId, os } = previewMetaRef.current;
      const demo = buildDemoScriptsResponse(activeProjectId, repoPath, adapterId, os);
      setResponse(demo);
      return demo;
    }

    const seq = ++reqSeqRef.current;
    setLoading(true);
    try {
      const res = await commands.listCustomScripts(activeProjectId);
      if (!mountedRef.current || reqSeqRef.current !== seq) return null;
      if (res.status === "ok") {
        setResponse(res.data);
        return res.data;
      } else {
        const normalized = normalizeIpcError(res.error, "scripts.list", "list_custom_scripts");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
          retryHandler: () => {
            void loadScripts();
          },
        });
        return null;
      }
    } catch (err: unknown) {
      if (!mountedRef.current || reqSeqRef.current !== seq) return null;
      const normalized = normalizeIpcError(err, "scripts.list", "list_custom_scripts");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: activeProjectId,
        retryHandler: () => {
          void loadScripts();
        },
      });
      return null;
    } finally {
      if (mountedRef.current && reqSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }, [activeProjectId, pushError]);

  useEffect(() => {
    setConfirmScript(null);
    void loadScripts();
  }, [loadScripts]);

  // Capture Escape when the confirmation modal is open so it does not close a parent Classic overlay.
  useEffect(() => {
    if (!confirmScript) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setConfirmScript(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [confirmScript]);

  const openScriptsFolder = useCallback(
    async (folderPath: string) => {
      if (!activeProjectId || !folderPath || !isTauri()) return;
      try {
        const res = await commands.revealInExplorer({
          projectId: activeProjectId,
          path: folderPath,
        });
        if (res.status === "error") {
          const normalized = normalizeIpcError(res.error, "scripts.open_folder", "reveal_in_explorer");
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: activeProjectId,
          });
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "scripts.open_folder", "reveal_in_explorer");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: activeProjectId,
        });
      }
    },
    [activeProjectId, pushError],
  );

  const executeScript = useCallback(
    async (script: ScriptDescriptor, confirmed: boolean) => {
      if (!activeProjectId || runningScriptId !== null) return;

      const opId = nextScriptOperationId(activeProjectId);
      setRunningScriptId(script.id);
      setDrawerOpen(true);

      // Publish initial preparing state with cancellable: false; Stop becomes enabled strictly
      // once the backend registers the operation's cancellation token and emits cancellable: true.
      applyOperationProgress({
        operationId: opId,
        projectId: activeProjectId,
        title: script.name,
        titleKey: null,
        stage: "scripts.prepare",
        phase: "Preparing",
        phaseKey: "phase.preparing",
        percent: null,
        message: `Starting '${script.name}'...`,
        messageKey: null,
        messageParams: {},
        logLine: null,
        cancellable: false,
        status: "RUNNING",
        timestamp: new Date().toISOString(),
      });

      if (!isTauri()) {
        applyOperationProgress({
          operationId: opId,
          projectId: activeProjectId,
          title: script.name,
          titleKey: null,
          stage: "scripts.done",
          phase: "Completed",
          phaseKey: "phase.completed",
          percent: 100,
          message: `'${script.name}' completed (preview mode).`,
          messageKey: null,
          messageParams: {},
          logLine: `[preview] Simulated execution of ${script.relativePath}`,
          cancellable: false,
          status: "COMPLETED",
          timestamp: new Date().toISOString(),
        });
        setRunningScriptId(null);
        return;
      }

      const retryScript = () => {
        if (!mountedRef.current) return;
        const latest = responseRef.current?.scripts.find((s) => s.id === script.id) ?? script;
        if (latest.confirm) {
          setConfirmScript(latest);
        } else {
          void executeScript(latest, false);
        }
      };

      const handleConfirmRequired = async () => {
        const refreshed = await loadScripts();
        if (!mountedRef.current) return;
        const freshScript = refreshed?.scripts.find((s) => s.id === script.id) ?? null;
        if (freshScript) {
          setConfirmScript(freshScript);
        }
      };

      try {
        const res = await commands.runCustomScript({
          projectId: activeProjectId,
          scriptId: script.id,
          operationId: opId,
          args: [],
          confirmed,
          confirmedFingerprint: confirmed ? (script.fingerprint ?? null) : null,
        });

        if (res.status === "ok") {
          const currentOp = operationsRef.current.find((op) => op.id === opId);
          if (!currentOp || currentOp.status === "RUNNING") {
            applyOperationProgress({
              operationId: opId,
              projectId: activeProjectId,
              title: script.name,
              titleKey: null,
              stage: "scripts.done",
              phase: "Completed",
              phaseKey: "phase.completed",
              percent: 100,
              message: `'${script.name}' completed in ${res.data.durationMs} ms.`,
              messageKey: null,
              messageParams: {},
              logLine: `Script '${script.name}' exited with code ${res.data.exitCode}.`,
              cancellable: false,
              status: "COMPLETED",
              timestamp: new Date().toISOString(),
            });
          }
          void refreshDashboard(activeProjectId);
        } else {
          const normalized = normalizeIpcError(res.error, "scripts.run", "run_custom_script");
          const isCancelled = normalized.error.category === "CANCELLED";
          const currentOp = operationsRef.current.find((op) => op.id === opId);
          if (!currentOp || currentOp.status === "RUNNING") {
            applyOperationProgress({
              operationId: opId,
              projectId: activeProjectId,
              title: script.name,
              titleKey: null,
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
          if (normalized.error.stage === "scripts.confirm_required") {
            await handleConfirmRequired();
          } else if (!isCancelled) {
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: activeProjectId,
              retryHandler: retryScript,
            });
          }
        }
      } catch (err: unknown) {
        const normalized = normalizeIpcError(err, "scripts.run", "run_custom_script");
        const isCancelled = normalized.error.category === "CANCELLED";
        applyOperationProgress({
          operationId: opId,
          projectId: activeProjectId,
          title: script.name,
          titleKey: null,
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
        if (normalized.error.stage === "scripts.confirm_required") {
          await handleConfirmRequired();
        } else if (!isCancelled) {
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: activeProjectId,
            retryHandler: retryScript,
          });
        }
      } finally {
        if (mountedRef.current) {
          setRunningScriptId(null);
        }
      }
    },
    [
      activeProjectId,
      applyOperationProgress,
      loadScripts,
      pushError,
      refreshDashboard,
      runningScriptId,
      setDrawerOpen,
    ],
  );

  const handleRequestRun = (script: ScriptDescriptor) => {
    if (runningScriptId !== null) return;
    if (script.confirm) {
      setConfirmScript(script);
    } else {
      void executeScript(script, false);
    }
  };

  const filteredScripts = useMemo(() => {
    const all = response?.scripts ?? [];
    const q = searchQuery.trim().toLowerCase();
    if (!q) return all;
    return all.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.relativePath.toLowerCase().includes(q) ||
        (s.group?.toLowerCase().includes(q) ?? false) ||
        (s.description?.toLowerCase().includes(q) ?? false),
    );
  }, [response?.scripts, searchQuery]);

  const projectScripts = useMemo(
    () => filteredScripts.filter((s) => s.scope === "PROJECT"),
    [filteredScripts],
  );
  const globalScripts = useMemo(
    () => filteredScripts.filter((s) => s.scope === "GLOBAL"),
    [filteredScripts],
  );

  const projectGroups = useMemo(
    () => groupScriptsBySubfolder(projectScripts, t.scriptsRootGroupLabel),
    [projectScripts, t.scriptsRootGroupLabel],
  );
  const globalGroups = useMemo(
    () => groupScriptsBySubfolder(globalScripts, t.scriptsRootGroupLabel),
    [globalScripts, t.scriptsRootGroupLabel],
  );

  if (!activeProjectId) {
    return (
      <section
        data-testid="scripts-view"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-center text-sm text-[var(--gq-text-muted)]"
      >
        {t.scriptsNoProjectSelected}
      </section>
    );
  }

  const renderSection = (
    scope: ScriptScope,
    title: string,
    folderPath: string | undefined,
    groups: ScriptGroupBucket[],
    totalInScope: number,
    emptyText: string,
    openFolderLabel: string,
    openFolderTestId: string,
  ) => {
    const scopeKey = scope === "GLOBAL" ? "global" : "project";
    return (
      <section
        data-testid={`scripts-section-${scopeKey}`}
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] overflow-hidden"
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-4 py-2.5">
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h3 className="text-sm font-semibold text-[var(--gq-text)]">{title}</h3>
              <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--gq-text-muted)] tabular-nums">
                {totalInScope}
              </span>
            </div>
            {folderPath && (
              <p
                title={folderPath}
                className="font-mono text-[11px] text-[var(--gq-text-muted)] truncate mt-0.5"
              >
                {folderPath}
              </p>
            )}
          </div>

          {folderPath && (
            <button
              type="button"
              data-testid={openFolderTestId}
              onClick={() => void openScriptsFolder(folderPath)}
              className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer shrink-0"
            >
              {openFolderLabel}
            </button>
          )}
        </div>

        <div className="p-3 space-y-3">
          {groups.length === 0 ? (
            <p className="text-xs text-[var(--gq-text-muted)] px-1 py-2">
              {searchQuery.trim() ? t.scriptsNoSearchMatches : emptyText}
            </p>
          ) : (
            groups.map((bucket) => (
              <div
                key={`${scopeKey}-${bucket.key}`}
                data-testid={`scripts-group-${scopeKey}-${bucket.rawGroup ?? "root"}`}
                className="space-y-1.5"
              >
                {(bucket.rawGroup !== null || groups.length > 1) && (
                  <div className="flex items-center gap-2 px-1">
                    <span className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-muted)]">
                      {bucket.label}
                    </span>
                    <div className="h-px flex-1 bg-[var(--gq-border)]/70" />
                  </div>
                )}

                <ul className="space-y-1.5">
                  {bucket.scripts.map((script) => {
                    const isRunningThis = runningScriptId === script.id;
                    const anyRunning = runningScriptId !== null;
                    return (
                      <li
                        key={script.id}
                        data-testid={`script-item-${script.id}`}
                        className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]/60 hover:border-[var(--gq-border-strong)] px-3 py-2 transition-colors"
                      >
                        <div className="min-w-0 flex-1 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="text-xs font-semibold text-[var(--gq-text)]">
                              {script.name}
                            </span>
                            <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--gq-text-muted)]">
                              {kindBadgeLabel(script.kind)}
                            </span>
                            {script.confirm && (
                              <span
                                data-testid={`script-badge-confirm-${script.id}`}
                                className="rounded-full bg-[var(--gq-warning-soft)] px-2 py-0.2 text-[10px] font-semibold text-[var(--gq-warning)]"
                              >
                                {t.scriptsBadgeConfirm}
                              </span>
                            )}
                            {script.requiresEditorClosed && (
                              <span
                                data-testid={`script-badge-editor-guard-${script.id}`}
                                className="rounded-full bg-[var(--gq-danger-soft)] px-2 py-0.2 text-[10px] font-semibold text-[var(--gq-danger)]"
                              >
                                {t.scriptsBadgeRequiresEditorClosed}
                              </span>
                            )}
                          </div>

                          {script.description && (
                            <p className="text-xs text-[var(--gq-text-muted)] leading-snug">
                              {script.description}
                            </p>
                          )}

                          <p className="font-mono text-[10px] text-[var(--gq-text-subtle)] truncate">
                            {script.relativePath}
                          </p>
                        </div>

                        <button
                          type="button"
                          data-testid={`script-run-btn-${script.id}`}
                          disabled={anyRunning}
                          onClick={() => handleRequestRun(script)}
                          className={`rounded-md px-3 py-1.5 text-xs font-semibold transition-colors cursor-pointer shrink-0 disabled:opacity-50 disabled:cursor-not-allowed ${
                            script.confirm
                              ? "border border-amber-500/50 bg-[var(--gq-warning-soft)] hover:bg-amber-500/25 text-[var(--gq-warning)]"
                              : "bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] text-white dark:text-slate-950"
                          }`}
                        >
                          {isRunningThis ? t.scriptsRunningButton : t.scriptsRunButton}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </div>
            ))
          )}
        </div>
      </section>
    );
  };

  return (
    <div data-testid="scripts-view" className="space-y-4">
      {/* Header & Controls */}
      <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-base font-semibold text-[var(--gq-text)]">{t.navScripts}</h2>
              <span
                data-testid="scripts-adapter-badge"
                className="rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--gq-accent-text)]"
              >
                {localizedAdapter}
              </span>
              <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 font-mono text-[10px] text-[var(--gq-text-muted)]">
                {effectivePlatform}
              </span>
            </div>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.scriptsSubtitle}</p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <button
              type="button"
              data-testid="scripts-refresh-btn"
              disabled={loading}
              onClick={() => void loadScripts()}
              className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
            >
              {t.scriptsRefresh}
            </button>
            {response?.globalScriptsDir && (
              <button
                type="button"
                data-testid="scripts-open-folder-btn"
                onClick={() => void openScriptsFolder(response.globalScriptsDir)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
              >
                {t.scriptsOpenFolder}
              </button>
            )}
          </div>
        </div>

        <input
          type="search"
          data-testid="scripts-search-input"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          placeholder={t.scriptsSearchPlaceholder}
          aria-label={t.scriptsSearchPlaceholder}
          className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs text-[var(--gq-text)] placeholder:text-[var(--gq-text-subtle)] focus:border-[var(--gq-accent)]"
        />
      </section>

      {loading && !response ? (
        <div
          role="status"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-5 py-8 text-center text-xs text-[var(--gq-text-muted)]"
        >
          {t.scriptsLoading}
        </div>
      ) : (
        <div className="space-y-4">
          {renderSection(
            "GLOBAL",
            t.scriptsGlobalSectionTitle,
            response?.globalScriptsDir,
            globalGroups,
            globalScripts.length,
            t.scriptsEmptyGlobal,
            t.scriptsOpenGlobalFolder,
            "scripts-open-global-folder-btn",
          )}

          {renderSection(
            "PROJECT",
            t.scriptsProjectSectionTitle,
            response?.projectScriptsDir,
            projectGroups,
            projectScripts.length,
            t.scriptsEmptyProject,
            t.scriptsOpenProjectFolder,
            "scripts-open-project-folder-btn",
          )}
        </div>
      )}

      {/* Helpful Manifest & Folder Hint */}
      <section
        data-testid="scripts-manifest-hint"
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]/60 p-4 space-y-2"
      >
        <h3 className="text-xs font-semibold text-[var(--gq-text)]">{t.scriptsHintTitle}</h3>
        <p className="text-xs text-[var(--gq-text-muted)] leading-relaxed">{t.scriptsHintBody}</p>
        <pre className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-2.5 font-mono text-[11px] text-[var(--gq-text-muted)] overflow-x-auto">
          {t.scriptsHintManifestExample}
        </pre>
      </section>

      {/* Confirmation Modal for `confirm: true` scripts */}
      {confirmScript && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="script-confirm-dialog"
          className="fixed inset-0 z-[70] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl p-5 space-y-4">
            <div className="space-y-1.5">
              <h3 className="text-sm font-semibold text-[var(--gq-text)]">
                {t.scriptsConfirmTitle}
              </h3>
              <p className="text-xs text-[var(--gq-text-muted)]">
                {t.scriptsConfirmBody
                  .replace("{name}", confirmScript.name)
                  .replace("{project}", projectName)}
              </p>
              {confirmScript.description && (
                <p className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 text-xs text-[var(--gq-text)]">
                  {confirmScript.description}
                </p>
              )}
              <p className="font-mono text-[11px] text-[var(--gq-text-subtle)]">
                {confirmScript.relativePath}
              </p>
              {confirmScript.requiresEditorClosed && (
                <p className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-2.5 py-1.5 text-xs font-medium text-[var(--gq-warning)]">
                  {t.scriptsConfirmEditorGuardNote}
                </p>
              )}
            </div>

            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                data-testid="script-confirm-cancel-btn"
                onClick={() => setConfirmScript(null)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.scriptsConfirmCancel}
              </button>
              <button
                type="button"
                data-testid="script-confirm-submit-btn"
                onClick={() => {
                  const target = confirmScript;
                  setConfirmScript(null);
                  void executeScript(target, true);
                }}
                className="rounded-md bg-amber-600 hover:bg-amber-700 px-3 py-1.5 text-xs font-semibold text-white cursor-pointer"
              >
                {t.scriptsConfirmSubmit}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
