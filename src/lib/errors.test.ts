import { describe, expect, it } from "vitest";
import type { AppError } from "../bindings";
import { isAppError, normalizeIpcError } from "./errors";

describe("isAppError runtime validation", () => {
  it("accepts a structured FS_FILE_LOCKED AppError with lockingProcesses and RecoveryAction variants", () => {
    const err: AppError = {
      category: "FS_FILE_LOCKED",
      stage: "pull.apply",
      title: "File Locked by Another Process",
      message: "Cannot modify Content/Map.umap because it is locked by UnrealEditor.exe (PID 14220).",
      technical: {
        command: null,
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: "Content/Map.umap",
        lockingProcess: "UnrealEditor.exe (PID 14220)",
        lockingProcesses: [
          {
            pid: 14220,
            name: "UnrealEditor.exe",
            appType: "MAIN_WINDOW",
            serviceShortName: null,
          },
        ],
      },
      recoveryActions: [
        { kind: "FOCUS_EDITOR", pid: 14220, processName: "UnrealEditor.exe" },
        { kind: "RETRY" },
      ],
      recoverable: true,
    };

    expect(isAppError(err)).toBe(true);
    const normalized = normalizeIpcError(err, "pull.apply");
    expect(normalized.isFallback).toBe(false);
    expect(normalized.error).toEqual(err);
  });

  it("rejects malformed recovery actions or unknown error categories", () => {
    const badAction = {
      category: "GIT_REPO_OWNERSHIP",
      stage: "git.status",
      title: "Ownership Error",
      message: "Untrusted repository",
      technical: {
        command: null,
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: null,
        lockingProcess: null,
      },
      recoveryActions: [{ kind: "TRUST_REPOSITORY" }], // missing repoPath
      recoverable: true,
    };

    expect(isAppError(badAction)).toBe(false);
  });
});
