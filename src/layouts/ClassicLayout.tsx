import { Suspense, useEffect, useRef, useState } from "react";
import type { EngineAction, ProjectEntry } from "../bindings";
import { ClassicProjectPane } from "../components/ClassicProjectPane";
import { OperationDrawer } from "../components/OperationDrawer";
import { RecoveryBanner } from "../components/RecoveryBanner";
import { RemoveProjectConfirmDialog } from "../components/RemoveProjectConfirmDialog";
import { LazyBranchesView, SharedViewRouter } from "../components/SharedViewRouter";
import { StructuredErrorBannerList } from "../components/StructuredErrorBanner";
import { WelcomeEmptyWorkspace } from "../components/WelcomeEmptyWorkspace";
import {
  localizeAdapterActionLabel,
  localizeAdapterDisabledReason,
  useI18n,
  type Messages,
} from "../i18n";
import { useWorkspace } from "../store/workspaceStore";

function ToolbarIcon({ kind }: { kind: string }) {
  switch (kind) {
    case "play":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="currentColor"
          className="h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400"
          aria-hidden="true"
        >
          <path d="M4.5 3.1a.75.75 0 0 1 1.15-.63l7.35 4.9a.75.75 0 0 1 0 1.26l-7.35 4.9A.75.75 0 0 1 4.5 12.9V3.1Z" />
        </svg>
      );
    case "unreal":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-sky-600 dark:text-sky-400"
          aria-hidden="true"
        >
          <circle cx="8" cy="8" r="6" />
          <path d="M5.75 5.25v4a2.25 2.25 0 0 0 4.5 0v-4" />
        </svg>
      );
    case "file-code":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-indigo-600 dark:text-indigo-400"
          aria-hidden="true"
        >
          <path d="M9.5 2.25H4.25A1.25 1.25 0 0 0 3 3.5v9a1.25 1.25 0 0 0 1.25 1.25h7.5A1.25 1.25 0 0 0 13 12.5V5.75L9.5 2.25Z" />
          <path d="M9.25 2.5V6h3.5" />
          <path d="M6.5 8.5 5.25 9.75 6.5 11" />
          <path d="M9.5 8.5 10.75 9.75 9.5 11" />
        </svg>
      );
    case "hammer":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.45"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400"
          aria-hidden="true"
        >
          <path d="M9.5 3.25 12.75 6.5l-2 2-3.25-3.25 2-2Z" />
          <path d="M8.5 6.5 2.75 12.25" />
          <path d="M6.75 4.75 5.25 3.25" />
        </svg>
      );
    case "wrench":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-violet-600 dark:text-violet-400"
          aria-hidden="true"
        >
          <path d="M10.75 3.1a3.1 3.1 0 0 0-3.85 3.85l-3.9 3.9a1.15 1.15 0 0 0 1.65 1.65l3.9-3.9a3.1 3.1 0 0 0 3.85-3.85l-1.65 1.65-1.65-1.65 1.65-1.65Z" />
        </svg>
      );
    case "folder":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-sky-600 dark:text-sky-400"
          aria-hidden="true"
        >
          <path d="M2.25 4.25A1.25 1.25 0 0 1 3.5 3h2.9l1.4 1.5h4.7a1.25 1.25 0 0 1 1.25 1.25v6A1.25 1.25 0 0 1 12.5 13h-9a1.25 1.25 0 0 1-1.25-1.25v-7.5Z" />
        </svg>
      );
    case "terminal":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-teal-600 dark:text-teal-400"
          aria-hidden="true"
        >
          <path d="M3 4.5 6.5 8 3 11.5" />
          <path d="M8.5 11.5H13" />
        </svg>
      );
    case "code":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-indigo-600 dark:text-indigo-400"
          aria-hidden="true"
        >
          <path d="M5.5 4.5 2 8l3.5 3.5" />
          <path d="M10.5 4.5 14 8l-3.5 3.5" />
        </svg>
      );
    case "scripts":
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-4 w-4 shrink-0 text-cyan-600 dark:text-cyan-400"
          aria-hidden="true"
        >
          <path d="M4 2.5h6.5L13 5v8.5H4a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1Z" />
          <path d="M6 7.5h4.5M6 10h3.5" />
        </svg>
      );
    default:
      return (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          className="h-4 w-4 shrink-0 text-[var(--gq-text-muted)]"
          aria-hidden="true"
        >
          <circle cx="8" cy="8" r="3" />
        </svg>
      );
  }
}

function getToolbarShortLabel(action: EngineAction, t: Messages): string {
  switch (action.id) {
    case "start_standalone":
      return t.classicToolbarPlay;
    case "open_editor":
      return t.classicToolbarUeEditor;
    case "open_sln":
      return t.classicToolbarSln;
    case "build_project":
      return t.classicToolbarBuild;
    case "generate_project_files":
      return t.classicToolbarGenFiles;
    case "open_folder":
      return t.classicToolbarFolder;
    case "open_terminal":
      return t.classicToolbarTerminal;
    case "open_ide":
      return t.classicToolbarIde;
    default:
      return localizeAdapterActionLabel(action, t);
  }
}

function formatProjectToolbarPath(
  activeProject: ProjectEntry | null,
  repoPath: string | undefined,
): string {
  const basePath = repoPath ?? activeProject?.path ?? "";
  const projectFile = activeProject?.projectFile?.trim();
  if (!projectFile) {
    return basePath;
  }
  const normalizedFile = projectFile.replace(/\\/g, "/");
  if (/^[a-zA-Z]:\//.test(normalizedFile) || normalizedFile.startsWith("/")) {
    return normalizedFile;
  }
  const normalizedBase = basePath.replace(/\\/g, "/").replace(/\/+$/, "");
  return normalizedBase ? `${normalizedBase}/${normalizedFile}` : normalizedFile;
}

export function ClassicLayout() {
  const { t } = useI18n();
  const {
    appInfo,
    projects,
    projectsLoadError,
    retryLoadProjects,
    activeProjectId,
    activeProject,
    selectProject,
    addingExistingProject,
    addExistingProject,
    removingProjectId,
    removeProject,
    openProjectFolder,
    dashboard,
    runAdapterAction,
    activeView,
    setActiveView,
    clearPendingBranchAction,
    activeCloneSession,
    activeMcpUiRequest,
    mcpCommitInFlight,
    cancelActiveMcpUiRequest,
  } = useWorkspace();

  const [addMenuPos, setAddMenuPos] = useState<{ left: number; top: number } | null>(null);
  const addMenuOpen = addMenuPos !== null;
  const addBtnRef = useRef<HTMLButtonElement | null>(null);
  const addMenuRef = useRef<HTMLDivElement | null>(null);

  const [tabContextMenu, setTabContextMenu] = useState<{
    project: ProjectEntry;
    x: number;
    y: number;
  } | null>(null);
  const [projectToRemove, setProjectToRemove] = useState<ProjectEntry | null>(null);

  const isMcpCommitBlockingDismiss =
    activeView === "changes" &&
    activeMcpUiRequest?.payload.kind === "PREPARE_COMMIT" &&
    mcpCommitInFlight;

  const closeOverlayView = () => {
    if (isMcpCommitBlockingDismiss) {
      return;
    }
    if (
      activeView === "changes" &&
      (activeMcpUiRequest?.payload.kind === "PREPARE_COMMIT" ||
        activeMcpUiRequest?.payload.kind === "SHOW_DIFF")
    ) {
      void cancelActiveMcpUiRequest();
    }
    if (activeView === "branches") {
      clearPendingBranchAction();
    }
    setActiveView("dashboard");
  };

  // Close `+` dropdown & tab context menu on outside click, Escape, or window resize.
  useEffect(() => {
    if (!addMenuOpen && !tabContextMenu) return;
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (
        addMenuOpen &&
        addMenuRef.current &&
        !addMenuRef.current.contains(target) &&
        (!addBtnRef.current || !addBtnRef.current.contains(target))
      ) {
        setAddMenuPos(null);
      }
      if (tabContextMenu) {
        const el = event.target as HTMLElement | null;
        if (!el?.closest('[data-testid="project-tab-context-menu"]')) {
          setTabContextMenu(null);
        }
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setAddMenuPos(null);
        setTabContextMenu(null);
      }
    };
    const onResize = () => {
      setAddMenuPos(null);
      setTabContextMenu(null);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
    };
  }, [addMenuOpen, tabContextMenu]);

  // Close overlay sub-view dialog on Escape (blocked while an MCP commit mutation is in flight).
  useEffect(() => {
    if (activeView === "dashboard") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (isMcpCommitBlockingDismiss) {
          return;
        }
        if (
          activeView === "changes" &&
          (activeMcpUiRequest?.payload.kind === "PREPARE_COMMIT" ||
            activeMcpUiRequest?.payload.kind === "SHOW_DIFF")
        ) {
          void cancelActiveMcpUiRequest();
        }
        if (activeView === "branches") {
          clearPendingBranchAction();
        }
        setActiveView("dashboard");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    activeView,
    activeMcpUiRequest,
    cancelActiveMcpUiRequest,
    clearPendingBranchAction,
    isMcpCommitBlockingDismiss,
    setActiveView,
  ]);

  const effectiveAdapterId = dashboard?.adapterId ?? activeProject?.adapterId ?? null;
  const isUnreal = effectiveAdapterId === "unreal";
  const isEmptyWorkspace = projects.length === 0;

  const overlayTitleMap: Record<string, string> = {
    changes: t.navChanges,
    conflicts: t.navConflicts,
    branches: t.navBranches,
    history: t.navHistory,
    "world-partition": t.navWorldPartition,
    scripts: t.navScripts,
    settings: t.navSettings,
    "project-settings": t.navProjectSettings,
    clone: t.navCloneProject,
  };
  const overlayTitle = overlayTitleMap[activeView] ?? activeView;

  // Order Unreal toolbar actions to match DGS muscle memory:
  // Standalone (▶), UE Editor (UE), .sln (VS), Build (🔨), Generate Project Files (🔧)
  const unrealOrder = [
    "start_standalone",
    "open_editor",
    "open_sln",
    "build_project",
    "generate_project_files",
  ];
  const genericOrder = ["open_folder", "open_terminal", "open_ide"];

  const toolbarAdapterActions: EngineAction[] = (() => {
    const actions = dashboard?.adapterActions ?? [];
    const order = isUnreal ? unrealOrder : genericOrder;
    const byId = new Map(actions.map((a) => [a.id, a]));
    const ordered: EngineAction[] = [];
    for (const id of order) {
      const found = byId.get(id);
      if (found) ordered.push(found);
    }
    return ordered;
  })();

  const hasAdapterOpenFolder = toolbarAdapterActions.some((a) => a.id === "open_folder");
  const installPluginAction = isUnreal
    ? (dashboard?.adapterActions.find((a) => a.id === "install_plugin") ?? null)
    : null;
  const toolbarPath = formatProjectToolbarPath(activeProject, dashboard?.repoPath);

  const toggleAddProjectMenu = () => {
    if (activeCloneSession?.status === "running") {
      setAddMenuPos(null);
      setActiveView("clone");
      return;
    }
    if (addMenuOpen) {
      setAddMenuPos(null);
      return;
    }
    const menuWidth = 216;
    const rect = addBtnRef.current?.getBoundingClientRect();
    const rawLeft = rect ? rect.left : 8;
    const maxLeft = typeof window !== "undefined" ? Math.max(8, window.innerWidth - menuWidth - 8) : rawLeft;
    const left = Math.max(8, Math.min(rawLeft, maxLeft));
    const top = rect ? rect.bottom + 4 : 38;
    setAddMenuPos({ left, top });
  };

  const handleOpenTabContextMenu = (project: ProjectEntry, event: React.MouseEvent) => {
    event.preventDefault();
    const maxW = typeof window !== "undefined" ? window.innerWidth - 200 : event.clientX;
    const maxH = typeof window !== "undefined" ? window.innerHeight - 100 : event.clientY;
    setTabContextMenu({
      project,
      x: Math.max(8, Math.min(event.clientX, Math.max(8, maxW))),
      y: Math.max(8, Math.min(event.clientY, Math.max(8, maxH))),
    });
  };

  return (
    <div
      data-testid="classic-layout"
      className="h-screen w-screen flex flex-col bg-[var(--gq-bg)] text-[var(--gq-text)] overflow-hidden"
    >
      {/* Workspace + Overlay Stage (sits above OperationDrawer so live logs & Stop stay visible) */}
      <div className="relative flex-1 min-h-0 flex flex-col overflow-hidden">
        {/* Single Compact Top Tab Strip (1 row) */}
        <header
        data-testid="classic-top-strip"
        className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface)]"
      >
        <div className="flex items-center justify-between gap-2 px-2 pt-1 min-h-9">
          <div className="flex items-center gap-1 min-w-0 flex-1">
            {/* Compact Brand Mark */}
            <div className="flex items-center gap-1.5 px-1.5 pb-1 shrink-0 select-none">
              <span className="h-5 w-5 rounded bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/30 flex items-center justify-center text-[10px] font-bold text-[var(--gq-accent-text)]">
                GQ
              </span>
              {isEmptyWorkspace && (
                <span className="text-xs font-semibold tracking-tight text-[var(--gq-text)]">
                  {appInfo?.name ?? t.appName}
                </span>
              )}
            </div>

            {/* Project Tabs + Compact '+' Dropdown */}
            {!isEmptyWorkspace && (
              <nav
                aria-label={t.sidebarProjects}
                role="tablist"
                className="flex items-end gap-0.5 min-w-0 overflow-x-auto overflow-y-hidden"
              >
                {projects.map((proj) => {
                  const selected = proj.id === activeProjectId;
                  return (
                    <button
                      key={proj.id}
                      type="button"
                      role="tab"
                      aria-selected={selected}
                      title={proj.path}
                      onClick={() => selectProject(proj.id)}
                      onContextMenu={(e) => handleOpenTabContextMenu(proj, e)}
                      className={
                        selected
                          ? "rounded-t-md border border-b-0 border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-1 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer shrink-0 leading-snug"
                          : "rounded-t-md border border-transparent border-b-0 px-2.5 py-1 text-xs text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-elevated)]/60 cursor-pointer shrink-0 leading-snug"
                      }
                    >
                      {proj.name}
                    </button>
                  );
                })}
              </nav>
            )}

            {/* Compact '+' Dropdown Button */}
            {!isEmptyWorkspace && (
              <div className="pb-1 shrink-0">
                <button
                  ref={addBtnRef}
                  type="button"
                  data-testid="classic-add-project-btn"
                  aria-haspopup="menu"
                  aria-expanded={addMenuOpen}
                  aria-label={t.projectAddMenuAria}
                  title={t.projectAddMenuAria}
                  onClick={toggleAddProjectMenu}
                  className={`inline-flex items-center justify-center gap-1 h-6 min-w-6 px-1.5 rounded border text-xs font-semibold transition-colors cursor-pointer ${
                    activeCloneSession?.status === "running"
                      ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                      : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)] hover:text-[var(--gq-text)]"
                  }`}
                >
                  {activeCloneSession?.status === "running" ? (
                    <>
                      <span className="h-1.5 w-1.5 rounded-full bg-current animate-pulse" />
                      <span className="text-[11px]">{t.cloneStageCloning}...</span>
                    </>
                  ) : (
                    "+"
                  )}
                </button>
              </div>
            )}

            {projectsLoadError && (
              <div className="flex items-center gap-2 px-2 pb-1 text-xs text-rose-600 dark:text-rose-300">
                <span>{t.projectsLoadErrorTitle}</span>
                <button
                  type="button"
                  onClick={() => void retryLoadProjects()}
                  className="underline cursor-pointer"
                >
                  {t.projectsRetryLoad}
                </button>
              </div>
            )}
          </div>

          {/* Right: Application settings */}
          <div className="flex items-center gap-1.5 pb-1 shrink-0">
            <button
              type="button"
              data-testid="classic-settings-btn"
              onClick={() => setActiveView("settings")}
              className="inline-flex items-center gap-1 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
            >
              <span aria-hidden="true">⚙</span>
              <span>{t.navSettings}</span>
            </button>
          </div>
        </div>

        {/* Dedicated Project Path Info Row (separate from the action toolbar) */}
        {!isEmptyWorkspace && activeProject && (
          <>
            <div
              data-testid="classic-project-path-bar"
              className="flex items-center gap-1.5 px-3 py-1 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]/70 text-xs min-w-0"
            >
              <span className="text-[11px] font-medium text-[var(--gq-text-subtle)] shrink-0">
                {t.classicProjectLabel}:
              </span>
              <span
                data-testid="classic-toolbar-path"
                title={toolbarPath}
                className="font-mono text-[11px] text-[var(--gq-text)] truncate min-w-0"
              >
                {toolbarPath}
              </span>
              <button
                type="button"
                data-testid="classic-project-settings-btn"
                onClick={() => setActiveView("project-settings")}
                className="ml-auto shrink-0 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2 text-[11px] leading-4 font-medium cursor-pointer"
              >
                {t.navProjectSettings}
              </button>
            </div>

            {/* Dedicated Project Action Toolbar Row (~36px medium buttons with distinct icons + short labels) */}
            <div
              data-testid="classic-project-toolbar"
              className="flex flex-wrap items-center justify-between gap-2 px-2.5 py-1.5 border-t border-[var(--gq-border)]/70 bg-[var(--gq-surface-elevated)] text-xs"
            >
              <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                {toolbarAdapterActions.map((action) => {
                  const fullLabel = localizeAdapterActionLabel(action, t);
                  const shortLabel = getToolbarShortLabel(action, t);
                  const disabledReason = localizeAdapterDisabledReason(action, t);
                  return (
                    <button
                      key={`classic-tb-${action.id}`}
                      type="button"
                      data-testid={`classic-toolbar-action-${action.id}`}
                      disabled={!action.enabled}
                      aria-label={fullLabel}
                      title={disabledReason ?? fullLabel}
                      onClick={() => {
                        if (dashboard) {
                          void runAdapterAction(action, dashboard.projectId);
                        }
                      }}
                      className="inline-flex items-center justify-center gap-1.5 h-9 px-2.5 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] hover:border-[var(--gq-border-strong)] text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed shrink-0"
                    >
                      <ToolbarIcon kind={action.icon} />
                      <span>{shortLabel}</span>
                    </button>
                  );
                })}

                {!hasAdapterOpenFolder && (
                  <button
                    type="button"
                    data-testid="classic-toolbar-open-folder"
                    aria-label={t.classicToolbarOpenFolder}
                    title={t.classicToolbarOpenFolder}
                    onClick={() => void openProjectFolder(activeProject.id)}
                    className="inline-flex items-center justify-center gap-1.5 h-9 px-2.5 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] hover:border-[var(--gq-border-strong)] text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer shrink-0"
                  >
                    <ToolbarIcon kind="folder" />
                    <span>{t.classicToolbarFolder}</span>
                  </button>
                )}

                <button
                  type="button"
                  data-testid="classic-toolbar-scripts"
                  aria-label={t.classicToolbarScripts}
                  title={t.classicToolbarScripts}
                  onClick={() => setActiveView("scripts")}
                  className="inline-flex items-center justify-center gap-1.5 h-9 px-2.5 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] hover:border-[var(--gq-border-strong)] text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer shrink-0"
                >
                  <ToolbarIcon kind="scripts" />
                  <span>{t.classicToolbarScripts}</span>
                </button>
              </div>

              {/* Unreal-Only Passive UE Plugin Status Indicator + Install/Update Plugin Action */}
              {isUnreal && dashboard && (
                <div className="flex items-center gap-2 shrink-0">
                  <span
                    data-testid="classic-plugin-badge"
                    title={
                      dashboard.pluginStatus.connected
                        ? t.pluginTooltipConnected
                        : t.pluginTooltipOffline
                    }
                    className={`inline-flex items-center gap-1.5 px-1.5 py-0.5 text-[11px] font-medium shrink-0 select-none ${
                      dashboard.pluginStatus.connected
                        ? "text-[var(--gq-success)]"
                        : "text-[var(--gq-text-subtle)]"
                    }`}
                  >
                    <span
                      className={`h-2 w-2 rounded-full ${
                        dashboard.pluginStatus.connected
                          ? "bg-[var(--gq-success)]"
                          : "bg-[var(--gq-text-subtle)]/60"
                      }`}
                    />
                    <span>
                      {dashboard.pluginStatus.connected ? t.pluginConnected : t.pluginOffline}
                    </span>
                  </span>
                  {installPluginAction && (() => {
                    const pluginActionLabel = localizeAdapterActionLabel(installPluginAction, t);
                    const pluginDisabledReason = localizeAdapterDisabledReason(
                      installPluginAction,
                      t,
                    );
                    return (
                      <button
                        type="button"
                        data-testid="classic-toolbar-action-install_plugin"
                        disabled={!installPluginAction.enabled}
                        title={pluginDisabledReason ?? pluginActionLabel}
                        onClick={() => void runAdapterAction(installPluginAction, dashboard.projectId)}
                        className="inline-flex items-center h-9 px-2.5 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] hover:border-[var(--gq-border-strong)] disabled:opacity-45 disabled:cursor-not-allowed text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer shrink-0"
                      >
                        {pluginActionLabel}
                      </button>
                    );
                  })()}
                </div>
              )}
            </div>
          </>
        )}
      </header>

      {/* Main Content Area: Empty Welcome OR Compact 40/60 Split */}
      <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
        {activeView === "dashboard" && (
          <div className="shrink-0 px-2.5 pt-2 space-y-1.5 empty:hidden">
            {!isEmptyWorkspace && <RecoveryBanner />}
            <StructuredErrorBannerList />
          </div>
        )}

        {isEmptyWorkspace ? (
          <WelcomeEmptyWorkspace />
        ) : (
          <div className="flex-1 min-h-0 grid grid-cols-1 md:grid-cols-12 gap-2 p-2 overflow-hidden">
            {/* Left Split (~40%): Filterable Categorized Branch Tree */}
            <Suspense
              fallback={
                <aside className="md:col-span-5 min-h-0 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-3 text-xs text-[var(--gq-text-muted)]">
                  {t.branchesLoading}
                </aside>
              }
            >
              <LazyBranchesView key={`classic-branches-${activeProjectId ?? "none"}`} compact />
            </Suspense>

            {/* Right Split (~60%): DGS-Inspired Compact Status, Metadata & Grouped Actions */}
            <main className="md:col-span-7 min-h-0 overflow-hidden">
              <ClassicProjectPane />
            </main>
          </div>
        )}
      </div>

        {/* Focused Overlay Dialog Container for Sub-Views (leaves OperationDrawer unobstructed below) */}
        {activeView !== "dashboard" && (
          <div
            role="dialog"
            aria-modal="true"
            data-testid="classic-overlay-dialog"
            className="absolute inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-3"
          >
            <div
              className={`w-full ${
                activeView === "changes" ||
                activeView === "conflicts" ||
                activeView === "branches" ||
                activeView === "history"
                  ? "max-w-6xl"
                  : "max-w-4xl"
              } max-h-full rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-bg)] shadow-2xl flex flex-col overflow-hidden`}
            >
              <div className="flex items-center justify-between gap-3 border-b border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-2">
                <span className="text-sm font-semibold">{overlayTitle}</span>
                <button
                  type="button"
                  disabled={isMcpCommitBlockingDismiss}
                  onClick={closeOverlayView}
                  className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium cursor-pointer"
                >
                  {t.classicCloseDialog}
                </button>
              </div>
              <div className="flex-1 overflow-y-auto p-4 space-y-3">
                <div className="space-y-2 empty:hidden">
                  <RecoveryBanner />
                  <StructuredErrorBannerList />
                </div>
                <SharedViewRouter view={activeView} />
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Always-Mounted Bottom Console / Status Bar with AIDE-style Version & Update Indicator */}
      <OperationDrawer titleOverride={t.classicConsoleToggle} />

      {/* Viewport-Clamped '+' Add/Clone Dropdown Menu */}
      {addMenuPos && (
        <div
          ref={addMenuRef}
          role="menu"
          aria-label={t.projectAddMenuAria}
          data-testid="classic-add-project-menu"
          style={{ left: `${addMenuPos.left}px`, top: `${addMenuPos.top}px` }}
          className="fixed z-[60] w-52 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-xl py-1 text-xs"
        >
          <button
            type="button"
            role="menuitem"
            data-testid="classic-menu-add-existing"
            disabled={addingExistingProject}
            onClick={() => {
              setAddMenuPos(null);
              void addExistingProject();
            }}
            className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] disabled:opacity-50 cursor-pointer"
          >
            {addingExistingProject ? t.welcomePickingFolder : t.projectAddExisting}
          </button>
          <button
            type="button"
            role="menuitem"
            data-testid="classic-menu-clone-repo"
            onClick={() => {
              setAddMenuPos(null);
              setActiveView("clone");
            }}
            className="w-full px-3 py-1.5 text-left hover:bg-[var(--gq-surface-elevated)] cursor-pointer flex items-center justify-between gap-2"
          >
            <span>{t.projectCloneRepository}</span>
            {activeCloneSession?.status === "running" && (
              <span className="h-1.5 w-1.5 rounded-full bg-[var(--gq-accent)] animate-pulse" />
            )}
          </button>
        </div>
      )}

      {/* Right-Click Context Menu on Project Tabs */}
      {tabContextMenu && (
        <div
          role="menu"
          data-testid="project-tab-context-menu"
          style={{ left: `${tabContextMenu.x}px`, top: `${tabContextMenu.y}px` }}
          className="fixed z-[60] w-52 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl py-1 text-xs"
        >
          <div className="px-3 py-1 border-b border-[var(--gq-border)] text-[11px] font-semibold text-[var(--gq-text)] truncate">
            {tabContextMenu.project.name}
          </div>
          <button
            type="button"
            role="menuitem"
            data-testid="project-tab-context-remove"
            onClick={() => {
              const target = tabContextMenu.project;
              setTabContextMenu(null);
              setProjectToRemove(target);
            }}
            className="w-full px-3 py-1.5 text-left text-[var(--gq-danger)] hover:bg-[var(--gq-danger-soft)] cursor-pointer"
          >
            {t.projectRemoveFromGitQuay}
          </button>
        </div>
      )}

      {/* Confirmation Dialog for Non-Destructive Project Removal */}
      <RemoveProjectConfirmDialog
        project={projectToRemove}
        busy={Boolean(projectToRemove && removingProjectId === projectToRemove.id)}
        onCancel={() => setProjectToRemove(null)}
        onConfirm={(proj) => {
          void removeProject(proj.id).finally(() => {
            setProjectToRemove(null);
          });
        }}
      />
    </div>
  );
}
