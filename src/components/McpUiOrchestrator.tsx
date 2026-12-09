import { isTauri } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type BranchItem,
  type CreateBranchResult,
  type TransitionFieldValue,
  type TransitionTaskResult,
} from "../bindings";
import { useI18n } from "../i18n";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace, type StructuredErrorEntry } from "../store/workspaceStore";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { StructuredErrorCard } from "./StructuredErrorBanner";
import { TaskTransitionDialog } from "./TaskTransitionDialog";

function flattenTransitionFields(
  fields?: Partial<Record<string, TransitionFieldValue>>,
): Record<string, string | boolean | number | string[]> | undefined {
  if (!fields) return undefined;
  const out: Record<string, string | boolean | number | string[]> = {};
  let hasAny = false;
  for (const [key, val] of Object.entries(fields)) {
    if (!val) continue;
    hasAny = true;
    out[key] = val.value;
  }
  return hasAny ? out : undefined;
}

interface McpAddCommentDialogProps {
  requestId: string;
  projectId: string;
  taskKey: string;
  initialText: string;
  onSubmitted: (result: { commentId?: string | null; message?: string | null }) => Promise<void>;
  onCancel: () => Promise<void>;
}

function McpAddCommentDialog({
  requestId,
  projectId,
  taskKey,
  initialText,
  onSubmitted,
  onCancel,
}: McpAddCommentDialogProps) {
  const { t } = useI18n();
  const [text, setText] = useState(initialText);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const [submitError, setSubmitError] = useState<StructuredErrorEntry | null>(null);

  useEffect(() => {
    setText(initialText);
    submittingRef.current = false;
    setSubmitting(false);
    setSubmitError(null);
  }, [requestId, initialText]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        if (!submittingRef.current) {
          void onCancel();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onCancel]);

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = text.trim();
    if (!trimmed || submitting || submittingRef.current) return;

    if (!isTauri()) {
      submittingRef.current = true;
      setSubmitting(true);
      try {
        await onSubmitted({ commentId: "preview-comment", message: "Posted (preview)" });
      } finally {
        submittingRef.current = false;
        setSubmitting(false);
      }
      return;
    }

    submittingRef.current = true;
    setSubmitting(true);
    setSubmitError(null);
    try {
      const res = await commands.addTrackerComment({
        projectId,
        taskKey,
        text: trimmed,
      });
      if (res.status === "ok") {
        await onSubmitted({
          commentId: res.data.commentId ?? null,
          message: res.data.message ?? null,
        });
      } else {
        const normalized = normalizeIpcError(res.error, "tracker.comment", "add_tracker_comment");
        setSubmitError({
          id: `mcp-comment-err-${Date.now()}`,
          error: normalized.error,
          isFallback: normalized.isFallback,
          createdAt: new Date().toISOString(),
          projectId,
          transactionId: null,
        });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "tracker.comment", "add_tracker_comment");
      setSubmitError({
        id: `mcp-comment-err-${Date.now()}`,
        error: normalized.error,
        isFallback: normalized.isFallback,
        createdAt: new Date().toISOString(),
        projectId,
        transactionId: null,
      });
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="mcp-comment-dialog-title"
      data-testid="mcp-comment-dialog"
      className="fixed inset-0 z-[70] bg-slate-950/65 backdrop-blur-xs flex items-center justify-center p-4"
    >
      <form
        onSubmit={(e) => void handleSubmit(e)}
        className="w-full max-w-lg rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl flex flex-col overflow-hidden"
      >
        <div className="flex items-start justify-between gap-3 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
          <div className="space-y-1">
            <div className="flex items-center gap-2">
              <span className="rounded-full bg-[var(--gq-accent)] px-2 py-0.5 text-[10px] font-semibold text-white">
                {t.mcpBannerBadge}
              </span>
              <h3
                id="mcp-comment-dialog-title"
                className="text-sm font-semibold text-[var(--gq-text)]"
              >
                {t.mcpCommentDialogTitle.replace("{key}", taskKey)}
              </h3>
            </div>
            <p className="text-xs text-[var(--gq-text-muted)]">{t.mcpCommentDialogSubtitle}</p>
          </div>
          <button
            type="button"
            disabled={submitting}
            onClick={() => {
              if (!submittingRef.current) void onCancel();
            }}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.dashboardCancel}
          </button>
        </div>

        <div className="p-5 space-y-3 text-xs">
          {submitError && (
            <div data-testid="mcp-comment-submit-error">
              <StructuredErrorCard entry={submitError} onDismiss={() => setSubmitError(null)} />
            </div>
          )}

          <label className="block space-y-1">
            <span className="font-medium text-[var(--gq-text)]">{t.mcpCommentTextLabel}</span>
            <textarea
              data-testid="mcp-comment-textarea"
              rows={5}
              value={text}
              disabled={submitting}
              onChange={(e) => setText(e.target.value)}
              className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)] resize-y"
            />
          </label>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
          <button
            type="button"
            data-testid="mcp-comment-cancel-btn"
            disabled={submitting}
            onClick={() => {
              if (!submittingRef.current) void onCancel();
            }}
            className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.dashboardCancel}
          </button>
          <button
            type="submit"
            data-testid="mcp-comment-submit-btn"
            disabled={submitting || !text.trim()}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 text-xs font-semibold text-white cursor-pointer"
          >
            {submitting ? t.mcpCommentPosting : t.mcpCommentPostBtn}
          </button>
        </div>
      </form>
    </div>
  );
}

/**
 * Shell-level Human-in-the-Loop UI orchestrator rendering modal MCP prompts
 * (`prepare_create_branch`, `transition_task`, `add_task_comment`) identically
 * across both Classic and Modern layouts.
 *
 * `prepare_commit` and `show_diff` are handled directly inside `ChangesCommitView`.
 */
export function McpUiOrchestrator() {
  const { t } = useI18n();
  const {
    activeMcpUiRequest,
    branchTreesByProject,
    myTasksByProject,
    resolveMcpUiRequest,
    refreshDashboard,
    refreshTasks,
  } = useWorkspace();

  const resolvedRequestIdRef = useRef<string | null>(null);
  // Per-request frozen task metadata captured strictly from `myTasksByProject[request.projectId]`
  // (never from the previously active project) and frozen once resolved for that requestId.
  const frozenTaskByRequestRef = useRef<{
    requestId: string;
    task: (typeof myTasksByProject)[string][number] | null;
    captured: boolean;
  } | null>(null);

  const activeRequestId = activeMcpUiRequest?.requestId ?? null;
  const activeRequestProjectId = activeMcpUiRequest?.projectId ?? null;
  const activeRequestRef = useRef(activeMcpUiRequest);
  activeRequestRef.current = activeMcpUiRequest;

  const projectTasksForRequest =
    activeRequestProjectId !== null ? myTasksByProject[activeRequestProjectId] : undefined;

  const frozenMatchedTask = useMemo(() => {
    const req = activeRequestRef.current;
    if (!req) {
      frozenTaskByRequestRef.current = null;
      return null;
    }
    if (frozenTaskByRequestRef.current?.requestId === req.requestId && frozenTaskByRequestRef.current.captured) {
      return frozenTaskByRequestRef.current.task;
    }
    const targetTaskKey =
      req.payload.kind === "PREPARE_CREATE_BRANCH"
        ? (req.payload.taskKey ?? null)
        : req.payload.kind === "TRANSITION_TASK"
          ? req.payload.taskKey
          : null;
    if (!targetTaskKey) {
      frozenTaskByRequestRef.current = { requestId: req.requestId, task: null, captured: true };
      return null;
    }
    // Wait until the requested project's own task list is available so we never leak
    // metadata from the previously selected project.
    if (projectTasksForRequest === undefined) {
      frozenTaskByRequestRef.current = { requestId: req.requestId, task: null, captured: false };
      return null;
    }
    const found =
      projectTasksForRequest.find(
        (item) => item.key.toLowerCase() === targetTaskKey.toLowerCase(),
      ) ?? null;
    frozenTaskByRequestRef.current = { requestId: req.requestId, task: found, captured: true };
    return found;
  }, [activeRequestId, projectTasksForRequest]);

  const frozenPrefilledFields = useMemo(() => {
    const req = activeRequestRef.current;
    if (!req || req.payload.kind !== "TRANSITION_TASK") {
      return undefined;
    }
    return flattenTransitionFields(req.payload.fields);
    // Intentionally keyed ONLY on `activeRequestId` to keep dialog props referentially stable
    // across background updates for the lifetime of a single MCP request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeRequestId]);

  const branchBanner = useMemo(() => {
    const req = activeRequestRef.current;
    if (!req || req.payload.kind !== "PREPARE_CREATE_BRANCH") return null;
    return {
      title: t.mcpCreateBranchBannerTitle,
      subtitle: t.mcpCreateBranchBannerSubtitle,
      taskKey: req.payload.taskKey ?? null,
      transitionToInProgress: Boolean(req.payload.transitionToInProgress),
    };
  }, [activeRequestId, t.mcpCreateBranchBannerTitle, t.mcpCreateBranchBannerSubtitle]);

  const transitionBanner = useMemo(() => {
    const req = activeRequestRef.current;
    if (!req || req.payload.kind !== "TRANSITION_TASK") return null;
    return {
      title: t.mcpTransitionBannerTitle,
      subtitle: t.mcpTransitionBannerSubtitle.replace("{key}", req.payload.taskKey),
      reason: req.payload.reason ?? null,
    };
  }, [activeRequestId, t.mcpTransitionBannerTitle, t.mcpTransitionBannerSubtitle]);

  useEffect(() => {
    if (
      activeMcpUiRequest &&
      resolvedRequestIdRef.current &&
      resolvedRequestIdRef.current !== activeMcpUiRequest.requestId
    ) {
      resolvedRequestIdRef.current = null;
    }
  }, [activeMcpUiRequest]);

  const requestBranchTree =
    activeRequestProjectId !== null ? (branchTreesByProject[activeRequestProjectId] ?? null) : null;

  const availableStartPoints: BranchItem[] = useMemo(() => {
    if (!requestBranchTree) return [];
    const seen = new Set<string>();
    const out: BranchItem[] = [];
    for (const b of [...requestBranchTree.local, ...requestBranchTree.remotes]) {
      if (!seen.has(b.refname)) {
        seen.add(b.refname);
        out.push(b);
      }
    }
    return out;
  }, [requestBranchTree]);

  if (!activeMcpUiRequest) {
    return null;
  }

  const { requestId, projectId, payload } = activeMcpUiRequest;

  if (payload.kind === "PREPARE_CREATE_BRANCH") {
    const matchedTask = frozenMatchedTask;

    const handleCreated = async (
      result: CreateBranchResult,
      options?: { transitionToInProgress?: boolean },
    ) => {
      resolvedRequestIdRef.current = requestId;

      let taskTransitioned: boolean | null = null;
      let taskTransitionError: string | null = null;

      if (options?.transitionToInProgress && payload.taskKey) {
        if (!isTauri()) {
          taskTransitioned = true;
        } else {
          try {
            const trList = await commands.getTrackerTransitions({
              projectId,
              taskKey: payload.taskKey,
            });
            if (trList.status === "ok") {
              const target =
                trList.data.transitions.find(
                  (tr) =>
                    tr.targetCategory === "in_progress" ||
                    tr.name.toLowerCase().includes("progress") ||
                    (tr.targetStatus && tr.targetStatus.toLowerCase().includes("progress")),
                ) ?? null;
              if (target) {
                const trRes = await commands.transitionTrackerTask({
                  projectId,
                  taskKey: payload.taskKey,
                  transitionId: target.id,
                  fields: {},
                });
                if (trRes.status === "ok" && trRes.data.success) {
                  taskTransitioned = true;
                } else {
                  taskTransitioned = false;
                  taskTransitionError =
                    trRes.status === "ok"
                      ? (trRes.data.message ?? "Task transition requires additional fields.")
                      : trRes.error.message;
                }
              } else {
                taskTransitioned = false;
                taskTransitionError = `No 'In Progress' transition available for ${payload.taskKey}.`;
              }
            } else {
              taskTransitioned = false;
              taskTransitionError = trList.error.message;
            }
          } catch (err: unknown) {
            taskTransitioned = false;
            taskTransitionError = err instanceof Error ? err.message : String(err);
          }
        }
      }

      await resolveMcpUiRequest(requestId, {
        kind: "CREATE_BRANCH",
        status: "created",
        branchName: result.branchName,
        taskTransitioned,
        taskTransitionError,
      });

      void Promise.all([
        refreshDashboard(projectId),
        refreshTasks(projectId, { force: true }),
      ]);
    };

    const handleClose = () => {
      if (resolvedRequestIdRef.current === requestId) {
        return;
      }
      resolvedRequestIdRef.current = requestId;
      void resolveMcpUiRequest(requestId, {
        kind: "CREATE_BRANCH",
        status: "cancelled",
        branchName: payload.branchName,
      });
    };

    return (
      <CreateBranchDialog
        key={`mcp-create-branch-${requestId}`}
        open
        projectId={projectId}
        availableStartPoints={availableStartPoints}
        initialTaskKey={payload.taskKey ?? null}
        initialTaskType={matchedTask?.taskType ?? null}
        initialTask={matchedTask}
        initialCustomBranchName={payload.branchName}
        mcpBanner={branchBanner}
        onClose={handleClose}
        onCreated={handleCreated}
      />
    );
  }

  if (payload.kind === "TRANSITION_TASK") {
    const matchedTask = frozenMatchedTask;
    const prefilled = frozenPrefilledFields;

    const handleTransitioned = async (result: TransitionTaskResult) => {
      resolvedRequestIdRef.current = requestId;
      await resolveMcpUiRequest(requestId, {
        kind: "TRANSITION_TASK",
        status: "transitioned",
        taskKey: result.taskKey,
        transitionId: result.transitionId,
        newStatusLabel: result.newStatusLabel ?? null,
        newStatusCategory: result.newStatusCategory ?? null,
      });
      void refreshTasks(projectId, { force: true });
    };

    const handleClose = () => {
      if (resolvedRequestIdRef.current === requestId) {
        return;
      }
      resolvedRequestIdRef.current = requestId;
      void resolveMcpUiRequest(requestId, {
        kind: "TRANSITION_TASK",
        status: "cancelled",
        taskKey: payload.taskKey,
        transitionId: payload.transitionId,
      });
    };

    return (
      <TaskTransitionDialog
        key={`mcp-transition-${requestId}`}
        open
        projectId={projectId}
        taskKey={payload.taskKey}
        taskTitle={matchedTask?.title ?? null}
        taskUrl={matchedTask?.url ?? null}
        currentStatusLabel={matchedTask?.statusLabel ?? null}
        initialTransitionId={payload.transitionId}
        prefilledFields={prefilled}
        mcpBanner={transitionBanner}
        onClose={handleClose}
        onTransitioned={handleTransitioned}
      />
    );
  }

  if (payload.kind === "ADD_TASK_COMMENT") {
    return (
      <McpAddCommentDialog
        key={`mcp-comment-${requestId}`}
        requestId={requestId}
        projectId={projectId}
        taskKey={payload.taskKey}
        initialText={payload.text}
        onSubmitted={async (res) => {
          resolvedRequestIdRef.current = requestId;
          await resolveMcpUiRequest(requestId, {
            kind: "ADD_TASK_COMMENT",
            status: "commented",
            taskKey: payload.taskKey,
            commentId: res.commentId ?? null,
            message: res.message ?? null,
          });
          void refreshTasks(projectId, { force: true });
        }}
        onCancel={async () => {
          if (resolvedRequestIdRef.current === requestId) return;
          resolvedRequestIdRef.current = requestId;
          await resolveMcpUiRequest(requestId, {
            kind: "ADD_TASK_COMMENT",
            status: "cancelled",
            taskKey: payload.taskKey,
          });
        }}
      />
    );
  }

  return null;
}
