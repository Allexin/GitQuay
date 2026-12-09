import type { ExternalGitStateKind, TransactionOperation, TransactionState } from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { useWorkspace } from "../store/workspaceStore";

function getExternalKindLabel(kind: ExternalGitStateKind, t: Messages): string {
  switch (kind) {
    case "MERGE":
      return t.extKindMerge;
    case "REBASE":
      return t.extKindRebase;
    case "CHERRY_PICK":
      return t.extKindCherryPick;
    case "REVERT":
      return t.extKindRevert;
    case "BISECT":
      return t.extKindBisect;
    case "SEQUENCER":
      return t.extKindSequencer;
  }
}

function getTransactionOperationLabel(op: TransactionOperation, t: Messages): string {
  switch (op) {
    case "pull":
      return t.txOpPull;
    case "integrate":
      return t.txOpIntegrate;
    case "switch_branch":
      return t.txOpSwitchBranch;
  }
}

function getTransactionStateLabel(state: TransactionState, t: Messages): string {
  switch (state) {
    case "PREFLIGHT":
      return t.txStatePreflight;
    case "SNAPSHOT_CREATED":
      return t.txStateSnapshotCreated;
    case "MERGING_REMOTE":
      return t.txStateMergingRemote;
    case "MERGE_CONFLICTS":
      return t.txStateMergeConflicts;
    case "APPLYING_LOCAL":
      return t.txStateApplyingLocal;
    case "LOCAL_CONFLICTS":
      return t.txStateLocalConflicts;
    case "READY_TO_REVIEW":
      return t.txStateReadyToReview;
    case "FINALIZING":
      return t.txStateFinalizing;
    case "ROLLING_BACK":
      return t.txStateRollingBack;
    case "RECOVERY_REQUIRED":
      return t.txStateRecoveryRequired;
  }
}

export function RecoveryBanner() {
  const { t } = useI18n();
  const {
    activeView,
    setActiveView,
    dashboard,
    dashboardStale,
    recoveryBusy,
    isLiveTransaction,
    rollbackTransaction,
    resumeTransaction,
    markTransactionResolved,
    abortExternalGitState,
  } = useWorkspace();

  const recovery = dashboard?.recovery;
  if (!dashboard || !recovery || recovery.kind === "CLEAN") {
    return null;
  }

  const originProjectId = dashboard.projectId;
  const controlsDisabled = recoveryBusy || dashboardStale;

  if (recovery.kind === "TRANSACTION_RECOVERY_REQUIRED") {
    const {
      journal,
      interruptedState,
      unmergedFiles,
      canRollback,
      canResume,
      canMarkResolved,
    } = recovery;

    const isLiveReview =
      isLiveTransaction(originProjectId, journal.id) &&
      (interruptedState === "MERGE_CONFLICTS" ||
        interruptedState === "LOCAL_CONFLICTS" ||
        interruptedState === "READY_TO_REVIEW");

    if (isLiveReview) {
      // While the user is already inside the interactive Conflict & Update Review view,
      // do not display crash-recovery or duplicate banners.
      if (activeView === "conflicts") {
        return null;
      }

      return (
        <section
          role="status"
          data-testid="live-transaction-banner"
          className="rounded-xl border border-indigo-500/40 bg-indigo-500/10 px-4 py-3 text-sm shadow-sm space-y-2.5"
        >
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="inline-flex items-center rounded-md bg-indigo-500/20 px-2 py-0.5 text-xs font-semibold text-indigo-800 dark:text-indigo-200">
                {t.liveTxBannerBadge}
              </span>
              <span className="text-xs font-mono text-[var(--gq-text-muted)]">
                {getTransactionOperationLabel(journal.operation, t)} •{" "}
                {getTransactionStateLabel(interruptedState, t)}
              </span>
            </div>
            <h3 className="font-semibold text-[var(--gq-text)]">{t.liveTxBannerTitle}</h3>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.liveTxBannerDescription}</p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="live-tx-open-review-btn"
              disabled={controlsDisabled}
              onClick={() => setActiveView("conflicts")}
              className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-white transition-colors cursor-pointer"
            >
              {t.liveTxOpenReview}
            </button>
            {canRollback && (
              <button
                type="button"
                data-testid="live-tx-rollback-btn"
                disabled={controlsDisabled}
                onClick={() => void rollbackTransaction(journal.id, originProjectId)}
                className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
              >
                {t.conflictsCancelRollback}
              </button>
            )}
          </div>
        </section>
      );
    }

    const showRollback = canRollback && interruptedState !== "FINALIZING";
    const showMarkResolved =
      canMarkResolved &&
      unmergedFiles.length === 0 &&
      (interruptedState === "READY_TO_REVIEW" ||
        (interruptedState === "FINALIZING" && journal.cleanupOnly === true));

    return (
      <section
        role="alert"
        data-testid="recovery-required-banner"
        className="rounded-xl border border-amber-500/50 bg-amber-500/10 px-4 py-3.5 text-sm shadow-sm space-y-3"
      >
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center rounded-md bg-amber-500/20 px-2 py-0.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
              {t.recoveryBadgeRequired}
            </span>
            <span className="text-xs font-mono text-[var(--gq-text-muted)]">
              {t.recoveryTxIdLabel}: {journal.id}
            </span>
          </div>
          <h3 className="font-semibold text-[var(--gq-text)]">{t.recoveryTxTitle}</h3>
          <p className="text-xs text-[var(--gq-text-muted)]">{t.recoveryTxDescription}</p>
        </div>

        <dl className="grid grid-cols-2 sm:grid-cols-4 gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)]/80 px-3 py-2 text-xs">
          <div>
            <dt className="text-[var(--gq-text-subtle)]">{t.recoveryTxOpLabel}</dt>
            <dd className="font-medium">{getTransactionOperationLabel(journal.operation, t)}</dd>
          </div>
          <div>
            <dt className="text-[var(--gq-text-subtle)]">{t.recoveryTxStateLabel}</dt>
            <dd className="font-medium">{getTransactionStateLabel(interruptedState, t)}</dd>
          </div>
          <div>
            <dt className="text-[var(--gq-text-subtle)]">{t.dashboardCurrentBranch}</dt>
            <dd className="font-mono font-medium truncate">
              {journal.originalBranch ?? journal.originalHead.slice(0, 8)}
            </dd>
          </div>
          <div>
            <dt className="text-[var(--gq-text-subtle)]">{t.recoveryTxConflictsLabel}</dt>
            <dd className="font-mono font-medium">{unmergedFiles.length}</dd>
          </div>
        </dl>

        <div className="flex flex-wrap items-center gap-2">
          {showRollback && (
            <button
              type="button"
              disabled={controlsDisabled}
              onClick={() => void rollbackTransaction(journal.id, originProjectId)}
              className="rounded-md bg-amber-600 hover:bg-amber-700 disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-white transition-colors cursor-pointer"
            >
              {t.recoveryTxRollback}
            </button>
          )}

          {canResume && (
            <button
              type="button"
              disabled={controlsDisabled}
              onClick={() => void resumeTransaction(originProjectId)}
              className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
            >
              {t.recoveryTxResume}
            </button>
          )}

          {showMarkResolved && (
            <button
              type="button"
              disabled={controlsDisabled}
              onClick={() => void markTransactionResolved(journal.id, originProjectId)}
              className="rounded-md border border-[var(--gq-border)] bg-transparent hover:bg-[var(--gq-surface)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] transition-colors cursor-pointer"
            >
              {t.recoveryTxMarkResolved}
            </button>
          )}
        </div>
      </section>
    );
  }

  // EXTERNAL_GIT_STATE
  const kindLabel = getExternalKindLabel(recovery.state.kind, t);
  const canAbort = recovery.state.kind !== "SEQUENCER";

  return (
    <section
      role="alert"
      data-testid="external-git-state-banner"
      className="rounded-xl border border-amber-500/50 bg-amber-500/10 px-4 py-3.5 text-sm shadow-sm space-y-2.5"
    >
      <div className="space-y-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center rounded-md bg-amber-500/20 px-2 py-0.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
            {kindLabel}
          </span>
          <span className="text-xs font-mono text-[var(--gq-text-muted)] break-all">
            {t.recoveryExtMarkerLabel}: {recovery.state.markerPath}
          </span>
        </div>
        <h3 className="font-semibold text-[var(--gq-text)]">{t.recoveryExtTitle}</h3>
        <p className="text-xs text-[var(--gq-text-muted)]">{t.recoveryExtDescription}</p>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        {canAbort ? (
          <button
            type="button"
            disabled={controlsDisabled}
            onClick={() => void abortExternalGitState(originProjectId)}
            className="rounded-md bg-amber-600 hover:bg-amber-700 disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-white transition-colors cursor-pointer"
          >
            {t.recoveryExtAbort.replace("{kind}", kindLabel)}
          </button>
        ) : (
          <p className="text-xs text-amber-800 dark:text-amber-200">{t.recoveryExtSequencerNote}</p>
        )}
      </div>
    </section>
  );
}
