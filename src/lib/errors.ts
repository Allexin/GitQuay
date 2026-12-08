import type {
  AppError,
  ErrorCategory,
  LockingAppType,
  LockingProcessInfo,
  RecoveryAction,
  TechnicalDetails,
} from "../bindings";
import { MESSAGES } from "../i18n/messages";

const VALID_ERROR_CATEGORIES: ReadonlySet<string> = new Set<ErrorCategory>([
  "GIT_REPO_OWNERSHIP",
  "GIT_AUTH_SSH",
  "GIT_AUTH_HTTPS",
  "GIT_PUSH_REJECTED",
  "GIT_COMMAND_FAILED",
  "FS_FILE_LOCKED",
  "EDITOR_RUNNING",
  "TRANSACTION_FAILED",
  "NETWORK",
  "IO",
  "KEYRING",
  "PLATFORM",
  "CANCELLED",
  "INVALID_INPUT",
  "INTERNAL",
]);

const VALID_LOCKING_APP_TYPES: ReadonlySet<string> = new Set<LockingAppType>([
  "UNKNOWN",
  "MAIN_WINDOW",
  "OTHER_WINDOW",
  "SERVICE",
  "EXPLORER",
  "CONSOLE",
  "CRITICAL",
]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function isLockingProcessInfo(value: unknown): value is LockingProcessInfo {
  if (!isRecord(value)) return false;
  return (
    typeof value.pid === "number" &&
    typeof value.name === "string" &&
    typeof value.appType === "string" &&
    VALID_LOCKING_APP_TYPES.has(value.appType) &&
    (value.serviceShortName === null || typeof value.serviceShortName === "string")
  );
}

function isTechnicalDetails(value: unknown): value is TechnicalDetails {
  if (!isRecord(value)) return false;
  const lockingProcessesValid =
    value.lockingProcesses === undefined ||
    (Array.isArray(value.lockingProcesses) &&
      value.lockingProcesses.every(isLockingProcessInfo));

  return (
    (value.command === null || typeof value.command === "string") &&
    (value.exitCode === null || typeof value.exitCode === "number") &&
    (value.stdoutTail === null || typeof value.stdoutTail === "string") &&
    (value.stderrTail === null || typeof value.stderrTail === "string") &&
    (value.filePath === null || typeof value.filePath === "string") &&
    (value.lockingProcess === null || typeof value.lockingProcess === "string") &&
    lockingProcessesValid
  );
}

function isRecoveryAction(value: unknown): value is RecoveryAction {
  if (!isRecord(value) || typeof value.kind !== "string") return false;
  switch (value.kind) {
    case "RETRY":
    case "OPEN_SSH_KEY_MANAGER":
    case "COPY_SSH_PUBLIC_KEY":
    case "UPDATE_FROM_SERVER":
    case "ROLLBACK_TRANSACTION":
    case "COPY_DIAGNOSTIC_BUNDLE":
      return true;
    case "TRUST_REPOSITORY":
      return typeof value.repoPath === "string";
    case "OPEN_URL":
      return typeof value.label === "string" && typeof value.url === "string";
    case "FOCUS_EDITOR":
      return (
        (value.pid === null || typeof value.pid === "number") &&
        typeof value.processName === "string"
      );
    case "OPEN_SETTINGS":
      return value.section === null || typeof value.section === "string";
    default:
      return false;
  }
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
        lockingProcesses: [],
      },
      recoveryActions: [],
      recoverable: false,
    },
    isFallback: true,
  };
}
