import { useI18n } from "../i18n";
import { useWorkspace } from "../store/workspaceStore";

export function WelcomeEmptyWorkspace() {
  const { t } = useI18n();
  const { isDesktopRuntime, isDemoMode, addingExistingProject, addExistingProject, setActiveView } =
    useWorkspace();

  return (
    <main
      data-testid="welcome-empty-workspace"
      className="flex-1 min-h-0 flex items-center justify-center p-4 overflow-y-auto"
    >
      <section className="w-full max-w-md rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 shadow-lg text-center space-y-4">
        <div className="mx-auto h-11 w-11 rounded-xl bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/30 flex items-center justify-center text-base font-bold text-[var(--gq-accent-text)]">
          GQ
        </div>

        <div className="space-y-1.5">
          <h1 className="text-lg font-semibold tracking-tight text-[var(--gq-text)]">
            {t.welcomeTitle}
          </h1>
          <p className="text-xs leading-relaxed text-[var(--gq-text-muted)]">
            {t.welcomeDescription}
          </p>
        </div>

        <div className="flex flex-col sm:flex-row items-stretch sm:items-center justify-center gap-2 pt-1">
          <button
            type="button"
            data-testid="welcome-add-existing-btn"
            disabled={addingExistingProject}
            onClick={() => void addExistingProject()}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-60 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 transition-colors cursor-pointer"
          >
            {addingExistingProject ? t.welcomePickingFolder : t.welcomeAddExistingBtn}
          </button>
          <button
            type="button"
            data-testid="welcome-clone-repo-btn"
            onClick={() => setActiveView("clone")}
            className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
          >
            {t.welcomeCloneRepoBtn}
          </button>
        </div>

        {!isDesktopRuntime && !isDemoMode && (
          <p
            data-testid="welcome-desktop-picker-note"
            className="text-[11px] text-[var(--gq-text-subtle)]"
          >
            {t.welcomeDesktopPickerNote}
          </p>
        )}
      </section>
    </main>
  );
}
