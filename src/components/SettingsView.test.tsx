import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  AppSettings,
  ProjectPreferences,
  SaveTaskTrackerSettingsRequest,
  TaskTrackerSettingsResponse,
} from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeLfsLocks,
  makeProject,
} from "../test/fixtures";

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
    lfsAutoUnlockOnCommit: false,
    lfsAutoUnlockOnRevert: false,
    tray: { minimizeToTray: false, startMinimized: false, autostart: false },
    updateChannel: "stable",
    ...overrides,
  };
}

describe("SettingsView (Tabbed Settings & Persistence)", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    document.documentElement.lang = "en";
    document.documentElement.dataset.theme = "dark";
    document.documentElement.classList.remove("dark", "light");
  });

  it("persists General tab preferences (poll interval, autoRegenSln, LFS unlock, tray/autostart, theme, EN/RU language, and Classic/Modern layout switcher)", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const savedPayloads: AppSettings[] = [];
    let currentSettings = makeBaseSettings();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return currentSettings;
      if (cmd === "save_app_settings") {
        const next = (args as { settings: AppSettings }).settings;
        currentSettings = next;
        savedPayloads.push(next);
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
      expect(screen.getByTestId("settings-panel-general")).toBeInTheDocument();
    });

    // Update poll interval
    fireEvent.change(screen.getByTestId("settings-poll-interval-input"), {
      target: { value: "120" },
    });
    fireEvent.click(screen.getByTestId("settings-poll-interval-save"));
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.remotePollIntervalSecs).toBe(120);
      expect(screen.getByTestId("settings-saved-toast")).toBeInTheDocument();
    });

    // Toggle autoRegenSln, LFS auto-unlock, and tray settings
    fireEvent.click(screen.getByTestId("settings-auto-regen-sln"));
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.autoRegenSln).toBe(false);
    });

    expect(screen.queryByTestId("settings-tracker-auto-prefix")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-branch-handle-input")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("settings-lfs-unlock-commit"));
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.lfsAutoUnlockOnCommit).toBe(true);
    });

    fireEvent.click(screen.getByTestId("settings-tray-minimize"));
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.tray?.minimizeToTray).toBe(true);
    });

    fireEvent.click(screen.getByTestId("settings-tray-autostart"));
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.tray?.autostart).toBe(true);
    });

    // Switch layout from Modern -> Classic and verify persistence & layout switch
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.layoutClassic }));
    await waitFor(() => {
      expect(screen.getByTestId("classic-layout")).toBeInTheDocument();
      expect(savedPayloads.at(-1)?.uiLayout).toBe("classic");
    });

    // Switch language to Russian
    fireEvent.click(screen.getByRole("button", { name: "Русский (RU)" }));
    await waitFor(() => {
      expect(document.documentElement.lang).toBe("ru");
      expect(savedPayloads.at(-1)?.language).toBe("ru");
      expect(screen.getByTestId("settings-tab-general")).toHaveTextContent(
        MESSAGES.ru.settingsTabGeneral,
      );
    });
  });

  it("persists Git & Diff Tools overrides, Task Tracker provider non-secret & OS Keyring secret settings across reopen, and Updates Stable/QA channel", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const savedPayloads: AppSettings[] = [];
    const savedTrackerCalls: SaveTaskTrackerSettingsRequest[] = [];
    const savedPreferences: Array<{ projectId: string; preferences: ProjectPreferences }> = [];
    let projectPreferences: ProjectPreferences = { autoPrefixCommitMessage: true, branchUserHandle: null };
    let currentSettings = makeBaseSettings();

    // Stateful mock simulating `.git/gitquay/state.json` + OS Keyring persistence across reopening Settings
    let persistedTracker: TaskTrackerSettingsResponse = {
      projectId: "proj-unreal",
      configSource: "GIT_QUAY_JSON",
      isConfigured: true,
      provider: {
        providerType: "jira",
        helpUrl: "https://docs.studio.dev/jira",
        configSummary: {
          baseUrl: "https://jira.studio.dev",
          projectKey: "PROJ",
        },
      },
      fields: [
        {
          key: "email",
          label: "Jira Email",
          secret: false,
          required: true,
          defaultValue: null,
          value: null,
          hasSecret: false,
        },
        {
          key: "apiToken",
          label: "API Token",
          secret: true,
          required: true,
          defaultValue: null,
          value: null,
          hasSecret: false,
        },
      ],
      proxy: null,
      hasProxyPassword: false,
    };

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return currentSettings;
      if (cmd === "get_project_preferences") return projectPreferences;
      if (cmd === "save_project_preferences") {
        const payload = args as { projectId: string; preferences: ProjectPreferences };
        savedPreferences.push(payload);
        projectPreferences = payload.preferences;
        return projectPreferences;
      }
      if (cmd === "save_app_settings") {
        const next = (args as { settings: AppSettings }).settings;
        currentSettings = next;
        savedPayloads.push(next);
        return next;
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_ssh_keys") {
        return {
          sshDir: "C:/Users/Allex/.ssh",
          sshConfigPath: "C:/Users/Allex/.ssh/config",
          keys: [
            {
              name: "id_ed25519",
              privateKeyPath: "C:/Users/Allex/.ssh/id_ed25519",
              publicKeyPath: "C:/Users/Allex/.ssh/id_ed25519.pub",
              keyType: "ed25519",
              publicKeyText: "ssh-ed25519 AAAAC3Nza allex@studio.dev",
              comment: "allex@studio.dev",
              hasPublicKey: true,
            },
          ],
          hostConfiguredInSshConfig: true,
          configuredIdentityFile: "C:/Users/Allex/.ssh/id_ed25519",
        };
      }
      if (cmd === "get_branch_naming_rules") {
        return {
          projectId: "proj-unreal",
          isConfigured: true,
          configSource: "GIT_QUAY_JSON",
          rules: {
            defaultTemplate: "feature",
            templates: { feature: "feature/{user}/{taskKey}-{name}" },
            validationRegex: "^(feature|bugfix)/",
            validationHint: "Start with feature/ or bugfix/",
            strict: false,
          },
          resolvedUserHandle: "allex",
          availableTemplates: [
            { key: "feature", template: "feature/{user}/{taskKey}-{name}", isDefault: true },
          ],
        };
      }
      if (cmd === "get_task_tracker_settings") {
        return persistedTracker;
      }
      if (cmd === "save_task_tracker_settings") {
        const req = (args as { request: SaveTaskTrackerSettingsRequest }).request;
        savedTrackerCalls.push(req);
        const tokenUpdated = req.secretUpdates?.apiToken;
        const nextHasToken =
          tokenUpdated === undefined
            ? persistedTracker.fields[1].hasSecret
            : Boolean(tokenUpdated && tokenUpdated.length > 0);
        const nextHasProxyPw =
          req.proxyPassword === undefined || req.proxyPassword === null
            ? persistedTracker.hasProxyPassword
            : req.proxyPassword.length > 0;
        persistedTracker = {
          ...persistedTracker,
          fields: [
            {
              ...persistedTracker.fields[0],
              value: req.values?.email?.trim() || null,
            },
            {
              ...persistedTracker.fields[1],
              value: null,
              hasSecret: nextHasToken,
            },
          ],
          proxy: req.proxy ?? null,
          hasProxyPassword: nextHasProxyPw,
        };
        return persistedTracker;
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-view")).toBeInTheDocument();
    });

    // Tab 2: Git & Diff Tools
    fireEvent.click(screen.getByTestId("settings-tab-git-tools"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-git-tools")).toBeInTheDocument();
      expect(screen.getByTestId("settings-ssh-key-manager")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("settings-git-path-input"), {
      target: { value: "C:/Tools/Git/bin/git.exe" },
    });
    fireEvent.change(screen.getByTestId("settings-diff-tool-input"), {
      target: { value: "C:/Tools/WinMergeU.exe" },
    });
    fireEvent.change(screen.getByTestId("settings-merge-tool-input"), {
      target: { value: "C:/Tools/kdiff3.exe" },
    });
    fireEvent.change(screen.getByTestId("settings-text-editor-input"), {
      target: { value: "code --wait" },
    });
    fireEvent.click(screen.getByTestId("settings-git-tools-save"));

    await waitFor(() => {
      expect(savedPayloads.at(-1)).toEqual(
        expect.objectContaining({
          gitPathOverride: "C:/Tools/Git/bin/git.exe",
          externalTools: {
            diffTool: "C:/Tools/WinMergeU.exe",
            mergeTool: "C:/Tools/kdiff3.exe",
            textEditor: "code --wait",
          },
        }),
      );
    });

    // Tab 3: Task Tracker — inspects provider config & edits declared userSettings + OS Keyring secret + proxy
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navProjectSettings }));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-task-tracker")).toBeInTheDocument();
      expect(screen.getByTestId("settings-tracker-provider-type")).toHaveTextContent("jira");
      expect(screen.getByTestId("settings-tracker-provider-config")).toHaveTextContent(
        "https://jira.studio.dev",
      );
      expect(screen.getByTestId("tracker-field-email")).toBeInTheDocument();
      expect(screen.getByTestId("tracker-field-apiToken")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("settings-branch-handle-input"), {
      target: { value: "allex_dev" },
    });
    fireEvent.click(screen.getByTestId("settings-tracker-auto-prefix"));
    fireEvent.click(screen.getByTestId("settings-tracker-save"));
    await waitFor(() => {
      expect(savedPreferences).toEqual([{
        projectId: "proj-unreal",
        preferences: { branchUserHandle: "allex_dev", autoPrefixCommitMessage: false },
      }]);
      expect(screen.getByTestId("settings-saved-toast")).toBeInTheDocument();
    });

    // Fill repo-level non-secret email, OS Keyring secret apiToken, and proxy settings
    fireEvent.change(screen.getByTestId("tracker-field-email"), {
      target: { value: "allex@studio.dev" },
    });
    fireEvent.change(screen.getByTestId("tracker-field-apiToken"), {
      target: { value: "jira-secret-token-xyz" },
    });
    fireEvent.change(screen.getByTestId("tracker-proxy-url-input"), {
      target: { value: "http://proxy.studio.dev:8080" },
    });
    fireEvent.change(screen.getByTestId("tracker-proxy-password-input"), {
      target: { value: "proxy-pw-123" },
    });
    fireEvent.click(screen.getByTestId("settings-tracker-repo-save"));

    await waitFor(() => {
      expect(savedTrackerCalls.length).toBe(1);
      expect(screen.getByTestId("tracker-secret-stored-apiToken")).toBeInTheDocument();
    });

    expect(savedTrackerCalls[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        values: { email: "allex@studio.dev" },
        secretUpdates: { apiToken: "jira-secret-token-xyz" },
        proxy: { url: "http://proxy.studio.dev:8080", username: null },
        proxyPassword: "proxy-pw-123",
      }),
    );

    // Navigate away to Dashboard and reopen Settings -> Task Tracker to verify persistence across reopen!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navDashboard }));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navProjectSettings }));

    await waitFor(() => {
      expect(screen.getByTestId("settings-branch-handle-input")).toHaveValue("allex_dev");
      expect(screen.getByTestId("settings-tracker-auto-prefix")).not.toBeChecked();
      expect(screen.getByTestId("tracker-field-email")).toHaveValue("allex@studio.dev");
      expect(screen.getByTestId("tracker-secret-stored-apiToken")).toBeInTheDocument();
      // Secret value is NEVER echoed back into the input
      expect(screen.getByTestId("tracker-field-apiToken")).toHaveValue("");
      expect(screen.getByTestId("tracker-proxy-url-input")).toHaveValue(
        "http://proxy.studio.dev:8080",
      );
    });

    // App Settings: Updates (Stable -> QA)
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navSettings }));
    fireEvent.click(await screen.findByTestId("settings-tab-updates"));
    await waitFor(() => {
      const updatesPanel = screen.getByTestId("settings-panel-updates");
      expect(updatesPanel).toBeInTheDocument();
      expect(within(updatesPanel).getByText("v0.1.0")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("settings-channel-qa").querySelector("input")!);
    await waitFor(() => {
      expect(savedPayloads.at(-1)?.updateChannel).toBe("qa");
    });
  });

  it("serializes overlapping settings writes and reconciles failures against the last confirmed state", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    interface DeferredSave {
      payload: AppSettings;
      resolve: (val: AppSettings) => void;
      reject: (err: unknown) => void;
    }
    const pendingSaves: DeferredSave[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") {
        return makeBaseSettings();
      }
      if (cmd === "save_app_settings") {
        const payload = (args as { settings: AppSettings }).settings;
        return new Promise((resolve, reject) => {
          pendingSaves.push({ payload, resolve, reject });
        });
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-auto-regen-sln")).toBeChecked();
      expect(screen.getByTestId("settings-lfs-unlock-commit")).not.toBeChecked();
    });

    // Trigger two rapid overlapping toggles back-to-back
    fireEvent.click(screen.getByTestId("settings-auto-regen-sln"));
    fireEvent.click(screen.getByTestId("settings-lfs-unlock-commit"));

    // Strict serialization: ONLY the first save IPC call is in flight until it settles!
    await waitFor(() => {
      expect(pendingSaves.length).toBe(1);
    });
    expect(pendingSaves[0].payload.autoRegenSln).toBe(false);
    expect(pendingSaves[0].payload.lfsAutoUnlockOnCommit).toBe(false);

    // First write fails!
    act(() => {
      pendingSaves[0].reject(
        makeAppError({
          category: "IO",
          stage: "config.settings.write",
          title: "Settings Write Failed #1",
          message: "Disk read-only",
        }),
      );
    });

    // Second write starts AFTER first settled, built from the LAST CONFIRMED state (autoRegenSln is STILL true!)
    await waitFor(() => {
      expect(pendingSaves.length).toBe(2);
    });
    expect(pendingSaves[1].payload.autoRegenSln).toBe(true);
    expect(pendingSaves[1].payload.lfsAutoUnlockOnCommit).toBe(true);

    // Second write ALSO fails -> BOTH toggles must reconcile back to last confirmed state (true / false)!
    act(() => {
      pendingSaves[1].reject(
        makeAppError({
          category: "IO",
          stage: "config.settings.write",
          title: "Settings Write Failed #2",
          message: "Disk read-only",
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByText("Settings Write Failed #2")).toBeInTheDocument();
      expect(screen.getByTestId("settings-auto-regen-sln")).toBeChecked();
      expect(screen.getByTestId("settings-lfs-unlock-commit")).not.toBeChecked();
    });
    expect(screen.queryByTestId("settings-saved-toast")).not.toBeInTheDocument();
  });

  it("scopes delayed Task Tracker saves to the originating project so switching to Project B never overwrites Project B's drafts", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projA = makeProject({ id: "proj-a", name: "AlphaGame" });
    const projB = makeProject({ id: "proj-b", name: "BetaGame" });

    let resolveProjASave!: (val: TaskTrackerSettingsResponse) => void;
    const savedCalls: SaveTaskTrackerSettingsRequest[] = [];

    const makeTrackerResp = (
      projectId: string,
      email: string,
    ): TaskTrackerSettingsResponse => ({
      projectId,
      configSource: "GIT_QUAY_JSON",
      isConfigured: true,
      provider: {
        providerType: "jira",
        helpUrl: null,
        configSummary: { projectKey: projectId === "proj-a" ? "ALPHA" : "BETA" },
      },
      fields: [
        {
          key: "email",
          label: "Jira Email",
          secret: false,
          required: true,
          defaultValue: null,
          value: email,
          hasSecret: false,
        },
      ],
      proxy: null,
      hasProxyPassword: false,
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings();
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return makeDashboard({ projectId: pid, projectName: pid === "proj-a" ? "AlphaGame" : "BetaGame" });
      }
      if (cmd === "list_branch_tree") {
        const pid = (args as { projectId: string }).projectId;
        return makeBranchTree(pid);
      }
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "get_branch_naming_rules") {
        const pid = (args as { projectId: string }).projectId;
        return {
          projectId: pid,
          isConfigured: false,
          configSource: "GIT_QUAY_JSON",
          rules: { defaultTemplate: null, templates: {}, validationRegex: null, validationHint: null, strict: false },
          resolvedUserHandle: "allex",
          availableTemplates: [],
        };
      }
      if (cmd === "get_task_tracker_settings") {
        const pid = (args as { projectId: string }).projectId;
        return pid === "proj-a"
          ? makeTrackerResp("proj-a", "alpha@studio.dev")
          : makeTrackerResp("proj-b", "beta@studio.dev");
      }
      if (cmd === "save_task_tracker_settings") {
        const req = (args as { request: SaveTaskTrackerSettingsRequest }).request;
        savedCalls.push(req);
        if (req.projectId === "proj-a") {
          return new Promise<TaskTrackerSettingsResponse>((resolve) => {
            resolveProjASave = resolve;
          });
        }
        return makeTrackerResp(req.projectId, req.values?.email ?? "");
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "project-settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("tracker-field-email")).toHaveValue("alpha@studio.dev");
    });

    // Edit Project A and trigger a slow/delayed save
    fireEvent.change(screen.getByTestId("tracker-field-email"), {
      target: { value: "alpha-updated@studio.dev" },
    });
    fireEvent.click(screen.getByTestId("settings-tracker-repo-save"));

    await waitFor(() => {
      expect(savedCalls.length).toBe(1);
      expect(savedCalls[0].projectId).toBe("proj-a");
    });

    // Switch to Project B in Modern sidebar BEFORE Project A's save resolves!
    fireEvent.click(screen.getByRole("button", { name: /BetaGame/i }));

    await waitFor(() => {
      expect(screen.getByTestId("tracker-field-email")).toHaveValue("beta@studio.dev");
    });

    // Now resolve Project A's delayed save!
    act(() => {
      resolveProjASave(makeTrackerResp("proj-a", "alpha-updated@studio.dev"));
    });

    // Wait a tick and verify Project B's draft was NOT overwritten by Project A's response!
    await waitFor(() => {
      expect(screen.getByTestId("tracker-field-email")).toHaveValue("beta@studio.dev");
    });

    // Clicking Save on Project B writes Project B's email to proj-b (never Project A's!)
    fireEvent.click(screen.getByTestId("settings-tracker-repo-save"));
    await waitFor(() => {
      expect(savedCalls.length).toBe(2);
    });
    expect(savedCalls[1]).toEqual(
      expect.objectContaining({
        projectId: "proj-b",
        values: { email: "beta@studio.dev" },
      }),
    );
  });
});
