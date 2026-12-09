import { useEffect, useState } from "react";
import {
  formatRelativeAge,
  localizeAdapterName,
  useI18n,
  type Locale,
  type Messages,
} from "../i18n";
import { copyTextToClipboard, REDACTED_MARKER, redactSecrets } from "../lib/diagnostics";
import { useWorkspace } from "../store/workspaceStore";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { InlineCopyButton, InlineEditButton } from "./InlineIconButtons";

export function selectLocalizedCount(
  count: number,
  locale: Locale,
  one: string,
  few: string,
  many: string,
): string {
  const abs = Math.abs(count);
  if (locale === "en") {
    return (abs === 1 ? one : many).replace("{count}", String(count));
  }
  const mod100 = abs % 100;
  const mod10 = abs % 10;
  if (mod10 === 1 && mod100 !== 11) return one.replace("{count}", String(count));
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) {
    return few.replace("{count}", String(count));
  }
  return many.replace("{count}", String(count));
}

export function formatSendBadgeText(
  modifiedCount: number,
  unpushedCount: number,
  locale: Locale,
  t: Messages,
): string {
  const parts: string[] = [];
  if (modifiedCount > 0) {
    parts.push(
      selectLocalizedCount(
        modifiedCount,
        locale,
        t.classicSendBadgeFileOne,
        t.classicSendBadgeFileFew,
        t.classicSendBadgeFileMany,
      ),
    );
  }
  if (unpushedCount > 0) {
    parts.push(
      selectLocalizedCount(
        unpushedCount,
        locale,
        t.classicSendBadgeCommitOne,
        t.classicSendBadgeCommitFew,
        t.classicSendBadgeCommitMany,
      ),
    );
  }
  return parts.join(" · ");
}

export function ClassicProjectPane() {
  const { locale, t } = useI18n();
  const {
    activeProjectId,
    activeProject,
    projectsLoadError,
    retryLoadProjects,
    dashboard,
    dashboardLoading,
    branchTree,
    lfsLocks,
    lfsLocksLoading,
    lfsLocksError,
    refreshDashboard,
    refreshLfsLocks,
    updateFromServer,
    sendToServer,
    openBranchWorkflow,
    openSwitchBranch,
    saveUserEmail,
    saveRemoteUrl,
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

  const [createBranchOpen, setCreateBranchOpen] = useState(false);

  // Reset inline edit state when switching projects.
  useEffect(() => {
    setEditingEmail(false);
    setEditingRemote(false);
    setEmailDraft("");
    setRemoteDraft("");
    setRemoteEditWarning(null);
    setCopiedField(null);
    setCreateBranchOpen(false);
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
        className="rounded-lg border border-rose-500/40 bg-[var(--gq-surface)] p-5 text-center space-y-2.5"
      >
        <h2 className="text-sm font-semibold">{t.projectsLoadErrorTitle}</h2>
        <p className="text-xs text-[var(--gq-text-muted)]">{projectsLoadError.message}</p>
        <button
          type="button"
          onClick={() => void retryLoadProjects()}
          className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-3 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
        >
          {t.projectsRetryLoad}
        </button>
      </section>
    );
  }

  if (!dashboard) {
    return (
      <section
        data-testid="dashboard-loading"
        className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 text-center"
      >
        <p className="text-xs text-[var(--gq-text-muted)]">
          {activeProjectId && dashboardLoading
            ? t.dashboardLoadingProject
            : t.dashboardNoProjectTitle}
        </p>
      </section>
    );
  }

  const projectId = dashboard.projectId;
  const effectiveAdapterId = dashboard.adapterId ?? activeProject?.adapterId ?? "generic";
  const isUnreal = effectiveAdapterId === "unreal";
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
  const isDirtyOrAhead = modifiedCount > 0 || unpushedCount > 0;
  const isUpToDate = incomingCount === 0 && modifiedCount === 0 && unpushedCount === 0;

  const hasActiveTransaction = Boolean(
    dashboard.activeTransaction &&
      (dashboard.activeTransaction.state === "MERGE_CONFLICTS" ||
        dashboard.activeTransaction.state === "LOCAL_CONFLICTS" ||
        dashboard.activeTransaction.state === "READY_TO_REVIEW" ||
        dashboard.activeTransaction.state === "RECOVERY_REQUIRED"),
  );
  const showResolveConflicts = hasActiveTransaction || dashboard.conflictsCount > 0;

  const myLocksCount = lfsLocks
    ? lfsLocks.locks.filter((lock) => lock.isMine === true).length
    : 0;
  const otherLocksCount = lfsLocks
    ? lfsLocks.locks.filter((lock) => lock.isMine === false).length
    : 0;

  const availableStartPoints = branchTree ? [...branchTree.local, ...branchTree.remotes] : [];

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

    if (trimmed === initialMasked) {
      setRemoteEditWarning(null);
      setEditingRemote(false);
      return;
    }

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
    <div
      data-testid="classic-project-pane"
      className="h-full min-h-0 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-2.5 overflow-y-auto space-y-2"
    >
      {/* Top Status Strip: Online badge + Adapter chip + Refresh */}
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <span
            data-testid="classic-online-badge"
            className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium ${
              dashboard.online === true
                ? "bg-[var(--gq-success-soft)] text-[var(--gq-success)]"
                : dashboard.online === false
                  ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                  : "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]"
            }`}
          >
            <span className="h-1.5 w-1.5 rounded-full bg-current" />
            {dashboard.online === true
              ? t.statusOnline
              : dashboard.online === false
                ? t.statusOffline
                : t.statusUnknown}
          </span>
          <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--gq-text-subtle)] truncate">
            {localizedAdapterName}
          </span>
        </div>

        <button
          type="button"
          disabled={dashboardLoading}
          onClick={() => void refreshDashboard(projectId)}
          className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2 py-0.5 text-[11px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer shrink-0"
        >
          ↻ {t.refresh}
        </button>
      </div>

      {/* Compact 5-Row Repository Metadata Block */}
      <dl
        data-testid="classic-metadata-block"
        className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]/60 divide-y divide-[var(--gq-border)]/70 text-xs"
      >
        {/* 1. URL */}
        <div className="px-2.5 py-1">
          <div className="grid grid-cols-[100px_1fr] items-center gap-2">
            <dt className="text-[11px] font-medium text-[var(--gq-text-subtle)] truncate">
              {t.classicMetaUrl}
            </dt>
            {!editingRemote ? (
              <dd className="flex items-center gap-1 min-w-0">
                <span
                  data-testid="dashboard-remote-url"
                  title={maskedRemoteUrl ?? t.dashboardNoRemote}
                  className="font-mono text-[11px] text-[var(--gq-text)] truncate min-w-0"
                >
                  {maskedRemoteUrl ?? t.dashboardNoRemote}
                </span>
                <span className="inline-flex items-center gap-0.5 shrink-0">
                  {maskedRemoteUrl && (
                    <InlineCopyButton
                      testId="classic-meta-copy-remote"
                      copied={copiedField === "remote"}
                      label={`${t.dashboardCopy} ${t.dashboardRemoteUrl}`}
                      copiedLabel={t.copied}
                      onClick={() => void handleCopy("remote", maskedRemoteUrl)}
                    />
                  )}
                  <InlineEditButton
                    testId="classic-meta-edit-remote"
                    label={`${t.dashboardEdit} ${t.dashboardRemoteUrl}`}
                    onClick={beginEditRemote}
                  />
                </span>
              </dd>
            ) : (
              <dd className="space-y-1 min-w-0">
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    aria-label={t.dashboardRemoteUrl}
                    placeholder={t.dashboardRemoteUrlPlaceholder}
                    value={remoteDraft}
                    onChange={(e) => {
                      setRemoteDraft(e.target.value);
                      if (remoteEditWarning) setRemoteEditWarning(null);
                    }}
                    className="flex-1 min-w-0 rounded border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] px-2 py-0.5 text-[11px] font-mono text-[var(--gq-text)]"
                  />
                  <button
                    type="button"
                    disabled={savingRemote || !remoteDraft.trim()}
                    onClick={() => void commitRemote()}
                    className="rounded bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-2 py-0.5 text-[11px] font-semibold text-white dark:text-slate-950 cursor-pointer"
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
                    className="rounded border border-[var(--gq-border)] px-2 py-0.5 text-[11px] text-[var(--gq-text-muted)] cursor-pointer"
                  >
                    {t.dashboardCancel}
                  </button>
                </div>
                {remoteEditWarning && (
                  <p
                    role="alert"
                    data-testid="dashboard-remote-redacted-warning"
                    className="text-[11px] text-amber-700 dark:text-amber-300"
                  >
                    {remoteEditWarning}
                  </p>
                )}
              </dd>
            )}
          </div>
        </div>

        {/* 2. User Email */}
        <div className="px-2.5 py-1">
          <div className="grid grid-cols-[100px_1fr] items-center gap-2">
            <dt className="text-[11px] font-medium text-[var(--gq-text-subtle)] truncate">
              {t.classicMetaUser}
            </dt>
            {!editingEmail ? (
              <dd className="flex items-center gap-1 min-w-0">
                <span
                  data-testid="dashboard-user-email"
                  title={dashboard.userEmail ?? t.dashboardNotConfigured}
                  className={`font-mono text-[11px] truncate min-w-0 ${
                    dashboard.userEmail
                      ? "text-[var(--gq-text)]"
                      : "text-[var(--gq-warning)] font-medium"
                  }`}
                >
                  {dashboard.userEmail ?? t.dashboardNotConfigured}
                </span>
                <span className="inline-flex items-center gap-0.5 shrink-0">
                  {dashboard.userEmail && (
                    <InlineCopyButton
                      testId="classic-meta-copy-email"
                      copied={copiedField === "email"}
                      label={`${t.dashboardCopy} ${t.dashboardUserEmail}`}
                      copiedLabel={t.copied}
                      onClick={() => void handleCopy("email", dashboard.userEmail!)}
                    />
                  )}
                  <InlineEditButton
                    testId="classic-meta-edit-email"
                    label={`${t.dashboardEdit} ${t.dashboardUserEmail}`}
                    onClick={beginEditEmail}
                  />
                </span>
              </dd>
            ) : (
              <dd className="flex items-center gap-1.5 min-w-0">
                <input
                  type="email"
                  aria-label={t.dashboardUserEmail}
                  placeholder={t.dashboardEmailPlaceholder}
                  value={emailDraft}
                  onChange={(e) => setEmailDraft(e.target.value)}
                  className="flex-1 min-w-0 rounded border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] px-2 py-0.5 text-[11px] font-mono text-[var(--gq-text)]"
                />
                <button
                  type="button"
                  disabled={savingEmail || !emailDraft.trim()}
                  onClick={() => void commitEmail()}
                  className="rounded bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-2 py-0.5 text-[11px] font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {t.dashboardSave}
                </button>
                <button
                  type="button"
                  disabled={savingEmail}
                  onClick={() => setEditingEmail(false)}
                  className="rounded border border-[var(--gq-border)] px-2 py-0.5 text-[11px] text-[var(--gq-text-muted)] cursor-pointer"
                >
                  {t.dashboardCancel}
                </button>
              </dd>
            )}
          </div>
        </div>

        {/* 3. Branch (inline Copy icon next to branch name; Switch & Create aligned right) */}
        <div className="px-2.5 py-1">
          <div className="grid grid-cols-[100px_1fr_auto] items-center gap-2">
            <dt className="text-[11px] font-medium text-[var(--gq-text-subtle)] truncate">
              {t.classicMetaBranch}
            </dt>
            <dd className="flex items-center gap-1 min-w-0 font-mono text-[11px]">
              <span
                data-testid="dashboard-branch-name"
                className="font-semibold text-[var(--gq-accent-text)] truncate min-w-0"
                title={branchDisplay}
              >
                {branchDisplay}
              </span>
              {dashboard.branch.head && (
                <InlineCopyButton
                  testId="classic-meta-copy-branch"
                  copied={copiedField === "branch"}
                  label={t.copyBranch}
                  copiedLabel={t.copied}
                  onClick={() => void handleCopy("branch", dashboard.branch.head!)}
                />
              )}
              {dashboard.branch.upstream && (
                <span
                  data-testid="classic-branch-upstream"
                  className="text-[10px] text-[var(--gq-text-muted)] truncate hidden sm:inline ml-0.5"
                >
                  → {dashboard.branch.upstream}
                </span>
              )}
            </dd>
            <div className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                data-testid="classic-meta-switch-branch-btn"
                onClick={openSwitchBranch}
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
              >
                {t.switchBranchShort}
              </button>
              <button
                type="button"
                data-testid="classic-meta-create-branch-btn"
                onClick={() => setCreateBranchOpen(true)}
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
              >
                {t.classicBranchCreateShort}
              </button>
            </div>
          </div>
        </div>

        {/* 4. Last Update */}
        <div className="px-2.5 py-1">
          <div className="grid grid-cols-[100px_1fr] items-center gap-2">
            <dt className="text-[11px] font-medium text-[var(--gq-text-subtle)] truncate">
              {t.classicMetaLastUpdate}
            </dt>
            <dd className="flex items-center gap-1.5 min-w-0 text-[11px]">
              {dashboard.lastCommit ? (
                <>
                  <span
                    data-testid="dashboard-last-commit-age"
                    className="font-medium text-[var(--gq-text)] shrink-0"
                  >
                    {formatRelativeAge(dashboard.lastCommit.authoredAt, t)}
                  </span>
                  <span className="rounded bg-[var(--gq-surface-subtle)] px-1 py-0.2 font-mono text-[10px] text-[var(--gq-accent-text)] shrink-0">
                    {dashboard.lastCommit.shortHash}
                  </span>
                  <span
                    className="text-[var(--gq-text-muted)] truncate"
                    title={dashboard.lastCommit.subject}
                  >
                    {dashboard.lastCommit.subject}
                  </span>
                </>
              ) : (
                <span className="text-[var(--gq-text-subtle)]">{t.dashboardNoCommits}</span>
              )}
            </dd>
          </div>
        </div>

        {/* 5. Workspace State */}
        <div className="px-2.5 py-1">
          <div className="grid grid-cols-[100px_1fr] items-center gap-2">
            <dt className="text-[11px] font-medium text-[var(--gq-text-subtle)] truncate">
              {t.classicMetaWorkspaceState}
            </dt>
            <dd className="flex flex-wrap items-center gap-1.5 text-[11px]">
              {isUpToDate ? (
                <span className="inline-flex items-center rounded-full bg-[var(--gq-success-soft)] px-2 py-0.2 text-[10px] font-semibold text-[var(--gq-success)]">
                  {t.classicStateUpToDate}
                </span>
              ) : (
                <>
                  {incomingCount > 0 && (
                    <span
                      data-testid="dashboard-incoming-count"
                      className="inline-flex items-center rounded-full bg-[var(--gq-accent-soft)] px-2 py-0.2 font-mono text-[10px] font-semibold text-[var(--gq-accent-text)] tabular-nums"
                    >
                      ↓ {t.classicStateIncoming.replace("{count}", String(incomingCount))}
                    </span>
                  )}
                  {modifiedCount > 0 && (
                    <span
                      data-testid="dashboard-modified-count"
                      className="inline-flex items-center rounded-full bg-[var(--gq-warning-soft)] px-2 py-0.2 font-mono text-[10px] font-semibold text-[var(--gq-warning)] tabular-nums"
                    >
                      ✎ {t.classicStateModified.replace("{count}", String(modifiedCount))}
                    </span>
                  )}
                  {unpushedCount > 0 && (
                    <span
                      data-testid="dashboard-unpushed-count"
                      className="inline-flex items-center rounded-full bg-[var(--gq-success-soft)] px-2 py-0.2 font-mono text-[10px] font-semibold text-[var(--gq-success)] tabular-nums"
                    >
                      ↑ {t.classicStateAhead.replace("{count}", String(unpushedCount))}
                    </span>
                  )}
                </>
              )}
            </dd>
          </div>
        </div>
      </dl>

      {/* Conditional Resolve Conflicts Urgent Action (only when active transaction or conflicts exist) */}
      {showResolveConflicts && (
        <div
          data-testid="classic-resolve-conflicts-banner"
          className="flex items-center justify-between gap-2 rounded-md border border-amber-500/60 bg-[var(--gq-warning-soft)] px-2.5 py-1.5 text-xs"
        >
          <span className="text-[11px] font-medium text-[var(--gq-warning)] truncate">
            {t.classicConflictsBannerHint}
          </span>
          <button
            type="button"
            data-testid="classic-resolve-conflicts-btn"
            onClick={() => setActiveView("conflicts")}
            className="shrink-0 inline-flex items-center gap-1.5 rounded bg-amber-600 hover:bg-amber-700 px-2.5 py-1 text-[11px] font-semibold text-white cursor-pointer"
          >
            <span>{t.classicActionResolveConflicts}</span>
            {dashboard.conflictsCount > 0 && (
              <span className="rounded-full bg-white/20 px-1.5 py-0.2 font-mono text-[10px] tabular-nums">
                {dashboard.conflictsCount}
              </span>
            )}
          </button>
        </div>
      )}

      {/* Compact 2-Column Primary & Secondary Action Grid */}
      <div data-testid="classic-action-grid" className="grid grid-cols-1 sm:grid-cols-2 gap-1.5">
        {/* Primary Row: Update Project from Server | Send Local Changes to Server... */}
        <button
          type="button"
          data-testid="classic-action-update"
          onClick={() => void updateFromServer(projectId)}
          className={`flex flex-wrap items-center justify-between gap-x-2 gap-y-1 rounded-md border px-2.5 py-1.5 text-left text-xs font-semibold leading-snug transition-colors cursor-pointer min-w-0 ${
            incomingCount > 0
              ? "border-[var(--gq-accent)]/60 bg-[var(--gq-accent-soft)] hover:bg-[var(--gq-accent)]/20 text-[var(--gq-text)]"
              : "border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] text-[var(--gq-text)]"
          }`}
        >
          <span data-testid="classic-action-update-label">{t.classicActionUpdateProject}</span>
          {incomingCount > 0 && (
            <span
              data-testid="classic-update-badge"
              className="shrink-0 rounded-full border border-[var(--gq-accent)]/40 bg-[var(--gq-accent)]/20 px-2 py-0.5 font-mono text-[10px] font-bold text-[var(--gq-accent-text)] tabular-nums"
            >
              ↓ {incomingCount}
            </span>
          )}
        </button>

        <button
          type="button"
          data-testid="classic-action-send-changes"
          onClick={() => void sendToServer(projectId)}
          className={`flex flex-wrap items-center justify-between gap-x-2 gap-y-1 rounded-md border px-2.5 py-1.5 text-left text-xs leading-snug transition-colors cursor-pointer min-w-0 ${
            isDirtyOrAhead
              ? "border-emerald-500/50 bg-[var(--gq-success-soft)]/50 hover:bg-[var(--gq-success-soft)] font-semibold text-[var(--gq-text)]"
              : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] font-medium text-[var(--gq-text)]"
          }`}
        >
          <span data-testid="classic-action-send-label">{t.classicActionSendLocalChanges}</span>
          {isDirtyOrAhead && (
            <span
              data-testid="classic-send-badge"
              className="shrink-0 rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)] tabular-nums whitespace-nowrap"
            >
              {formatSendBadgeText(modifiedCount, unpushedCount, locale, t)}
            </span>
          )}
        </button>

        {/* Secondary Row 1: Show Local Changes... (N) | Switch to Commit... */}
        <button
          type="button"
          data-testid="classic-action-show-changes"
          onClick={() => setActiveView("changes")}
          className={`flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 rounded-md border px-2.5 py-1.5 text-left text-xs font-medium leading-snug transition-colors cursor-pointer min-w-0 ${
            modifiedCount > 0
              ? "border-amber-500/50 bg-[var(--gq-warning-soft)]/40 hover:bg-[var(--gq-warning-soft)] text-[var(--gq-text)]"
              : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] text-[var(--gq-text)]"
          }`}
        >
          <span>{t.classicActionShowLocalChanges}</span>
          {modifiedCount > 0 && (
            <span
              data-testid="classic-changes-badge"
              className="shrink-0 rounded-full bg-[var(--gq-warning-soft)] px-2 py-0.2 font-mono text-[10px] font-semibold text-[var(--gq-warning)] tabular-nums"
            >
              ({modifiedCount})
            </span>
          )}
        </button>

        <button
          type="button"
          data-testid="classic-action-switch-commit"
          onClick={() => setActiveView("history")}
          className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate"
        >
          {t.classicActionSwitchCommit}
        </button>

        {/* Secondary Row 2: Review... | External Assets Viewer... (Unreal only) */}
        <button
          type="button"
          data-testid="classic-action-review"
          onClick={() => setActiveView("history")}
          className={`rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate ${
            isUnreal ? "" : "sm:col-span-2"
          }`}
        >
          {t.classicActionReview}
        </button>

        {isUnreal && (
          <button
            type="button"
            data-testid="classic-action-external-assets"
            onClick={() => setActiveView("world-partition")}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate"
          >
            {t.classicActionExternalAssets}
          </button>
        )}
      </div>

      {/* Integration Group (compact 3-column row with consistent ellipses) */}
      <div className="space-y-1.5 pt-0.5">
        <div className="flex items-center gap-2">
          <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] shrink-0">
            {t.classicGroupIntegration}
          </span>
          <div className="h-px flex-1 bg-[var(--gq-border)]" />
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-3 gap-1.5">
          <button
            type="button"
            data-testid="classic-action-integrate-into-current"
            onClick={() => openBranchWorkflow("integrate-into-current", projectId)}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate"
          >
            {t.classicActionIntegrateIntoCurrent}
          </button>

          <button
            type="button"
            data-testid="classic-action-integrate-current-into"
            onClick={() => openBranchWorkflow("integrate-current-into", projectId)}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate"
          >
            {t.classicActionIntegrateCurrentInto}
          </button>

          <button
            type="button"
            data-testid="classic-action-diff-branch"
            onClick={() => openBranchWorkflow("diff-with-branch", projectId)}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1.5 text-left text-xs font-medium text-[var(--gq-text)] transition-colors cursor-pointer truncate"
          >
            {t.classicActionDiffWithBranch}
          </button>
        </div>
      </div>

      {/* Conditional Compact Git LFS Locks Summary (only when lfsLocksEnabled === true) */}
      {dashboard.lfsLocksEnabled && (
        <section
          aria-label={t.dashboardLfsLocksTitle}
          data-testid="classic-lfs-locks"
          className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]/60 p-2 space-y-1.5"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 text-[11px]">
              <span className="font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)] text-[10px]">
                {t.dashboardLfsLocksTitle}
              </span>
              {lfsLocks && lfsLocks.totalCount > 0 && (
                <>
                  <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 font-mono text-[10px]">
                    {lfsLocks.totalCount}
                  </span>
                  {lfsLocks.verified && (
                    <>
                      <span className="rounded bg-[var(--gq-accent-soft)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--gq-accent-text)]">
                        {t.dashboardLfsLocksMine}: {myLocksCount}
                      </span>
                      <span className="rounded bg-[var(--gq-warning-soft)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--gq-warning)]">
                        {t.dashboardLfsLocksOthers}: {otherLocksCount}
                      </span>
                    </>
                  )}
                </>
              )}
            </div>
            <button
              type="button"
              disabled={lfsLocksLoading}
              onClick={() => void refreshLfsLocks(projectId)}
              className="text-[11px] text-[var(--gq-accent-text)] hover:underline disabled:opacity-50 cursor-pointer"
            >
              {t.dashboardLfsRefresh}
            </button>
          </div>

          {lfsLocksError && !lfsLocks ? (
            <p className="text-[11px] text-amber-700 dark:text-amber-300">
              {t.dashboardLfsLocksError}: {lfsLocksError.message}
            </p>
          ) : !lfsLocks || lfsLocks.totalCount === 0 ? (
            <p className="text-[11px] text-[var(--gq-text-subtle)]">{t.dashboardLfsLocksEmpty}</p>
          ) : (
            <ul className="space-y-1 text-[11px]">
              {lfsLocks.locks.slice(0, 3).map((lock) => (
                <li
                  key={lock.id}
                  className="flex items-center justify-between gap-2 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2 py-0.5"
                >
                  <span className="font-mono truncate">{lock.path}</span>
                  <span className="text-[var(--gq-text-subtle)] shrink-0">
                    {lock.owner ?? "—"}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {/* Direct Create Branch Modal from Branch Row */}
      <CreateBranchDialog
        open={createBranchOpen}
        projectId={projectId}
        availableStartPoints={availableStartPoints}
        onClose={() => setCreateBranchOpen(false)}
        onCreated={async () => {
          setCreateBranchOpen(false);
          await refreshDashboard(projectId);
        }}
      />
    </div>
  );
}
