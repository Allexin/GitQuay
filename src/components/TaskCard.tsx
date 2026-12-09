import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  type BranchItem,
  type TaskActionDescriptor,
  type TaskDetails,
  type TaskTrackerCapabilities,
} from "../bindings";
import { useI18n } from "../i18n";
import {
  getTaskStatusBadgeClass,
  isSafeHttpUrl,
  openSafeExternalUrl,
  type TaskTrackerBranchItem,
} from "../lib/branches";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";

export interface TaskCardProps {
  projectId: string;
  task: TaskTrackerBranchItem;
  capabilities: TaskTrackerCapabilities | null;
  matchedBranch: BranchItem | null;
  refreshTrigger?: number;
  /** Optional pre-loaded details for browser preview or testing. */
  initialDetails?: TaskDetails | null;
  onSwitchBranch: (branch: BranchItem) => void;
  onCreateBranch: (task: TaskTrackerBranchItem) => void;
  onOpenTransition: (task: TaskTrackerBranchItem, taskUrl?: string | null) => void;
  onTaskMutated?: () => Promise<void> | void;
}

interface ScopedDetailsState {
  projectId: string;
  taskKey: string;
  details: TaskDetails;
}

interface ScopedActionsState {
  projectId: string;
  taskKey: string;
  actions: TaskActionDescriptor[];
}

export function TaskCard({
  projectId,
  task,
  capabilities,
  matchedBranch,
  refreshTrigger = 0,
  initialDetails = null,
  onSwitchBranch,
  onCreateBranch,
  onOpenTransition,
  onTaskMutated,
}: TaskCardProps) {
  const { t } = useI18n();
  const { pushError } = useWorkspace();

  // Strictly scope loaded details and custom actions to `(projectId, task.key)` so switching
  // directly between tasks can never show or open the previous issue's details/URL.
  const [detailsState, setDetailsState] = useState<ScopedDetailsState | null>(() =>
    initialDetails ? { projectId, taskKey: task.key, details: initialDetails } : null,
  );
  const [loadingDetails, setLoadingDetails] = useState(false);
  const [actionsState, setActionsState] = useState<ScopedActionsState | null>(null);
  const [runningActionId, setRunningActionId] = useState<string | null>(null);
  const [confirmAction, setConfirmAction] = useState<TaskActionDescriptor | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);

  const [commentDraft, setCommentDraft] = useState("");
  const [postingComment, setPostingComment] = useState(false);

  const reqSeqRef = useRef(0);
  const projectIdRef = useRef(projectId);
  projectIdRef.current = projectId;
  const taskKeyRef = useRef(task.key);
  taskKeyRef.current = task.key;

  const canLoadDetails = Boolean(capabilities?.getTaskDetails);
  const canTransition = Boolean(capabilities?.getTransitions && capabilities?.transitionTask);
  const canAddComment = Boolean(capabilities?.addComment);
  const canLoadActions = Boolean(capabilities?.getActions && capabilities?.runAction);

  const loadDetailsAndActions = useCallback(async () => {
    const originProjectId = projectId;
    const originTaskKey = task.key;
    const seq = ++reqSeqRef.current;

    if (!isTauri()) {
      setDetailsState(
        initialDetails
          ? { projectId: originProjectId, taskKey: originTaskKey, details: initialDetails }
          : null,
      );
      setActionsState(null);
      setLoadingDetails(false);
      return;
    }

    const isStillCurrent = () =>
      reqSeqRef.current === seq &&
      projectIdRef.current === originProjectId &&
      taskKeyRef.current === originTaskKey;

    if (canLoadDetails) {
      setLoadingDetails(true);
      try {
        const res = await commands.getTrackerTaskDetails({
          projectId: originProjectId,
          taskKey: originTaskKey,
        });
        if (!isStillCurrent()) return;
        if (res.status === "ok" && res.data?.details) {
          setDetailsState({
            projectId: originProjectId,
            taskKey: originTaskKey,
            details: res.data.details,
          });
        } else {
          setDetailsState(null);
          if (res.status === "error") {
            const normalized = normalizeIpcError(
              res.error,
              "tracker.task_details",
              "get_tracker_task_details",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
            });
          }
        }
      } catch (err: unknown) {
        if (!isStillCurrent()) return;
        setDetailsState(null);
        const normalized = normalizeIpcError(
          err,
          "tracker.task_details",
          "get_tracker_task_details",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      } finally {
        if (isStillCurrent()) {
          setLoadingDetails(false);
        }
      }
    } else {
      setDetailsState(
        initialDetails
          ? { projectId: originProjectId, taskKey: originTaskKey, details: initialDetails }
          : null,
      );
      setLoadingDetails(false);
    }

    if (canLoadActions) {
      try {
        const res = await commands.getTrackerActions({
          projectId: originProjectId,
          task: {
            key: originTaskKey,
            title: task.title ?? null,
            taskType: task.taskType ?? null,
            branchHint: task.branchHint ?? null,
            statusLabel: task.statusLabel,
            statusCategory: task.statusCategory,
            priority: task.priority ?? null,
            url: task.url ?? null,
          },
        });
        if (!isStillCurrent()) return;
        if (res.status === "ok" && Array.isArray(res.data?.actions)) {
          setActionsState({
            projectId: originProjectId,
            taskKey: originTaskKey,
            actions: res.data.actions,
          });
        } else {
          setActionsState(null);
        }
      } catch {
        if (isStillCurrent()) {
          setActionsState(null);
        }
      }
    } else {
      setActionsState(null);
    }
  }, [
    projectId,
    task.key,
    task.title,
    task.taskType,
    task.branchHint,
    task.statusLabel,
    task.statusCategory,
    task.priority,
    task.url,
    canLoadDetails,
    canLoadActions,
    initialDetails,
    pushError,
  ]);

  useEffect(() => {
    // Immediately clear prior task's details/actions/feedback before starting the new fetch.
    setDetailsState((curr) =>
      curr && curr.projectId === projectId && curr.taskKey === task.key ? curr : null,
    );
    setActionsState((curr) =>
      curr && curr.projectId === projectId && curr.taskKey === task.key ? curr : null,
    );
    setActionFeedback(null);
    setConfirmAction(null);
    setCommentDraft("");
    void loadDetailsAndActions();
  }, [projectId, task.key, loadDetailsAndActions, refreshTrigger]);

  const handleAddComment = async (event: React.FormEvent) => {
    event.preventDefault();
    const text = commentDraft.trim();
    if (!text || postingComment || !isTauri()) return;

    const originProjectId = projectId;
    const originTaskKey = task.key;
    setPostingComment(true);
    setActionFeedback(null);
    try {
      const res = await commands.addTrackerComment({
        projectId: originProjectId,
        taskKey: originTaskKey,
        text,
      });
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;
      if (res.status === "ok") {
        setCommentDraft("");
        setActionFeedback(
          res.data.message ?? t.trackerCardCommentAdded.replace("{key}", originTaskKey),
        );
        await loadDetailsAndActions();
        await onTaskMutated?.();
      } else {
        const normalized = normalizeIpcError(res.error, "tracker.comment", "add_tracker_comment");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;
      const normalized = normalizeIpcError(err, "tracker.comment", "add_tracker_comment");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (projectIdRef.current === originProjectId && taskKeyRef.current === originTaskKey) {
        setPostingComment(false);
      }
    }
  };

  const executeProviderAction = async (action: TaskActionDescriptor) => {
    if (!isTauri() || runningActionId) return;
    const originProjectId = projectId;
    const originTaskKey = task.key;
    setConfirmAction(null);
    setRunningActionId(action.id);
    setActionFeedback(null);

    try {
      const res = await commands.runTrackerAction({
        projectId: originProjectId,
        actionId: action.id,
        task: {
          key: originTaskKey,
          title: task.title ?? null,
          taskType: task.taskType ?? null,
          branchHint: task.branchHint ?? null,
          statusLabel: task.statusLabel,
          statusCategory: task.statusCategory,
          priority: task.priority ?? null,
          url: task.url ?? null,
        },
      });
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;
      if (res.status === "ok") {
        if (res.data.message) {
          setActionFeedback(res.data.message);
        }
        if (res.data.openUrl && isSafeHttpUrl(res.data.openUrl)) {
          openSafeExternalUrl(res.data.openUrl);
        }
        await onTaskMutated?.();
      } else {
        const normalized = normalizeIpcError(res.error, "tracker.action", "run_tracker_action");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      }
    } catch (err: unknown) {
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;
      const normalized = normalizeIpcError(err, "tracker.action", "run_tracker_action");
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
    } finally {
      if (projectIdRef.current === originProjectId && taskKeyRef.current === originTaskKey) {
        setRunningActionId(null);
      }
    }
  };

  // Only consume details/actions matching the active `(projectId, task.key)`.
  const details =
    detailsState && detailsState.projectId === projectId && detailsState.taskKey === task.key
      ? detailsState.details
      : null;
  const actions =
    actionsState && actionsState.projectId === projectId && actionsState.taskKey === task.key
      ? actionsState.actions
      : [];

  const effectiveTitle = details?.title ?? task.title ?? null;
  const effectiveStatusLabel = details?.statusLabel ?? task.statusLabel;
  const effectiveStatusCategory = details?.statusLabel
    ? (details.statusCategory ?? task.statusCategory)
    : task.statusCategory;
  const effectivePriority = details?.priority ?? task.priority ?? null;
  const effectiveType = details?.taskType ?? task.taskType ?? null;
  const effectiveUrl = details?.url ?? task.url ?? null;
  const hasBrowserUrl = isSafeHttpUrl(effectiveUrl);

  const checklist = details?.checklist ?? [];
  const checklistDone = checklist.filter((c) => c.completed).length;
  const links = details?.links ?? [];
  const comments = details?.comments ?? [];
  const labels = details?.labels ?? [];

  return (
    <div
      data-testid="task-details-card"
      className="flex-1 min-h-0 overflow-y-auto rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4 text-xs"
    >
      {/* Header & Status */}
      <div className="space-y-2 border-b border-[var(--gq-border)] pb-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span
              data-testid="task-card-key"
              className="font-mono text-sm font-bold text-[var(--gq-text)]"
            >
              {task.key}
            </span>
            <span
              data-testid="task-card-status"
              className={`rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${getTaskStatusBadgeClass(effectiveStatusCategory)}`}
            >
              {effectiveStatusLabel}
            </span>
            {effectiveType && (
              <span className="rounded bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] text-[var(--gq-text-muted)]">
                {effectiveType}
              </span>
            )}
            {effectivePriority && (
              <span
                data-testid="task-card-priority"
                className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-2 py-0.5 text-[11px] text-[var(--gq-text-muted)]"
              >
                {t.trackerCardPriorityLabel}: {effectivePriority}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {matchedBranch ? (
              <button
                type="button"
                data-testid="task-card-switch-branch-btn"
                onClick={() => onSwitchBranch(matchedBranch)}
                className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-2.5 py-1 font-semibold text-white cursor-pointer"
              >
                {t.trackerCardSwitchBranch.replace("{branch}", matchedBranch.name)}
              </button>
            ) : (
              <button
                type="button"
                data-testid="task-card-create-branch-btn"
                onClick={() => onCreateBranch(task)}
                className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-2.5 py-1 font-semibold text-white cursor-pointer"
              >
                {t.branchesMyTasksCreateBranch}
              </button>
            )}

            {canTransition && (
              <button
                type="button"
                data-testid="task-card-transition-btn"
                onClick={() => onOpenTransition(task, effectiveUrl)}
                className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium text-[var(--gq-text)] cursor-pointer"
              >
                {t.trackerTransitionAction}
              </button>
            )}

            {hasBrowserUrl && (
              <button
                type="button"
                data-testid="task-card-open-browser-btn"
                onClick={() => openSafeExternalUrl(effectiveUrl)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 font-medium text-[var(--gq-accent-text)] cursor-pointer"
              >
                {t.trackerCardOpenInBrowser}
              </button>
            )}
          </div>
        </div>

        {effectiveTitle && (
          <h2 data-testid="task-card-title" className="text-base font-semibold text-[var(--gq-text)]">
            {effectiveTitle}
          </h2>
        )}
      </div>

      {actionFeedback && (
        <div
          role="status"
          data-testid="task-card-feedback"
          className="rounded-lg border border-emerald-500/40 bg-[var(--gq-success-soft)] px-3 py-2 text-xs text-[var(--gq-success)]"
        >
          {actionFeedback}
        </div>
      )}

      {loadingDetails ? (
        <p data-testid="task-card-loading" className="text-[var(--gq-text-muted)]">
          {t.trackerCardLoading}
        </p>
      ) : (
        <>
          {/* Metadata grid */}
          {(details?.assignee || details?.reporter || labels.length > 0) && (
            <dl className="grid grid-cols-1 sm:grid-cols-3 gap-3 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3">
              {details?.assignee && (
                <div>
                  <dt className="text-[11px] text-[var(--gq-text-subtle)]">
                    {t.trackerCardAssigneeLabel}
                  </dt>
                  <dd data-testid="task-card-assignee" className="mt-0.5 font-medium">
                    {details.assignee}
                  </dd>
                </div>
              )}
              {details?.reporter && (
                <div>
                  <dt className="text-[11px] text-[var(--gq-text-subtle)]">
                    {t.trackerCardReporterLabel}
                  </dt>
                  <dd className="mt-0.5 font-medium">{details.reporter}</dd>
                </div>
              )}
              {labels.length > 0 && (
                <div>
                  <dt className="text-[11px] text-[var(--gq-text-subtle)]">
                    {t.trackerCardLabelsTitle}
                  </dt>
                  <dd className="mt-1 flex flex-wrap gap-1">
                    {labels.map((lbl) => (
                      <span
                        key={lbl}
                        className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--gq-text-muted)]"
                      >
                        {lbl}
                      </span>
                    ))}
                  </dd>
                </div>
              )}
            </dl>
          )}

          {/* Description */}
          <section className="space-y-1.5">
            <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
              {t.trackerCardDescriptionTitle}
            </h3>
            {details?.description ? (
              <div
                data-testid="task-card-description"
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 whitespace-pre-wrap leading-relaxed text-[var(--gq-text)]"
              >
                {details.description}
              </div>
            ) : (
              <p className="text-[var(--gq-text-subtle)]">{t.trackerCardNoDescription}</p>
            )}
          </section>

          {/* Checklist */}
          {checklist.length > 0 && (
            <section data-testid="task-card-checklist" className="space-y-1.5">
              <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.trackerCardChecklistTitle
                  .replace("{done}", String(checklistDone))
                  .replace("{total}", String(checklist.length))}
              </h3>
              <ul className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 space-y-1.5">
                {checklist.map((item, idx) => (
                  <li key={`${idx}-${item.label}`} className="flex items-start gap-2">
                    <span
                      aria-hidden="true"
                      className={
                        item.completed
                          ? "text-[var(--gq-success)] font-bold"
                          : "text-[var(--gq-text-subtle)]"
                      }
                    >
                      {item.completed ? "☑" : "☐"}
                    </span>
                    <span
                      className={
                        item.completed
                          ? "line-through text-[var(--gq-text-muted)]"
                          : "text-[var(--gq-text)]"
                      }
                    >
                      {item.label}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {/* Links */}
          {links.length > 0 && (
            <section data-testid="task-card-links" className="space-y-1.5">
              <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.trackerCardLinksTitle}
              </h3>
              <ul className="space-y-1">
                {links.map((link, idx) => {
                  const safe = isSafeHttpUrl(link.url);
                  return (
                    <li key={`${idx}-${link.url}`} className="flex items-center gap-2">
                      {safe ? (
                        <button
                          type="button"
                          onClick={() => openSafeExternalUrl(link.url)}
                          className="text-[var(--gq-accent-text)] hover:underline text-left cursor-pointer"
                        >
                          ↗ {link.label}
                        </button>
                      ) : (
                        <span className="text-[var(--gq-text-muted)]">{link.label}</span>
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          )}

          {/* Custom Provider Actions */}
          {actions.length > 0 && (
            <section
              data-testid="task-card-actions"
              className="space-y-2 pt-2 border-t border-[var(--gq-border)]"
            >
              <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.trackerCardActionsTitle}
              </h3>
              <div className="flex flex-wrap gap-2">
                {actions.map((action) => (
                  <button
                    key={action.id}
                    type="button"
                    data-testid={`task-action-${action.id}`}
                    title={action.description ?? undefined}
                    disabled={runningActionId !== null}
                    onClick={() => {
                      if (action.requiresConfirmation) {
                        setConfirmAction(action);
                      } else {
                        void executeProviderAction(action);
                      }
                    }}
                    className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                  >
                    {runningActionId === action.id ? t.trackerCardActionRunning : action.label}
                  </button>
                ))}
              </div>
              {confirmAction && (
                <div
                  data-testid="task-action-confirm-box"
                  className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] p-2.5 flex flex-wrap items-center justify-between gap-2"
                >
                  <span className="text-[var(--gq-warning)] font-medium">
                    {t.trackerCardActionConfirm
                      .replace("{action}", confirmAction.label)
                      .replace("{key}", task.key)}
                  </span>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => setConfirmAction(null)}
                      className="rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] px-2 py-0.5 text-[11px] cursor-pointer"
                    >
                      {t.dashboardCancel}
                    </button>
                    <button
                      type="button"
                      data-testid="task-action-confirm-btn"
                      onClick={() => void executeProviderAction(confirmAction)}
                      className="rounded bg-[var(--gq-accent)] px-2.5 py-0.5 text-[11px] font-semibold text-white cursor-pointer"
                    >
                      {confirmAction.label}
                    </button>
                  </div>
                </div>
              )}
            </section>
          )}

          {/* Comments & Quick Comment Composer */}
          {(comments.length > 0 || canAddComment) && (
            <section className="space-y-2 pt-2 border-t border-[var(--gq-border)]">
              <h3 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.trackerCardCommentsTitle} ({comments.length})
              </h3>
              {comments.length === 0 ? (
                <p className="text-[var(--gq-text-subtle)]">{t.trackerCardCommentsEmpty}</p>
              ) : (
                <ul data-testid="task-card-comments" className="space-y-2">
                  {comments.map((comment, idx) => (
                    <li
                      key={comment.id ?? `${idx}-${comment.createdAt ?? ""}`}
                      className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 space-y-1"
                    >
                      {(comment.author || comment.createdAt) && (
                        <div className="flex items-center justify-between gap-2 text-[10px] text-[var(--gq-text-subtle)]">
                          <span className="font-semibold text-[var(--gq-text-muted)]">
                            {comment.author ?? ""}
                          </span>
                          <span>{comment.createdAt ?? ""}</span>
                        </div>
                      )}
                      <p className="whitespace-pre-wrap text-[var(--gq-text)]">{comment.body}</p>
                    </li>
                  ))}
                </ul>
              )}

              {canAddComment && (
                <form
                  onSubmit={(e) => void handleAddComment(e)}
                  data-testid="task-card-comment-form"
                  className="space-y-2 pt-1"
                >
                  <textarea
                    rows={2}
                    data-testid="task-card-comment-input"
                    value={commentDraft}
                    onChange={(e) => setCommentDraft(e.target.value)}
                    placeholder={t.trackerCardCommentPlaceholder.replace("{key}", task.key)}
                    className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)] resize-y"
                  />
                  <div className="flex justify-end">
                    <button
                      type="submit"
                      data-testid="task-card-comment-submit"
                      disabled={!commentDraft.trim() || postingComment}
                      className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-1 text-xs font-semibold text-white cursor-pointer"
                    >
                      {postingComment ? t.trackerCardAddingComment : t.trackerCardAddCommentBtn}
                    </button>
                  </div>
                </form>
              )}
            </section>
          )}
        </>
      )}
    </div>
  );
}
