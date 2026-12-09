import { useEffect, useState } from "react";
import {
  formatRelativeAge,
  localizeAdapterActionLabel,
  localizeAdapterDisabledReason,
  localizeAdapterName,
  useI18n,
} from "../i18n";
import { copyTextToClipboard, REDACTED_MARKER, redactSecrets } from "../lib/diagnostics";
import { useWorkspace } from "../store/workspaceStore";

export function DashboardView() {
  const { t } = useI18n();
  const {
    activeProjectId,
    projectsLoadError,
    retryLoadProjects,
    dashboard,
    dashboardLoading,
    lfsLocks,
    lfsLocksLoading,
    lfsLocksError,
    refreshDashboard,
    refreshLfsLocks,
    updateFromServer,
    sendToServer,
    integrateBranch,
    openSwitchBranch,
    saveUserEmail,
    saveRemoteUrl,
    runAdapterAction,
    setActiveView,
  } = useWorkspace();

  const [copiedField, setCopiedField] = useState<"branch" | "email" | "remote" | null>(null);
  const [editingEmail, setEditingEmail] = useState(false);
  const [emailDraft, setEmailDraft] = useState("");
  const [savingEmail, setSavingEmail] = useState(false);

  const [editingRemote, setEditingRemote] = useState(false);
  const [remoteDraft, setRemoteDraft] = useState("");
  const [remoteEditWarning, setRemoteEditWarning] = useState<string | null>(null);
  const [savingRemote, setSavingRemote] = useState(false);

  // Reset inline edit drafts and transient copy indicators whenever project selection changes.
  useEffect(() => {
    setEditingEmail(false);
    setEditingRemote(false);
    setEmailDraft("");
    setRemoteDraft("");
    setRemoteEditWarning(null);
    setCopiedField(null);
  }, [activeProjectId, dashboard?.projectId]);

  const handleCopy = async (field: "branch" | "email" | "remote", value: string) => {
    const ok = await copyTextToClipboard(value);
    if (ok) {
      setCopiedField(field);
      setTimeout(() => {
        setCopiedField((curr) => (curr === field ? null : curr));
      }, 2000);
    }
  };

  if (projectsLoadError && !dashboard) {
    return (
      <section
        data-testid="dashboard-projects-error"
        className="rounded-2xl border border-rose-500/40 bg-[var(--gq-surface)] p-8 text-center max-w-xl mx-auto my-8 space-y-3"
      >
        <h2 className="text-lg font-semibold">{t.projectsLoadErrorTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)]">{projectsLoadError.message}</p>
        <button
          type="button"
          onClick={() => void retryLoadProjects()}
          className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
        >
          {t.projectsRetryLoad}
        </button>
      </section>
    );
  }

  if (!dashboard) {
    if (activeProjectId && dashboardLoading) {
      return (
        <section
          data-testid="dashboard-loading"
          className="rounded-2xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-8 text-center max-w-xl mx-auto my-8"
        >
          <p className="text-sm text-[var(--gq-text-muted)]">{t.dashboardLoadingProject}</p>
        </section>
      );
    }

    return (
      <section
        data-testid="dashboard-empty"
        className="rounded-2xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-8 text-center max-w-xl mx-auto my-8 space-y-3"
      >
        <h2 className="text-lg font-semibold">{t.dashboardNoProjectTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)]">{t.dashboardNoProjectDescription}</p>
        <div className="pt-1">
          <button
            type="button"
            data-testid="dashboard-clone-project-btn"
            onClick={() => setActiveView("clone")}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
          >
            + {t.navCloneProject}
          </button>
        </div>
      </section>
    );
  }

  const projectId = dashboard.projectId;
  const localizedAdapterName = localizeAdapterName(
    dashboard.adapterId,
    dashboard.adapterDisplayName,
    t,
  );
  const maskedRemoteUrl = dashboard.remoteUrl ? redactSecrets(dashboard.remoteUrl) : null;

  const branchDisplay = dashboard.branch.head
    ? dashboard.branch.head
    : dashboard.branch.detached
      ? t.branchDetached
      : dashboard.branch.initial
        ? t.branchInitial
        : "HEAD";

  const incomingCount = dashboard.branch.behind ?? 0;
  const unpushedCount = dashboard.branch.ahead ?? 0;
  const modifiedCount = dashboard.modifiedCount;

  const myLocksCount = lfsLocks
    ? lfsLocks.locks.filter((lock) => lock.isMine === true).length
    : 0;
  const otherLocksCount = lfsLocks
    ? lfsLocks.locks.filter((lock) => lock.isMine === false).length
    : 0;

  const beginEditEmail = () => {
    setEmailDraft(dashboard.userEmail ?? "");
    setEditingEmail(true);
  };

  const commitEmail = async () => {
    setSavingEmail(true);
    const ok = await saveUserEmail(emailDraft, projectId);
    setSavingEmail(false);
    if (ok) {
      setEditingEmail(false);
    }
  };

  const beginEditRemote = () => {
    setRemoteDraft(maskedRemoteUrl ?? "");
    setRemoteEditWarning(null);
    setEditingRemote(true);
  };

  const commitRemote = async () => {
    const trimmed = remoteDraft.trim();
    const initialMasked = (maskedRemoteUrl ?? "").trim();

    // Unchanged save (including on a credentialed URL) MUST be a clean no-op so we never
    // overwrite real credentials in `.git/config` with `[REDACTED]`.
    if (trimmed === initialMasked) {
      setRemoteEditWarning(null);
      setEditingRemote(false);
      return;
    }

    // Refuse to write a literal `[REDACTED]` placeholder back into `.git/config`.
    if (trimmed.includes(REDACTED_MARKER)) {
      setRemoteEditWarning(t.dashboardRemoteRedactedWarning);
      return;
    }

    setRemoteEditWarning(null);
    setSavingRemote(true);
    const ok = await saveRemoteUrl(trimmed, dashboard.remoteName, projectId);
    setSavingRemote(false);
    if (ok) {
      setEditingRemote(false);
    }
  };

  return (
    <div data-testid="dashboard-view" className="space-y-5">
      {/* Header row */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">{dashboard.projectName}</h2>
          <p className="text-xs font-mono text-[var(--gq-text-subtle)] break-all">
            {dashboard.repoPath}
          </p>
        </div>
        <button
          type="button"
          disabled={dashboardLoading}
          onClick={() => void refreshDashboard(projectId)}
          className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-60 px-3 py-1.5 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
        >
          {t.refresh}
        </button>
      </div>

      {/* Primary Workflow Actions */}
      <section
        aria-label={t.dashboardPrimaryActionsTitle}
        className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
      >
        <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
          {t.dashboardPrimaryActionsTitle}
        </h3>
        <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-3">
          <button
            type="button"
            onClick={() => void updateFromServer(projectId)}
            className="rounded-xl border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)] hover:bg-[var(--gq-accent)]/20 p-3.5 text-left transition-colors cursor-pointer space-y-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-semibold text-[var(--gq-accent-text)]">
                {t.dashboardActionUpdate}
              </span>
              {incomingCount > 0 && (
                <span className="rounded-full bg-[var(--gq-accent)] px-2 py-0.5 text-[11px] font-mono font-semibold text-white dark:text-slate-950 tabular-nums">
                  ↓ {incomingCount}
                </span>
              )}
            </div>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardActionUpdateHint}</p>
          </button>

          <button
            type="button"
            onClick={() => void sendToServer(projectId)}
            className="rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] p-3.5 text-left transition-colors cursor-pointer space-y-1"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-semibold">{t.dashboardActionSend}</span>
              {(unpushedCount > 0 || modifiedCount > 0) && (
                <span className="rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[11px] font-mono font-semibold text-[var(--gq-success)] tabular-nums">
                  ↑ {unpushedCount + modifiedCount}
                </span>
              )}
            </div>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardActionSendHint}</p>
          </button>

          <button
            type="button"
            onClick={integrateBranch}
            className="rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] p-3.5 text-left transition-colors cursor-pointer space-y-1"
          >
            <span className="text-sm font-semibold block">{t.dashboardActionIntegrate}</span>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardActionIntegrateHint}</p>
          </button>

          <button
            type="button"
            onClick={openSwitchBranch}
            className="rounded-xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] p-3.5 text-left transition-colors cursor-pointer space-y-1"
          >
            <span className="text-sm font-semibold block">{t.dashboardActionSwitch}</span>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardActionSwitchHint}</p>
          </button>
        </div>
      </section>

      {/* Main grid: Repository Summary + Engine & LFS */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
        {/* Repository Summary */}
        <section
          aria-label={t.dashboardRepoSummaryTitle}
          className="xl:col-span-7 rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-4"
        >
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
              {t.dashboardRepoSummaryTitle}
            </h3>
            <span className="rounded-md bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-xs font-medium text-[var(--gq-text-muted)]">
              {localizedAdapterName}
            </span>
          </div>

          {/* Metrics pills */}
          <div className="grid grid-cols-3 gap-3">
            <div className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3">
              <div className="text-[11px] uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.pillIncoming}
              </div>
              <div
                data-testid="dashboard-incoming-count"
                className="mt-1 text-xl font-semibold font-mono tabular-nums text-[var(--gq-accent-text)]"
              >
                {incomingCount}
              </div>
            </div>
            <div className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3">
              <div className="text-[11px] uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.pillUnpushed}
              </div>
              <div
                data-testid="dashboard-unpushed-count"
                className="mt-1 text-xl font-semibold font-mono tabular-nums text-[var(--gq-success)]"
              >
                {unpushedCount}
              </div>
            </div>
            <div className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3">
              <div className="text-[11px] uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.pillModified}
              </div>
              <div
                data-testid="dashboard-modified-count"
                className="mt-1 text-xl font-semibold font-mono tabular-nums text-[var(--gq-warning)]"
              >
                {modifiedCount}
              </div>
            </div>
          </div>

          {/* Branch, Last Commit, User Email, Remote URL */}
          <dl className="divide-y divide-[var(--gq-border)] text-sm">
            {/* Current Branch */}
            <div className="py-2.5 flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0">
                <dt className="text-xs text-[var(--gq-text-subtle)]">{t.dashboardCurrentBranch}</dt>
                <dd className="font-mono font-medium flex items-center gap-2 mt-0.5">
                  <span data-testid="dashboard-branch-name">{branchDisplay}</span>
                  <span className="text-xs text-[var(--gq-text-subtle)]">
                    {dashboard.branch.upstream
                      ? `→ ${dashboard.branch.upstream}`
                      : `(${t.dashboardNoUpstream})`}
                  </span>
                </dd>
              </div>
              {dashboard.branch.head && (
                <button
                  type="button"
                  onClick={() => void handleCopy("branch", dashboard.branch.head!)}
                  className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                >
                  {copiedField === "branch" ? t.copied : t.dashboardCopy}
                </button>
              )}
            </div>

            {/* Last Commit */}
            <div className="py-2.5">
              <dt className="text-xs text-[var(--gq-text-subtle)]">{t.dashboardLastCommit}</dt>
              {dashboard.lastCommit ? (
                <dd className="mt-0.5 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 font-mono text-xs text-[var(--gq-accent-text)]">
                      {dashboard.lastCommit.shortHash}
                    </span>
                    <span className="font-medium truncate">{dashboard.lastCommit.subject}</span>
                  </div>
                  <p className="text-xs text-[var(--gq-text-muted)]">
                    {dashboard.lastCommit.authorName} ·{" "}
                    <span data-testid="dashboard-last-commit-age">
                      {formatRelativeAge(dashboard.lastCommit.authoredAt, t)}
                    </span>
                  </p>
                </dd>
              ) : (
                <dd className="mt-0.5 text-xs text-[var(--gq-text-muted)]">
                  {t.dashboardNoCommits}
                </dd>
              )}
            </div>

            {/* User Email with inline copy/edit */}
            <div className="py-2.5 space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--gq-text-subtle)]">{t.dashboardUserEmail}</dt>
                  {!editingEmail && (
                    <dd
                      data-testid="dashboard-user-email"
                      className="font-mono text-xs sm:text-sm mt-0.5 break-all"
                    >
                      {dashboard.userEmail ?? t.dashboardNotConfigured}
                    </dd>
                  )}
                </div>
                {!editingEmail && (
                  <div className="flex items-center gap-1.5">
                    {dashboard.userEmail && (
                      <button
                        type="button"
                        aria-label={`${t.dashboardCopy} ${t.dashboardUserEmail}`}
                        onClick={() => void handleCopy("email", dashboard.userEmail!)}
                        className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                      >
                        {copiedField === "email" ? t.copied : t.dashboardCopy}
                      </button>
                    )}
                    <button
                      type="button"
                      aria-label={`${t.dashboardEdit} ${t.dashboardUserEmail}`}
                      onClick={beginEditEmail}
                      className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                    >
                      {t.dashboardEdit}
                    </button>
                  </div>
                )}
              </div>

              {editingEmail && (
                <div className="flex flex-wrap items-center gap-2">
                  <input
                    type="email"
                    aria-label={t.dashboardUserEmail}
                    placeholder={t.dashboardEmailPlaceholder}
                    value={emailDraft}
                    onChange={(e) => setEmailDraft(e.target.value)}
                    className="flex-1 min-w-48 rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono text-[var(--gq-text)]"
                  />
                  <button
                    type="button"
                    disabled={savingEmail || !emailDraft.trim()}
                    onClick={() => void commitEmail()}
                    className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-white dark:text-slate-950 cursor-pointer"
                  >
                    {t.dashboardSave}
                  </button>
                  <button
                    type="button"
                    disabled={savingEmail}
                    onClick={() => setEditingEmail(false)}
                    className="rounded-md border border-[var(--gq-border)] px-3 py-1.5 text-xs text-[var(--gq-text-muted)] cursor-pointer"
                  >
                    {t.dashboardCancel}
                  </button>
                </div>
              )}
            </div>

            {/* Remote URL with masked default display/copy and inline edit */}
            <div className="py-2.5 space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--gq-text-subtle)]">
                    {t.dashboardRemoteUrl}
                    {dashboard.remoteName ? ` (${dashboard.remoteName})` : ""}
                  </dt>
                  {!editingRemote && (
                    <dd
                      data-testid="dashboard-remote-url"
                      className="font-mono text-xs sm:text-sm mt-0.5 break-all"
                    >
                      {maskedRemoteUrl ?? t.dashboardNoRemote}
                    </dd>
                  )}
                </div>
                {!editingRemote && (
                  <div className="flex items-center gap-1.5">
                    {maskedRemoteUrl && (
                      <button
                        type="button"
                        aria-label={`${t.dashboardCopy} ${t.dashboardRemoteUrl}`}
                        onClick={() => void handleCopy("remote", maskedRemoteUrl)}
                        className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                      >
                        {copiedField === "remote" ? t.copied : t.dashboardCopy}
                      </button>
                    )}
                    <button
                      type="button"
                      aria-label={`${t.dashboardEdit} ${t.dashboardRemoteUrl}`}
                      onClick={beginEditRemote}
                      className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                    >
                      {t.dashboardEdit}
                    </button>
                  </div>
                )}
              </div>

              {editingRemote && (
                <div className="space-y-1.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <input
                      type="text"
                      aria-label={t.dashboardRemoteUrl}
                      placeholder={t.dashboardRemoteUrlPlaceholder}
                      value={remoteDraft}
                      onChange={(e) => {
                        setRemoteDraft(e.target.value);
                        if (remoteEditWarning) setRemoteEditWarning(null);
                      }}
                      className="flex-1 min-w-48 rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono text-[var(--gq-text)]"
                    />
                    <button
                      type="button"
                      disabled={savingRemote || !remoteDraft.trim()}
                      onClick={() => void commitRemote()}
                      className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-white dark:text-slate-950 cursor-pointer"
                    >
                      {t.dashboardSave}
                    </button>
                    <button
                      type="button"
                      disabled={savingRemote}
                      onClick={() => {
                        setRemoteEditWarning(null);
                        setEditingRemote(false);
                      }}
                      className="rounded-md border border-[var(--gq-border)] px-3 py-1.5 text-xs text-[var(--gq-text-muted)] cursor-pointer"
                    >
                      {t.dashboardCancel}
                    </button>
                  </div>
                  {remoteEditWarning && (
                    <p
                      role="alert"
                      data-testid="dashboard-remote-redacted-warning"
                      className="text-xs text-amber-700 dark:text-amber-300"
                    >
                      {remoteEditWarning}
                    </p>
                  )}
                </div>
              )}
            </div>
          </dl>
        </section>

        {/* Right column: Engine Adapter Quick Actions + LFS Locks Summary */}
        <div className="xl:col-span-5 space-y-5">
          {/* Engine Adapter Quick Actions */}
          <section
            aria-label={t.dashboardAdapterActionsTitle}
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
          >
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.dashboardAdapterActionsTitle}
              </h3>
              <span className="text-xs text-[var(--gq-text-muted)]">{localizedAdapterName}</span>
            </div>

            {dashboard.adapterActions.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardAdapterEmpty}</p>
            ) : (
              <div className="flex flex-wrap gap-2">
                {dashboard.adapterActions.map((action) => {
                  const label = localizeAdapterActionLabel(action, t);
                  const disabledReason = localizeAdapterDisabledReason(action, t);
                  return (
                    <button
                      key={action.id}
                      type="button"
                      disabled={!action.enabled}
                      title={disabledReason ?? label}
                      onClick={() => void runAdapterAction(action, projectId)}
                      className={
                        action.isPrimary
                          ? "rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-2 text-xs font-semibold text-white dark:text-slate-950 transition-colors cursor-pointer"
                          : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-2 text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
                      }
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            )}
          </section>

          {/* Git LFS Locks Summary */}
          <section
            aria-label={t.dashboardLfsLocksTitle}
            data-testid="dashboard-lfs-locks"
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
          >
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.dashboardLfsLocksTitle}
              </h3>
              {dashboard.lfsLocksEnabled && (
                <button
                  type="button"
                  disabled={lfsLocksLoading}
                  onClick={() => void refreshLfsLocks(projectId)}
                  className="text-xs text-[var(--gq-accent-text)] hover:underline disabled:opacity-50 cursor-pointer"
                >
                  {t.dashboardLfsRefresh}
                </button>
              )}
            </div>

            {!dashboard.lfsLocksEnabled ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardLfsLocksDisabled}</p>
            ) : lfsLocksError && !lfsLocks ? (
              <div
                role="status"
                data-testid="dashboard-lfs-error"
                className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs space-y-1"
              >
                <p className="font-medium text-amber-800 dark:text-amber-200">
                  {t.dashboardLfsLocksError}
                </p>
                <p className="text-[var(--gq-text-muted)]">{lfsLocksError.message}</p>
              </div>
            ) : !lfsLocks || lfsLocks.totalCount === 0 ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.dashboardLfsLocksEmpty}</p>
            ) : (
              <div className="space-y-3">
                {lfsLocksError && (
                  <p
                    data-testid="dashboard-lfs-stale"
                    className="rounded-md bg-amber-500/10 px-2.5 py-1 text-xs text-amber-800 dark:text-amber-200"
                  >
                    {t.dashboardLfsLocksStale}
                  </p>
                )}

                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <span className="rounded-md bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-mono font-medium">
                    {t.dashboardLfsLocksTotal}: {lfsLocks.totalCount}
                  </span>
                  {lfsLocks.verified && (
                    <>
                      <span className="rounded-md bg-[var(--gq-accent-soft)] px-2.5 py-1 font-mono text-[var(--gq-accent-text)]">
                        {t.dashboardLfsLocksMine}: {myLocksCount}
                      </span>
                      <span className="rounded-md bg-[var(--gq-warning-soft)] px-2.5 py-1 font-mono text-[var(--gq-warning)]">
                        {t.dashboardLfsLocksOthers}: {otherLocksCount}
                      </span>
                    </>
                  )}
                </div>

                <ul className="space-y-1.5 text-xs">
                  {lfsLocks.locks.slice(0, 5).map((lock) => (
                    <li
                      key={lock.id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5"
                    >
                      <span className="font-mono truncate">{lock.path}</span>
                      <span className="text-[var(--gq-text-muted)] shrink-0">
                        {lock.owner ?? "—"}
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
