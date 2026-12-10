import { useState } from "react";
import { OperationDrawer } from "../components/OperationDrawer";
import { RecoveryBanner } from "../components/RecoveryBanner";
import { SharedViewRouter } from "../components/SharedViewRouter";
import { StructuredErrorBannerList } from "../components/StructuredErrorBanner";
import { ThemeAndLocaleControls } from "../components/ThemeAndLocaleControls";
import { WelcomeEmptyWorkspace } from "../components/WelcomeEmptyWorkspace";
import {
  localizeAdapterActionLabel,
  localizeAdapterDisabledReason,
  useI18n,
} from "../i18n";
import { getTaskStatusBadgeClass } from "../lib/branches";
import { copyTextToClipboard } from "../lib/diagnostics";
import { useWorkspace, type WorkspaceView } from "../store/workspaceStore";

export function ModernLayout() {
  const { t } = useI18n();
  const {
    appInfo,
    projects,
    projectsLoadError,
    retryLoadProjects,
    activeProjectId,
    activeProject,
    selectProject,
    dashboard,
    branchTree,
    myTasks,
    activeView,
    setActiveView,
    runAdapterAction,
    quickSwitchBranch,
    activeCloneSession,
  } = useWorkspace();

  const [branchCopied, setBranchCopied] = useState(false);

  const hasActiveTransaction = Boolean(
    dashboard?.activeTransaction &&
      (dashboard.activeTransaction.state === "MERGE_CONFLICTS" ||
        dashboard.activeTransaction.state === "LOCAL_CONFLICTS" ||
        dashboard.activeTransaction.state === "READY_TO_REVIEW" ||
        dashboard.activeTransaction.state === "RECOVERY_REQUIRED"),
  );
  const conflictBadgeCount =
    dashboard?.conflictsCount && dashboard.conflictsCount > 0
      ? dashboard.conflictsCount
      : hasActiveTransaction
        ? 1
        : undefined;

  const effectiveAdapterId = dashboard?.adapterId ?? activeProject?.adapterId ?? null;
  const isUnreal = effectiveAdapterId === "unreal";
  const showWorldPartition = isUnreal;

  const navItems: Array<{
    id: WorkspaceView;
    label: string;
    badge?: number;
    badgeTone?: "warning" | "danger";
  }> = [
    { id: "dashboard", label: t.navDashboard },
    {
      id: "changes",
      label: t.navChanges,
      badge: dashboard?.modifiedCount || undefined,
      badgeTone: "warning",
    },
    {
      id: "conflicts",
      label: t.navConflicts,
      badge: conflictBadgeCount,
      badgeTone: "danger",
    },
    { id: "branches", label: t.navBranches },
    { id: "history", label: t.navHistory },
    ...(showWorldPartition ? [{ id: "world-partition" as const, label: t.navWorldPartition }] : []),
    { id: "scripts", label: t.navScripts },
    { id: "project-settings", label: t.navProjectSettings },
    { id: "settings", label: t.navSettings },
  ];

  const handleCopyBranch = async () => {
    const head = dashboard?.branch.head;
    if (!head) return;
    const ok = await copyTextToClipboard(head);
    if (ok) {
      setBranchCopied(true);
      setTimeout(() => setBranchCopied(false), 2000);
    }
  };

  const incomingCount = dashboard?.branch.behind ?? 0;
  const unpushedCount = dashboard?.branch.ahead ?? 0;
  const modifiedCount = dashboard?.modifiedCount ?? 0;
  const headerAdapterActions = dashboard?.adapterActions.slice(0, 3) ?? [];

  // Shared clean empty workspace when 0 projects are registered (no sidebar, no view buttons, no UE UI).
  if (projects.length === 0) {
    const showingUtilityView = activeView === "clone" || activeView === "settings";
    return (
      <div
        data-testid="modern-layout"
        className="h-screen flex flex-col bg-[var(--gq-bg)] text-[var(--gq-text)] overflow-hidden"
      >
        <header className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface)] px-3 py-1.5 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="h-6 w-6 rounded-md bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/30 flex items-center justify-center text-[11px] font-bold text-[var(--gq-accent-text)] shrink-0">
              GQ
            </span>
            <span className="text-sm font-semibold tracking-tight truncate">
              {appInfo?.name ?? t.appName}
            </span>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {showingUtilityView ? (
              <button
                type="button"
                onClick={() => setActiveView("dashboard")}
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.classicCloseDialog}
              </button>
            ) : (
              <button
                type="button"
                data-testid="modern-empty-settings-btn"
                onClick={() => setActiveView("settings")}
                className="inline-flex items-center gap-1 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
              >
                <span aria-hidden="true">⚙</span>
                <span>{t.navSettings}</span>
              </button>
            )}
          </div>
        </header>

        <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
          {projectsLoadError && (
            <div className="shrink-0 px-3 pt-2 text-xs text-rose-600 dark:text-rose-300 flex items-center gap-2">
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
          <div className="shrink-0 px-3 pt-2 space-y-1.5 empty:hidden">
            <StructuredErrorBannerList />
          </div>

          {showingUtilityView ? (
            <main className="flex-1 min-h-0 overflow-y-auto p-4 space-y-3">
              <SharedViewRouter view={activeView} />
            </main>
          ) : (
            <WelcomeEmptyWorkspace />
          )}
        </div>

        <OperationDrawer />
      </div>
    );
  }

  return (
    <div
      data-testid="modern-layout"
      className="h-screen flex bg-[var(--gq-bg)] text-[var(--gq-text)] overflow-hidden"
    >
      {/* Left Workspace Sidebar */}
      <aside
        aria-label={t.navWorkspace}
        data-testid="modern-sidebar"
        className="w-64 shrink-0 border-r border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden"
      >
        {/* Brand */}
        <div className="px-4 py-3 border-b border-[var(--gq-border)] flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="h-7 w-7 rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/30 flex items-center justify-center text-xs font-bold text-[var(--gq-accent-text)] shrink-0">
              GQ
            </span>
            <div className="min-w-0">
              <p className="text-sm font-semibold tracking-tight truncate">
                {appInfo?.name ?? t.appName}
              </p>
            </div>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto px-3 py-3 space-y-5">
          {/* Project Switcher */}
          <section className="space-y-1.5">
            <div className="px-2 flex items-center justify-between gap-2">
              <h2 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.sidebarProjects}
              </h2>
              <button
                type="button"
                data-testid="modern-clone-project-btn"
                onClick={() => setActiveView("clone")}
                className={
                  activeView === "clone" || activeCloneSession?.status === "running"
                    ? "inline-flex items-center gap-1 rounded-md bg-[var(--gq-accent-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                    : "rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                }
              >
                {activeCloneSession?.status === "running" && (
                  <span className="h-1.5 w-1.5 rounded-full bg-current animate-pulse" />
                )}
                <span>
                  {activeCloneSession?.status === "running"
                    ? `${t.cloneStageCloning}...`
                    : `+ ${t.navCloneProject}`}
                </span>
              </button>
            </div>
            {projectsLoadError ? (
              <div className="px-2 space-y-1.5 text-xs text-rose-600 dark:text-rose-300">
                <p>{t.projectsLoadErrorTitle}</p>
                <button
                  type="button"
                  onClick={() => void retryLoadProjects()}
                  className="underline cursor-pointer"
                >
                  {t.projectsRetryLoad}
                </button>
              </div>
            ) : projects.length === 0 ? (
              <p className="px-2 text-xs text-[var(--gq-text-subtle)]">{t.sidebarNoProjects}</p>
            ) : (
              <ul className="space-y-1">
                {projects.map((proj) => {
                  const selected = proj.id === activeProjectId;
                  return (
                    <li key={proj.id}>
                      <button
                        type="button"
                        aria-current={selected ? "true" : undefined}
                        onClick={() => selectProject(proj.id)}
                        className={
                          selected
                            ? "w-full rounded-lg bg-[var(--gq-accent-soft)] px-2.5 py-1.5 text-left text-xs font-semibold text-[var(--gq-accent-text)] flex items-center justify-between gap-2 cursor-pointer"
                            : "w-full rounded-lg px-2.5 py-1.5 text-left text-xs text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-elevated)] hover:text-[var(--gq-text)] flex items-center justify-between gap-2 cursor-pointer"
                        }
                      >
                        <span className="truncate">{proj.name}</span>
                        <span className="rounded bg-[var(--gq-surface)]/80 px-1.5 py-0.5 text-[10px] font-mono text-[var(--gq-text-subtle)] shrink-0">
                          {proj.adapterId}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* Primary Navigation */}
          <nav aria-label={t.navWorkspace} className="space-y-1">
            {navItems.map((item) => {
              const active = activeView === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-current={active ? "page" : undefined}
                  onClick={() => setActiveView(item.id)}
                  className={
                    active
                      ? "w-full rounded-lg bg-[var(--gq-surface-subtle)] px-2.5 py-2 text-left text-xs font-semibold text-[var(--gq-text)] flex items-center justify-between gap-2 cursor-pointer"
                      : "w-full rounded-lg px-2.5 py-2 text-left text-xs font-medium text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-elevated)] hover:text-[var(--gq-text)] flex items-center justify-between gap-2 cursor-pointer"
                  }
                >
                  <span>{item.label}</span>
                  {item.badge !== undefined && item.badge > 0 && (
                    <span
                      className={
                        item.badgeTone === "danger"
                          ? "rounded-full bg-[var(--gq-danger-soft)] px-1.5 py-0.5 text-[10px] font-mono font-semibold text-[var(--gq-danger)] tabular-nums"
                          : "rounded-full bg-[var(--gq-warning-soft)] px-1.5 py-0.5 text-[10px] font-mono font-semibold text-[var(--gq-warning)] tabular-nums"
                      }
                    >
                      {item.badge}
                    </span>
                  )}
                </button>
              );
            })}
          </nav>

          {/* Quick-access Favorites Slot */}
          <section data-testid="sidebar-favorites-slot" className="space-y-1.5">
            <h2 className="px-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
              {t.sidebarFavorites}
            </h2>
            {!branchTree || branchTree.favorites.length === 0 ? (
              <p className="px-2 text-xs text-[var(--gq-text-subtle)]">{t.sidebarFavoritesEmpty}</p>
            ) : (
              <ul className="space-y-0.5">
                {branchTree.favorites.map((branch) => (
                  <li key={branch.refname}>
                    <button
                      type="button"
                      onClick={() => void quickSwitchBranch(branch.refname, dashboard?.projectId)}
                      className="w-full rounded-md px-2 py-1 text-left text-xs font-mono text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-elevated)] hover:text-[var(--gq-text)] truncate cursor-pointer"
                    >
                      ★ {branch.name}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* Quick-access My Tasks Slot */}
          <section data-testid="sidebar-my-tasks-slot" className="space-y-1.5">
            <h2 className="px-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
              {t.sidebarMyTasks}
            </h2>
            {myTasks.length === 0 ? (
              <p className="px-2 text-xs text-[var(--gq-text-subtle)]">{t.sidebarMyTasksEmpty}</p>
            ) : (
              <ul className="space-y-1">
                {myTasks.map((task) => (
                  <li key={task.key}>
                    <button
                      type="button"
                      onClick={() => setActiveView("branches")}
                      className="w-full rounded-md px-2 py-1 text-left text-xs hover:bg-[var(--gq-surface-elevated)] flex items-center justify-between gap-1.5 cursor-pointer"
                    >
                      <span className="font-mono text-[var(--gq-text)] truncate">{task.key}</span>
                      <span
                        className={`shrink-0 rounded-full px-1.5 py-0.2 text-[10px] font-medium ${getTaskStatusBadgeClass(task.statusCategory)}`}
                      >
                        {task.statusLabel}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      </aside>

      {/* Main Content Column */}
      <div className="flex-1 min-w-0 flex flex-col overflow-hidden">
        {/* Top Header Bar */}
        <header
          data-testid="modern-header-bar"
          className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface)] px-4 py-2.5 flex flex-wrap items-center justify-between gap-3"
        >
          {/* Left: Branch + Copy/Switch + Status Pills */}
          <div className="flex flex-wrap items-center gap-2 min-w-0">
            {dashboard && (
              <>
                <div className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1 text-xs">
                  <span className="font-mono font-semibold text-[var(--gq-accent-text)]">
                    {dashboard.branch.head ?? t.branchDetached}
                  </span>
                  {dashboard.branch.head && (
                    <button
                      type="button"
                      aria-label={t.copyBranch}
                      onClick={() => void handleCopyBranch()}
                      className="rounded px-1.5 py-0.5 text-[11px] text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
                    >
                      {branchCopied ? t.copied : t.dashboardCopy}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => setActiveView("branches")}
                    className="rounded px-1.5 py-0.5 text-[11px] text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface-subtle)] hover:text-[var(--gq-text)] cursor-pointer"
                  >
                    {t.switchBranchShort}
                  </button>
                </div>

                {/* Incoming / Unpushed / Modified Pills */}
                <div className="inline-flex items-center gap-1.5 text-xs font-mono tabular-nums">
                  <span
                    data-testid="header-pill-incoming"
                    className="rounded-full bg-[var(--gq-accent-soft)] px-2 py-0.5 text-[var(--gq-accent-text)]"
                  >
                    {t.pillIncoming}: {incomingCount}
                  </span>
                  <span
                    data-testid="header-pill-unpushed"
                    className="rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[var(--gq-success)]"
                  >
                    {t.pillUnpushed}: {unpushedCount}
                  </span>
                  <button
                    type="button"
                    data-testid="header-pill-modified"
                    onClick={() => setActiveView("changes")}
                    className="rounded-full bg-[var(--gq-warning-soft)] px-2 py-0.5 text-[var(--gq-warning)] cursor-pointer"
                  >
                    {t.pillModified}: {modifiedCount}
                  </button>
                  {(hasActiveTransaction || (dashboard.conflictsCount ?? 0) > 0) && (
                    <button
                      type="button"
                      data-testid="header-pill-conflicts"
                      onClick={() => setActiveView("conflicts")}
                      className="rounded-full bg-[var(--gq-danger-soft)] px-2 py-0.5 text-[var(--gq-danger)] font-semibold cursor-pointer"
                    >
                      {t.conflictsHeaderPill.replace(
                        "{count}",
                        String(dashboard.conflictsCount || 1),
                      )}
                    </button>
                  )}
                </div>
              </>
            )}
          </div>

          {/* Right: Online & Plugin Badges + Adapter Quick Actions + Theme/Locale */}
          <div className="flex flex-wrap items-center gap-2 shrink-0">
            {dashboard && (
              <>
                <span
                  data-testid="modern-online-badge"
                  className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ${
                    dashboard.online === true
                      ? "bg-[var(--gq-success-soft)] text-[var(--gq-success)]"
                      : dashboard.online === false
                        ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                        : "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]"
                  }`}
                >
                  <span className="h-1.5 w-1.5 rounded-full bg-current" />
                  {dashboard.online === true
                    ? t.statusOnline
                    : dashboard.online === false
                      ? t.statusOffline
                      : t.statusUnknown}
                </span>

                {isUnreal && (
                  <span
                    data-testid="modern-plugin-badge"
                    title={
                      dashboard.pluginStatus.connected
                        ? t.pluginTooltipConnected
                        : t.pluginTooltipOffline
                    }
                    className={`inline-flex items-center rounded-full px-2.5 py-0.5 text-xs font-medium ${
                      dashboard.pluginStatus.connected
                        ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                        : "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]"
                    }`}
                  >
                    {dashboard.pluginStatus.connected ? t.pluginConnected : t.pluginOffline}
                  </span>
                )}

                {headerAdapterActions.map((action) => {
                  const label = localizeAdapterActionLabel(action, t);
                  const disabledReason = localizeAdapterDisabledReason(action, t);
                  return (
                    <button
                      key={`hdr-${action.id}`}
                      type="button"
                      disabled={!action.enabled}
                      title={disabledReason ?? label}
                      onClick={() => void runAdapterAction(action, dashboard.projectId)}
                      className="hidden xl:inline-flex rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium cursor-pointer"
                    >
                      {label}
                    </button>
                  );
                })}
              </>
            )}

            <ThemeAndLocaleControls compact />
          </div>
        </header>

        {/* Dedicated Full-Pane View Area */}
        <main className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4">
          <RecoveryBanner />
          <StructuredErrorBannerList />
          <SharedViewRouter view={activeView} />
        </main>

        {/* Collapsible Bottom Operation Drawer */}
        <OperationDrawer />
      </div>
    </div>
  );
}
