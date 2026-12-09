import { lazy, Suspense } from "react";
import { useI18n } from "../i18n";
import { useWorkspace, type WorkspaceView } from "../store/workspaceStore";
import { DashboardView } from "./DashboardView";

export const LazyBranchesView = lazy(() =>
  import("./BranchesView").then((m) => ({ default: m.BranchesView })),
);
const LazyChangesCommitView = lazy(() =>
  import("./ChangesCommitView").then((m) => ({ default: m.ChangesCommitView })),
);
const LazyConflictReviewView = lazy(() =>
  import("./ConflictReviewView").then((m) => ({ default: m.ConflictReviewView })),
);
const LazyHistoryReviewView = lazy(() =>
  import("./HistoryReviewView").then((m) => ({ default: m.HistoryReviewView })),
);
const LazyWorldPartitionView = lazy(() =>
  import("./WorldPartitionView").then((m) => ({ default: m.WorldPartitionView })),
);
const LazyCloneWizardView = lazy(() =>
  import("./CloneWizardView").then((m) => ({ default: m.CloneWizardView })),
);
const LazySettingsView = lazy(() =>
  import("./SettingsView").then((m) => ({ default: m.SettingsView })),
);

function ViewLoadingFallback({ label }: { label: string }) {
  return (
    <div
      role="status"
      aria-live="polite"
      className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-5 py-8 text-center text-xs text-[var(--gq-text-muted)]"
    >
      {label}
    </div>
  );
}

interface StubPaneProps {
  view: Exclude<
    WorkspaceView,
    | "dashboard"
    | "changes"
    | "conflicts"
    | "branches"
    | "history"
    | "world-partition"
    | "clone"
    | "settings"
  >;
}

function StubPane({ view }: StubPaneProps) {
  const { t } = useI18n();
  const { dashboard } = useWorkspace();

  const meta: Record<
    Exclude<
      WorkspaceView,
      | "dashboard"
      | "changes"
      | "conflicts"
      | "branches"
      | "history"
      | "world-partition"
      | "clone"
      | "settings"
    >,
    { title: string; description: string }
  > = {
    scripts: { title: t.navScripts, description: t.stubScriptsDescription },
  };

  const current = meta[view];

  return (
    <section
      data-testid={`stub-view-${view}`}
      className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 space-y-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-lg font-semibold">{current.title}</h2>
        <span className="rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-xs font-medium text-[var(--gq-accent-text)]">
          {t.stubComingSoonBadge}
        </span>
      </div>
      <p className="text-sm text-[var(--gq-text-muted)]">{current.description}</p>
      {dashboard && (
        <p className="text-xs font-mono text-[var(--gq-text-subtle)]">
          {dashboard.projectName} · {dashboard.branch.head ?? t.branchDetached}
        </p>
      )}
    </section>
  );
}

export interface SharedViewRouterProps {
  view: WorkspaceView;
}

/**
 * Renders the active view component identically across both Classic and Modern layouts.
 */
export function SharedViewRouter({ view }: SharedViewRouterProps) {
  const { t } = useI18n();
  const { activeProjectId } = useWorkspace();
  const projectKey = activeProjectId ?? "none";

  switch (view) {
    case "dashboard":
      return <DashboardView />;
    case "changes":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.changesLoading} />}>
          <LazyChangesCommitView key={`changes-${projectKey}`} />
        </Suspense>
      );
    case "conflicts":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.conflictsLoading} />}>
          <LazyConflictReviewView key={`conflicts-${projectKey}`} />
        </Suspense>
      );
    case "branches":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.branchesLoading} />}>
          <LazyBranchesView key={`branches-${projectKey}`} />
        </Suspense>
      );
    case "history":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.historyLoading} />}>
          <LazyHistoryReviewView key={`history-${projectKey}`} />
        </Suspense>
      );
    case "world-partition":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.wpLoading} />}>
          <LazyWorldPartitionView key={`wp-${projectKey}`} />
        </Suspense>
      );
    case "clone":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.loadingMetadata} />}>
          <LazyCloneWizardView />
        </Suspense>
      );
    case "settings":
      return (
        <Suspense fallback={<ViewLoadingFallback label={t.loadingMetadata} />}>
          <LazySettingsView />
        </Suspense>
      );
    default:
      return <StubPane view={view} />;
  }
}
