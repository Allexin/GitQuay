import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import type { AppError, AppInfo } from "./bindings";
import { MESSAGES } from "./i18n";
import { BROWSER_FALLBACK_APP_INFO } from "./lib/appInfo";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeLfsLocks,
  makeProject,
} from "./test/fixtures";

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

describe("App shell, First-Launch Layout Picker, Classic & Modern layouts, Themes, Startup Guards, and EN/RU i18n", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    document.documentElement.lang = "en";
    document.documentElement.dataset.theme = "dark";
    document.documentElement.classList.remove("dark", "light");
  });

  it("shows First-Launch Visual Layout Picker on first startup and persists Modern choice in settings", async () => {
    const desktopInfo: AppInfo = {
      name: "GitQuay",
      version: "0.1.0",
      os: "windows",
      arch: "x86_64",
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") return desktopInfo;
      if (cmd === "get_app_settings") {
        return {
          version: 1,
          theme: "dark",
          language: "en",
          uiLayout: null,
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
      }
      if (cmd === "list_projects") return { version: 1, projects: [] };
      if (cmd === "save_app_settings") return {};
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("first-launch-layout-picker")).toBeInTheDocument();
    });

    expect(screen.getByTestId("layout-card-classic")).toBeInTheDocument();
    expect(screen.getByTestId("layout-card-modern")).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.en.pickerSwitchNote)).toBeInTheDocument();
    expect(screen.getByText(`v${desktopInfo.version}`)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.pickerModernAction }));

    await waitFor(() => {
      expect(screen.getByTestId("modern-layout")).toBeInTheDocument();
    });
    expect(invoke).toHaveBeenCalledWith(
      "save_app_settings",
      expect.objectContaining({
        settings: expect.objectContaining({ uiLayout: "modern" }),
      }),
    );
  });

  it("blocks settings overwrites when get_app_settings fails and surfaces list_projects failures explicitly", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") {
        throw makeAppError({
          category: "INVALID_INPUT",
          stage: "config.settings.parse",
          title: "Invalid Application Settings",
          message: "settings.json could not be parsed",
        });
      }
      if (cmd === "list_projects") {
        throw makeAppError({
          category: "IO",
          stage: "config.projects.read",
          title: "Projects Registry Unreadable",
          message: "projects.json permission denied",
        });
      }
      if (cmd === "save_app_settings") return {};
      return null;
    });

    render(<App initialLocale="en" />);

    // Must NOT show First-Launch Layout Picker (which would overwrite settings.json with defaults)
    await waitFor(() => {
      expect(screen.getByTestId("settings-load-error-screen")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("first-launch-layout-picker")).not.toBeInTheDocument();
    expect(screen.getByText("Invalid Application Settings")).toBeInTheDocument();
    expect(screen.getByText("Projects Registry Unreadable")).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("save_app_settings", expect.anything());

    // Only explicit user Reset unlocks and saves defaults
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.settingsResetDefaults }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith(
        "save_app_settings",
        expect.objectContaining({
          settings: expect.objectContaining({ uiLayout: null }),
        }),
      );
    });
  });

  it("lets user choose Classic layout, navigate overlay sub-views, and switch to Modern sharing exact state", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    const projA = makeProject({ id: "proj-unreal", name: "StarlightGame" });
    const projB = makeProject({ id: "proj-tools", name: "BuildTools", adapterId: "generic" });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: null, theme: "dark" },
          projects: [projA, projB],
          activeProjectId: projA.id,
          dashboard: makeDashboard(),
          branchTree: makeBranchTree(),
          lfsLocks: makeLfsLocks(),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("first-launch-layout-picker")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.pickerClassicAction }));

    await waitFor(() => {
      expect(screen.getByTestId("classic-layout")).toBeInTheDocument();
    });

    expect(screen.getByRole("tab", { name: "StarlightGame" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("tab", { name: "BuildTools" })).toBeInTheDocument();
    expect(await screen.findByTestId("classic-branch-tree-slot")).toBeInTheDocument();
    expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();

    const filterInput = screen.getByPlaceholderText(MESSAGES.en.classicBranchFilterPlaceholder);
    fireEvent.change(filterInput, { target: { value: "release" } });
    expect(screen.getByTestId("branch-row-remote-origin/release/1.2")).toBeInTheDocument();

    // Single Settings button in Classic top strip (no duplicates)
    const settingsBtn = screen.getByTestId("classic-settings-btn");
    fireEvent.click(settingsBtn);

    expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
    expect(await screen.findByTestId("settings-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "BuildTools" }));
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.layoutModern }));

    await waitFor(() => {
      expect(screen.getByTestId("modern-layout")).toBeInTheDocument();
    });
    expect(await screen.findByTestId("settings-view")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /BuildTools/i })).toHaveAttribute(
      "aria-current",
      "true",
    );

    // Switch back to proj-unreal so dashboard & badge assertions see StarlightGame
    fireEvent.click(screen.getByRole("button", { name: /StarlightGame/i }));
    fireEvent.click(
      screen.getByRole("button", { name: new RegExp(`^${MESSAGES.en.navChanges}\\b`) }),
    );
    expect(await screen.findByTestId("changes-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navBranches }));
    expect(await screen.findByTestId("branches-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navHistory }));
    expect(await screen.findByTestId("history-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navWorldPartition }));
    expect(await screen.findByTestId("world-partition-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navScripts }));
    expect(await screen.findByTestId("scripts-view")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navDashboard }));
    expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();

    expect(screen.getByTestId("sidebar-favorites-slot")).toBeInTheDocument();
    expect(screen.getByTestId("sidebar-my-tasks-slot")).toBeInTheDocument();
    expect(screen.getByTestId("modern-header-bar")).toBeInTheDocument();
    expect(screen.getByTestId("modern-online-badge")).toHaveTextContent(MESSAGES.en.statusOnline);
    expect(screen.getByTestId("modern-plugin-badge")).toHaveTextContent(
      MESSAGES.en.pluginConnected,
    );
  });

  it("toggles Dark/Light themes and localizes shell, active operation drawer, and adapter actions/tooltips into Russian", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern", theme: "dark" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          branchTree: makeBranchTree(),
          lfsLocks: makeLfsLocks(),
          drawerOpen: true,
          operations: [
            {
              id: "op-pull-ru",
              projectId: "proj-unreal",
              title: "Update from Server",
              titleKey: "op.pull",
              stage: "pull.fetch",
              phase: "Fetching",
              phaseKey: "phase.fetching",
              percent: 45,
              message: "Fetching latest commits from 'origin'...",
              messageKey: "msg.pull.fetching",
              messageParams: { remote: "origin" },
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
      expect(screen.getByTestId("modern-layout")).toBeInTheDocument();
    });

    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    expect(document.documentElement.lang).toBe("en");
    // Version is shown in the shared bottom status bar (not duplicated in the Modern sidebar).
    expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent(
      `v${BROWSER_FALLBACK_APP_INFO.version}`,
    );
    expect(screen.queryByText(new RegExp(MESSAGES.en.runtimeBrowser))).not.toBeInTheDocument();

    // Switch to Light theme
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.themeLight }));
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(document.documentElement.classList.contains("light")).toBe(true);
    expect(document.documentElement.classList.contains("dark")).toBe(false);

    // Switch to Russian locale and verify shell, active operation drawer, AND adapter actions + disabled tooltips!
    fireEvent.click(screen.getByRole("button", { name: "RU" }));
    expect(document.documentElement.lang).toBe("ru");
    expect(screen.getByText(MESSAGES.ru.dashboardActionUpdate)).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.ru.navDashboard)).toBeInTheDocument();
    expect(screen.getAllByText(MESSAGES.ru.drawerTitle).length).toBeGreaterThan(0);

    // Active operation title, phase, and parameterized message in Russian
    expect(screen.getByText(MESSAGES.ru.opPull)).toBeInTheDocument();
    expect(screen.getAllByText(/Загрузка с сервера/).length).toBeGreaterThan(0);
    expect(screen.getByText("Загрузка новых коммитов из «origin»...")).toBeInTheDocument();

    // Actual Unreal adapter action labels & localized disabled reason tooltip in Russian
    expect(
      screen.getAllByRole("button", { name: MESSAGES.ru.adapterUnrealOpenEditor }).length,
    ).toBeGreaterThan(0);
    expect(
      screen.getAllByRole("button", { name: MESSAGES.ru.adapterUnrealBuildProject }).length,
    ).toBeGreaterThan(0);
    const openSlnBtns = screen.getAllByRole("button", { name: MESSAGES.ru.adapterUnrealOpenSln });
    expect(openSlnBtns[0]).toBeDisabled();
    expect(openSlnBtns[0]).toHaveAttribute("title", MESSAGES.ru.adapterReasonNoSln);
  });

  it("renders structured AppError and sanitized fallback alerts without leaking raw strings", async () => {
    const appError: AppError = {
      category: "INTERNAL",
      stage: "app.info",
      title: "Metadata Unavailable",
      message: "Backend metadata lookup failed",
      technical: {
        command: "get_app_info",
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: null,
        lockingProcess: null,
        lockingProcesses: [],
      },
      recoveryActions: [],
      recoverable: false,
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") throw appError;
      if (cmd === "get_app_settings") {
        return {
          version: 1,
          theme: "dark",
          language: "en",
          uiLayout: null,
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
      }
      if (cmd === "list_projects") return { version: 1, projects: [] };
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByRole("alert")).toBeInTheDocument();
    });
    expect(screen.getByText("Metadata Unavailable")).toBeInTheDocument();
    expect(screen.getByText("Backend metadata lookup failed")).toBeInTheDocument();

    cleanup();
    vi.clearAllMocks();
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") throw "Command get_app_info not found";
      if (cmd === "get_app_settings") {
        return {
          version: 1,
          theme: "dark",
          language: "ru",
          uiLayout: null,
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
      }
      if (cmd === "list_projects") return { version: 1, projects: [] };
      return null;
    });

    render(<App initialLocale="ru" />);

    await waitFor(() => {
      expect(screen.getByRole("alert")).toBeInTheDocument();
    });
    expect(screen.getByText(MESSAGES.ru.ipcErrorTitle)).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.ru.ipcErrorMessage)).toBeInTheDocument();
    expect(screen.queryByText(/Command get_app_info not found/i)).not.toBeInTheDocument();
  });

  it("keeps EN and RU message catalogs 100% in sync with zero empty strings", () => {
    const enKeys = Object.keys(MESSAGES.en).sort();
    const ruKeys = Object.keys(MESSAGES.ru).sort();
    expect(ruKeys).toEqual(enKeys);
    for (const key of enKeys) {
      expect(MESSAGES.en[key as keyof typeof MESSAGES.en].trim().length).toBeGreaterThan(0);
      expect(MESSAGES.ru[key as keyof typeof MESSAGES.ru].trim().length).toBeGreaterThan(0);
    }
  });
});
