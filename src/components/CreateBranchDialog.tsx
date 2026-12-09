import { isTauri } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type BranchItem,
  type BranchNamePreview,
  type BranchNamingRulesResponse,
  type CreateBranchResult,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { inspectTemplatePlaceholders, type TaskTrackerBranchItem } from "../lib/branches";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace, type StructuredErrorEntry } from "../store/workspaceStore";
import { StructuredErrorCard } from "./StructuredErrorBanner";

export interface CreateBranchDialogProps {
  open: boolean;
  projectId: string;
  initialStartPoint?: string | null;
  availableStartPoints: BranchItem[];
  initialTaskKey?: string | null;
  initialTaskType?: string | null;
  initialTask?: TaskTrackerBranchItem | null;
  /** Optional explicit branch name to pre-fill in custom mode (e.g. from MCP `prepare_create_branch`). */
  initialCustomBranchName?: string | null;
  /** Optional MCP Human-in-the-Loop request context banner & task transition toggle. */
  mcpBanner?: {
    title: string;
    subtitle: string;
    taskKey?: string | null;
    transitionToInProgress?: boolean;
  } | null;
  onClose: () => void;
  onCreated: (
    result: CreateBranchResult,
    options?: { transitionToInProgress?: boolean },
  ) => Promise<void> | void;
}

type InputMode = "template" | "custom";

function buildBrowserPreviewFallback(
  projectId: string,
  candidateRaw: string,
  t: Messages,
): BranchNamePreview {
  const candidate = candidateRaw.trim();
  const errors: string[] = [];
  if (!candidate) {
    errors.push(t.createBranchFallbackEmptyError);
  } else if (
    /\s/.test(candidate) ||
    candidate.startsWith("-") ||
    candidate.startsWith("/") ||
    candidate.endsWith("/") ||
    candidate.includes("..")
  ) {
    errors.push(t.createBranchFallbackInvalidRefError);
  }
  const isValid = errors.length === 0;
  return {
    projectId,
    candidate,
    selectedTemplateKey: null,
    selectedTemplate: null,
    usedFreeText: true,
    isConfigured: false,
    strict: false,
    isValidGitRef: isValid,
    matchesRegex: true,
    blockedByStrictRule: false,
    canCreate: isValid,
    missingPlaceholders: [],
    unknownPlaceholders: [],
    validationHint: null,
    errors,
    warnings: [],
  };
}

export function CreateBranchDialog({
  open,
  projectId,
  initialStartPoint = null,
  availableStartPoints,
  initialTaskKey = null,
  initialTaskType = null,
  initialTask = null,
  initialCustomBranchName = null,
  mcpBanner = null,
  onClose,
  onCreated,
}: CreateBranchDialogProps) {
  const { t } = useI18n();
  const { pushError } = useWorkspace();

  const [rules, setRules] = useState<BranchNamingRulesResponse | null>(null);
  const [rulesLoading, setRulesLoading] = useState(false);

  const [mode, setMode] = useState<InputMode>("custom");
  const [templateKey, setTemplateKey] = useState<string>("");
  const [taskKey, setTaskKey] = useState<string>(initialTaskKey ?? "");
  const [nameInput, setNameInput] = useState<string>("");
  const [userInput, setUserInput] = useState<string>("");
  const [dateInput, setDateInput] = useState<string>("");
  const [customBranchName, setCustomBranchName] = useState<string>("");
  const [startPoint, setStartPoint] = useState<string>(initialStartPoint ?? "");
  const [checkout, setCheckout] = useState<boolean>(true);
  const [push, setPush] = useState<boolean>(false);
  const [transitionToInProgress, setTransitionToInProgress] = useState<boolean>(
    Boolean(mcpBanner?.transitionToInProgress),
  );

  const [preview, setPreview] = useState<BranchNamePreview | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const [submitError, setSubmitError] = useState<StructuredErrorEntry | null>(null);
  const [trackerBranchSuggestion, setTrackerBranchSuggestion] = useState<string | null>(null);

  const rulesReqSeqRef = useRef(0);
  const previewReqSeqRef = useRef(0);
  const trackerBranchSeqRef = useRef(0);
  const projectIdRef = useRef(projectId);
  projectIdRef.current = projectId;
  const initializedOpenKeyRef = useRef<string | null>(null);
  const initialTaskRef = useRef(initialTask);
  initialTaskRef.current = initialTask;
  const initialTaskTypeRef = useRef(initialTaskType);
  initialTaskTypeRef.current = initialTaskType;
  const initialTransitionToInProgressRef = useRef(Boolean(mcpBanner?.transitionToInProgress));
  initialTransitionToInProgressRef.current = Boolean(mcpBanner?.transitionToInProgress);

  // Escape closes only this dialog without closing Classic overlay underneath,
  // and is disabled once branch creation has started.
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        if (!submittingRef.current) {
          onClose();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  // Reset form state and load branchNaming rules ONLY when the dialog opens for a new session
  // (never resetting or clearing submittingRef on background task-tracker refreshes).
  useEffect(() => {
    if (!open) {
      initializedOpenKeyRef.current = null;
      return;
    }
    if (submittingRef.current) {
      return;
    }
    const openKey = `${projectId}\0${initialTaskKey ?? ""}\0${initialCustomBranchName ?? ""}\0${initialStartPoint ?? ""}`;
    if (initializedOpenKeyRef.current === openKey) {
      return;
    }
    initializedOpenKeyRef.current = openKey;

    const snapshotTask = initialTaskRef.current;
    const snapshotTaskType = initialTaskTypeRef.current;

    setTaskKey(initialTaskKey ?? "");
    setNameInput("");
    setDateInput("");
    setCustomBranchName(initialCustomBranchName ?? "");
    setStartPoint(initialStartPoint ?? "");
    setCheckout(true);
    setPush(false);
    setTransitionToInProgress(initialTransitionToInProgressRef.current);
    setPreview(null);
    setSubmitError(null);
    setTrackerBranchSuggestion(null);

    if (!isTauri()) {
      setRules(null);
      setRulesLoading(false);
      setMode("custom");
      setTemplateKey("");
      setUserInput("");
      if (!initialCustomBranchName && snapshotTask?.branchHint) {
        setCustomBranchName(snapshotTask.branchHint);
        setTrackerBranchSuggestion(snapshotTask.branchHint);
      }
      return;
    }

    const originProjectId = projectId;
    const seq = ++rulesReqSeqRef.current;
    const trackerSeq = ++trackerBranchSeqRef.current;
    let hasTemplatesLoaded = false;

    if (snapshotTask) {
      void commands
        .getTrackerBranchName({
          projectId: originProjectId,
          task: {
            key: snapshotTask.key,
            title: snapshotTask.title ?? null,
            taskType: snapshotTask.taskType ?? null,
            branchHint: snapshotTask.branchHint ?? null,
            statusLabel: snapshotTask.statusLabel,
            statusCategory: snapshotTask.statusCategory,
            priority: snapshotTask.priority ?? null,
            url: snapshotTask.url ?? null,
          },
        })
        .then((res) => {
          if (
            trackerBranchSeqRef.current !== trackerSeq ||
            projectIdRef.current !== originProjectId
          ) {
            return;
          }
          if (res.status === "ok" && res.data?.branchName) {
            setTrackerBranchSuggestion(res.data.branchName);
            if (!hasTemplatesLoaded) {
              setCustomBranchName((prev) => (prev.trim() ? prev : res.data.branchName!));
            }
          }
        })
        .catch(() => {
          // Non-fatal fallback
        });
    }

    setRulesLoading(true);
    void commands
      .getBranchNamingRules(originProjectId)
      .then((res) => {
        if (rulesReqSeqRef.current !== seq || projectIdRef.current !== originProjectId) return;
        if (res.status === "ok") {
          const loaded = res.data;
          setRules(loaded);
          setUserInput(loaded.resolvedUserHandle ?? "");
          const templates = loaded.availableTemplates ?? [];
          if (initialCustomBranchName?.trim()) {
            // Preserve the explicit pre-filled branch name (e.g. from MCP `prepare_create_branch`)
            // while still showing templates & live `branchNaming` validation.
            setMode("custom");
            setTemplateKey(templates.find((entry) => entry.isDefault)?.key ?? templates[0]?.key ?? "");
          } else if (loaded.isConfigured && templates.length > 0) {
            hasTemplatesLoaded = true;
            setMode("template");
            if (snapshotTaskType) {
              const typeLower = snapshotTaskType.trim().toLowerCase();
              const matched = templates.find(
                (entry) =>
                  entry.key.toLowerCase() === typeLower ||
                  (typeLower === "bug" && entry.key.toLowerCase() === "bugfix") ||
                  ((typeLower === "story" || typeLower === "task") &&
                    entry.key.toLowerCase() === "feature"),
              );
              setTemplateKey(
                matched?.key ?? templates.find((entry) => entry.isDefault)?.key ?? templates[0].key,
              );
            } else {
              setTemplateKey(templates.find((entry) => entry.isDefault)?.key ?? templates[0].key);
            }
          } else {
            setMode("custom");
            setTemplateKey("");
          }
        } else {
          setRules(null);
          setMode("custom");
          const normalized = normalizeIpcError(
            res.error,
            "branch.naming.rules",
            "get_branch_naming_rules",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
          });
        }
      })
      .catch((err: unknown) => {
        if (rulesReqSeqRef.current !== seq || projectIdRef.current !== originProjectId) return;
        setRules(null);
        setMode("custom");
        const normalized = normalizeIpcError(
          err,
          "branch.naming.rules",
          "get_branch_naming_rules",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      })
      .finally(() => {
        if (rulesReqSeqRef.current === seq && projectIdRef.current === originProjectId) {
          setRulesLoading(false);
        }
      });
  }, [open, projectId, initialStartPoint, initialTaskKey, initialCustomBranchName, pushError]);

  const availableTemplates = useMemo(() => rules?.availableTemplates ?? [], [rules]);
  const hasTemplates = Boolean(rules?.isConfigured && availableTemplates.length > 0);

  const activeTemplateString = useMemo(() => {
    if (mode !== "template") return null;
    const found = availableTemplates.find((entry) => entry.key === templateKey);
    return found?.template ?? rules?.rules.defaultTemplate ?? null;
  }, [mode, availableTemplates, templateKey, rules?.rules.defaultTemplate]);

  const placeholders = useMemo(
    () => inspectTemplatePlaceholders(activeTemplateString),
    [activeTemplateString],
  );

  // Clear any previous inline submit error when the user edits branch inputs
  useEffect(() => {
    setSubmitError(null);
  }, [mode, templateKey, taskKey, nameInput, userInput, dateInput, customBranchName, startPoint]);

  // Live preview & validation via backend `preview_branch_name`
  useEffect(() => {
    if (!open || rulesLoading) return;

    if (!isTauri()) {
      setPreview(buildBrowserPreviewFallback(projectId, customBranchName, t));
      setPreviewLoading(false);
      return;
    }

    const originProjectId = projectId;
    const seq = ++previewReqSeqRef.current;
    setPreviewLoading(true);

    const request =
      mode === "custom"
        ? {
            projectId: originProjectId,
            customBranchName,
          }
        : {
            projectId: originProjectId,
            templateKey: templateKey || null,
            taskType: templateKey ? null : initialTaskType || null,
            taskKey: taskKey.trim() || null,
            name: nameInput.trim() || null,
            user: userInput.trim() || null,
            date: dateInput.trim() || null,
          };

    void commands
      .previewBranchName(request)
      .then((res) => {
        if (previewReqSeqRef.current !== seq || projectIdRef.current !== originProjectId) return;
        if (res.status === "ok") {
          setPreview(res.data);
        } else {
          setPreview(null);
          const normalized = normalizeIpcError(
            res.error,
            "branch.naming.preview",
            "preview_branch_name",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: originProjectId,
          });
        }
      })
      .catch((err: unknown) => {
        if (previewReqSeqRef.current !== seq || projectIdRef.current !== originProjectId) return;
        setPreview(null);
        const normalized = normalizeIpcError(
          err,
          "branch.naming.preview",
          "preview_branch_name",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
      })
      .finally(() => {
        if (previewReqSeqRef.current === seq && projectIdRef.current === originProjectId) {
          setPreviewLoading(false);
        }
      });
  }, [
    open,
    rulesLoading,
    projectId,
    mode,
    templateKey,
    initialTaskType,
    taskKey,
    nameInput,
    userInput,
    dateInput,
    customBranchName,
    pushError,
    t,
  ]);

  if (!open) return null;

  const canSubmit = Boolean(preview?.canCreate) && !previewLoading && !rulesLoading && !submitting;

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!canSubmit || submittingRef.current) return;

    if (!isTauri()) {
      const fakeBranchName = preview?.candidate || customBranchName.trim();
      submittingRef.current = true;
      setSubmitting(true);
      try {
        await onCreated(
          {
            projectId,
            branchName: fakeBranchName,
            oid: "0000000000000000000000000000000000000000",
            checkedOut: checkout,
            pushed: push,
            remote: push ? "origin" : null,
            upstream: push ? `origin/${fakeBranchName}` : null,
            pushResult: null,
            warnings: preview?.warnings ?? [],
          },
          { transitionToInProgress },
        );
        onClose();
      } finally {
        submittingRef.current = false;
        setSubmitting(false);
      }
      return;
    }

    const originProjectId = projectId;
    const validatedCandidate = preview?.candidate.trim() ?? "";
    submittingRef.current = true;
    setSubmitting(true);
    setSubmitError(null);
    try {
      // Submit the exact validated preview candidate in `branchName` so `{date}` overrides
      // (and UTC date rollovers) always create the exact ref the user previewed and approved,
      // while the backend still enforces validationRegex, strict mode, and Git ref format.
      const request =
        mode === "custom"
          ? {
              projectId: originProjectId,
              branchName: validatedCandidate || customBranchName.trim(),
              startPoint: startPoint.trim() || null,
              checkout,
              push,
            }
          : {
              projectId: originProjectId,
              branchName: validatedCandidate || null,
              templateKey: templateKey || null,
              taskType: templateKey ? null : initialTaskType || null,
              taskKey: taskKey.trim() || null,
              name: nameInput.trim() || null,
              user: userInput.trim() || null,
              startPoint: startPoint.trim() || null,
              checkout,
              push,
            };

      const res = await commands.createBranch(request);
      if (projectIdRef.current !== originProjectId) {
        return;
      }
      if (res.status === "ok") {
        await onCreated(res.data, { transitionToInProgress });
        onClose();
      } else {
        const normalized = normalizeIpcError(res.error, "branch.create", "create_branch");
        setSubmitError({
          id: `create-branch-err-${Date.now()}`,
          error: normalized.error,
          isFallback: normalized.isFallback,
          createdAt: new Date().toISOString(),
          projectId: originProjectId,
          transactionId: null,
        });
      }
    } catch (err: unknown) {
      if (projectIdRef.current !== originProjectId) {
        return;
      }
      const normalized = normalizeIpcError(err, "branch.create", "create_branch");
      setSubmitError({
        id: `create-branch-err-${Date.now()}`,
        error: normalized.error,
        isFallback: normalized.isFallback,
        createdAt: new Date().toISOString(),
        projectId: originProjectId,
        transactionId: null,
      });
    } finally {
      submittingRef.current = false;
      if (projectIdRef.current === originProjectId) {
        setSubmitting(false);
      }
    }
  };

  const showTaskKeyInput =
    mode === "template" && (placeholders.hasTaskKey || (!placeholders.hasName && !placeholders.hasUser));
  const showNameInput = mode === "template" && placeholders.hasName;
  const showUserInput = mode === "template" && placeholders.hasUser;
  const showDateInput = mode === "template" && placeholders.hasDate;

  const isStrict = preview?.strict ?? rules?.rules.strict ?? false;
  const isConfigured = preview?.isConfigured ?? rules?.isConfigured ?? false;
  const validationHint = preview?.validationHint ?? rules?.rules.validationHint ?? null;
  const validationRegex = rules?.rules.validationRegex ?? null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="create-branch-dialog-title"
      data-testid="create-branch-dialog"
      className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
    >
      <form
        onSubmit={(e) => void handleSubmit(e)}
        className="w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl flex flex-col"
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-3 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
          <div>
            <h3 id="create-branch-dialog-title" className="text-sm font-semibold text-[var(--gq-text)]">
              {t.createBranchTitle}
            </h3>
            <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">{t.createBranchSubtitle}</p>
          </div>
          <button
            type="button"
            disabled={submitting}
            onClick={() => {
              if (!submittingRef.current) onClose();
            }}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.dashboardCancel}
          </button>
        </div>

        {/* Body */}
        <div className="p-5 space-y-4 text-xs">
          {/* MCP Human-in-the-Loop Request Banner */}
          {mcpBanner && (
            <div
              data-testid="mcp-create-branch-banner"
              className="rounded-xl border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)]/50 px-3.5 py-2.5 space-y-1"
            >
              <div className="flex items-center gap-2">
                <span className="rounded-full bg-[var(--gq-accent)] px-2 py-0.5 text-[10px] font-semibold text-white">
                  {t.mcpBannerBadge}
                </span>
                <span className="font-semibold text-[var(--gq-text)]">{mcpBanner.title}</span>
              </div>
              <p className="text-[11px] text-[var(--gq-text-muted)]">{mcpBanner.subtitle}</p>
            </div>
          )}

          {/* Inline structured error surfaced directly inside the dialog so users can read & correct input */}
          {submitError && (
            <div data-testid="create-branch-submit-error">
              <StructuredErrorCard
                entry={submitError}
                onDismiss={() => setSubmitError(null)}
                onActionTriggered={(action) => {
                  if (action.kind === "RETRY") {
                    setSubmitError(null);
                  } else if (
                    action.kind === "OPEN_SETTINGS" ||
                    action.kind === "OPEN_SSH_KEY_MANAGER"
                  ) {
                    setSubmitError(null);
                    onClose();
                  }
                }}
              />
            </div>
          )}

          {/* Tracker provider branch name suggestion */}
          {trackerBranchSuggestion && (
            <div
              data-testid="create-branch-tracker-suggestion"
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2"
            >
              <span className="text-[11px] text-[var(--gq-text-muted)]">
                {t.createBranchTrackerSuggestionLabel}:{" "}
                <strong className="font-mono text-[var(--gq-text)]">
                  {trackerBranchSuggestion}
                </strong>
              </span>
              <button
                type="button"
                data-testid="create-branch-use-tracker-suggestion-btn"
                onClick={() => {
                  setMode("custom");
                  setCustomBranchName(trackerBranchSuggestion);
                }}
                className="rounded border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--gq-accent-text)] cursor-pointer"
              >
                {t.createBranchUseTrackerSuggestion.replace("{branch}", trackerBranchSuggestion)}
              </button>
            </div>
          )}

          {/* Mode Switcher when branchNaming templates are configured */}
          {hasTemplates && (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div
                role="group"
                aria-label={t.createBranchTemplateLabel}
                className="inline-flex rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-0.5"
              >
                <button
                  type="button"
                  data-testid="create-branch-mode-template"
                  aria-pressed={mode === "template"}
                  onClick={() => setMode("template")}
                  className={
                    mode === "template"
                      ? "rounded-md bg-[var(--gq-accent-soft)] px-3 py-1 font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded-md px-3 py-1 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {t.createBranchModeTemplate}
                </button>
                <button
                  type="button"
                  data-testid="create-branch-mode-custom"
                  aria-pressed={mode === "custom"}
                  onClick={() => setMode("custom")}
                  className={
                    mode === "custom"
                      ? "rounded-md bg-[var(--gq-accent-soft)] px-3 py-1 font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded-md px-3 py-1 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {t.createBranchModeCustom}
                </button>
              </div>

              <span
                data-testid="create-branch-policy-badge"
                className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                  isStrict
                    ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                    : "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]"
                }`}
              >
                {isStrict ? t.createBranchPolicyStrict : t.createBranchPolicySoft}
              </span>
            </div>
          )}

          {!hasTemplates && (
            <div className="flex items-center justify-end">
              <span
                data-testid="create-branch-policy-badge"
                className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                  isConfigured
                    ? isStrict
                      ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                      : "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]"
                    : "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]"
                }`}
              >
                {isConfigured
                  ? isStrict
                    ? t.createBranchPolicyStrict
                    : t.createBranchPolicySoft
                  : t.createBranchPolicyFreeText}
              </span>
            </div>
          )}

          {mode === "template" && hasTemplates ? (
            <div className="space-y-3">
              {/* Template selector */}
              <label className="block space-y-1">
                <span className="font-medium text-[var(--gq-text)]">
                  {t.createBranchTemplateLabel}
                </span>
                <select
                  data-testid="create-branch-template-select"
                  value={templateKey}
                  onChange={(e) => setTemplateKey(e.target.value)}
                  className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
                >
                  {availableTemplates.map((entry) => (
                    <option key={entry.key} value={entry.key}>
                      {entry.key}: {entry.template}
                    </option>
                  ))}
                </select>
              </label>

              {/* Token inputs */}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                {showTaskKeyInput && (
                  <label className="block space-y-1">
                    <span className="font-medium text-[var(--gq-text)]">
                      {t.createBranchTaskKeyLabel}
                    </span>
                    <input
                      type="text"
                      data-testid="create-branch-input-taskKey"
                      value={taskKey}
                      onChange={(e) => setTaskKey(e.target.value)}
                      placeholder={t.createBranchTaskKeyPlaceholder}
                      className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
                    />
                  </label>
                )}

                {showNameInput && (
                  <label className="block space-y-1">
                    <span className="font-medium text-[var(--gq-text)]">
                      {t.createBranchNameLabel}
                    </span>
                    <input
                      type="text"
                      data-testid="create-branch-input-name"
                      value={nameInput}
                      onChange={(e) => setNameInput(e.target.value)}
                      placeholder={t.createBranchNamePlaceholder}
                      className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
                    />
                    {placeholders.nameTransform && (
                      <span className="block text-[11px] text-[var(--gq-text-subtle)]">
                        {t.createBranchNameTransformHint.replace(
                          "{transform}",
                          placeholders.nameTransform,
                        )}
                      </span>
                    )}
                  </label>
                )}

                {showUserInput && (
                  <label className="block space-y-1">
                    <span className="font-medium text-[var(--gq-text)]">
                      {t.createBranchUserLabel}
                    </span>
                    <input
                      type="text"
                      data-testid="create-branch-input-user"
                      value={userInput}
                      onChange={(e) => setUserInput(e.target.value)}
                      placeholder={t.createBranchUserPlaceholder}
                      className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
                    />
                  </label>
                )}

                {showDateInput && (
                  <label className="block space-y-1">
                    <span className="font-medium text-[var(--gq-text)]">
                      {t.createBranchDateLabel}
                    </span>
                    <input
                      type="text"
                      data-testid="create-branch-input-date"
                      value={dateInput}
                      onChange={(e) => setDateInput(e.target.value)}
                      placeholder={t.createBranchDatePlaceholder}
                      className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
                    />
                  </label>
                )}
              </div>
            </div>
          ) : (
            <label className="block space-y-1">
              <span className="font-medium text-[var(--gq-text)]">
                {t.createBranchCustomNameLabel}
              </span>
              <input
                type="text"
                data-testid="create-branch-input-custom"
                value={customBranchName}
                onChange={(e) => setCustomBranchName(e.target.value)}
                placeholder={t.createBranchCustomNamePlaceholder}
                autoFocus
                className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
              />
            </label>
          )}

          {/* Live Preview & Validation Panel */}
          <div
            data-testid="create-branch-preview-panel"
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3.5 space-y-2.5"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-[var(--gq-text-subtle)]">
                {t.createBranchPreviewTitle}
              </span>
              {previewLoading ? (
                <span className="text-[11px] text-[var(--gq-text-subtle)]">
                  {t.createBranchPreviewLoading}
                </span>
              ) : preview ? (
                <span
                  data-testid="create-branch-validation-status"
                  className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${
                    !preview.canCreate
                      ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                      : preview.warnings.length > 0
                        ? "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]"
                        : "bg-[var(--gq-success-soft)] text-[var(--gq-success)]"
                  }`}
                >
                  {!preview.canCreate
                    ? t.createBranchStatusBlocked
                    : preview.warnings.length > 0
                      ? t.createBranchStatusWarning
                      : t.createBranchStatusValid}
                </span>
              ) : null}
            </div>

            <div
              data-testid="create-branch-preview-candidate"
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] px-3 py-2 font-mono text-sm font-semibold text-[var(--gq-accent-text)] break-all"
            >
              {preview?.candidate ? preview.candidate : (
                <span className="font-sans text-xs font-normal text-[var(--gq-text-subtle)]">
                  {t.createBranchPreviewEmpty}
                </span>
              )}
            </div>

            {validationHint && (
              <p
                data-testid="create-branch-validation-hint"
                className="text-[11px] text-[var(--gq-text-muted)]"
              >
                <span className="font-semibold text-[var(--gq-text)]">
                  {t.createBranchValidationHintLabel}:
                </span>{" "}
                {validationHint}
              </p>
            )}

            {validationRegex && (
              <p className="text-[11px] text-[var(--gq-text-subtle)] font-mono break-all">
                <span className="font-sans font-medium">{t.createBranchRegexLabel}:</span>{" "}
                {validationRegex}
              </p>
            )}

            {preview && preview.errors.length > 0 && (
              <ul
                role="alert"
                data-testid="create-branch-errors"
                className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] px-3 py-2 space-y-1 text-xs text-[var(--gq-danger)]"
              >
                {preview.errors.map((errMsg, idx) => (
                  <li key={`${idx}-${errMsg}`}>• {errMsg}</li>
                ))}
              </ul>
            )}

            {preview && preview.warnings.length > 0 && (
              <ul
                data-testid="create-branch-warnings"
                className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-2 space-y-1 text-xs text-[var(--gq-warning)]"
              >
                {preview.warnings.map((warnMsg, idx) => (
                  <li key={`${idx}-${warnMsg}`}>• {warnMsg}</li>
                ))}
              </ul>
            )}
          </div>

          {/* Start Point & Options */}
          <div className="space-y-2.5 pt-1">
            <label className="block space-y-1">
              <span className="font-medium text-[var(--gq-text)]">
                {t.createBranchStartPointLabel}
              </span>
              <select
                data-testid="create-branch-startpoint-select"
                value={startPoint}
                onChange={(e) => setStartPoint(e.target.value)}
                className="w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
              >
                <option value="">{t.createBranchStartPointHead}</option>
                {availableStartPoints.map((b) => (
                  <option key={b.refname} value={b.refname}>
                    {b.name}
                  </option>
                ))}
              </select>
            </label>

            <label className="flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="create-branch-checkout-checkbox"
                checked={checkout}
                onChange={(e) => setCheckout(e.target.checked)}
                className="rounded border-[var(--gq-border)]"
              />
              <span className="text-[var(--gq-text)]">{t.createBranchCheckoutOption}</span>
            </label>

            <label className="flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="create-branch-push-checkbox"
                checked={push}
                onChange={(e) => setPush(e.target.checked)}
                className="rounded border-[var(--gq-border)]"
              />
              <span className="text-[var(--gq-text)]">{t.createBranchPushOption}</span>
            </label>

            {mcpBanner?.taskKey && (
              <label className="flex items-center gap-2 cursor-pointer select-none">
                <input
                  type="checkbox"
                  data-testid="create-branch-mcp-transition-checkbox"
                  checked={transitionToInProgress}
                  onChange={(e) => setTransitionToInProgress(e.target.checked)}
                  className="rounded border-[var(--gq-border)]"
                />
                <span className="text-[var(--gq-text)]">
                  {t.mcpCreateBranchTransitionCheckbox.replace("{key}", mcpBanner.taskKey)}
                </span>
              </label>
            )}
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-end gap-2 border-t border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3">
          <button
            type="button"
            disabled={submitting}
            onClick={() => {
              if (!submittingRef.current) onClose();
            }}
            className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
          >
            {t.dashboardCancel}
          </button>
          <button
            type="submit"
            data-testid="create-branch-submit-btn"
            disabled={!canSubmit}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            {submitting ? t.createBranchSubmitting : t.createBranchSubmit}
          </button>
        </div>
      </form>
    </div>
  );
}
