import type { OperationStatus } from "../bindings";
import {
  localizeOperationMessage,
  localizeOperationPhase,
  localizeOperationTitle,
  useI18n,
  type Messages,
} from "../i18n";
import { useWorkspace } from "../store/workspaceStore";

function statusLabel(status: OperationStatus, t: Messages): string {
  switch (status) {
    case "RUNNING":
      return t.drawerRunning;
    case "COMPLETED":
      return t.drawerCompleted;
    case "CANCELLED":
      return t.drawerCancelled;
    case "FAILED":
      return t.drawerFailed;
  }
}

function statusBadgeClass(status: OperationStatus): string {
  switch (status) {
    case "RUNNING":
      return "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]";
    case "COMPLETED":
      return "bg-[var(--gq-success-soft)] text-[var(--gq-success)]";
    case "CANCELLED":
      return "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]";
    case "FAILED":
      return "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]";
  }
}

export interface OperationDrawerProps {
  titleOverride?: string;
}

export function OperationDrawer({ titleOverride }: OperationDrawerProps = {}) {
  const { t } = useI18n();
  const {
    appInfo,
    updateCheck,
    openSettingsTab,
    operations,
    logs,
    drawerOpen,
    toggleDrawer,
    stopOperation,
    clearFinishedOperations,
    copyDiagnosticBundle,
    diagnosticBundleCopied,
  } = useWorkspace();

  const currentVersion = appInfo?.version ?? updateCheck?.currentVersion ?? null;
  const latestVersion = updateCheck?.updateAvailable ? (updateCheck.version ?? null) : null;

  const activeOp = operations.find((op) => op.status === "RUNNING") ?? null;
  const latestOp = activeOp ?? operations[0] ?? null;
  const hasFinished = operations.some((op) => op.status !== "RUNNING");

  const activeTitle = activeOp ? localizeOperationTitle(activeOp, t) : null;
  const activePhase = activeOp ? localizeOperationPhase(activeOp, t) : null;
  const latestTitle = latestOp ? localizeOperationTitle(latestOp, t) : null;

  const headerStatusText = activeOp
    ? `${activeTitle}${activePhase ? ` · ${activePhase}` : ""}${
        activeOp.percent !== null ? ` (${activeOp.percent}%)` : ""
      }`
    : latestOp
      ? `${latestTitle} · ${statusLabel(latestOp.status, t)}`
      : t.drawerIdle;

  return (
    <section
      aria-label={titleOverride ?? t.drawerTitle}
      data-testid="operation-drawer"
      className="shrink-0 border-t border-[var(--gq-border)] bg-[var(--gq-surface)] text-[var(--gq-text)]"
    >
      {/* Always-visible compact status bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <button
            type="button"
            onClick={toggleDrawer}
            aria-expanded={drawerOpen}
            aria-label={drawerOpen ? t.drawerCollapse : t.drawerExpand}
            className="inline-flex items-center gap-1.5 rounded px-1.5 py-0.5 text-xs font-semibold hover:bg-[var(--gq-surface-subtle)] transition-colors cursor-pointer shrink-0"
          >
            <span aria-hidden="true" className="text-[10px] text-[var(--gq-text-muted)]">
              {drawerOpen ? "▼" : "▲"}
            </span>
            <span>{titleOverride ?? t.drawerTitle}</span>
            {operations.length > 0 && (
              <span className="rounded-full bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 text-[10px] font-mono tabular-nums text-[var(--gq-text-muted)]">
                {operations.length}
              </span>
            )}
          </button>

          <div className="flex items-center gap-2 min-w-0 flex-1">
            <span
              className={`h-1.5 w-1.5 rounded-full shrink-0 ${
                activeOp
                  ? "bg-[var(--gq-accent)] animate-pulse"
                  : latestOp?.status === "FAILED"
                    ? "bg-[var(--gq-danger)]"
                    : "bg-[var(--gq-success)]"
              }`}
            />
            <span className="text-xs text-[var(--gq-text-muted)] truncate">{headerStatusText}</span>

            {activeOp && activeOp.percent !== null && (
              <div
                role="progressbar"
                aria-label={activeTitle ?? activeOp.title}
                aria-valuenow={activeOp.percent}
                aria-valuemin={0}
                aria-valuemax={100}
                className="hidden sm:block w-28 h-1.5 rounded-full bg-[var(--gq-surface-subtle)] overflow-hidden shrink-0"
              >
                <div
                  className="h-full rounded-full bg-[var(--gq-accent)] transition-all"
                  style={{ width: `${Math.min(100, Math.max(0, activeOp.percent))}%` }}
                />
              </div>
            )}
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {activeOp && activeOp.cancellable && (
            <button
              type="button"
              disabled={activeOp.stopping}
              onClick={() => void stopOperation(activeOp.id)}
              className="rounded bg-rose-600 hover:bg-rose-700 disabled:opacity-60 px-2 py-0.5 text-[11px] font-medium text-white transition-colors cursor-pointer"
            >
              {activeOp.stopping ? t.drawerStopping : t.drawerStop}
            </button>
          )}

          {currentVersion && (
            <button
              type="button"
              data-testid="status-bar-version-indicator"
              onClick={() => openSettingsTab("updates")}
              title={
                latestVersion
                  ? t.statusBarUpdateTooltip.replace("{version}", latestVersion)
                  : t.statusBarVersionTooltip.replace("{version}", currentVersion)
              }
              className={
                latestVersion
                  ? "inline-flex items-center gap-1.5 rounded-full border border-emerald-500/45 bg-emerald-500/10 hover:bg-emerald-500/20 hover:border-emerald-400/70 px-2.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer shrink-0"
                  : "inline-flex items-center gap-1 rounded-full px-2 py-0.5 font-mono text-[11px] text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-subtle)] transition-colors cursor-pointer shrink-0"
              }
            >
              {latestVersion ? (
                <>
                  <span
                    className="h-1.5 w-1.5 rounded-full bg-emerald-500 dark:bg-emerald-400 shrink-0"
                    aria-hidden="true"
                  />
                  <span className="text-[var(--gq-text)] font-medium">
                    {t.statusBarUpdatePrefix}:
                  </span>
                  <span className="font-mono text-rose-600 dark:text-rose-300">
                    v{currentVersion}
                  </span>
                  <span aria-hidden="true" className="text-[var(--gq-text-muted)]">
                    →
                  </span>
                  <span className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                    v{latestVersion}
                  </span>
                </>
              ) : (
                <span>v{currentVersion}</span>
              )}
            </button>
          )}
        </div>
      </div>

      {/* Expandable detail body */}
      {drawerOpen && (
        <div
          data-testid="operation-drawer-body"
          className="border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-4 py-3 grid grid-cols-1 lg:grid-cols-12 gap-4 max-h-64 overflow-y-auto"
        >
          {/* Active & recent operations */}
          <div className="lg:col-span-5 space-y-2">
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.drawerTitle}
              </h4>
              {hasFinished && (
                <button
                  type="button"
                  onClick={clearFinishedOperations}
                  className="text-[11px] text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                >
                  {t.drawerClearCompleted}
                </button>
              )}
            </div>

            {operations.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-subtle)] py-2">{t.drawerNoOperations}</p>
            ) : (
              <ul className="space-y-2">
                {operations.map((op) => {
                  const opTitle = localizeOperationTitle(op, t);
                  const opPhase = localizeOperationPhase(op, t);
                  const opMessage = localizeOperationMessage(op, t);
                  return (
                    <li
                      key={op.id}
                      className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-2.5 space-y-1.5"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div className="min-w-0">
                          <p className="text-xs font-medium truncate">{opTitle}</p>
                          <p className="text-[11px] font-mono text-[var(--gq-text-subtle)] truncate">
                            {op.stage}
                            {opPhase ? ` · ${opPhase}` : ""}
                          </p>
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0">
                          <span
                            className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${statusBadgeClass(op.status)}`}
                          >
                            {statusLabel(op.status, t)}
                          </span>
                          {op.status === "RUNNING" && op.cancellable && (
                            <button
                              type="button"
                              disabled={op.stopping}
                              onClick={() => void stopOperation(op.id)}
                              aria-label={`${t.drawerStop} ${opTitle}`}
                              className="rounded bg-rose-600 hover:bg-rose-700 disabled:opacity-60 px-2 py-0.5 text-[11px] font-medium text-white cursor-pointer"
                            >
                              {op.stopping ? t.drawerStopping : t.drawerStop}
                            </button>
                          )}
                        </div>
                      </div>

                      {op.percent !== null && (
                        <div className="flex items-center gap-2">
                          <div className="flex-1 h-1.5 rounded-full bg-[var(--gq-surface-subtle)] overflow-hidden">
                            <div
                              className="h-full rounded-full bg-[var(--gq-accent)] transition-all"
                              style={{ width: `${Math.min(100, Math.max(0, op.percent))}%` }}
                            />
                          </div>
                          <span className="text-[11px] font-mono tabular-nums text-[var(--gq-text-muted)]">
                            {op.percent}%
                          </span>
                        </div>
                      )}

                      {opMessage && (
                        <p className="text-xs text-[var(--gq-text-muted)] break-words">
                          {opMessage}
                        </p>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          {/* Streaming log tail (raw redacted Git & workflow diagnostics) */}
          <div className="lg:col-span-7 flex flex-col min-h-0">
            <div className="flex items-center justify-between gap-2 mb-2">
              <h4 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.drawerLogsTitle}
              </h4>
              <button
                type="button"
                data-testid="drawer-copy-diagnostics-btn"
                onClick={() => void copyDiagnosticBundle()}
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] transition-colors cursor-pointer shrink-0"
              >
                {diagnosticBundleCopied ? t.drawerCopiedDiagnostics : t.drawerCopyDiagnostics}
              </button>
            </div>
            <div
              data-testid="operation-drawer-logs"
              className="flex-1 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-2.5 font-mono text-[11px] space-y-1 overflow-y-auto max-h-44"
            >
              {logs.length === 0 ? (
                <p className="text-[var(--gq-text-subtle)]">{t.drawerNoLogs}</p>
              ) : (
                logs.map((entry) => (
                  <div
                    key={entry.id}
                    className={`break-words ${
                      entry.level === "error"
                        ? "text-rose-600 dark:text-rose-300"
                        : entry.level === "warn"
                          ? "text-amber-700 dark:text-amber-300"
                          : "text-[var(--gq-text-muted)]"
                    }`}
                  >
                    <span className="text-[var(--gq-text-subtle)] mr-2">
                      {entry.timestamp.slice(11, 19) || entry.timestamp}
                    </span>
                    <span>{entry.text}</span>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
