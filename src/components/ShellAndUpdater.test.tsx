import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  AppSettings,
  ExitGuardTriggeredEvent,
  UpdateCheckResult,
  UpdateInstallResult,
  UpdateProgressEvent,
} from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeLfsLocks,
  makeProject,
} from "../test/fixtures";

type EventCallback<T> = (event: { payload: T }) => void;
const eventListeners = new Map<string, Set<EventCallback<unknown>>>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (eventName: string, handler: EventCallback<unknown>) => {
    let set = eventListeners.get(eventName);
    if (!set) {
      set = new Set();
      eventListeners.set(eventName, set);
    }
    set.add(handler);
    return () => {
      eventListeners.get(eventName)?.delete(handler);
    };
  }),
  once: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(() => Promise.resolve()),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";

function emitMockEvent<T>(eventName: string, payload: T) {
  const listeners = eventListeners.get(eventName);
  if (!listeners) return;
  for (const fn of listeners) {
    fn({ payload });
  }
}

function makeBaseSettings(overrides: Partial<AppSettings> = {}): AppSettings {
  return {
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
    mcp: {
      taskTransitionPolicy: "always_confirm",
      taskCommentPolicy: "always_confirm",
    },
    ...overrides,
  };
}

describe("Application Shell, Autostart, Tray, Exit Guard & Signed Updater", () => {
  afterEach(() => {
    cleanup();
    eventListeners.clear();
    vi.clearAllMocks();
    document.documentElement.lang = "en";
    document.documentElement.dataset.theme = "dark";
    document.documentElement.classList.remove("dark", "light");
  });

  it("reflects real OS autostart status and persists minimizeToTray, startMinimized, and autostart toggles with error rollback", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let osAutostart = true;
    let failNextAutostart = false;
    const savedTrayPayloads: Array<AppSettings["tray"]> = [];
    let currentSettings = makeBaseSettings({
      tray: { minimizeToTray: false, startMinimized: false, autostart: true },
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return currentSettings;
      if (cmd === "get_autostart_enabled") {
        return { enabled: osAutostart, supported: true };
      }
      if (cmd === "save_app_settings") {
        const next = (args as { settings: AppSettings }).settings;
        if (failNextAutostart && next.tray?.autostart !== osAutostart) {
          failNextAutostart = false;
          throw makeAppError({
            category: "PLATFORM",
            stage: "shell.autostart.enable",
            title: "Failed to Enable Launch on Startup",
            message: "OS registry access denied",
          });
        }
        osAutostart = next.tray?.autostart ?? false;
        currentSettings = next;
        savedTrayPayloads.push(next.tray);
        return next;
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-autostart-os-badge")).toHaveTextContent(
        MESSAGES.en.settingsAutostartEnabledBadge,
      );
      expect(screen.getByTestId("settings-tray-autostart")).toBeChecked();
      expect(screen.getByTestId("settings-tray-minimize")).not.toBeChecked();
      expect(screen.getByTestId("settings-tray-start-minimized")).not.toBeChecked();
    });

    // Toggle minimizeToTray & startMinimized
    fireEvent.click(screen.getByTestId("settings-tray-minimize"));
    await waitFor(() => {
      expect(savedTrayPayloads.at(-1)?.minimizeToTray).toBe(true);
      expect(screen.getByTestId("settings-tray-minimize")).toBeChecked();
    });

    fireEvent.click(screen.getByTestId("settings-tray-start-minimized"));
    await waitFor(() => {
      expect(savedTrayPayloads.at(-1)?.startMinimized).toBe(true);
      expect(screen.getByTestId("settings-tray-start-minimized")).toBeChecked();
    });

    // Disable autostart and confirm OS badge updates
    fireEvent.click(screen.getByTestId("settings-tray-autostart"));
    await waitFor(() => {
      expect(osAutostart).toBe(false);
      expect(screen.getByTestId("settings-autostart-os-badge")).toHaveTextContent(
        MESSAGES.en.settingsAutostartDisabledBadge,
      );
      expect(screen.getByTestId("settings-tray-autostart")).not.toBeChecked();
    });

    // Failing to re-enable autostart keeps OS badge & checkbox reconciled to false
    failNextAutostart = true;
    fireEvent.click(screen.getByTestId("settings-tray-autostart"));
    await waitFor(() => {
      expect(screen.getByText("Failed to Enable Launch on Startup")).toBeInTheDocument();
      expect(screen.getByTestId("settings-tray-autostart")).not.toBeChecked();
      expect(screen.getByTestId("settings-autostart-os-badge")).toHaveTextContent(
        MESSAGES.en.settingsAutostartDisabledBadge,
      );
    });
  });

  it("locks channel switching during deferred check/install, shows signature policy before download, and verified badge only after verified install", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentSettings = makeBaseSettings({ updateChannel: "stable" });
    const checkedChannels: Array<string | null> = [];
    const installedChannels: Array<string | null> = [];
    let restartCalled = false;

    let resolveCheck!: (result: UpdateCheckResult) => void;
    let resolveInstall!: (result: UpdateInstallResult) => void;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return currentSettings;
      if (cmd === "get_autostart_enabled") return { enabled: false, supported: true };
      if (cmd === "save_app_settings") {
        const next = (args as { settings: AppSettings }).settings;
        currentSettings = next;
        return next;
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "check_for_updates") {
        const ch = (args as { channel: "stable" | "qa" | null }).channel;
        if (ch === null) {
          // Silent non-blocking startup check
          return {
            channel: "stable",
            endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
            currentVersion: "0.1.0",
            updateAvailable: false,
            signaturePolicy: "Ed25519 (minisign)",
          };
        }
        checkedChannels.push(ch);
        return new Promise<UpdateCheckResult>((resolve) => {
          resolveCheck = resolve;
        });
      }
      if (cmd === "install_update") {
        const ch = (args as { channel: "stable" | "qa" | null }).channel;
        installedChannels.push(ch);
        return new Promise<UpdateInstallResult>((resolve) => {
          resolveInstall = resolve;
        });
      }
      if (cmd === "restart_after_update") {
        restartCalled = true;
        return null;
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-tab-updates")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-tab-updates"));

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-endpoint")).toHaveTextContent(
        "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
      );
    });

    // Start deferred Stable check: channel radios MUST be disabled while in flight
    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));
    await waitFor(() => {
      expect(checkedChannels).toEqual(["stable"]);
      expect(screen.getByTestId("settings-channel-qa").querySelector("input")!).toBeDisabled();
      expect(screen.getByTestId("settings-channel-stable").querySelector("input")!).toBeDisabled();
      expect(screen.getByTestId("settings-updater-check-btn")).toBeDisabled();
    });

    // Resolve Stable check as up to date -> controls re-enable cleanly
    act(() => {
      resolveCheck({
        channel: "stable",
        endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
        currentVersion: "0.1.0",
        updateAvailable: false,
        signaturePolicy: "Ed25519 (minisign)",
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-up-to-date")).toBeInTheDocument();
      expect(screen.getByTestId("settings-channel-qa").querySelector("input")!).not.toBeDisabled();
      expect(screen.getByTestId("settings-updater-check-btn")).not.toBeDisabled();
    });

    // Switch to QA channel -> stale result clears and endpoint switches to QA URL
    fireEvent.click(screen.getByTestId("settings-channel-qa").querySelector("input")!);
    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-endpoint")).toHaveTextContent(
        "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
      );
      expect(screen.queryByTestId("settings-updater-up-to-date")).not.toBeInTheDocument();
    });

    // Check QA channel -> resolve with update available
    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));
    await waitFor(() => {
      expect(checkedChannels).toEqual(["stable", "qa"]);
    });
    act(() => {
      resolveCheck({
        channel: "qa",
        endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
        currentVersion: "0.1.0",
        updateAvailable: true,
        version: "0.2.0-qa.1",
        pubDate: "2026-12-09T12:00:00Z",
        releaseNotes: "- New QA updater test build",
        signaturePolicy: "Ed25519 (minisign)",
      });
    });

    // Before download, UI shows signature POLICY (NOT "verified")
    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-available")).toBeInTheDocument();
      expect(screen.getByTestId("settings-updater-signature-policy-badge")).toHaveTextContent(
        "Requires Ed25519 (minisign) signature",
      );
      expect(
        screen.queryByTestId("settings-updater-signature-verified-badge"),
      ).not.toBeInTheDocument();
      expect(screen.getByTestId("settings-updater-release-notes")).toHaveTextContent(
        "New QA updater test build",
      );
    });

    // Start deferred Download & Install -> channel radios locked during install
    fireEvent.click(screen.getByTestId("settings-updater-install-btn"));
    await waitFor(() => {
      expect(installedChannels).toEqual(["qa"]);
      expect(screen.getByTestId("settings-channel-stable").querySelector("input")!).toBeDisabled();
    });

    act(() => {
      const progressEv: UpdateProgressEvent = {
        channel: "qa",
        version: "0.2.0-qa.1",
        stage: "DOWNLOADING",
        downloadedBytes: 512000,
        totalBytes: 1024000,
        percent: 50,
      };
      emitMockEvent("update-progress-event", progressEv);
    });

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-progress")).toHaveTextContent("50%");
    });

    act(() => {
      const verifyEv: UpdateProgressEvent = {
        channel: "qa",
        version: "0.2.0-qa.1",
        stage: "VERIFYING",
        downloadedBytes: 1024000,
        totalBytes: 1024000,
        percent: 100,
      };
      emitMockEvent("update-progress-event", verifyEv);
    });

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-progress")).toHaveTextContent(
        MESSAGES.en.settingsUpdaterStageVerifying,
      );
    });

    // Finish install -> verified signature badge now displayed on Ready-to-Restart card
    act(() => {
      resolveInstall({
        channel: "qa",
        installedVersion: "0.2.0-qa.1",
        requiresRestart: true,
        signatureVerifiedBy: "Ed25519 (minisign)",
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-ready")).toHaveTextContent("0.2.0-qa.1");
      expect(screen.getByTestId("settings-updater-signature-verified-badge")).toHaveTextContent(
        "Signature verified (Ed25519 (minisign))",
      );
    });

    fireEvent.click(screen.getByTestId("settings-updater-restart-btn"));
    await waitFor(() => {
      expect(restartCalled).toBe(true);
    });
  });

  it("surfaces structured AppError when update signature verification fails", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings();
      if (cmd === "get_autostart_enabled") return { enabled: false, supported: true };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "check_for_updates") {
        return {
          channel: "stable",
          endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
          currentVersion: "0.1.0",
          updateAvailable: true,
          version: "0.2.0",
          signaturePolicy: "Ed25519 (minisign)",
        };
      }
      if (cmd === "install_update") {
        throw makeAppError({
          category: "PLATFORM",
          stage: "updater.download_verify",
          title: "Update Signature Verification Failed",
          message:
            "The downloaded update failed Ed25519 signature verification and was rejected for security.",
        });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-tab-updates")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-tab-updates"));
    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-install-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-updater-install-btn"));

    await waitFor(() => {
      expect(screen.getByText("Update Signature Verification Failed")).toBeInTheDocument();
    });
  });

  it("clears prior available update and prevents Check/Install overlap across deferred update checks", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let checkCallCount = 0;
    let installCallCount = 0;
    let resolveSecondCheck!: (result: UpdateCheckResult) => void;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ updateChannel: "qa" });
      if (cmd === "get_autostart_enabled") return { enabled: false, supported: true };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "check_for_updates") {
        const ch = (args as { channel: "stable" | "qa" | null }).channel;
        if (ch === null) {
          // Silent non-blocking startup check
          return {
            channel: "qa",
            endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
            currentVersion: "0.1.0",
            updateAvailable: false,
            signaturePolicy: "Ed25519 (minisign)",
          };
        }
        checkCallCount += 1;
        if (checkCallCount === 1) {
          return {
            channel: "qa",
            endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
            currentVersion: "0.1.0",
            updateAvailable: true,
            version: "0.2.0-qa.1",
            signaturePolicy: "Ed25519 (minisign)",
          };
        }
        return new Promise<UpdateCheckResult>((resolve) => {
          resolveSecondCheck = resolve;
        });
      }
      if (cmd === "install_update") {
        installCallCount += 1;
        return {
          channel: "qa",
          installedVersion: "0.2.0-qa.2",
          requiresRestart: true,
          signatureVerifiedBy: "Ed25519 (minisign)",
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-tab-updates")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-tab-updates"));

    // 1. Initial check finds v0.2.0-qa.1 and shows Install button
    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-available")).toHaveTextContent("0.2.0-qa.1");
      expect(screen.getByTestId("settings-updater-install-btn")).not.toBeDisabled();
    });

    // 2. Starting a second deferred check immediately clears prior available update & Install button
    //    so Install cannot overlap with the pending check or strand updateChecking=true.
    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));
    await waitFor(() => {
      expect(checkCallCount).toBe(2);
      expect(screen.getByTestId("settings-updater-check-btn")).toBeDisabled();
      expect(screen.queryByTestId("settings-updater-available")).not.toBeInTheDocument();
      expect(screen.queryByTestId("settings-updater-install-btn")).not.toBeInTheDocument();
      expect(screen.getByTestId("settings-channel-stable").querySelector("input")!).toBeDisabled();
    });
    expect(installCallCount).toBe(0);

    // 3. Resolving the second deferred check cleanly re-enables Check & channel controls and allows Install
    act(() => {
      resolveSecondCheck({
        channel: "qa",
        endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
        currentVersion: "0.1.0",
        updateAvailable: true,
        version: "0.2.0-qa.2",
        signaturePolicy: "Ed25519 (minisign)",
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("settings-updater-check-btn")).not.toBeDisabled();
      expect(screen.getByTestId("settings-channel-stable").querySelector("input")!).not.toBeDisabled();
      expect(screen.getByTestId("settings-updater-available")).toHaveTextContent("0.2.0-qa.2");
    });

    fireEvent.click(screen.getByTestId("settings-updater-install-btn"));
    await waitFor(() => {
      expect(installCallCount).toBe(1);
      expect(screen.getByTestId("settings-updater-ready")).toHaveTextContent("0.2.0-qa.2");
    });
  });

  it("displays Exit Guard modal on intercepted quit during active mutations, allowing Keep Running or Quit Anyway", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const exitCalls: boolean[] = [];
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings();
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "request_app_exit") {
        const force = (args as { force: boolean }).force;
        exitCalls.push(force);
        return {
          exiting: force,
          status: {
            canExitImmediately: false,
            activeMutations: [{ projectId: "proj-unreal", operation: "pull" }],
            activeClones: 1,
          },
        };
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    const guardEvent: ExitGuardTriggeredEvent = {
      source: "tray_quit",
      status: {
        canExitImmediately: false,
        activeMutations: [{ projectId: "proj-unreal", operation: "pull" }],
        activeClones: 1,
        message: "GitQuay is currently running 1 active exclusive operation(s).",
      },
    };

    act(() => {
      emitMockEvent("exit-guard-triggered-event", guardEvent);
    });

    await waitFor(() => {
      expect(screen.getByTestId("exit-guard-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("exit-guard-mutations-list")).toHaveTextContent("StarlightGame");
      expect(screen.getByTestId("exit-guard-mutations-list")).toHaveTextContent(
        "Update from Server",
      );
      expect(screen.getByTestId("exit-guard-clones-summary")).toHaveTextContent("1");
    });

    // Keep Running dismisses modal without calling request_app_exit
    fireEvent.click(screen.getByTestId("exit-guard-keep-running"));
    await waitFor(() => {
      expect(screen.queryByTestId("exit-guard-dialog")).not.toBeInTheDocument();
    });
    expect(exitCalls).toEqual([]);

    // Trigger again and confirm Quit Anyway
    act(() => {
      emitMockEvent("exit-guard-triggered-event", guardEvent);
    });
    await waitFor(() => {
      expect(screen.getByTestId("exit-guard-dialog")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("exit-guard-quit-anyway"));
    await waitFor(() => {
      expect(exitCalls).toEqual([true]);
    });
  });
});
