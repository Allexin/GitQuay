import { useEffect } from "react";
import type { ProjectEntry } from "../bindings";
import { useI18n } from "../i18n";

export interface RemoveProjectConfirmDialogProps {
  project: ProjectEntry | null;
  busy?: boolean;
  onCancel: () => void;
  onConfirm: (project: ProjectEntry) => void;
}

export function RemoveProjectConfirmDialog({
  project,
  busy = false,
  onCancel,
  onConfirm,
}: RemoveProjectConfirmDialogProps) {
  const { t } = useI18n();

  useEffect(() => {
    if (!project) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) {
        event.stopImmediatePropagation();
        onCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [project, busy, onCancel]);

  if (!project) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="remove-project-confirm-title"
      data-testid="remove-project-confirm-dialog"
      className="fixed inset-0 z-[70] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
    >
      <div className="w-full max-w-md rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl overflow-hidden text-xs">
        <div className="border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-4 py-2.5">
          <h3 id="remove-project-confirm-title" className="text-sm font-semibold text-[var(--gq-text)]">
            {t.projectRemoveConfirmTitle}
          </h3>
        </div>
        <div className="p-4 space-y-2.5">
          <p className="text-[var(--gq-text)]">
            {t.projectRemoveConfirmDescription.replace("{name}", project.name)}
          </p>
          <p className="font-mono text-[11px] text-[var(--gq-text-subtle)] break-all rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5">
            {project.path}
          </p>
          <p className="rounded-md border border-emerald-500/30 bg-[var(--gq-success-soft)] px-2.5 py-1.5 text-[11px] text-[var(--gq-success)]">
            {t.projectRemoveConfirmDiskSafeNote}
          </p>
        </div>
        <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-4 py-2.5">
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 font-medium cursor-pointer"
          >
            {t.dashboardCancel}
          </button>
          <button
            type="button"
            data-testid="remove-project-confirm-submit-btn"
            disabled={busy}
            onClick={() => onConfirm(project)}
            className="rounded-md bg-rose-600 hover:bg-rose-700 disabled:opacity-50 px-3.5 py-1.5 font-semibold text-white cursor-pointer"
          >
            {busy ? t.projectRemoveBusy : t.projectRemoveConfirmAction}
          </button>
        </div>
      </div>
    </div>
  );
}
