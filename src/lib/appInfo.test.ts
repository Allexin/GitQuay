import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => true),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";
import { commands, type AppError, type AppInfo } from "../bindings";
import { MESSAGES } from "../i18n";
import { loadAppInfo } from "./appInfo";

describe("loadAppInfo with generated tauri-specta binding", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("sanitizes a plain string Tauri rejection through commands.getAppInfo", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce("Command get_app_info not found");

    const result = await loadAppInfo(commands.getAppInfo, true);

    expect(result.info).toBeNull();
    expect(result.isDesktopRuntime).toBe(true);
    expect(result.isFallbackError).toBe(true);
    expect(result.error).not.toBeNull();
    expect(result.error?.category).toBe("INTERNAL");
    expect(result.error?.stage).toBe("app.info");
    expect(result.error?.title).toBe(MESSAGES.en.ipcErrorTitle);
    expect(result.error?.message).toBe(MESSAGES.en.ipcErrorMessage);
    expect(result.error?.message).not.toContain("Command get_app_info not found");
    expect(result.error?.technical.command).toBe("get_app_info");
    expect(result.error?.technical.stderrTail).toBeNull();
  });

  it("sanitizes a thrown Error or arbitrary object without leaking payload fields", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce({ secretToken: "super-secret", detail: "internal" });

    const result = await loadAppInfo(commands.getAppInfo, true);

    expect(result.info).toBeNull();
    expect(result.isFallbackError).toBe(true);
    expect(result.error?.title).toBe(MESSAGES.en.ipcErrorTitle);
    expect(result.error?.message).toBe(MESSAGES.en.ipcErrorMessage);
    expect(JSON.stringify(result.error)).not.toContain("super-secret");
    expect(result.error?.technical.stderrTail).toBeNull();
  });

  it("preserves a well-formed AppError returned by commands.getAppInfo", async () => {
    const structured: AppError = {
      category: "INTERNAL",
      stage: "app.info",
      title: "Metadata Unavailable",
      message: "Unable to read runtime metadata",
      technical: {
        command: "get_app_info",
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: null,
        lockingProcess: null,
      },
      recoveryActions: [],
      recoverable: false,
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce(structured);

    const result = await loadAppInfo(commands.getAppInfo, true);

    expect(result.info).toBeNull();
    expect(result.isFallbackError).toBe(false);
    expect(result.error).toEqual(structured);
  });

  it("returns AppInfo when commands.getAppInfo resolves", async () => {
    const info: AppInfo = {
      name: "GitQuay",
      version: "0.1.0",
      os: "windows",
      arch: "x86_64",
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockResolvedValueOnce(info);

    const result = await loadAppInfo(commands.getAppInfo, true);

    expect(result).toEqual({
      info,
      error: null,
      isFallbackError: false,
      isDesktopRuntime: true,
    });
  });
});
