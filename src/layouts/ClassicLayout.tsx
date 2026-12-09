import { useEffect, useMemo, useState } from "react";
import type { BranchItem } from "../bindings";
import { DashboardView } from "../components/DashboardView";
import { OperationDrawer } from "../components/OperationDrawer";
import { RecoveryBanner } from "../components/RecoveryBanner";
import { SharedViewRouter } from "../components/SharedViewRouter";
import { StructuredErrorBannerList } from "../components/StructuredErrorBanner";
import { ThemeAndLocaleControls } from "../components/ThemeAndLocaleControls";
import { useI18n } from "../i18n";
import { useWorkspace, type WorkspaceView } from "../store/workspaceStore";

function filterBranches(items: BranchItem[], query: string): BranchItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return items;
  return items.filter(
    (item) =>
      item.name.toLowerCase().includes(q) ||
      (item.taskKey ? item.taskKey.toLowerCase().includes(q) : false),
  );
}

export function ClassicLayout() {
  const { t } = useI18n();
  const {
    appInfo,
    projects,
    projectsLoadError,
    retryLoadProjects,
    activeProjectId,
    selectProject,
    dashboard,
    branchTree,
    activeView,
    setActiveView,
    toggleFavoriteBranch,
    quickSwitchBranch,
  } = useWorkspace();

  const [branchFilter, setBranchFilter] = useState("");
  const [showConsole, setShowConsole] = useState(true);

  // Close overlay sub-view dialog on Escape.
  useEffect(() => {
    if (activeView === "dashboard") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setActiveView("dashboard");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeView, setActiveView]);

  const filteredFavorites = useMemo(
    () => filterBranches(branchTree?.favorites ?? [], branchFilter),
    [branchTree?.favorites, branchFilter],
  );
  const filteredLocal = useMemo(
    () => filterBranches(branchTree?.local ?? [], branchFilter),
    [branchTree?.local, branchFilter],
  );
  const filteredRemotes = useMemo(
    () => filterBranches(branchTree?.remotes ?? [], branchFilter),
    [branchTree?.remotes, branchFilter],
  );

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

  const subViews: Array<{
    id: Exclude<WorkspaceView, "dashboard">;
    label: string;
    badge?: number;
    urgent?: boolean;
  }> = [
    { id: "changes", label: t.navChanges, badge: dashboard?.modifiedCount || undefined },
    {
      id: "conflicts",
      label: t.navConflicts,
      badge: conflictBadgeCount,
      urgent: hasActiveTransaction || (dashboard?.conflictsCount ?? 0) > 0,
    },
    { id: "branches", label: t.navBranches },
    { id: "history", label: t.navHistory },
    { id: "world-partition", label: t.navWorldPartition },
    { id: "scripts", label: t.navScripts },
    { id: "settings", label: t.navSettings },
  ];

  const handleConsoleButton = () => {
    setShowConsole((prev) => !prev);
  };

  return (
    <div
      data-testid="classic-layout"
      className="h-screen flex flex-col bg-[var(--gq-bg)] text-[var(--gq-text)] overflow-hidden"
    >
      {/* Top project tabs & classic toolbar */}
      <header className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-2 border-b border-[var(--gq-border)]">
          <div className="flex items-center gap-2.5">
            <span className="font-semibold tracking-tight text-[var(--gq-accent-text)]">
              {appInfo?.name ?? t.appName}
            </span>
            {appInfo && (
              <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] font-mono text-[var(--gq-text-muted)]">
                v{appInfo.version}
              </span>
            )}
            <span className="rounded bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] text-[var(--gq-text-muted)]">
              {t.layoutClassic}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {dashboard && (
              <>
                <span
                  data-testid="classic-online-badge"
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

                <span
                  data-testid="classic-plugin-badge"
                  title={
                    dashboard.pluginStatus.connected
                      ? t.pluginTooltipConnected
                      : t.pluginTooltipOffline
                  }
                  className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ${
                    dashboard.pluginStatus.connected
                      ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                      : "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]"
                  }`}
                >
                  {dashboard.pluginStatus.connected ? t.pluginConnected : t.pluginOffline}
                </span>
              </>
            )}

            <button
              type="button"
              aria-pressed={showConsole}
              onClick={handleConsoleButton}
              className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium cursor-pointer"
            >
              {t.classicConsoleToggle}
            </button>

            <button
              type="button"
              onClick={() => setActiveView("settings")}
              className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium cursor-pointer"
            >
              {t.navSettings}
            </button>

            <ThemeAndLocaleControls compact />
          </div>
        </div>

        {/* Project Tabs Strip */}
        <nav
          aria-label={t.sidebarProjects}
          role="tablist"
          className="flex items-center gap-1 px-3 pt-1.5 overflow-x-auto"
        >
          {projectsLoadError ? (
            <div className="flex items-center gap-2 px-2 py-1 text-xs text-rose-600 dark:text-rose-300">
              <span>{t.projectsLoadErrorTitle}</span>
              <button
                type="button"
                onClick={() => void retryLoadProjects()}
                className="underline cursor-pointer"
              >
                {t.projectsRetryLoad}
              </button>
            </div>
          ) : projects.length === 0 ? (
            <span className="px-2 py-1.5 text-xs text-[var(--gq-text-subtle)]">
              {t.sidebarNoProjects}
            </span>
          ) : (
            projects.map((proj) => {
              const selected = proj.id === activeProjectId;
              return (
                <button
                  key={proj.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => selectProject(proj.id)}
                  className={
                    selected
                      ? "rounded-t-lg border border-b-0 border-[var(--gq-border)] bg-[var(--gq-bg)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer shrink-0"
                      : "rounded-t-lg px-3.5 py-1.5 text-xs text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-elevated)] cursor-pointer shrink-0"
                  }
                >
                  {proj.name}
                </button>
              );
            })
          )}
        </nav>
      </header>

      {/* Main Split Workspace */}
      <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
        {/* Global Recovery & Error Banners (shown here when no overlay dialog is open) */}
        {activeView === "dashboard" && (
          <div className="shrink-0 px-4 pt-3 space-y-2 empty:hidden">
            <RecoveryBanner />
            <StructuredErrorBannerList />
          </div>
        )}

        <div className="flex-1 min-h-0 grid grid-cols-1 lg:grid-cols-12 gap-4 p-4 overflow-hidden">
          {/* Left Split: Project Status & Grouped Actions (Shared DashboardView + View Launchers) */}
          <main className="lg:col-span-8 min-h-0 overflow-y-auto space-y-4 pr-1">
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-3.5 py-2.5">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] mr-1">
                {t.classicViewsGroupTitle}:
              </span>
              {subViews.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => setActiveView(item.id)}
                  className={
                    activeView === item.id
                      ? "inline-flex items-center gap-1.5 rounded-md bg-[var(--gq-accent-soft)] px-2.5 py-1 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                      : item.urgent
                        ? "inline-flex items-center gap-1.5 rounded-md border border-amber-500/60 bg-[var(--gq-warning-soft)] px-2.5 py-1 text-xs font-semibold text-[var(--gq-warning)] cursor-pointer"
                        : "inline-flex items-center gap-1.5 rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  <span>{item.label}</span>
                  {item.badge !== undefined && item.badge > 0 && (
                    <span className="rounded-full bg-[var(--gq-surface)] px-1.5 py-0.2 text-[10px] font-mono font-semibold tabular-nums">
                      {item.badge}
                    </span>
                  )}
                </button>
              ))}
            </div>

            <DashboardView />
          </main>

          {/* Right Split: Categorized Branch Tree Slot */}
          <aside
            aria-label={t.classicBranchTreeTitle}
            data-testid="classic-branch-tree-slot"
            className="lg:col-span-4 min-h-0 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] flex flex-col overflow-hidden"
          >
            <div className="p-3 border-b border-[var(--gq-border)] space-y-2">
              <div className="flex items-center justify-between gap-2">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                  {t.classicBranchTreeTitle}
                </h2>
                <button
                  type="button"
                  onClick={() => setActiveView("branches")}
                  className="text-xs text-[var(--gq-accent-text)] hover:underline cursor-pointer"
                >
                  {t.navBranches}
                </button>
              </div>
              <input
                type="search"
                value={branchFilter}
                onChange={(e) => setBranchFilter(e.target.value)}
                placeholder={t.classicBranchFilterPlaceholder}
                aria-label={t.classicBranchFilterPlaceholder}
                className="w-full rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs text-[var(--gq-text)]"
              />
            </div>

            <div className="flex-1 overflow-y-auto p-3 space-y-4 text-xs">
              {/* Favorites */}
              <section className="space-y-1">
                <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                  {t.branchSectionFavorites}
                </h3>
                {filteredFavorites.length === 0 ? (
                  <p className="text-[var(--gq-text-subtle)] py-0.5">{t.sidebarFavoritesEmpty}</p>
                ) : (
                  <ul className="space-y-1">
                    {filteredFavorites.map((b) => (
                      <li
                        key={`fav-${b.refname}`}
                        className="flex items-center justify-between gap-1.5 rounded-md px-2 py-1 hover:bg-[var(--gq-surface-elevated)]"
                      >
                        <button
                          type="button"
                          onClick={() => void quickSwitchBranch(b.refname, dashboard?.projectId)}
                          className="font-mono truncate text-left flex-1 cursor-pointer"
                        >
                          {b.isCurrent ? `● ${b.name}` : b.name}
                        </button>
                        <button
                          type="button"
                          aria-label={`Unfavorite ${b.name}`}
                          onClick={() => void toggleFavoriteBranch(b.name, dashboard?.projectId)}
                          className="text-amber-500 cursor-pointer"
                        >
                          ★
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </section>

              {/* My Tasks Slot */}
              <section className="space-y-1">
                <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                  {t.branchSectionMyTasks}
                </h3>
                <p className="text-[var(--gq-text-subtle)] py-0.5">{t.sidebarMyTasksEmpty}</p>
              </section>

              {/* Local */}
              <section className="space-y-1">
                <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                  {t.branchSectionLocal}
                </h3>
                {filteredLocal.length === 0 ? (
                  <p className="text-[var(--gq-text-subtle)] py-0.5">{t.branchNoMatches}</p>
                ) : (
                  <ul className="space-y-1">
                    {filteredLocal.map((b) => (
                      <li
                        key={b.refname}
                        className="flex items-center justify-between gap-1.5 rounded-md px-2 py-1 hover:bg-[var(--gq-surface-elevated)]"
                      >
                        <button
                          type="button"
                          onClick={() => void quickSwitchBranch(b.refname, dashboard?.projectId)}
                          className={`font-mono truncate text-left flex-1 cursor-pointer ${
                            b.isCurrent ? "font-semibold text-[var(--gq-accent-text)]" : ""
                          }`}
                        >
                          {b.isCurrent ? `● ${b.name}` : b.name}
                        </button>
                        <button
                          type="button"
                          aria-label={`Favorite ${b.name}`}
                          onClick={() => void toggleFavoriteBranch(b.name, dashboard?.projectId)}
                          className={
                            b.isFavorite
                              ? "text-amber-500 cursor-pointer"
                              : "text-[var(--gq-text-subtle)] hover:text-amber-500 cursor-pointer"
                          }
                        >
                          {b.isFavorite ? "★" : "☆"}
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </section>

              {/* Remotes */}
              <section className="space-y-1">
                <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                  {t.branchSectionRemotes}
                </h3>
                {filteredRemotes.length === 0 ? (
                  <p className="text-[var(--gq-text-subtle)] py-0.5">{t.branchNoMatches}</p>
                ) : (
                  <ul className="space-y-1">
                    {filteredRemotes.map((b) => (
                      <li
                        key={b.refname}
                        className="flex items-center justify-between gap-1.5 rounded-md px-2 py-1 hover:bg-[var(--gq-surface-elevated)]"
                      >
                        <button
                          type="button"
                          onClick={() => void quickSwitchBranch(b.refname, dashboard?.projectId)}
                          className="font-mono truncate text-left flex-1 text-[var(--gq-text-muted)] cursor-pointer"
                        >
                          {b.name}
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            </div>
          </aside>
        </div>
      </div>

      {/* Toggleable Console / Operation Drawer */}
      {showConsole && <OperationDrawer titleOverride={t.classicConsoleToggle} />}

      {/* Focused Overlay Dialog Container for Sub-Views */}
      {activeView !== "dashboard" && (
        <div
          role="dialog"
          aria-modal="true"
          data-testid="classic-overlay-dialog"
          className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
        >
          <div
            className={`w-full ${
              activeView === "changes" || activeView === "conflicts" ? "max-w-6xl" : "max-w-4xl"
            } max-h-[88vh] rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-bg)] shadow-2xl flex flex-col overflow-hidden`}
          >
            <div className="flex items-center justify-between gap-3 border-b border-[var(--gq-border)] bg-[var(--gq-surface)] px-5 py-3">
              <span className="text-sm font-semibold">
                {subViews.find((v) => v.id === activeView)?.label ?? activeView}
              </span>
              <button
                type="button"
                onClick={() => setActiveView("dashboard")}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1 text-xs font-medium cursor-pointer"
              >
                {t.classicCloseDialog}
              </button>
            </div>
            <div className="flex-1 overflow-y-auto p-5 space-y-4">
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
  );
}
