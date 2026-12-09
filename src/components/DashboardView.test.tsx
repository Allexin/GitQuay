import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  BranchTreeResponse,
  ProjectDashboardResponse,
  ProjectUpdateEvent,
} from "../bindings";
import { MESSAGES } from "../i18n";
import { REDACTED_MARKER } from "../lib/diagnostics";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeExternalGitState,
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

describe("Dashboard view, credential masking, LFS error state, project scoping, and live refresh", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("renders repo summary, masks credentials in remote URL display/copy, supports inline edits, LFS locks, and adapter quick actions", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "update_repo_identity") {
        return { projectId: "proj-unreal", userName: "Allex", userEmail: "new@studio.dev" };
      }
      if (cmd === "update_repo_remote_url") {
        return {
          projectId: "proj-unreal",
          remoteName: "origin",
          remoteUrl: "git@github.com:Allexin/StarlightNext.git",
        };
      }
      if (cmd === "execute_adapter_action") return null;
      if (cmd === "pull_from_server") {
        return {
          projectId: "proj-unreal",
          upToDate: true,
          targetRef: "origin/feature/PROJ-42",
          targetCommit: "95cc367",
          finalized: true,
          step: null,
          finalizedResult: null,
        };
      }
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            remoteUrl: "https://alice:topSecretPass@git.example.com/org/StarlightGame.git",
          }),
          branchTree: makeBranchTree(),
          lfsLocks: makeLfsLocks(),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // Credentials MUST be masked in default display AND copy affordance!
    const remoteEl = screen.getByTestId("dashboard-remote-url");
    expect(remoteEl).not.toHaveTextContent("topSecretPass");
    expect(remoteEl).toHaveTextContent(`https://${REDACTED_MARKER}@git.example.com/org/StarlightGame.git`);

    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.dashboardCopy} ${MESSAGES.en.dashboardRemoteUrl}`,
      }),
    );
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(
        `https://${REDACTED_MARKER}@git.example.com/org/StarlightGame.git`,
      );
    });

    // Repo summary metrics & commit age
    expect(screen.getByTestId("dashboard-branch-name")).toHaveTextContent("feature/PROJ-42");
    expect(screen.getByTestId("dashboard-incoming-count")).toHaveTextContent("3");
    expect(screen.getByTestId("dashboard-unpushed-count")).toHaveTextContent("2");
    expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("4");
    expect(screen.getByTestId("dashboard-last-commit-age")).toHaveTextContent("15m ago");

    // Inline edit User Email
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardUserEmail}`,
      }),
    );
    const emailInput = screen.getByLabelText(MESSAGES.en.dashboardUserEmail);
    fireEvent.change(emailInput, { target: { value: "new@studio.dev" } });
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardSave }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_repo_identity", {
        request: { projectId: "proj-unreal", userEmail: "new@studio.dev" },
      });
    });

    // Inline edit Remote URL
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardRemoteUrl}`,
      }),
    );
    const remoteInput = screen.getByLabelText(MESSAGES.en.dashboardRemoteUrl);
    fireEvent.change(remoteInput, {
      target: { value: "git@github.com:Allexin/StarlightNext.git" },
    });
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardSave }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_repo_remote_url", {
        request: {
          projectId: "proj-unreal",
          remoteName: "origin",
          remoteUrl: "git@github.com:Allexin/StarlightNext.git",
        },
      });
    });

    // EngineAdapter quick actions
    const openSlnButtons = screen.getAllByRole("button", { name: MESSAGES.en.adapterUnrealOpenSln });
    expect(openSlnButtons[0]).toBeDisabled();
    const openEditorButtons = screen.getAllByRole("button", {
      name: MESSAGES.en.adapterUnrealOpenEditor,
    });
    fireEvent.click(openEditorButtons[openEditorButtons.length - 1]);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("execute_adapter_action", {
        projectId: "proj-unreal",
        actionId: "open_editor",
      });
    });
  });

  it("prevents deferred IPC responses from overwriting a newly selected project and clears stale recovery banners immediately", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });

    let resolveProjARefresh: ((val: ProjectDashboardResponse) => void) | null = null;
    const dashAInitial = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      recovery: makeExternalGitState("MERGE"),
    });
    const dashB = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      branch: {
        oid: "bbbbbbb",
        head: "develop",
        upstream: "origin/develop",
        ahead: 0,
        behind: 0,
        detached: false,
        initial: false,
      },
      recovery: { kind: "CLEAN" },
      lfsLocksEnabled: false,
    });

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [projA, projB] });
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") {
          return new Promise<ProjectDashboardResponse>((resolve) => {
            resolveProjARefresh = resolve;
          });
        }
        return Promise.resolve(dashB);
      }
      if (cmd === "list_branch_tree") {
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [projA, projB],
          activeProjectId: "proj-a",
          dashboard: dashAInitial,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("external-git-state-banner")).toBeInTheDocument();
    });

    // Trigger a slow refresh on Project A, then IMMEDIATELY switch to Project B before it finishes!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.refresh }));
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));

    // Project A's external merge banner MUST disappear immediately; Project B loads cleanly!
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectB" })).toBeInTheDocument();
    });
    expect(screen.queryByTestId("external-git-state-banner")).not.toBeInTheDocument();
    expect(screen.getByTestId("dashboard-branch-name")).toHaveTextContent("develop");

    // Now Project A's late response resolves — it MUST NOT overwrite Project B!
    act(() => {
      resolveProjARefresh?.(
        makeDashboard({
          projectId: "proj-a",
          projectName: "ProjectA-Late",
          recovery: makeExternalGitState("REBASE"),
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectB" })).toBeInTheDocument();
    });
    expect(screen.queryByText("ProjectA-Late")).not.toBeInTheDocument();
    expect(screen.queryByTestId("external-git-state-banner")).not.toBeInTheDocument();
  });

  it("displays an explicit unavailable status when list_lfs_locks fails instead of claiming no locks", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "list_lfs_locks") {
        throw makeAppError({
          category: "NETWORK",
          stage: "lfs.locks.list",
          title: "LFS Endpoint Unreachable",
          message: "Could not contact LFS locking server.",
        });
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({ lfsLocksEnabled: true }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-lfs-locks")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardLfsRefresh }));

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-lfs-error")).toBeInTheDocument();
    });
    expect(screen.getByTestId("dashboard-lfs-error")).toHaveTextContent(
      MESSAGES.en.dashboardLfsLocksError,
    );
    expect(screen.queryByText(MESSAGES.en.dashboardLfsLocksEmpty)).not.toBeInTheDocument();
  });

  it("automatically refreshes an open workspace on live project-update-event without manual navigation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const initialDash = makeDashboard({
      online: null,
      branch: {
        oid: "111",
        head: "main",
        upstream: "origin/main",
        ahead: 0,
        behind: 0,
        detached: false,
        initial: false,
      },
      modifiedCount: 0,
      pluginStatus: { connected: false, session: null },
      recovery: { kind: "CLEAN" },
      lfsLocksEnabled: false,
    });

    const updatedDash = makeDashboard({
      online: true,
      branch: {
        oid: "111",
        head: "main",
        upstream: "origin/main",
        ahead: 0,
        behind: 5,
        detached: false,
        initial: false,
      },
      modifiedCount: 2,
      pluginStatus: {
        connected: true,
        session: {
          sessionId: 2,
          transport: "TCP_JSON_RPC",
          protocolVersion: 1,
          projectName: "StarlightGame",
          projectPath: "E:/Projects/StarlightGame",
          ueVersion: "5.4",
          pid: 9999,
          pluginVersion: "1.0.0",
        },
      },
      recovery: makeExternalGitState("MERGE"),
      lfsLocksEnabled: false,
    });

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return updatedDash;
      if (cmd === "list_branch_tree") return makeBranchTree();
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: initialDash,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("modern-online-badge")).toHaveTextContent(MESSAGES.en.statusUnknown);
      expect(screen.getByTestId("modern-plugin-badge")).toHaveTextContent(MESSAGES.en.pluginOffline);
      expect(updateHandler).not.toBeNull();
    });

    // Background remote poll + FS change arrives via live event — no user click!
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-unreal",
          kind: "REMOTE_POLLED",
          online: true,
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("modern-online-badge")).toHaveTextContent(MESSAGES.en.statusOnline);
      expect(screen.getByTestId("modern-plugin-badge")).toHaveTextContent(
        MESSAGES.en.pluginConnected,
      );
      expect(screen.getByTestId("dashboard-incoming-count")).toHaveTextContent("5");
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("2");
      expect(screen.getByTestId("external-git-state-banner")).toBeInTheDocument();
    });
  });

  it("never overwrites real HTTPS credentials with [REDACTED] on inline Remote URL edit", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            remoteUrl: "https://alice:topSecretPass@git.example.com/org/StarlightGame.git",
          }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // 1. Open inline Remote URL edit and click Save unchanged -> closes edit mode as no-op!
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardRemoteUrl}`,
      }),
    );
    expect(screen.getByLabelText(MESSAGES.en.dashboardRemoteUrl)).toHaveValue(
      `https://${REDACTED_MARKER}@git.example.com/org/StarlightGame.git`,
    );
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardSave }));

    await waitFor(() => {
      expect(screen.queryByLabelText(MESSAGES.en.dashboardRemoteUrl)).not.toBeInTheDocument();
    });
    expect(invoke).not.toHaveBeenCalledWith("update_repo_remote_url", expect.anything());

    // 2. Open inline edit, change host while keeping [REDACTED] -> shows warning & blocks save!
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardRemoteUrl}`,
      }),
    );
    fireEvent.change(screen.getByLabelText(MESSAGES.en.dashboardRemoteUrl), {
      target: { value: `https://${REDACTED_MARKER}@git.new-host.com/org/StarlightGame.git` },
    });
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardSave }));

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-remote-redacted-warning")).toHaveTextContent(
        MESSAGES.en.dashboardRemoteRedactedWarning,
      );
    });
    expect(invoke).not.toHaveBeenCalledWith("update_repo_remote_url", expect.anything());
  });

  it("invalidates cached inactive project on project-update-event and refreshes automatically when switched back", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
    const dashA = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      lfsLocksEnabled: false,
    });
    const dashBInitial = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 0,
      recovery: { kind: "CLEAN" },
      lfsLocksEnabled: false,
    });
    const dashBUpdated = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 7,
      recovery: makeExternalGitState("REBASE"),
      lfsLocksEnabled: false,
    });

    let projBDashboardFetches = 0;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") return dashA;
        projBDashboardFetches += 1;
        return projBDashboardFetches === 1 ? dashBInitial : dashBUpdated;
      }
      if (cmd === "list_branch_tree") {
        return makeBranchTree((args as { projectId: string }).projectId);
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [projA, projB],
          activeProjectId: "proj-a",
          dashboard: dashA,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // Switch to Project B so it gets cached with modifiedCount: 0 and CLEAN recovery
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectB" })).toBeInTheDocument();
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("0");
    });
    expect(projBDashboardFetches).toBe(1);

    // Switch back to Project A (Project B is now inactive but cached)
    fireEvent.click(screen.getByRole("button", { name: /ProjectA/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
    });

    // Live project-update-event arrives for inactive Project B!
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-b",
          kind: "FS_CHANGED",
          online: null,
        },
      });
    });

    // Switch back to Project B -> MUST automatically refetch stale cache and show new state!
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBDashboardFetches).toBe(2);
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("7");
      expect(screen.getByTestId("external-git-state-banner")).toBeInTheDocument();
    });
  });

  it("keeps a stale project stale and disables recovery controls when a switch-back refresh fails, retrying on next selection", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
    const dashA = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      lfsLocksEnabled: false,
    });
    const dashBInitial = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 1,
      recovery: makeExternalGitState("MERGE"),
      lfsLocksEnabled: false,
    });
    const dashBRecovered = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 9,
      recovery: makeExternalGitState("REBASE"),
      lfsLocksEnabled: false,
    });

    let projBFetchAttempt = 0;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") return dashA;
        projBFetchAttempt += 1;
        if (projBFetchAttempt === 1) {
          return dashBInitial;
        }
        if (projBFetchAttempt === 2) {
          throw makeAppError({
            category: "CANCELLED",
            stage: "dashboard.load",
            title: "Refresh Interrupted",
            message: "Dashboard refresh was cancelled by an overlapping mutation.",
          });
        }
        return dashBRecovered;
      }
      if (cmd === "list_branch_tree") {
        return makeBranchTree((args as { projectId: string }).projectId);
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [projA, projB],
          activeProjectId: "proj-a",
          dashboard: dashA,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // 1. Visit Project B so it is cached with an External Git State MERGE banner (enabled).
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectB" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Abort External Merge" })).toBeEnabled();
    });
    expect(projBFetchAttempt).toBe(1);

    // 2. Switch to Project A and emit a background update for inactive Project B.
    fireEvent.click(screen.getByRole("button", { name: /ProjectA/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
    });

    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-b",
          kind: "FS_CHANGED",
          online: null,
        },
      });
    });

    // 3. Switch back to Project B -> refresh attempt #2 FAILS!
    //    Project B MUST stay stale and its stale recovery button MUST remain disabled!
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBFetchAttempt).toBe(2);
      expect(screen.getByText("Refresh Interrupted")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "Abort External Merge" })).toBeDisabled();

    // 4. Switch away to Project A and back to Project B -> MUST retry refresh (attempt #3),
    //    NOT skip it, and re-enable recovery controls once fresh data loads!
    fireEvent.click(screen.getByRole("button", { name: /ProjectA/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBFetchAttempt).toBe(3);
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("9");
      expect(screen.getByRole("button", { name: "Abort External Rebase" })).toBeEnabled();
    });
  });

  it("prevents an in-flight refresh with a deferred branch-tree response from publishing outdated data or clearing a newer invalidation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
    const dashA = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      lfsLocksEnabled: false,
    });
    const dashBInitial = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 1,
      recovery: makeExternalGitState("MERGE"),
      lfsLocksEnabled: false,
    });
    const dashBOutdatedInFlight = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 4,
      recovery: makeExternalGitState("REBASE"),
      lfsLocksEnabled: false,
    });
    const dashBFresh = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 11,
      recovery: { kind: "CLEAN" },
      lfsLocksEnabled: false,
    });

    let projBDashCalls = 0;
    let projBBranchCalls = 0;
    let resolveDeferredBranchTree2: ((val: BranchTreeResponse) => void) | null = null;
    let resolveFreshDash3: ((val: ProjectDashboardResponse) => void) | null = null;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [projA, projB] });
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") return Promise.resolve(dashA);
        projBDashCalls += 1;
        if (projBDashCalls === 1) return Promise.resolve(dashBInitial);
        if (projBDashCalls === 2) return Promise.resolve(dashBOutdatedInFlight);
        return new Promise<ProjectDashboardResponse>((resolve) => {
          resolveFreshDash3 = resolve;
        });
      }
      if (cmd === "list_branch_tree") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") return Promise.resolve(makeBranchTree("proj-a"));
        projBBranchCalls += 1;
        if (projBBranchCalls === 2) {
          return new Promise<BranchTreeResponse>((resolve) => {
            resolveDeferredBranchTree2 = resolve;
          });
        }
        return Promise.resolve(makeBranchTree("proj-b"));
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [projA, projB],
          activeProjectId: "proj-a",
          dashboard: dashA,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // 1. Load Project B so it has an initial cached dashboard with MERGE recovery banner.
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBDashCalls).toBe(1);
      expect(screen.getByRole("button", { name: "Abort External Merge" })).toBeEnabled();
    });

    // 2. Start refresh #2 on Project B: its dashboard response resolves immediately while its
    //    list_branch_tree response remains deferred.
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.refresh }));
    await waitFor(() => {
      expect(projBDashCalls).toBe(2);
      expect(resolveDeferredBranchTree2).not.toBeNull();
    });

    // 3. Switch to Project A while Project B's refresh #2 is still waiting on list_branch_tree.
    fireEvent.click(screen.getByRole("button", { name: /ProjectA/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
    });

    // 4. Inactive Project B emits a project-update-event -> bumps invalidation generation & marks B stale.
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-b",
          kind: "FS_CHANGED",
          online: null,
        },
      });
    });

    // 5. Project B's older deferred list_branch_tree #2 now resolves -> MUST NOT publish
    //    dashBOutdatedInFlight or clear Project B's stale flag!
    await act(async () => {
      resolveDeferredBranchTree2?.(makeBranchTree("proj-b"));
      await Promise.resolve();
    });

    // 6. Switch back to Project B -> MUST trigger fresh refresh #3, MUST NOT show outdated REBASE
    //    data from refresh #2, and MUST keep cached recovery controls disabled while #3 is pending!
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBDashCalls).toBe(3);
      expect(resolveFreshDash3).not.toBeNull();
    });
    expect(screen.queryByRole("button", { name: "Abort External Rebase" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Abort External Merge" })).toBeDisabled();

    // 7. Fresh refresh #3 resolves -> publishes fresh CLEAN snapshot and clears stale state.
    act(() => {
      resolveFreshDash3?.(dashBFresh);
    });

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("11");
      expect(screen.queryByTestId("external-git-state-banner")).not.toBeInTheDocument();
    });
  });

  it("coalesces rapid repeated FS_CHANGED bursts into at most 1 in-flight + 1 trailing get_project_dashboard call", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const proj = makeProject({ id: "proj-burst", name: "UnrealRepo" });
    const initialDash = makeDashboard({
      projectId: "proj-burst",
      projectName: "UnrealRepo",
      modifiedCount: 1,
      lfsLocksEnabled: false,
    });
    const staleMidBurstDash = makeDashboard({
      projectId: "proj-burst",
      projectName: "UnrealRepo",
      modifiedCount: 2,
      lfsLocksEnabled: false,
    });
    const finalFreshDash = makeDashboard({
      projectId: "proj-burst",
      projectName: "UnrealRepo",
      modifiedCount: 5,
      lfsLocksEnabled: false,
    });

    let dashboardCalls = 0;
    let branchTreeCalls = 0;
    let activeDashboardCalls = 0;
    let maxConcurrentDashboardCalls = 0;
    const deferredResolvers: Array<(val: ProjectDashboardResponse) => void> = [];

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [proj] });
      if (cmd === "get_project_dashboard") {
        dashboardCalls += 1;
        activeDashboardCalls += 1;
        maxConcurrentDashboardCalls = Math.max(maxConcurrentDashboardCalls, activeDashboardCalls);
        return new Promise<ProjectDashboardResponse>((resolve) => {
          deferredResolvers.push((val) => {
            activeDashboardCalls -= 1;
            resolve(val);
          });
        });
      }
      if (cmd === "list_branch_tree") {
        branchTreeCalls += 1;
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-burst",
          dashboard: initialDash,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });
    expect(dashboardCalls).toBe(0);

    // Fire a burst of 8 rapid FS_CHANGED events before the first dashboard call resolves.
    act(() => {
      for (let i = 0; i < 8; i += 1) {
        updateHandler?.({
          payload: {
            projectId: "proj-burst",
            kind: "FS_CHANGED",
            online: true,
          },
        });
      }
    });

    // Only ONE in-flight get_project_dashboard / list_branch_tree call may be spawned during the burst.
    await waitFor(() => {
      expect(dashboardCalls).toBe(1);
      expect(branchTreeCalls).toBe(1);
      expect(deferredResolvers).toHaveLength(1);
    });
    expect(maxConcurrentDashboardCalls).toBe(1);

    // Resolve call #1 (invalidated during flight by events 2..8): must discard stale response
    // and trigger exactly ONE clean trailing rerun.
    await act(async () => {
      deferredResolvers[0]?.(staleMidBurstDash);
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(dashboardCalls).toBe(2);
      expect(branchTreeCalls).toBe(2);
      expect(deferredResolvers).toHaveLength(2);
    });
    expect(maxConcurrentDashboardCalls).toBe(1);
    // Stale mid-burst result (2) must not have been published.
    expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("1");

    // Resolve trailing call #2 -> publishes fresh dashboard (5) and settles with zero extra calls.
    await act(async () => {
      deferredResolvers[1]?.(finalFreshDash);
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("5");
    });
    expect(dashboardCalls).toBe(2);
    expect(branchTreeCalls).toBe(2);
    expect(maxConcurrentDashboardCalls).toBe(1);
  });

  it("preserves the pending refresh when yielding at the 8-trailing-pass cap so an uncached project still loads fresh data", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const proj = makeProject({ id: "proj-cap", name: "LargeUnrealRepo" });
    let dashboardCalls = 0;
    const deferredResolvers: Array<(val: ProjectDashboardResponse) => void> = [];

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [proj] });
      if (cmd === "get_project_dashboard") {
        dashboardCalls += 1;
        return new Promise<ProjectDashboardResponse>((resolve) => {
          deferredResolvers.push(resolve);
        });
      }
      if (cmd === "list_branch_tree") {
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      return Promise.resolve(null);
    });

    // Start with an UNCACHED project (no initial dashboard).
    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-cap",
        }}
      />,
    );

    await waitFor(() => {
      expect(updateHandler).not.toBeNull();
      expect(dashboardCalls).toBe(1);
      expect(deferredResolvers).toHaveLength(1);
    });

    // Emit an FS_CHANGED during EVERY pass up through the 8th trailing pass (9 passes total),
    // invalidating each response while in flight.
    for (let pass = 1; pass <= 9; pass += 1) {
      await waitFor(() => {
        expect(dashboardCalls).toBe(pass);
        expect(deferredResolvers).toHaveLength(pass);
      });
      act(() => {
        updateHandler?.({
          payload: {
            projectId: "proj-cap",
            kind: "FS_CHANGED",
            online: true,
          },
        });
      });
      await act(async () => {
        deferredResolvers[pass - 1]?.(
          makeDashboard({
            projectId: "proj-cap",
            projectName: "LargeUnrealRepo",
            modifiedCount: pass,
            lfsLocksEnabled: false,
          }),
        );
        await Promise.resolve();
      });
    }

    // Events have now stopped. Because the pending refresh was preserved across the cap yield,
    // pass #10 MUST still run and load the fresh dashboard instead of leaving the project empty.
    await waitFor(() => {
      expect(dashboardCalls).toBe(10);
      expect(deferredResolvers).toHaveLength(10);
    });

    await act(async () => {
      deferredResolvers[9]?.(
        makeDashboard({
          projectId: "proj-cap",
          projectName: "LargeUnrealRepo",
          modifiedCount: 42,
          lfsLocksEnabled: false,
        }),
      );
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("42");
    });
    expect(dashboardCalls).toBe(10);
  });

  it("queues a trailing rerun when an in-flight project is externally invalidated after a tab switch without auto-retrying failures", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
    const dashA = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      lfsLocksEnabled: false,
    });
    const dashBStale = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 3,
      lfsLocksEnabled: false,
    });
    const dashBFresh = makeDashboard({
      projectId: "proj-b",
      projectName: "ProjectB",
      modifiedCount: 17,
      lfsLocksEnabled: false,
    });

    let projBCalls = 0;
    const projBResolvers: Array<(val: ProjectDashboardResponse) => void> = [];
    let failNextProjB = false;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [projA, projB] });
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") return Promise.resolve(dashA);
        projBCalls += 1;
        if (failNextProjB) {
          return Promise.reject(
            makeAppError({
              category: "GIT_COMMAND_FAILED",
              stage: "dashboard.load",
              title: "Dashboard Read Failed",
              message: "Simulated status error.",
            }),
          );
        }
        return new Promise<ProjectDashboardResponse>((resolve) => {
          projBResolvers.push(resolve);
        });
      }
      if (cmd === "list_branch_tree") {
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [projA, projB],
          activeProjectId: "proj-a",
          dashboard: dashA,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // 1. Switch to uncached Project B -> starts refresh #1 (pending).
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(projBCalls).toBe(1);
      expect(projBResolvers).toHaveLength(1);
    });

    // 2. Immediately switch back to Project A while Project B's refresh #1 is still in flight.
    fireEvent.click(screen.getByRole("button", { name: /ProjectA/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectA" })).toBeInTheDocument();
    });

    // 3. Project B receives an external MUTATION_FINISHED while inactive and still in flight.
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-b",
          kind: "MUTATION_FINISHED",
          online: true,
        },
      });
    });

    // 4. Refresh #1 resolves -> MUST discard stale response and automatically start trailing #2.
    await act(async () => {
      projBResolvers[0]?.(dashBStale);
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(projBCalls).toBe(2);
      expect(projBResolvers).toHaveLength(2);
    });

    // 5. Resolve trailing refresh #2 -> caches fresh Project B data (17) while on Project A.
    await act(async () => {
      projBResolvers[1]?.(dashBFresh);
      await Promise.resolve();
    });

    // Switching back to Project B shows fresh cached data (17) with zero extra calls.
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("17");
    });
    expect(projBCalls).toBe(2);

    // 6. Verify error handling does NOT auto-retry its own failures.
    failNextProjB = true;
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.refresh }));
    await waitFor(() => {
      expect(projBCalls).toBe(3);
      expect(screen.getByText("Dashboard Read Failed")).toBeInTheDocument();
    });
    // Flush microtasks and confirm no automatic 4th retry was scheduled.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(projBCalls).toBe(3);
  });

  it("holds the refresh slot until both get_project_dashboard and list_branch_tree settle when one IPC rejects with an Error", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const proj = makeProject({ id: "proj-reject", name: "RejectTestRepo" });
    const initialDash = makeDashboard({
      projectId: "proj-reject",
      projectName: "RejectTestRepo",
      modifiedCount: 1,
      lfsLocksEnabled: false,
    });
    const recoveredDash = makeDashboard({
      projectId: "proj-reject",
      projectName: "RejectTestRepo",
      modifiedCount: 8,
      lfsLocksEnabled: false,
    });

    let dashboardCalls = 0;
    let branchTreeCalls = 0;
    let rejectFirstDash: ((err: Error) => void) | null = null;
    let resolveFirstBranchTree: ((val: BranchTreeResponse) => void) | null = null;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [proj] });
      if (cmd === "get_project_dashboard") {
        dashboardCalls += 1;
        if (dashboardCalls === 1) {
          return new Promise<ProjectDashboardResponse>((_resolve, reject) => {
            rejectFirstDash = reject;
          });
        }
        return Promise.resolve(recoveredDash);
      }
      if (cmd === "list_branch_tree") {
        branchTreeCalls += 1;
        if (branchTreeCalls === 1) {
          return new Promise<BranchTreeResponse>((resolve) => {
            resolveFirstBranchTree = resolve;
          });
        }
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-reject",
          dashboard: initialDash,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // 1. Trigger refresh #1 where both IPC calls are pending.
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-reject",
          kind: "FS_CHANGED",
          online: true,
        },
      });
    });

    await waitFor(() => {
      expect(dashboardCalls).toBe(1);
      expect(branchTreeCalls).toBe(1);
      expect(rejectFirstDash).not.toBeNull();
      expect(resolveFirstBranchTree).not.toBeNull();
    });

    // 2. Reject get_project_dashboard #1 with an Error while list_branch_tree #1 is STILL pending.
    await act(async () => {
      rejectFirstDash?.(new Error("Simulated IPC transport Error"));
      await Promise.resolve();
    });

    // 3. Emit another FS_CHANGED while list_branch_tree #1 is STILL pending -> the slot MUST
    //    remain held so no overlapping pair #2 starts before list_branch_tree #1 settles!
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-reject",
          kind: "FS_CHANGED",
          online: true,
        },
      });
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(dashboardCalls).toBe(1);
    expect(branchTreeCalls).toBe(1);

    // 4. Now settle list_branch_tree #1 -> trailing pair #2 starts cleanly and publishes fresh data (8).
    await act(async () => {
      resolveFirstBranchTree?.(makeBranchTree("proj-reject"));
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(dashboardCalls).toBe(2);
      expect(branchTreeCalls).toBe(2);
      expect(screen.getByTestId("dashboard-modified-count")).toHaveTextContent("8");
    });
  });
});
