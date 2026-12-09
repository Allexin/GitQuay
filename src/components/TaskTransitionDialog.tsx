import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type TaskTransition,
  type TransitionFieldDescriptor,
  type TransitionFieldValue,
  type TransitionTaskResult,
} from "../bindings";
import { useI18n } from "../i18n";
import { getTaskStatusBadgeClass, isSafeHttpUrl, openSafeExternalUrl } from "../lib/branches";
import { normalizeIpcError } from "../lib/errors";
import type { StructuredErrorEntry } from "../store/workspaceStore";
import { StructuredErrorCard } from "./StructuredErrorBanner";

export interface TaskTransitionDialogProps {
  open: boolean;
  projectId: string;
  taskKey: string;
  taskTitle?: string | null;
  taskUrl?: string | null;
  currentStatusLabel?: string | null;
  /** Optional initial transition ID to pre-select (e.g., from MCP `transition_task`). */
  initialTransitionId?: string | null;
  /** Optional MCP Human-in-the-Loop request banner metadata. */
  mcpBanner?: {
    title: string;
    subtitle: string;
    reason?: string | null;
  } | null;
  /** Optional initial field values (e.g., pre-filled by an MCP workflow). */
  prefilledFields?: Record<string, string | boolean | number | string[]>;
  /** Optional pre-loaded transitions for browser preview or testing. */
  initialTransitions?: TaskTransition[];
  onClose: () => void;
  onTransitioned: (result: TransitionTaskResult) => Promise<void> | void;
}

type FieldDraftValue = string | boolean | string[];

function parseBooleanValue(val: unknown): boolean {
  if (typeof val === "boolean") return val;
  if (typeof val === "string") {
    const lower = val.trim().toLowerCase();
    return lower === "true" || lower === "1" || lower === "yes";
  }
  return Boolean(val);
}

function parseListValue(val: unknown): string[] {
  if (Array.isArray(val)) {
    return val.map((v) => String(v).trim()).filter(Boolean);
  }
  if (typeof val === "string") {
    return val
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
  }
  return [];
}

function buildInitialFieldValues(
  transition: TaskTransition | null,
  prefilled?: Record<string, string | boolean | number | string[]>,
): Record<string, FieldDraftValue> {
  const next: Record<string, FieldDraftValue> = {};
  if (!transition) return next;
  for (const field of transition.fields ?? []) {
    const pre = prefilled?.[field.id];
    const fieldType = field.type ?? "text";

    if (fieldType === "boolean") {
      if (pre !== undefined) {
        next[field.id] = parseBooleanValue(pre);
      } else if (field.defaultValue !== undefined && field.defaultValue !== null) {
        next[field.id] = parseBooleanValue(field.defaultValue);
      } else {
        next[field.id] = false;
      }
    } else if (fieldType === "multi_select") {
      if (pre !== undefined) {
        next[field.id] = parseListValue(pre);
      } else if (typeof field.defaultValue === "string") {
        next[field.id] = parseListValue(field.defaultValue);
      } else {
        next[field.id] = [];
      }
    } else {
      if (pre !== undefined && pre !== null) {
        next[field.id] = String(pre);
      } else if (typeof field.defaultValue === "string") {
        next[field.id] = field.defaultValue;
      } else {
        next[field.id] = "";
      }
    }
  }
  return next;
}

export function TaskTransitionDialog({
  open,
  projectId,
  taskKey,
  taskTitle = null,
  taskUrl = null,
  currentStatusLabel = null,
  initialTransitionId = null,
  mcpBanner = null,
  prefilledFields,
  initialTransitions,
  onClose,
  onTransitioned,
}: TaskTransitionDialogProps) {
  const { t } = useI18n();

  const pickPreferredTransition = useCallback(
    (list: TaskTransition[]): { transition: TaskTransition | null; missingId: string | null } => {
      if (list.length === 0) {
        return { transition: null, missingId: initialTransitionId?.trim() || null };
      }
      const requestedId = initialTransitionId?.trim();
      if (requestedId) {
        const exact = list.find((tr) => tr.id === requestedId) ?? null;
        return { transition: exact, missingId: exact ? null : requestedId };
      }
      return { transition: list[0] ?? null, missingId: null };
    },
    [initialTransitionId],
  );

  const initialPick = useMemo(
    () => pickPreferredTransition(initialTransitions ?? []),
    [initialTransitions, pickPreferredTransition],
  );

  const [transitions, setTransitions] = useState<TaskTransition[]>(initialTransitions ?? []);
  const [loading, setLoading] = useState(false);
  const [selectedTransitionId, setSelectedTransitionId] = useState<string>(
    initialPick.transition?.id ?? "",
  );
  const [unavailableTransitionError, setUnavailableTransitionError] = useState<string | null>(() =>
    initialPick.missingId && initialTransitions && initialTransitions.length > 0
      ? t.trackerTransitionUnavailableError
          .replace("{id}", initialPick.missingId)
          .replace("{key}", taskKey)
      : null,
  );
  const [fieldValues, setFieldValues] = useState<Record<string, FieldDraftValue>>(() =>
    buildInitialFieldValues(initialPick.transition, prefilledFields),
  );
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const [validationMessage, setValidationMessage] = useState<string | null>(null);
  const [ipcError, setIpcError] = useState<StructuredErrorEntry | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const submittingRef = useRef(false);
  const [resolvedTaskUrl, setResolvedTaskUrl] = useState<string | null>(taskUrl);

  const reqSeqRef = useRef(0);
  const projectIdRef = useRef(projectId);
  projectIdRef.current = projectId;
  const taskKeyRef = useRef(taskKey);
  taskKeyRef.current = taskKey;
  const prefilledFieldsRef = useRef(prefilledFields);
  prefilledFieldsRef.current = prefilledFields;
  const initialTransitionsRef = useRef(initialTransitions);
  initialTransitionsRef.current = initialTransitions;
  const unavailableTemplateRef = useRef(t.trackerTransitionUnavailableError);
  unavailableTemplateRef.current = t.trackerTransitionUnavailableError;

  useEffect(() => {
    setResolvedTaskUrl(taskUrl);
  }, [taskUrl, taskKey]);

  // Escape closes only this dialog without bubbling to outer overlays,
  // and is blocked once transition submission has started.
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

  const loadTransitions = useCallback(async () => {
    if (!open || submittingRef.current) return;
    setFieldErrors({});
    setValidationMessage(null);
    setUnavailableTransitionError(null);
    setIpcError(null);

    const snapshotInitial = initialTransitionsRef.current;
    const snapshotPrefilled = prefilledFieldsRef.current;

    if (snapshotInitial && !isTauri()) {
      setTransitions(snapshotInitial);
      const picked = pickPreferredTransition(snapshotInitial);
      setSelectedTransitionId(picked.transition?.id ?? "");
      setFieldValues(buildInitialFieldValues(picked.transition, snapshotPrefilled));
      if (picked.missingId) {
        setUnavailableTransitionError(
          unavailableTemplateRef.current
            .replace("{id}", picked.missingId)
            .replace("{key}", taskKey),
        );
      }
      setLoading(false);
      return;
    }

    if (!isTauri()) {
      setTransitions([]);
      setSelectedTransitionId("");
      setFieldValues({});
      setLoading(false);
      return;
    }

    const originProjectId = projectId;
    const originTaskKey = taskKey;
    const seq = ++reqSeqRef.current;
    setLoading(true);
    try {
      const res = await commands.getTrackerTransitions({
        projectId: originProjectId,
        taskKey: originTaskKey,
      });
      if (
        reqSeqRef.current !== seq ||
        projectIdRef.current !== originProjectId ||
        taskKeyRef.current !== originTaskKey ||
        submittingRef.current
      ) {
        return;
      }
      if (res.status === "ok") {
        const list = res.data.transitions ?? [];
        setTransitions(list);
        const picked = pickPreferredTransition(list);
        setSelectedTransitionId(picked.transition?.id ?? "");
        setFieldValues(buildInitialFieldValues(picked.transition, prefilledFieldsRef.current));
        if (picked.missingId) {
          setUnavailableTransitionError(
            unavailableTemplateRef.current
              .replace("{id}", picked.missingId)
              .replace("{key}", originTaskKey),
          );
        }
      } else {
        setTransitions([]);
        const normalized = normalizeIpcError(
          res.error,
          "tracker.transitions",
          "get_tracker_transitions",
        );
        setIpcError({
          id: `transition-load-err-${Date.now()}`,
          error: normalized.error,
          isFallback: normalized.isFallback,
          createdAt: new Date().toISOString(),
          projectId: originProjectId,
          transactionId: null,
        });
      }
    } catch (err: unknown) {
      if (
        reqSeqRef.current !== seq ||
        projectIdRef.current !== originProjectId ||
        taskKeyRef.current !== originTaskKey ||
        submittingRef.current
      ) {
        return;
      }
      setTransitions([]);
      const normalized = normalizeIpcError(err, "tracker.transitions", "get_tracker_transitions");
      setIpcError({
        id: `transition-load-err-${Date.now()}`,
        error: normalized.error,
        isFallback: normalized.isFallback,
        createdAt: new Date().toISOString(),
        projectId: originProjectId,
        transactionId: null,
      });
    } finally {
      if (
        reqSeqRef.current === seq &&
        projectIdRef.current === originProjectId &&
        taskKeyRef.current === originTaskKey
      ) {
        setLoading(false);
      }
    }
  }, [open, projectId, taskKey, pickPreferredTransition]);

  useEffect(() => {
    if (!open) return;
    void loadTransitions();
  }, [open, loadTransitions]);

  const selectedTransition = useMemo(
    () => transitions.find((tr) => tr.id === selectedTransitionId) ?? null,
    [transitions, selectedTransitionId],
  );

  const handleSelectTransition = (transition: TaskTransition) => {
    setSelectedTransitionId(transition.id);
    // Only pre-fill MCP-supplied field values when the selected transition matches the
    // requested `initialTransitionId` (or when no explicit ID was requested).
    const allowPrefill =
      !initialTransitionId?.trim() || transition.id === initialTransitionId.trim();
    setFieldValues(buildInitialFieldValues(transition, allowPrefill ? prefilledFields : undefined));
    setFieldErrors({});
    setValidationMessage(null);
    setUnavailableTransitionError(null);
    setIpcError(null);
  };

  const updateFieldValue = (fieldId: string, value: FieldDraftValue) => {
    setFieldValues((prev) => ({ ...prev, [fieldId]: value }));
    setFieldErrors((prev) => {
      if (!(fieldId in prev)) return prev;
      const next = { ...prev };
      delete next[fieldId];
      return next;
    });
    setValidationMessage(null);
  };

  const toggleMultiSelectOption = (fieldId: string, optionValue: string) => {
    const current = fieldValues[fieldId];
    const parts = Array.isArray(current) ? current : parseListValue(current);
    const exists = parts.includes(optionValue);
    const nextParts = exists ? parts.filter((p) => p !== optionValue) : [...parts, optionValue];
    updateFieldValue(fieldId, nextParts);
  };

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!selectedTransition || submitting || submittingRef.current) return;

    const selectedFields = selectedTransition.fields ?? [];
    const validationErrors: Record<string, string> = {};
    const payloadFields: Record<string, TransitionFieldValue> = {};

    for (const field of selectedFields) {
      const fieldType = field.type ?? "text";
      const raw = fieldValues[field.id];

      if (fieldType === "boolean") {
        // Both `true` and `false` are valid defined boolean values (including for required booleans).
        const boolVal = typeof raw === "boolean" ? raw : parseBooleanValue(raw);
        payloadFields[field.id] = { kind: "boolean", value: boolVal };
        continue;
      }

      if (fieldType === "multi_select") {
        const listVal = Array.isArray(raw) ? raw : parseListValue(raw);
        if (field.required && listVal.length === 0) {
          validationErrors[field.id] = t.trackerTransitionRequiredError.replace(
            "{field}",
            field.label,
          );
        } else if (listVal.length > 0) {
          payloadFields[field.id] = { kind: "string_list", value: listVal };
        }
        continue;
      }

      if (fieldType === "number") {
        const text = typeof raw === "string" ? raw.trim() : "";
        if (!text) {
          if (field.required) {
            validationErrors[field.id] = t.trackerTransitionRequiredError.replace(
              "{field}",
              field.label,
            );
          }
          continue;
        }
        const parsedNum = Number(text);
        if (!Number.isFinite(parsedNum)) {
          validationErrors[field.id] = t.trackerTransitionInvalidNumberError.replace(
            "{field}",
            field.label,
          );
        } else {
          payloadFields[field.id] = { kind: "number", value: parsedNum };
        }
        continue;
      }

      const textVal = typeof raw === "string" ? raw.trim() : "";
      if (field.required && !textVal) {
        validationErrors[field.id] = t.trackerTransitionRequiredError.replace(
          "{field}",
          field.label,
        );
      } else if (textVal.length > 0) {
        payloadFields[field.id] = { kind: "text", value: textVal };
      }
    }

    if (Object.keys(validationErrors).length > 0) {
      setFieldErrors(validationErrors);
      setValidationMessage(Object.values(validationErrors)[0]);
      return;
    }

    if (!isTauri()) {
      submittingRef.current = true;
      setSubmitting(true);
      try {
        await onTransitioned({
          taskKey,
          transitionId: selectedTransition.id,
          success: true,
          newStatusLabel: selectedTransition.targetStatus ?? selectedTransition.name,
          newStatusCategory: selectedTransition.targetCategory,
          message: null,
          fieldErrors: {},
          taskUrl: resolvedTaskUrl,
        });
        onClose();
      } finally {
        submittingRef.current = false;
        setSubmitting(false);
      }
      return;
    }

    const originProjectId = projectId;
    const originTaskKey = taskKey;
    submittingRef.current = true;
    setSubmitting(true);
    setFieldErrors({});
    setValidationMessage(null);
    setIpcError(null);

    try {
      const res = await commands.transitionTrackerTask({
        projectId: originProjectId,
        taskKey: originTaskKey,
        transitionId: selectedTransition.id,
        fields: payloadFields,
      });
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;

      if (res.status === "ok") {
        if (res.data.taskUrl && isSafeHttpUrl(res.data.taskUrl)) {
          setResolvedTaskUrl(res.data.taskUrl);
        }
        if (res.data.success) {
          await onTransitioned(res.data);
          onClose();
        } else {
          const nextFieldErrs: Record<string, string> = {};
          for (const [k, v] of Object.entries(res.data.fieldErrors ?? {})) {
            if (v) nextFieldErrs[k] = v;
          }
          setFieldErrors(nextFieldErrs);
          setValidationMessage(
            res.data.message ??
              Object.values(nextFieldErrs)[0] ??
              t.trackerTransitionBrowserFallbackHint,
          );
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "tracker.transition",
          "transition_tracker_task",
        );
        setIpcError({
          id: `transition-submit-err-${Date.now()}`,
          error: normalized.error,
          isFallback: normalized.isFallback,
          createdAt: new Date().toISOString(),
          projectId: originProjectId,
          transactionId: null,
        });
      }
    } catch (err: unknown) {
      if (projectIdRef.current !== originProjectId || taskKeyRef.current !== originTaskKey) return;
      const normalized = normalizeIpcError(err, "tracker.transition", "transition_tracker_task");
      setIpcError({
        id: `transition-submit-err-${Date.now()}`,
        error: normalized.error,
        isFallback: normalized.isFallback,
        createdAt: new Date().toISOString(),
        projectId: originProjectId,
        transactionId: null,
      });
    } finally {
      submittingRef.current = false;
      if (projectIdRef.current === originProjectId && taskKeyRef.current === originTaskKey) {
        setSubmitting(false);
      }
    }
  };

  if (!open) return null;

  const hasBrowserUrl = isSafeHttpUrl(resolvedTaskUrl);

  const renderFieldInput = (field: TransitionFieldDescriptor) => {
    const rawVal = fieldValues[field.id];
    const errorMsg = fieldErrors[field.id];
    const inputId = `transition-field-input-${field.id}`;
    const fieldType = field.type ?? "text";
    const fieldOptions = field.options ?? [];

    return (
      <div key={field.id} className="space-y-1">
        <label htmlFor={inputId} className="block font-medium text-[var(--gq-text)]">
          {field.label}
          {field.required && <span className="ml-0.5 text-[var(--gq-danger)]">*</span>}
        </label>

        {fieldType === "select" ? (
          <select
            id={inputId}
            data-testid={`transition-field-${field.id}`}
            value={typeof rawVal === "string" ? rawVal : ""}
            onChange={(e) => updateFieldValue(field.id, e.target.value)}
            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
          >
            <option value="">{t.trackerTransitionSelectPlaceholder}</option>
            {fieldOptions.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        ) : fieldType === "multi_select" && fieldOptions.length > 0 ? (
          <div
            id={inputId}
            data-testid={`transition-field-${field.id}`}
            className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-2.5 space-y-1.5"
          >
            {fieldOptions.map((opt) => {
              const selectedList = Array.isArray(rawVal) ? rawVal : parseListValue(rawVal);
              const checked = selectedList.includes(opt.value);
              return (
                <label
                  key={opt.value}
                  className="flex items-center gap-2 text-xs cursor-pointer select-none"
                >
                  <input
                    type="checkbox"
                    data-testid={`transition-field-${field.id}-opt-${opt.value}`}
                    checked={checked}
                    onChange={() => toggleMultiSelectOption(field.id, opt.value)}
                  />
                  <span>{opt.label}</span>
                </label>
              );
            })}
          </div>
        ) : fieldType === "multi_select" ? (
          <input
            id={inputId}
            data-testid={`transition-field-${field.id}`}
            type="text"
            value={Array.isArray(rawVal) ? rawVal.join(", ") : typeof rawVal === "string" ? rawVal : ""}
            onChange={(e) => updateFieldValue(field.id, parseListValue(e.target.value))}
            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
          />
        ) : fieldType === "textarea" ? (
          <textarea
            id={inputId}
            data-testid={`transition-field-${field.id}`}
            rows={3}
            value={typeof rawVal === "string" ? rawVal : ""}
            onChange={(e) => updateFieldValue(field.id, e.target.value)}
            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)] resize-y"
          />
        ) : fieldType === "boolean" ? (
          <label className="flex items-center gap-2 text-xs cursor-pointer select-none">
            <input
              id={inputId}
              data-testid={`transition-field-${field.id}`}
              type="checkbox"
              checked={typeof rawVal === "boolean" ? rawVal : parseBooleanValue(rawVal)}
              onChange={(e) => updateFieldValue(field.id, e.target.checked)}
            />
            <span>{field.label}</span>
          </label>
        ) : (
          <input
            id={inputId}
            data-testid={`transition-field-${field.id}`}
            type={
              fieldType === "number"
                ? "number"
                : fieldType === "date"
                  ? "date"
                  : "text"
            }
            step={fieldType === "number" ? "any" : undefined}
            value={typeof rawVal === "string" ? rawVal : ""}
            onChange={(e) => updateFieldValue(field.id, e.target.value)}
            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
          />
        )}

        {errorMsg && (
          <p
            role="alert"
            data-testid={`transition-field-error-${field.id}`}
            className="text-[11px] text-[var(--gq-danger)]"
          >
            {errorMsg}
          </p>
        )}
      </div>
    );
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="task-transition-dialog-title"
      data-testid="task-transition-dialog"
      className="fixed inset-0 z-50 bg-slate-950/60 backdrop-blur-xs flex items-center justify-center p-4"
    >
      <form
        onSubmit={(e) => void handleSubmit(e)}
        className="w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-2xl border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] shadow-2xl flex flex-col"
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-3 border-b border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-5 py-3.5">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3
                id="task-transition-dialog-title"
                className="text-sm font-semibold text-[var(--gq-text)]"
              >
                {t.trackerTransitionDialogTitle.replace("{key}", taskKey)}
              </h3>
              {currentStatusLabel && (
                <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]">
                  {currentStatusLabel}
                </span>
              )}
            </div>
            {taskTitle && (
              <p className="text-xs text-[var(--gq-text)] truncate mt-0.5">{taskTitle}</p>
            )}
            <p className="text-[11px] text-[var(--gq-text-muted)] mt-0.5">
              {t.trackerTransitionDialogSubtitle}
            </p>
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
          {mcpBanner && (
            <div
              data-testid="mcp-transition-banner"
              className="rounded-xl border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)]/50 px-3.5 py-2.5 space-y-1"
            >
              <div className="flex items-center gap-2">
                <span className="rounded-full bg-[var(--gq-accent)] px-2 py-0.5 text-[10px] font-semibold text-white">
                  {t.mcpBannerBadge}
                </span>
                <span className="font-semibold text-[var(--gq-text)]">{mcpBanner.title}</span>
              </div>
              <p className="text-[11px] text-[var(--gq-text-muted)]">{mcpBanner.subtitle}</p>
              {mcpBanner.reason && (
                <p className="text-[11px] font-medium text-[var(--gq-warning)]">
                  {mcpBanner.reason}
                </p>
              )}
            </div>
          )}

          {ipcError && (
            <div data-testid="transition-ipc-error">
              <StructuredErrorCard
                entry={ipcError}
                onDismiss={() => setIpcError(null)}
                onActionTriggered={(action) => {
                  if (action.kind === "RETRY") {
                    setIpcError(null);
                    void loadTransitions();
                  }
                }}
              />
            </div>
          )}

          {unavailableTransitionError && (
            <div
              role="alert"
              data-testid="transition-unavailable-error"
              className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] px-3 py-2 text-xs text-[var(--gq-warning)]"
            >
              {unavailableTransitionError}
            </div>
          )}

          {validationMessage && (
            <div
              role="alert"
              data-testid="transition-validation-error"
              className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] px-3 py-2 text-xs text-[var(--gq-danger)]"
            >
              {validationMessage}
            </div>
          )}

          {loading ? (
            <p data-testid="transition-loading" className="text-[var(--gq-text-muted)]">
              {t.trackerTransitionLoading}
            </p>
          ) : transitions.length === 0 ? (
            <p data-testid="transition-empty" className="text-[var(--gq-text-muted)]">
              {t.trackerTransitionEmpty}
            </p>
          ) : (
            <>
              {/* Transition selector */}
              <div className="space-y-1.5">
                <p className="font-semibold text-[var(--gq-text)]">
                  {t.trackerTransitionSelectLabel}
                </p>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                  {transitions.map((tr) => {
                    const selected = tr.id === selectedTransitionId;
                    const requiredCount = (tr.fields ?? []).filter((f) => f.required).length;
                    return (
                      <button
                        key={tr.id}
                        type="button"
                        data-testid={`transition-option-${tr.id}`}
                        aria-pressed={selected}
                        onClick={() => handleSelectTransition(tr)}
                        className={`rounded-xl border px-3 py-2 text-left transition-colors cursor-pointer ${
                          selected
                            ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50"
                            : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)]"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-semibold text-[var(--gq-text)]">{tr.name}</span>
                          {tr.targetStatus && (
                            <span
                              className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium ${getTaskStatusBadgeClass(tr.targetCategory ?? "custom")}`}
                            >
                              {tr.targetStatus}
                            </span>
                          )}
                        </div>
                        {requiredCount > 0 && (
                          <span className="block mt-1 text-[10px] text-[var(--gq-text-subtle)]">
                            {t.trackerTransitionRequiredCount.replace(
                              "{count}",
                              String(requiredCount),
                            )}
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Dynamic transition screen fields */}
              {selectedTransition && (selectedTransition.fields ?? []).length > 0 && (
                <div
                  data-testid="transition-fields-section"
                  className="space-y-3 pt-3 border-t border-[var(--gq-border)]"
                >
                  <p className="font-semibold text-[var(--gq-text)]">
                    {t.trackerTransitionFieldsTitle}
                  </p>
                  {(selectedTransition.fields ?? []).map(renderFieldInput)}
                </div>
              )}
            </>
          )}

          {/* Open in Browser Fallback (SPECIFICATION.md §2.4) */}
          <div className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2">
            <p className="text-[11px] text-[var(--gq-text-muted)] flex-1 min-w-44">
              {t.trackerTransitionBrowserFallbackHint}
            </p>
            <button
              type="button"
              data-testid="transition-open-browser-btn"
              disabled={!hasBrowserUrl}
              onClick={() => openSafeExternalUrl(resolvedTaskUrl)}
              className="shrink-0 rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-45 px-2.5 py-1 text-[11px] font-medium text-[var(--gq-accent-text)] cursor-pointer"
            >
              {t.trackerTransitionOpenInBrowser}
            </button>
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
            data-testid="transition-submit-btn"
            disabled={!selectedTransition || loading || submitting}
            className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 text-xs font-semibold text-white transition-colors cursor-pointer"
          >
            {submitting ? t.trackerTransitionSubmitting : t.trackerTransitionSubmit}
          </button>
        </div>
      </form>
    </div>
  );
}
