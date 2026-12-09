import { useI18n } from "../i18n";
import { useWorkspace, type WorkspaceView } from "../store/workspaceStore";
import { DashboardView } from "./DashboardView";
import { SettingsView } from "./SettingsView";

interface StubPaneProps {
  view: Exclude<WorkspaceView, "dashboard" | "settings">;
}

function StubPane({ view }: StubPaneProps) {
  const { t } = useI18n();
  const { dashboard } = useWorkspace();

  const meta: Record<
    Exclude<WorkspaceView, "dashboard" | "settings">,
    { title: string; description: string }
  > = {
    changes: { title: t.navChanges, description: t.stubChangesDescription },
    branches: { title: t.navBranches, description: t.stubBranchesDescription },
    history: { title: t.navHistory, description: t.stubHistoryDescription },
    "world-partition": {
      title: t.navWorldPartition,
      description: t.stubWorldPartitionDescription,
    },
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
  switch (view) {
    case "dashboard":
      return <DashboardView />;
    case "settings":
      return <SettingsView />;
    default:
      return <StubPane view={view} />;
  }
}
