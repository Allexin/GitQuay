import { describe, expect, it } from "vitest";
import { makeAppError } from "../test/fixtures";
import { buildDiagnosticBundle, REDACTED_MARKER, redactSecrets } from "./diagnostics";

describe("diagnostics secret redaction and bundle generation", () => {
  it("redacts URL credentials, http.extraHeader, git credential lines, bearer/provider tokens, headers, and PEM keys", () => {
    const raw = [
      "https://alice:superSecretPass@github.com/org/repo.git",
      "ssh://git:sshPass123@example.com/repo.git",
      'git -c "http.extraHeader=X-Custom-Auth: customSecret42" fetch origin',
      "git -c http.extraHeader='X-Team-Secret: singleQuotedSecret' fetch origin",
      "git -c http.extraHeader=X-Raw:unquotedSecret99 pull",
      "password=my space password 42\r",
      "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret.sig",
      "ghp_1234567890abcdefghijklmnopQRST",
      "glpat-abcdef1234567890xyz",
      "api_key=my_secret_api_key_99",
      "-----BEGIN OPENSSH PRIVATE KEY-----\nabc123\n-----END OPENSSH PRIVATE KEY-----",
    ].join("\n");

    const sanitized = redactSecrets(raw);

    expect(sanitized).not.toContain("superSecretPass");
    expect(sanitized).not.toContain("sshPass123");
    expect(sanitized).not.toContain("customSecret42");
    expect(sanitized).not.toContain("singleQuotedSecret");
    expect(sanitized).not.toContain("unquotedSecret99");
    expect(sanitized).not.toContain("my space password 42");
    expect(sanitized).not.toContain("eyJhbGciOiJIUzI1NiJ9");
    expect(sanitized).not.toContain("ghp_1234567890");
    expect(sanitized).not.toContain("glpat-abcdef");
    expect(sanitized).not.toContain("my_secret_api_key_99");
    expect(sanitized).not.toContain("abc123");
    expect(sanitized).toContain(REDACTED_MARKER);
    expect(sanitized).toContain("[REDACTED PRIVATE KEY]");
  });

  it("builds valid JSON diagnostic bundle with http.extraHeader and secrets stripped from logs and errors", () => {
    const bundleText = buildDiagnosticBundle({
      appInfo: { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" },
      activeProjectId: "proj-unreal",
      activeBranch: "feature/PROJ-42",
      operations: [
        {
          id: "op-1",
          projectId: "proj-unreal",
          title: "Pull",
          stage: "pull.fetch",
          phase: "Fetching",
          percent: 45,
          message:
            'git -c "http.extraHeader=X-Custom-Auth: secretHeaderVal" fetch https://user:secret999@git.example.com/repo.git',
          status: "RUNNING",
          updatedAt: "2026-12-08T12:00:00Z",
        },
      ],
      logs: [
        {
          id: "log-1",
          timestamp: "2026-12-08T12:00:00Z",
          operationId: "op-1",
          level: "error",
          text: "Header X-Api-Key: secret-api-value",
        },
      ],
      errors: [
        makeAppError({
          message: "Token ghp_abcdefghijklmnopqrstuvwxyz12345 failed",
        }),
      ],
    });

    expect(bundleText).not.toContain("secretHeaderVal");
    expect(bundleText).not.toContain("secret999");
    expect(bundleText).not.toContain("secret-api-value");
    expect(bundleText).not.toContain("ghp_abcdefghijklmnopqrstuvwxyz12345");

    const parsed = JSON.parse(bundleText) as {
      app: { name: string };
      context: { activeBranch: string };
      operations: Array<{ message: string }>;
      recentLogs: Array<{ text: string }>;
      errors: Array<{ message: string }>;
    };
    expect(parsed.app.name).toBe("GitQuay");
    expect(parsed.context.activeBranch).toBe("feature/PROJ-42");
    expect(parsed.operations[0]?.message).toContain(REDACTED_MARKER);
    expect(parsed.recentLogs[0]?.text).toContain(REDACTED_MARKER);
    expect(parsed.errors[0]?.message).toContain(REDACTED_MARKER);
  });
});
