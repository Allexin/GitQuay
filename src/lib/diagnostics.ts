import type { AppError, AppInfo, OperationStatus } from "../bindings";

export const REDACTED_MARKER = "[REDACTED]";

const PEM_PRIVATE_KEY_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g;
const URL_CREDS_RE = /\b(https?|ftp|socks4a?|socks5h?):\/\/([^\s/@"<>\\{}[\]]+?)@/gi;
const SSH_URL_PASS_RE = /\b(ssh):\/\/([^\s/:@"<>\\{}[\]]+):([^\s/@"<>\\{}[\]]+)@/gi;
const GIT_EXTRA_HEADER_FULL_DOUBLE_RE = /("http\.extraheader\s*=\s*)(?:\\.|[^"\\])*"/gi;
const GIT_EXTRA_HEADER_FULL_SINGLE_RE = /('http\.extraheader\s*=\s*)(?:\\.|[^'\\])*'/gi;
const GIT_EXTRA_HEADER_RE =
  /(http\.extraheader\s*=\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s]+)/gi;
const AUTH_HEADER_DOUBLE_QUOTED_RE =
  /(["']?\b(?:authorization|proxy-authorization|x-api-key|private-token)\b["']?\s*:\s*)"(?:\\.|[^"\\])*"/gi;
const AUTH_HEADER_SINGLE_QUOTED_RE =
  /(['"]?\b(?:authorization|proxy-authorization|x-api-key|private-token)\b['"]?\s*:\s*)'(?:\\.|[^'\\])*'/gi;
const AUTH_HEADER_RE =
  /\b(authorization|proxy-authorization|x-api-key|private-token)\s*:\s*[^"'\r\n][^\r\n]*/gi;
const BEARER_RE = /\b(bearer)\s+[A-Za-z0-9\-._~+/]+=*/gi;
const PROVIDER_TOKEN_RE =
  /\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}|glrt-[A-Za-z0-9_-]{16,}|ATATT3x[A-Za-z0-9_\-=]{20,}|AKIA[0-9A-Z]{16})\b/g;
const CLI_SECRET_FLAG_RE =
  /(--?(?:password|passwd|token|api[-_]?key|access[-_]?token|refresh[-_]?token|private[-_]?token|client[-_]?secret|secret)(?:=|\s+))(?:"[^"]*"|'[^']*'|[^\s&;,]+)/gi;
const GIT_CREDENTIAL_LINE_RE = /^(\s*(?:password|passwd)=)[^\r\n]+(\r?)$/gim;
const KV_SECRET_DOUBLE_QUOTED_RE =
  /(["']?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b["']?\s*[=:]\s*)"(?:\\.|[^"\\])*"/gi;
const KV_SECRET_SINGLE_QUOTED_RE =
  /(['"]?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b['"]?\s*[=:]\s*)'(?:\\.|[^'\\])*'/gi;
const KV_SECRET_UNQUOTED_RE =
  /(["']?\b(?:password|passwd|api_key|apikey|access_token|refresh_token|private_token|client_secret|auth_token|secret_key|token)\b["']?\s*[=:]\s*)(?:\[REDACTED\]|[^\s&;,}\]"']+)/gi;

/**
 * Strips secrets (tokens, passwords, credentialed URLs, `http.extraHeader`, auth headers,
 * Git credential lines, CLI flags, and PEM keys) from diagnostic strings before display or copy.
 * Mirrors the backend sanitizer in `src-tauri/src/error.rs::redact_secrets`.
 */
export function redactSecrets(input: string): string {
  return input
    .replace(PEM_PRIVATE_KEY_RE, "[REDACTED PRIVATE KEY]")
    .replace(URL_CREDS_RE, `$1://${REDACTED_MARKER}@`)
    .replace(SSH_URL_PASS_RE, `$1://$2:${REDACTED_MARKER}@`)
    .replace(GIT_EXTRA_HEADER_FULL_DOUBLE_RE, `$1${REDACTED_MARKER}"`)
    .replace(GIT_EXTRA_HEADER_FULL_SINGLE_RE, `$1${REDACTED_MARKER}'`)
    .replace(GIT_EXTRA_HEADER_RE, `$1${REDACTED_MARKER}`)
    .replace(AUTH_HEADER_DOUBLE_QUOTED_RE, `$1"${REDACTED_MARKER}"`)
    .replace(AUTH_HEADER_SINGLE_QUOTED_RE, `$1'${REDACTED_MARKER}'`)
    .replace(AUTH_HEADER_RE, `$1: ${REDACTED_MARKER}`)
    .replace(BEARER_RE, `$1 ${REDACTED_MARKER}`)
    .replace(PROVIDER_TOKEN_RE, REDACTED_MARKER)
    .replace(CLI_SECRET_FLAG_RE, `$1${REDACTED_MARKER}`)
    .replace(GIT_CREDENTIAL_LINE_RE, `$1${REDACTED_MARKER}$2`)
    .replace(KV_SECRET_DOUBLE_QUOTED_RE, `$1"${REDACTED_MARKER}"`)
    .replace(KV_SECRET_SINGLE_QUOTED_RE, `$1'${REDACTED_MARKER}'`)
    .replace(KV_SECRET_UNQUOTED_RE, `$1${REDACTED_MARKER}`);
}

export interface DiagnosticOperationSnapshot {
  id: string;
  projectId: string | null;
  title: string;
  stage: string;
  phase: string | null;
  percent: number | null;
  message: string | null;
  status: OperationStatus;
  updatedAt: string;
}

export interface DiagnosticLogSnapshot {
  id: string;
  timestamp: string;
  operationId: string | null;
  level: "info" | "warn" | "error";
  text: string;
}

export interface DiagnosticBundleInput {
  appInfo: AppInfo | null;
  activeProjectId: string | null;
  activeBranch: string | null;
  operations: DiagnosticOperationSnapshot[];
  logs: DiagnosticLogSnapshot[];
  errors: AppError[];
}

function sanitizeValue(value: unknown): unknown {
  if (typeof value === "string") {
    return redactSecrets(value);
  }
  if (Array.isArray(value)) {
    return value.map(sanitizeValue);
  }
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [key, val] of Object.entries(value)) {
      out[key] = sanitizeValue(val);
    }
    return out;
  }
  return value;
}

/**
 * Produces a valid, pretty-printed JSON diagnostic bundle with all secret material redacted
 * prior to serialization so JSON syntax is always preserved.
 */
export function buildDiagnosticBundle(input: DiagnosticBundleInput): string {
  const payload = sanitizeValue({
    generatedAt: new Date().toISOString(),
    app: input.appInfo,
    context: {
      activeProjectId: input.activeProjectId,
      activeBranch: input.activeBranch,
    },
    operations: input.operations,
    recentLogs: input.logs.slice(-100),
    errors: input.errors,
  });

  return JSON.stringify(payload, null, 2);
}

/**
 * Copies `text` to the system clipboard using the Navigator Clipboard API with a safe DOM fallback.
 */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to legacy textarea copy fallback.
    }
  }

  if (typeof document === "undefined") {
    return false;
  }

  try {
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.setAttribute("readonly", "");
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    document.body.appendChild(textarea);
    textarea.select();
    const ok = typeof document.execCommand === "function" ? document.execCommand("copy") : false;
    document.body.removeChild(textarea);
    return ok;
  } catch {
    return false;
  }
}
