import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { commands, events, type ExitGuardStatus, type MutationOperation } from "../bindings";
import { useI18n } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";

function formatOperationLabel(operation: MutationOperation): string {
  switch (operation) {
    case "pull":
      return "Update from Server";
    case "integrate":
      return "Integrate";
    case "commit":
      return "Commit";
    case "push":
      return "Push";
    case "switch_branch":
      return "Switch Branch";
    case "create_branch":
      return "Create Branch";
    case "delete_branch":
      return "Delete Branch";
    case "update_favorites":
      return "Update Favorites";
    case "transaction":
      return "Transaction";
    case "reset":
      return "Reset";
    case "revert":
      return "Revert";
    case "lfs_lock":
      return "LFS Lock";
    case "build":
      return "Build";
    case "script":
      return "Script";
  }
}

export function ExitGuardDialog() {
  const { t } = useI18n();
  const { projects, pushError } = useWorkspace();
  const [guardStatus, setGuardStatus] = useState<ExitGuardStatus | null>(null);
  const [quitting, setQuitting] = useState(false);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    let unlisten: (() => void) | null = null;

    void events.exitGuardTriggeredEvent
      .listen((event) => {
        if (!active) return;
        setGuardStatus(event.payload.status);
        setQuitting(false);
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {});

    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
    };
  }, []);

  const handleKeepRunning = useCallback(() => {
    if (quitting) return;
    setGuardStatus(null);
  }, [quitting]);

  useEffect(() => {
    if (!guardStatus) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !quitting) {
        event.stopImmediatePropagation();
        setGuardStatus(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [guardStatus, quitting]);

  const handleQuitAnyway = async () => {
    if (quitting) return;
    setQuitting(true);
    try {
      if (isTauri()) {
        const res = await commands.requestAppExit(true);
        if (res.status === "error") {
          const normalized = normalizeIpcError(res.error, "shell.exit", "request_app_exit");
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
          setQuitting(false);
          return;
        }
      }
      setGuardStatus(null);
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "shell.exit", "request_app_exit");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      setQuitting(false);
    }
  };

  if (!guardStatus) {
    return null;
  }

  return (
    <div
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="exit-guard-dialog-title"
      data-testid="exit-guard-dialog"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
    >
      <div className="w-full max-w-lg rounded-2xl border border-amber-500/50 bg-[var(--gq-surface)] p-6 shadow-2xl space-y-4">
        <div className="space-y-1.5">
          <h2 id="exit-guard-dialog-title" className="text-base font-semibold text-[var(--gq-text)]">
            {t.exitGuardTitle}
          </h2>
          <p className="text-xs text-[var(--gq-text-muted)]">{t.exitGuardDescription}</p>
        </div>

        {guardStatus.activeMutations.length > 0 && (
          <div className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3.5 space-y-2">
            <p className="text-[11px] font-semibold uppercase tracking-wide text-[var(--gq-text-subtle)]">
              {t.exitGuardActiveMutationsTitle}
            </p>
            <ul data-testid="exit-guard-mutations-list" className="space-y-1.5 text-xs">
              {guardStatus.activeMutations.map((item) => {
                const project = projects.find((p) => p.id === item.projectId);
                return (
                  <li
                    key={`${item.projectId}-${item.operation}`}
                    className="flex items-center justify-between gap-2 font-mono"
                  >
                    <span className="font-semibold text-[var(--gq-text)]">
                      {project?.name ?? item.projectId}
                    </span>
                    <span className="rounded-full bg-[var(--gq-warning-soft)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--gq-warning)]">
                      {formatOperationLabel(item.operation)}
                    </span>
                  </li>
                );
              })}
            </ul>
          </div>
        )}

        {guardStatus.activeClones > 0 && (
          <p
            data-testid="exit-guard-clones-summary"
            className="rounded-lg border border-amber-500/30 bg-[var(--gq-warning-soft)] px-3 py-2 text-xs text-[var(--gq-warning)]"
          >
            {t.exitGuardActiveClonesSummary.replace("{count}", String(guardStatus.activeClones))}
          </p>
        )}

        <div className="flex flex-wrap items-center justify-end gap-2 pt-2 border-t border-[var(--gq-border)]">
          <button
            type="button"
            data-testid="exit-guard-keep-running"
            disabled={quitting}
            onClick={handleKeepRunning}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
          >
            {t.exitGuardKeepRunningBtn}
          </button>
          <button
            type="button"
            data-testid="exit-guard-quit-anyway"
            disabled={quitting}
            onClick={() => void handleQuitAnyway()}
            className="rounded-lg border border-rose-500/50 bg-rose-500/10 hover:bg-rose-500/20 disabled:opacity-50 px-4 py-2 text-xs font-medium text-rose-700 dark:text-rose-200 cursor-pointer"
          >
            {quitting ? t.exitGuardQuittingBtn : t.exitGuardQuitAnywayBtn}
          </button>
        </div>
      </div>
    </div>
  );
}
