import type { AppError, ErrorCategory, RecoveryAction, TechnicalDetails } from "../bindings";
import { MESSAGES } from "../i18n/messages";

const VALID_ERROR_CATEGORIES: ReadonlySet<string> = new Set<ErrorCategory>([
  "GIT_REPO_OWNERSHIP",
  "GIT_AUTH_SSH",
  "GIT_AUTH_HTTPS",
  "GIT_PUSH_REJECTED",
  "FS_FILE_LOCKED",
  "EDITOR_RUNNING",
  "TRANSACTION_FAILED",
  "INVALID_INPUT",
  "INTERNAL",
]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function isTechnicalDetails(value: unknown): value is TechnicalDetails {
  if (!isRecord(value)) return false;
  return (
    (value.command === null || typeof value.command === "string") &&
    (value.exitCode === null || typeof value.exitCode === "number") &&
    (value.stdoutTail === null || typeof value.stdoutTail === "string") &&
    (value.stderrTail === null || typeof value.stderrTail === "string") &&
    (value.filePath === null || typeof value.filePath === "string") &&
    (value.lockingProcess === null || typeof value.lockingProcess === "string")
  );
}

function isRecoveryAction(value: unknown): value is RecoveryAction {
  if (!isRecord(value)) return false;
  return (
    typeof value.id === "string" &&
    typeof value.label === "string" &&
    (value.description === null || typeof value.description === "string")
  );
}

/**
 * Runtime type guard verifying that an unknown IPC rejection payload is a
 * well-formed structured [`AppError`] with non-empty user-facing text.
 */
export function isAppError(value: unknown): value is AppError {
  if (!isRecord(value)) return false;
  return (
    typeof value.category === "string" &&
    VALID_ERROR_CATEGORIES.has(value.category) &&
    typeof value.stage === "string" &&
    value.stage.trim().length > 0 &&
    typeof value.title === "string" &&
    value.title.trim().length > 0 &&
    typeof value.message === "string" &&
    value.message.trim().length > 0 &&
    isTechnicalDetails(value.technical) &&
    Array.isArray(value.recoveryActions) &&
    value.recoveryActions.every(isRecoveryAction) &&
    typeof value.recoverable === "boolean"
  );
}

export interface NormalizedIpcError {
  error: AppError;
  /** True when `raw` was not a validated `AppError` and a safe fallback was synthesized. */
  isFallback: boolean;
}

/**
 * Normalizes any IPC error payload into a guaranteed well-formed [`AppError`].
 *
 * Unvalidated transport rejections (plain Tauri strings such as
 * `"Command get_app_info not found"`, raw `Error` instances, or arbitrary objects)
 * are never copied into user-facing text or technical details so raw English
 * transport strings and untrusted payload fields cannot leak into alerts or diagnostics.
 */
export function normalizeIpcError(
  raw: unknown,
  stage: string,
  command?: string,
): NormalizedIpcError {
  if (isAppError(raw)) {
    return { error: raw, isFallback: false };
  }

  return {
    error: {
      category: "INTERNAL",
      stage,
      title: MESSAGES.en.ipcErrorTitle,
      message: MESSAGES.en.ipcErrorMessage,
      technical: {
        command: command ?? null,
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: null,
        lockingProcess: null,
      },
      recoveryActions: [],
      recoverable: false,
    },
    isFallback: true,
  };
}
