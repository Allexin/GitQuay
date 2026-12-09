import { useState } from "react";
import type { ErrorCategory, RecoveryAction } from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { useWorkspace, type StructuredErrorEntry } from "../store/workspaceStore";

function getCategoryLabel(category: ErrorCategory, t: Messages): string {
  switch (category) {
    case "GIT_REPO_OWNERSHIP":
      return t.errorCatGitRepoOwnership;
    case "GIT_AUTH_SSH":
      return t.errorCatGitAuthSsh;
    case "GIT_AUTH_HTTPS":
      return t.errorCatGitAuthHttps;
    case "GIT_PUSH_REJECTED":
      return t.errorCatGitPushRejected;
    case "GIT_COMMAND_FAILED":
      return t.errorCatGitCommandFailed;
    case "FS_FILE_LOCKED":
      return t.errorCatFsFileLocked;
    case "EDITOR_RUNNING":
      return t.errorCatEditorRunning;
    case "TRANSACTION_FAILED":
      return t.errorCatTransactionFailed;
    case "NETWORK":
      return t.errorCatNetwork;
    case "IO":
      return t.errorCatIo;
    case "KEYRING":
      return t.errorCatKeyring;
    case "PLATFORM":
      return t.errorCatPlatform;
    case "CANCELLED":
      return t.errorCatCancelled;
    case "INVALID_INPUT":
      return t.errorCatInvalidInput;
    case "INTERNAL":
      return t.errorCatInternal;
  }
}

function getRecoveryActionLabel(action: RecoveryAction, t: Messages): string {
  switch (action.kind) {
    case "RETRY":
      return t.recoveryRetry;
    case "TRUST_REPOSITORY":
      return t.recoveryTrustRepo;
    case "OPEN_SSH_KEY_MANAGER":
      return t.recoveryOpenSshKeyManager;
    case "COPY_SSH_PUBLIC_KEY":
      return t.recoveryCopySshPublicKey;
    case "OPEN_URL":
      return action.label;
    case "UPDATE_FROM_SERVER":
      return t.recoveryUpdateFromServer;
    case "FOCUS_EDITOR":
      return action.processName
        ? `${t.recoveryFocusEditor} (${action.processName})`
        : t.recoveryFocusEditor;
    case "ROLLBACK_TRANSACTION":
      return t.recoveryRollbackTransaction;
    case "COPY_DIAGNOSTIC_BUNDLE":
      return t.recoveryCopyDiagnostics;
    case "OPEN_SETTINGS":
      return t.recoveryOpenSettings;
  }
}

function isPrimaryRecoveryAction(action: RecoveryAction): boolean {
  return (
    action.kind === "TRUST_REPOSITORY" ||
    action.kind === "UPDATE_FROM_SERVER" ||
    action.kind === "ROLLBACK_TRANSACTION" ||
    action.kind === "FOCUS_EDITOR" ||
    action.kind === "RETRY"
  );
}

export interface StructuredErrorCardProps {
  entry: StructuredErrorEntry;
  onDismiss?: () => void;
  onActionTriggered?: (action: RecoveryAction) => void;
}

export function StructuredErrorCard({
  entry,
  onDismiss,
  onActionTriggered,
}: StructuredErrorCardProps) {
  const { t } = useI18n();
  const { dismissError, executeRecoveryAction } = useWorkspace();
  const [expanded, setExpanded] = useState(false);

  const { error, isFallback } = entry;
  const title = isFallback ? t.ipcErrorTitle : error.title;
  const message = isFallback ? t.ipcErrorMessage : error.message;
  const tech = error.technical;
  const hasTechnicalDetails = Boolean(
    tech.command ||
      tech.exitCode !== null ||
      tech.filePath ||
      tech.lockingProcess ||
      (tech.lockingProcesses && tech.lockingProcesses.length > 0) ||
      tech.stdoutTail ||
      tech.stderrTail,
  );

  return (
    <div
      role="alert"
      data-testid="structured-error-banner"
      className="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-sm shadow-sm space-y-2.5"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="space-y-1 min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center rounded-md bg-rose-500/20 px-2 py-0.5 text-xs font-semibold text-rose-700 dark:text-rose-200">
              {getCategoryLabel(error.category, t)}
            </span>
            <span className="rounded bg-[var(--gq-surface)]/80 border border-[var(--gq-border)] px-1.5 py-0.5 text-[11px] font-mono text-[var(--gq-text-muted)]">
              {t.errorStageLabel}: {error.stage}
            </span>
          </div>
          <p className="font-semibold text-[var(--gq-text)]">{title}</p>
          <p className="text-xs text-[var(--gq-text-muted)] break-words">{message}</p>
          {tech.lockingProcess && (
            <p className="text-xs font-mono text-amber-700 dark:text-amber-300">
              {t.errorLockingProcessLabel}: {tech.lockingProcess}
            </p>
          )}
        </div>

        <button
          type="button"
          onClick={() => (onDismiss ? onDismiss() : dismissError(entry.id))}
          aria-label={t.errorDismiss}
          className="shrink-0 rounded-md px-2 py-1 text-xs text-[var(--gq-text-muted)] hover:bg-[var(--gq-surface)] hover:text-[var(--gq-text)] transition-colors cursor-pointer"
        >
          {t.errorDismiss}
        </button>
      </div>

      {/* Recovery Actions + Technical Details Toggle */}
      <div className="flex flex-wrap items-center gap-2 pt-0.5">
        {error.recoveryActions.map((action, idx) => (
          <button
            key={`${action.kind}-${idx}`}
            type="button"
            onClick={() => {
              onActionTriggered?.(action);
              void executeRecoveryAction(action, entry);
            }}
            className={
              isPrimaryRecoveryAction(action)
                ? "rounded-md bg-rose-600 hover:bg-rose-700 px-3 py-1.5 text-xs font-medium text-white transition-colors cursor-pointer"
                : "rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
            }
          >
            {getRecoveryActionLabel(action, t)}
          </button>
        ))}

        {hasTechnicalDetails && (
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded((prev) => !prev)}
            className="ml-auto rounded-md px-2 py-1 text-xs font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface)] transition-colors cursor-pointer"
          >
            {expanded ? t.errorTechnicalHide : t.errorTechnicalShow}
          </button>
        )}
      </div>

      {expanded && hasTechnicalDetails && (
        <div
          data-testid="structured-error-technical"
          className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-3 text-xs font-mono space-y-2 overflow-x-auto"
        >
          {tech.command && (
            <div>
              <span className="text-[var(--gq-text-subtle)]">{t.errorCommandLabel}: </span>
              <span className="text-[var(--gq-text)] break-all">{tech.command}</span>
            </div>
          )}
          {tech.exitCode !== null && (
            <div>
              <span className="text-[var(--gq-text-subtle)]">{t.errorExitCodeLabel}: </span>
              <span className="text-[var(--gq-text)]">{tech.exitCode}</span>
            </div>
          )}
          {tech.filePath && (
            <div>
              <span className="text-[var(--gq-text-subtle)]">{t.errorFilePathLabel}: </span>
              <span className="text-[var(--gq-text)] break-all">{tech.filePath}</span>
            </div>
          )}
          {tech.lockingProcesses && tech.lockingProcesses.length > 0 && (
            <div>
              <div className="text-[var(--gq-text-subtle)] mb-1">
                {t.errorLockingProcessLabel}:
              </div>
              <ul className="list-disc pl-5 space-y-0.5 text-[var(--gq-text)]">
                {tech.lockingProcesses.map((proc) => (
                  <li key={`${proc.pid}-${proc.name}`}>
                    {proc.name} (PID {proc.pid}, {proc.appType})
                  </li>
                ))}
              </ul>
            </div>
          )}
          {tech.stdoutTail && (
            <div>
              <div className="text-[var(--gq-text-subtle)] mb-1">{t.errorStdoutLabel}:</div>
              <pre className="whitespace-pre-wrap break-words rounded bg-[var(--gq-surface-elevated)] p-2 text-[11px] text-[var(--gq-text)]">
                {tech.stdoutTail}
              </pre>
            </div>
          )}
          {tech.stderrTail && (
            <div>
              <div className="text-[var(--gq-text-subtle)] mb-1">{t.errorStderrLabel}:</div>
              <pre className="whitespace-pre-wrap break-words rounded bg-[var(--gq-surface-elevated)] p-2 text-[11px] text-rose-700 dark:text-rose-300">
                {tech.stderrTail}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function StructuredErrorBannerList() {
  const { errors } = useWorkspace();
  if (errors.length === 0) {
    return null;
  }

  return (
    <div className="space-y-2" data-testid="structured-error-list">
      {errors.map((entry) => (
        <StructuredErrorCard key={entry.id} entry={entry} />
      ))}
    </div>
  );
}
