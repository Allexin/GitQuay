import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { OperationProgressEvent } from "../bindings";
import { MESSAGES } from "../i18n";
import { REDACTED_MARKER } from "../lib/diagnostics";
import { makeAppError, makeDashboard, makeProject } from "../test/fixtures";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  once: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(() => Promise.resolve()),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const DEFAULT_SETTINGS_MOCK = {
  version: 1,
  theme: "dark",
  language: "en",
  uiLayout: "modern",
  externalTools: { diffTool: null, mergeTool: null, textEditor: null },
  gitPathOverride: null,
  remotePollIntervalSecs: 60,
  autoRegenSln: true,
  autoPrefixCommitMessage: true,
  branchUserHandle: null,
  lfsAutoUnlockOnCommit: false,
  lfsAutoUnlockOnRevert: false,
  tray: { minimizeToTray: false, startMinimized: false, autostart: false },
  updateChannel: "stable",
};

describe("Operation Progress & Diagnostics Drawer", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("stops an active Dashboard Pull through cancel_operation and waits for backend terminal event", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let progressHandler: ((event: { payload: OperationProgressEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "operation-progress-event") {
        progressHandler = cb as unknown as (event: { payload: OperationProgressEvent }) => void;
      }
      return () => {};
    });

    let activePullOpId = "";
    let rejectPull: ((err: unknown) => void) | null = null;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") {
        return Promise.resolve({ version: 1, projects: [makeProject()] });
      }
      if (cmd === "pull_from_server") {
        const req = (args as { request: { operationId?: string } }).request;
        activePullOpId = req.operationId ?? "";
        return new Promise((_resolve, reject) => {
          rejectPull = reject;
        });
      }
      if (cmd === "cancel_operation") {
        const opId = (args as { operationId: string }).operationId;
        return Promise.resolve({ operationId: opId, cancelled: true, reason: null });
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern", theme: "dark" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          drawerOpen: false,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
      expect(progressHandler).not.toBeNull();
    });

    // Trigger real Dashboard Update from Server
    fireEvent.click(screen.getByRole("button", { name: /Update from Server/i }));

    await waitFor(() => {
      expect(activePullOpId).not.toBe("");
    });

    // Backend streams fetch progress (cancellable: true)
    act(() => {
      progressHandler?.({
        payload: {
          operationId: activePullOpId,
          projectId: "proj-unreal",
          title: "Update from Server",
          titleKey: "op.pull",
          stage: "pull.fetch",
          phase: "Fetching",
          phaseKey: "phase.fetching",
          percent: 40,
          message: "Fetching latest commits from 'origin'...",
          messageKey: "msg.pull.fetching",
          messageParams: { remote: "origin" },
          logLine: "remote: Counting objects: 100%, done.",
          cancellable: true,
          status: "RUNNING",
          timestamp: "2026-12-08T12:01:00Z",
        },
      });
    });

    expect(screen.getByRole("progressbar", { name: MESSAGES.en.opPull })).toHaveAttribute(
      "aria-valuenow",
      "40",
    );

    // Click Stop in drawer -> invokes cancel_operation with exact Pull operationId
    const stopButtons = screen.getAllByRole("button", { name: MESSAGES.en.drawerStop });
    fireEvent.click(stopButtons[0]);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: activePullOpId });
    });

    // Still Running/Stopping until backend terminal event settles it!
    expect(screen.queryByText(MESSAGES.en.drawerCancelled)).not.toBeInTheDocument();
    expect(screen.getAllByText(MESSAGES.en.drawerStopping).length).toBeGreaterThan(0);

    // Now backend emits terminal CANCELLED event & rejects pull_from_server with CANCELLED
    act(() => {
      progressHandler?.({
        payload: {
          operationId: activePullOpId,
          projectId: "proj-unreal",
          title: "Update from Server",
          titleKey: "op.pull",
          stage: "pull.fetch",
          phase: "Cancelled",
          phaseKey: "phase.cancelled",
          percent: null,
          message: "Update from Server was cancelled.",
          messageKey: "msg.pull.cancelled",
          messageParams: {},
          logLine: "Cancelled.",
          cancellable: false,
          status: "CANCELLED",
          timestamp: "2026-12-08T12:01:02Z",
        },
      });
      rejectPull?.(
        makeAppError({
          category: "CANCELLED",
          stage: "pull.fetch",
          title: "Cancelled",
          message: "Cancelled",
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.drawerCancelled)).toBeInTheDocument();
    });
  });

  it("does NOT mark an operation cancelled when backend cancel_operation refuses cancellation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "cancel_operation") {
        const opId = (args as { operationId: string }).operationId;
        return {
          operationId: opId,
          cancelled: false,
          reason: "Operation already entered non-cancellable merge phase.",
        };
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          drawerOpen: true,
          operations: [
            {
              id: "pull-99",
              projectId: "proj-unreal",
              title: "Update from Server",
              titleKey: "op.pull",
              stage: "pull.fetch",
              phase: "Fetching",
              phaseKey: "phase.fetching",
              percent: 60,
              message: "Fetching...",
              status: "RUNNING",
              cancellable: true,
              kind: "project",
              updatedAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer-body")).toBeInTheDocument();
    });

    const stopButtons = screen.getAllByRole("button", { name: MESSAGES.en.drawerStop });
    fireEvent.click(stopButtons[0]);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: "pull-99" });
    });

    // Operation remains RUNNING (never lied about being Cancelled) and logs the localized refusal message
    expect(screen.getByText(MESSAGES.en.drawerRunning)).toBeInTheDocument();
    expect(screen.queryByText(MESSAGES.en.drawerCancelled)).not.toBeInTheDocument();
    expect(screen.getByTestId("operation-drawer-logs")).toHaveTextContent(
      MESSAGES.en.operationCancelRefused,
    );
  });

  it("logs a localized Russian cancellation refusal message instead of raw English backend text", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") {
        return { ...DEFAULT_SETTINGS_MOCK, language: "ru" };
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "cancel_operation") {
        const opId = (args as { operationId: string }).operationId;
        return {
          operationId: opId,
          cancelled: false,
          reason: "Operation already entered non-cancellable merge phase.",
        };
      }
      return null;
    });

    render(
      <App
        initialLocale="ru"
        initialState={{
          settings: { uiLayout: "modern", language: "ru" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          drawerOpen: true,
          operations: [
            {
              id: "pull-ru-1",
              projectId: "proj-unreal",
              title: "Update from Server",
              titleKey: "op.pull",
              stage: "pull.fetch",
              phase: "Fetching",
              phaseKey: "phase.fetching",
              percent: 55,
              message: "Fetching...",
              status: "RUNNING",
              cancellable: true,
              kind: "project",
              updatedAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer-body")).toBeInTheDocument();
    });

    const stopButtons = screen.getAllByRole("button", { name: MESSAGES.ru.drawerStop });
    fireEvent.click(stopButtons[0]);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: "pull-ru-1" });
    });

    const logs = screen.getByTestId("operation-drawer-logs");
    expect(logs).toHaveTextContent(MESSAGES.ru.operationCancelRefused);
    expect(logs).not.toHaveTextContent("Operation already entered non-cancellable merge phase.");
  });

  it("copies a secret-redacted diagnostic bundle stripping http.extraHeader and bearer tokens", async () => {
    vi.mocked(isTauri).mockReturnValue(false);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          drawerOpen: true,
          logs: [
            {
              id: "log-secret",
              timestamp: "2026-12-08T12:00:00Z",
              operationId: null,
              level: "error",
              text: 'git -c "http.extraHeader=X-Custom: topSecretHeader99" fetch https://dev:topSecret123@git.example.com/repo.git',
            },
          ],
          errors: [
            {
              id: "err-1",
              error: makeAppError({
                message: "Bearer secret_bearer_token_abc failed",
              }),
              isFallback: false,
              projectId: "proj-unreal",
              createdAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer")).toBeInTheDocument();
      expect(screen.getByTestId("operation-drawer-body")).toBeInTheDocument();
    });

    // Copy Diagnostic Bundle lives inside the expanded drawer body
    const copyButton = screen.getByTestId("drawer-copy-diagnostics-btn");
    fireEvent.click(copyButton);

    await waitFor(() => {
      expect(writeText).toHaveBeenCalledTimes(1);
    });

    const copiedPayload = writeText.mock.calls[0]?.[0] as string;
    expect(copiedPayload).not.toContain("topSecretHeader99");
    expect(copiedPayload).not.toContain("topSecret123");
    expect(copiedPayload).not.toContain("secret_bearer_token_abc");
    expect(copiedPayload).toContain(REDACTED_MARKER);
    expect(screen.getByText(MESSAGES.en.drawerCopiedDiagnostics)).toBeInTheDocument();
  });

  it("keeps Copy Diagnostic Bundle out of the collapsed status bar strip until expanded", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic" },
          projects: [],
          drawerOpen: false,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("drawer-copy-diagnostics-btn")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.drawerExpand }));
    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer-body")).toBeInTheDocument();
      expect(screen.getByTestId("drawer-copy-diagnostics-btn")).toBeInTheDocument();
    });
  });
});
