import { useMemo } from "react";
import type {
  AppError,
  FileDiffResponse,
  FileDiffScope,
  LfsLockItem,
  WorldPartitionLabelItem,
} from "../bindings";
import { useI18n } from "../i18n";
import { deriveUePackagePath, parseUnifiedDiff } from "../lib/fileTree";

export interface InlineDiffViewerProps {
  filePath: string | null;
  statusLabel?: string | null;
  isBinaryAsset?: boolean;
  diff: FileDiffResponse | null;
  loading: boolean;
  error?: AppError | null;
  onRetry?: () => void;
  scope?: FileDiffScope;
  onScopeChange?: (scope: FileDiffScope) => void;
  showScopeControls?: boolean;
  onLaunchDiff?: () => void;
  launchingDiff?: boolean;
  launchFeedback?: string | null;
  lfsLock?: LfsLockItem | null;
  wpLabel?: WorldPartitionLabelItem | null;
  pluginConnected?: boolean;
}

export function InlineDiffViewer({
  filePath,
  statusLabel,
  isBinaryAsset = false,
  diff,
  loading,
  error = null,
  onRetry,
  scope = "HEAD",
  onScopeChange,
  showScopeControls = true,
  onLaunchDiff,
  launchingDiff = false,
  launchFeedback,
  lfsLock,
  wpLabel,
  pluginConnected = false,
}: InlineDiffViewerProps) {
  const { t } = useI18n();

  const parsedLines = useMemo(() => parseUnifiedDiff(diff?.patch ?? ""), [diff?.patch]);
  const isUnrealAsset = isBinaryAsset || diff?.diffTool.kind === "UNREAL_ASSET";
  const packagePath = useMemo(
    () => wpLabel?.packagePath ?? (filePath ? deriveUePackagePath(filePath) : null),
    [filePath, wpLabel?.packagePath],
  );

  if (!filePath) {
    return (
      <div
        data-testid="inline-diff-empty-selection"
        className="flex flex-1 items-center justify-center rounded-xl border border-dashed border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-center text-xs text-[var(--gq-text-muted)]"
      >
        {t.changesDiffSelectFilePrompt}
      </div>
    );
  }

  return (
    <section
      data-testid="inline-diff-viewer"
      className="flex flex-1 min-h-0 flex-col rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] overflow-hidden"
    >
      {/* Diff Header */}
      <div className="shrink-0 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2">
        <div className="min-w-0 flex items-center gap-2">
          <span
            data-testid="inline-diff-filepath"
            className="font-mono text-xs font-semibold text-[var(--gq-text)] truncate"
            title={filePath}
          >
            {filePath}
          </span>
          {statusLabel && (
            <span className="shrink-0 rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]">
              {statusLabel}
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {showScopeControls && !isUnrealAsset && onScopeChange && (
            <div
              role="group"
              aria-label={t.changesDiffScopeAria}
              className="inline-flex rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] p-0.5 text-[11px]"
            >
              {(
                [
                  { id: "HEAD" as const, label: t.changesDiffScopeHead },
                  { id: "STAGED" as const, label: t.changesDiffScopeStaged },
                  { id: "UNSTAGED" as const, label: t.changesDiffScopeUnstaged },
                ] as const
              ).map((option) => (
                <button
                  key={option.id}
                  type="button"
                  aria-pressed={scope === option.id}
                  onClick={() => onScopeChange(option.id)}
                  className={
                    scope === option.id
                      ? "rounded px-2 py-0.5 font-semibold bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded px-2 py-0.5 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {option.label}
                </button>
              ))}
            </div>
          )}

          {onLaunchDiff && (
            <button
              type="button"
              data-testid={isUnrealAsset ? "uasset-open-diff-btn" : "external-diff-btn"}
              disabled={launchingDiff}
              onClick={onLaunchDiff}
              className={
                isUnrealAsset
                  ? "rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-60 px-2.5 py-1 text-xs font-medium text-white transition-colors cursor-pointer"
                  : "rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-60 px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
              }
            >
              {launchingDiff
                ? t.changesDiffOpening
                : isUnrealAsset
                  ? t.changesUassetOpenDiff
                  : t.changesDiffOpenExternal}
            </button>
          )}
        </div>
      </div>

      {/* Feedback Banner (after external/Unreal diff launch) */}
      {launchFeedback && (
        <div
          data-testid="diff-launch-feedback"
          className="shrink-0 border-b border-[var(--gq-border)] bg-[var(--gq-accent-soft)] px-3 py-1.5 text-xs text-[var(--gq-accent-text)]"
        >
          {launchFeedback}
        </div>
      )}

      {/* Body */}
      <div className="flex-1 min-h-0 overflow-auto">
        {loading ? (
          <div className="p-5 text-xs text-[var(--gq-text-muted)]">{t.changesDiffLoading}</div>
        ) : error ? (
          <div
            role="alert"
            data-testid="inline-diff-error"
            className="m-4 rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] p-4 space-y-2 text-xs"
          >
            <p className="font-semibold text-[var(--gq-danger)]">{t.changesDiffErrorTitle}</p>
            <p className="font-medium text-[var(--gq-text)]">{error.title}</p>
            <p className="text-[var(--gq-text-muted)]">{error.message}</p>
            {onRetry && (
              <button
                type="button"
                data-testid="inline-diff-retry-btn"
                onClick={onRetry}
                className="rounded-md border border-rose-500/40 bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.changesDiffRetry}
              </button>
            )}
          </div>
        ) : isUnrealAsset ? (
          <div data-testid="uasset-metadata-card" className="p-4 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1">
                <span className="inline-flex rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-[11px] font-semibold text-[var(--gq-accent-text)]">
                  {t.changesUassetTitle}
                </span>
                <p className="font-mono text-xs text-[var(--gq-text)] break-all">{filePath}</p>
              </div>
              {onLaunchDiff && (
                <button
                  type="button"
                  disabled={launchingDiff}
                  onClick={onLaunchDiff}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-60 px-3.5 py-2 text-xs font-semibold text-white transition-colors cursor-pointer"
                >
                  {launchingDiff ? t.changesDiffOpening : t.changesUassetOpenDiff}
                </button>
              )}
            </div>

            <dl className="grid grid-cols-1 sm:grid-cols-2 gap-3 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 text-xs">
              {packagePath && (
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.changesUassetPackagePath}</dt>
                  <dd className="font-mono text-[var(--gq-text)] break-all">{packagePath}</dd>
                </div>
              )}

              <div>
                <dt className="text-[var(--gq-text-subtle)]">{t.changesUassetDiffMode}</dt>
                <dd className="font-medium text-[var(--gq-text)]">
                  {pluginConnected && diff?.diffTool.supportsLiveEditorDiff !== false
                    ? t.changesUassetDiffModeLive
                    : t.changesUassetDiffModeProxy}
                </dd>
              </div>

              {wpLabel?.actorLabel && (
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.changesUassetActorLabel}</dt>
                  <dd className="font-semibold text-[var(--gq-accent-text)]">
                    {wpLabel.actorLabel}
                  </dd>
                </div>
              )}

              {wpLabel?.assetClass && (
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.changesUassetAssetClass}</dt>
                  <dd className="font-mono text-[var(--gq-text)]">{wpLabel.assetClass}</dd>
                </div>
              )}

              {wpLabel?.outerMap && (
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.changesUassetOuterMap}</dt>
                  <dd className="font-mono text-[var(--gq-text)]">{wpLabel.outerMap}</dd>
                </div>
              )}

              {lfsLock && (
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.dashboardLfsLocksTitle}</dt>
                  <dd className="font-medium text-[var(--gq-warning)]">
                    {lfsLock.isMine
                      ? t.changesLfsLockedByYou
                      : t.changesLfsLockedByOther.replace(
                          "{owner}",
                          lfsLock.owner ?? t.changesLfsUnknownOwner,
                        )}
                  </dd>
                </div>
              )}
            </dl>

            {diff?.diffTool.warning && (
              <p className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-2 text-xs text-[var(--gq-warning)]">
                {diff.diffTool.warning}
              </p>
            )}
          </div>
        ) : diff?.isBinary ? (
          <div data-testid="binary-file-notice" className="p-5 space-y-2 text-xs">
            <p className="font-semibold text-[var(--gq-text)]">{t.changesBinaryFileTitle}</p>
            <p className="text-[var(--gq-text-muted)]">{t.changesBinaryFileDescription}</p>
          </div>
        ) : parsedLines.length === 0 ? (
          <div className="p-5 text-xs text-[var(--gq-text-muted)]">{t.changesDiffEmpty}</div>
        ) : (
          <div data-testid="inline-text-diff" className="font-mono text-[11px] leading-5">
            {diff?.truncated && (
              <div className="border-b border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-1.5 font-sans text-xs text-[var(--gq-warning)]">
                {t.changesDiffTruncated}
              </div>
            )}
            <table className="w-full border-collapse">
              <tbody>
                {parsedLines.map((row, idx) => {
                  const rowClass =
                    row.kind === "add"
                      ? "bg-emerald-500/12 text-emerald-900 dark:text-emerald-200"
                      : row.kind === "del"
                        ? "bg-rose-500/12 text-rose-900 dark:text-rose-200"
                        : row.kind === "hunk"
                          ? "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] font-semibold"
                          : row.kind === "meta"
                            ? "bg-[var(--gq-surface-elevated)] text-[var(--gq-text-subtle)]"
                            : "text-[var(--gq-text)]";

                  return (
                    <tr key={`${idx}-${row.oldLine ?? ""}-${row.newLine ?? ""}`} className={rowClass}>
                      <td className="w-10 select-none border-r border-[var(--gq-border)]/60 px-2 text-right text-[10px] text-[var(--gq-text-subtle)] tabular-nums">
                        {row.oldLine ?? ""}
                      </td>
                      <td className="w-10 select-none border-r border-[var(--gq-border)]/60 px-2 text-right text-[10px] text-[var(--gq-text-subtle)] tabular-nums">
                        {row.newLine ?? ""}
                      </td>
                      <td className="whitespace-pre-wrap break-all px-2.5">{row.text}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </section>
  );
}
