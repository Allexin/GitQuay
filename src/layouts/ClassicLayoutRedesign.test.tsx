import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { AppSettings, ProjectDashboardResponse, UpdateCheckResult } from "../bindings";
import { formatSendBadgeText } from "../components/ClassicProjectPane";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchDiff,
  makeBranchTree,
  makeDashboard,
  makeLfsLocks,
  makeProject,
  makeTransactionJournal,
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
    uiLayout: "classic",
    externalTools: { diffTool: null, mergeTool: null, textEditor: null },
    gitPathOverride: null,
    remotePollIntervalSecs: 60,
    autoRegenSln: true,
    lfsAutoUnlockOnCommit: false,
    lfsAutoUnlockOnRevert: false,
    tray: { minimizeToTray: false, startMinimized: false, autostart: false },
    updateChannel: "qa",
    mcp: {
      taskTransitionPolicy: "always_confirm",
      taskCommentPolicy: "always_confirm",
    },
    ...overrides,
  };
}

describe("Classic Layout Redesign, Empty Workspace, Project Management & AIDE Status Bar", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    window.history.replaceState({}, "", "/");
  });

  it("renders clean centered Welcome state with 0 projects, zero leaked UE UI, and supports Add Existing Project flow", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const addedProject = makeProject({
      id: "my-repo",
      name: "MyRepo",
      path: "E:/Repos/MyRepo",
      projectFile: null,
      adapterId: "generic",
    });
    let registeredProjects: ReturnType<typeof makeProject>[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: registeredProjects };
      if (cmd === "check_for_updates") {
        // Simulate offline startup error — must be silently ignored with zero error banners!
        throw new Error("Network offline");
      }
      if (cmd === "pick_directory") return "E:/Repos/MyRepo";
      if (cmd === "add_existing_project") {
        registeredProjects = [addedProject];
        return addedProject;
      }
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          projectId: addedProject.id,
          projectName: addedProject.name,
          repoPath: addedProject.path,
          adapterId: "generic",
          adapterDisplayName: "Generic Git Repository",
          lfsLocksEnabled: false,
          adapterActions: [
            {
              id: "open_folder",
              label: "Open Folder",
              i18NKey: "adapter.generic.openFolder",
              icon: "folder",
              enabled: true,
              disabledReason: null,
              requiresMutationLane: false,
              isPrimary: false,
            },
            {
              id: "open_terminal",
              label: "Open Terminal",
              i18NKey: "adapter.generic.openTerminal",
              icon: "terminal",
              enabled: true,
              disabledReason: null,
              requiresMutationLane: false,
              isPrimary: false,
            },
          ],
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree(addedProject.id);
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("welcome-empty-workspace")).toBeInTheDocument();
    });

    // Zero empty branch tree, zero project toolbar, zero UE plugin badge, zero error banners from offline startup check
    expect(screen.queryByTestId("classic-branch-tree-slot")).not.toBeInTheDocument();
    expect(screen.queryByTestId("classic-project-toolbar")).not.toBeInTheDocument();
    expect(screen.queryByTestId("classic-plugin-badge")).not.toBeInTheDocument();
    expect(screen.queryByTestId("classic-action-external-assets")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // Primary Add Existing Project & Secondary Clone Repository buttons
    expect(screen.getByTestId("welcome-add-existing-btn")).toHaveTextContent(
      MESSAGES.en.welcomeAddExistingBtn,
    );
    expect(screen.getByTestId("welcome-clone-repo-btn")).toHaveTextContent(
      MESSAGES.en.welcomeCloneRepoBtn,
    );

    // Status bar is always mounted with muted current version
    expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0-qa.3");

    // Click Add Existing Project -> pick_directory -> add_existing_project -> opens workspace
    fireEvent.click(screen.getByTestId("welcome-add-existing-btn"));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("pick_directory", {
        title: MESSAGES.en.projectAddExisting,
      });
      expect(invoke).toHaveBeenCalledWith("add_existing_project", { path: "E:/Repos/MyRepo" });
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    // Generic repo hides UE Plugin badge and External Assets Viewer, and spans Review... across 2 columns
    expect(screen.queryByTestId("classic-plugin-badge")).not.toBeInTheDocument();
    expect(screen.queryByTestId("classic-action-external-assets")).not.toBeInTheDocument();
    expect(screen.getByTestId("classic-action-review").className).toContain("col-span-2");
    expect(screen.queryByTestId("classic-lfs-locks")).not.toBeInTheDocument();
  });

  it("renders DGS-inspired Classic Unreal workspace with zero top-chrome clutter, tab right-click Remove, and AIDE update indicator", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projUnreal = makeProject({ id: "proj-unreal", name: "StarlightGame" });
    const projGeneric = makeProject({
      id: "proj-generic",
      name: "BuildTools",
      path: "E:/Projects/BuildTools",
      projectFile: null,
      adapterId: "generic",
    });
    let currentProjects = [projUnreal, projGeneric];

    const availableUpdate: UpdateCheckResult = {
      channel: "qa",
      endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
      currentVersion: "0.1.0-qa.3",
      updateAvailable: true,
      version: "0.1.0-qa.4",
      pubDate: "2026-12-09T12:00:00Z",
      releaseNotes: "Polish release",
      signaturePolicy: "Ed25519 (minisign)",
    };

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: currentProjects };
      if (cmd === "check_for_updates") return availableUpdate;
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-generic") {
          return makeDashboard({
            projectId: "proj-generic",
            projectName: "BuildTools",
            repoPath: "E:/Projects/BuildTools",
            adapterId: "generic",
            adapterDisplayName: "Generic Git Repository",
            lfsLocksEnabled: false,
          });
        }
        return makeDashboard({
          activeTransaction: makeTransactionJournal(),
          conflictsCount: 2,
        });
      }
      if (cmd === "list_branch_tree") {
        return makeBranchTree((args as { projectId: string }).projectId);
      }
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "remove_project") {
        const pid = (args as { projectId: string }).projectId;
        currentProjects = currentProjects.filter((p) => p.id !== pid);
        return { version: 1, projects: currentProjects };
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    // Zero chrome clutter in top strip: single Settings button, no Theme/Locale, no Classic badge, no version badge in top header
    const topStrip = screen.getByTestId("classic-top-strip");
    expect(within(topStrip).getAllByRole("button", { name: MESSAGES.en.navSettings })).toHaveLength(1);
    expect(within(topStrip).queryByText(MESSAGES.en.themeDark)).not.toBeInTheDocument();
    expect(within(topStrip).queryByText("RU")).not.toBeInTheDocument();
    expect(within(topStrip).queryByText(MESSAGES.en.layoutClassic)).not.toBeInTheDocument();
    expect(within(topStrip).queryByText("v0.1.0-qa.3")).not.toBeInTheDocument();

    // Separate project path bar and dedicated action toolbar with short labels (no false active highlight)
    expect(within(screen.getByTestId("classic-project-path-bar")).getByTestId("classic-project-settings-btn")).toHaveTextContent(MESSAGES.en.navProjectSettings);
    expect(screen.getByTestId("classic-toolbar-path")).toHaveTextContent(
      "E:/Projects/StarlightGame/StarlightGame.uproject",
    );
    const ueEditorBtn = screen.getByTestId("classic-toolbar-action-open_editor");
    expect(ueEditorBtn).toHaveTextContent(MESSAGES.en.classicToolbarUeEditor);
    expect(ueEditorBtn.className).not.toContain("bg-[var(--gq-accent-soft)]");
    expect(screen.getByTestId("classic-toolbar-action-build_project")).toHaveTextContent(
      MESSAGES.en.classicToolbarBuild,
    );
    expect(screen.getByTestId("classic-toolbar-action-open_sln")).toHaveTextContent(
      MESSAGES.en.classicToolbarSln,
    );
    expect(screen.getByTestId("classic-toolbar-open-folder")).toHaveTextContent(
      MESSAGES.en.classicToolbarFolder,
    );
    expect(screen.getByTestId("classic-toolbar-scripts")).toHaveTextContent(
      MESSAGES.en.classicToolbarScripts,
    );
    expect(screen.getByTestId("classic-plugin-badge")).toHaveTextContent(MESSAGES.en.pluginConnected);
    expect(screen.getByTestId("classic-action-external-assets")).toBeInTheDocument();
    expect(screen.getByTestId("classic-action-review").className).not.toContain("col-span-2");
    expect(screen.getByTestId("classic-branch-upstream").className).toContain(
      "text-[var(--gq-text-muted)]",
    );
    expect(screen.getByTestId("classic-lfs-locks")).toBeInTheDocument();
    expect(screen.getByTestId("classic-resolve-conflicts-banner")).toBeInTheDocument();

    // Redundant 'Local commits' row removed; inline icon-only Copy & Edit on URL/User, Copy on Branch with right-aligned Switch/Create
    const metaBlock = screen.getByTestId("classic-metadata-block");
    expect(within(metaBlock).queryByText(MESSAGES.en.classicMetaLocalCommits)).not.toBeInTheDocument();
    expect(screen.getByTestId("classic-meta-copy-remote")).toHaveAttribute(
      "aria-label",
      `${MESSAGES.en.dashboardCopy} ${MESSAGES.en.dashboardRemoteUrl}`,
    );
    expect(screen.getByTestId("classic-meta-edit-remote")).toHaveAttribute(
      "aria-label",
      `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardRemoteUrl}`,
    );
    expect(screen.getByTestId("classic-meta-copy-email")).toHaveAttribute(
      "aria-label",
      `${MESSAGES.en.dashboardCopy} ${MESSAGES.en.dashboardUserEmail}`,
    );
    expect(screen.getByTestId("classic-meta-edit-email")).toHaveAttribute(
      "aria-label",
      `${MESSAGES.en.dashboardEdit} ${MESSAGES.en.dashboardUserEmail}`,
    );
    expect(screen.getByTestId("classic-meta-copy-branch")).toHaveAttribute(
      "aria-label",
      MESSAGES.en.copyBranch,
    );
    expect(screen.getByTestId("classic-meta-switch-branch-btn")).toHaveTextContent(
      MESSAGES.en.switchBranchShort,
    );
    expect(screen.getByTestId("classic-meta-create-branch-btn")).toHaveTextContent(
      MESSAGES.en.classicBranchCreateShort,
    );

    // Live count badges on Update, Local Changes, Send (human-readable '4 files · 2 commits')
    expect(screen.getByTestId("classic-update-badge")).toHaveTextContent("↓ 3");
    expect(screen.getByTestId("classic-changes-badge")).toHaveTextContent("(4)");
    expect(screen.getByTestId("classic-send-badge")).toHaveTextContent("4 files · 2 commits");

    // Integration buttons have consistent ellipses
    expect(screen.getByTestId("classic-action-integrate-into-current")).toHaveTextContent("...");
    expect(screen.getByTestId("classic-action-integrate-current-into")).toHaveTextContent("...");
    expect(screen.getByTestId("classic-action-diff-branch")).toHaveTextContent("...");

    // Copy Diagnostic Bundle is hidden from the collapsed status strip (lives inside expanded drawer)
    expect(screen.queryByTestId("drawer-copy-diagnostics-btn")).not.toBeInTheDocument();

    // AIDE-style bottom-right status bar shows clear high-contrast update pill
    await waitFor(() => {
      const indicator = screen.getByTestId("status-bar-version-indicator");
      expect(indicator).toHaveTextContent(`${MESSAGES.en.statusBarUpdatePrefix}:`);
      expect(indicator).toHaveTextContent("v0.1.0-qa.3");
      expect(indicator).toHaveTextContent("→");
      expect(indicator).toHaveTextContent("v0.1.0-qa.4");
      expect(indicator).toHaveAttribute(
        "title",
        MESSAGES.en.statusBarUpdateTooltip.replace("{version}", "0.1.0-qa.4"),
      );
    });

    // Clicking bottom-right update indicator opens Settings directly on the Updates tab!
    fireEvent.click(screen.getByTestId("status-bar-version-indicator"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-updates")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));

    // Right-click project tab -> Remove from GitQuay -> confirmation stating disk files are untouched
    const genericTab = screen.getByRole("tab", { name: "BuildTools" });
    fireEvent.contextMenu(genericTab);
    expect(screen.getByTestId("project-tab-context-menu")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("project-tab-context-remove"));

    const confirmDialog = screen.getByTestId("remove-project-confirm-dialog");
    expect(confirmDialog).toHaveTextContent(MESSAGES.en.projectRemoveConfirmDiskSafeNote);
    fireEvent.click(screen.getByTestId("remove-project-confirm-submit-btn"));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("remove_project", { projectId: "proj-generic" });
      expect(screen.queryByRole("tab", { name: "BuildTools" })).not.toBeInTheDocument();
    });
  });

  it("removes Desktop/OS technical subtitle from FirstLaunchLayoutPicker while keeping ThemeAndLocaleControls", async () => {
    vi.mocked(isTauri).mockReturnValue(false);
    render(
      <App
        initialLocale="en"
        initialState={{
          appInfo: { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" },
          settings: { uiLayout: null, theme: "dark" },
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("first-launch-layout-picker")).toBeInTheDocument();
    });

    expect(screen.queryByText(/windows \/ x86_64/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Tauri Desktop/i)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: MESSAGES.en.themeLight })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "RU" })).toBeInTheDocument();
  });

  it("loads dev-only ?demo=classic-unreal, classic-generic, and classic-empty presets deterministically", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    // Dev-only ?demo=classic-unreal renders populated Classic Unreal workspace AND inline diff in Local Changes
    window.history.replaceState({}, "", "/?demo=classic-unreal");
    const { unmount } = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
      expect(screen.getByTestId("classic-plugin-badge")).toBeInTheDocument();
      expect(screen.getByTestId("classic-toolbar-action-start_standalone")).toHaveTextContent(
        MESSAGES.en.classicToolbarPlay,
      );
      expect(screen.getByTestId("classic-toolbar-action-generate_project_files")).toHaveTextContent(
        MESSAGES.en.classicToolbarGenFiles,
      );
      expect(screen.getByTestId("classic-toolbar-action-install_plugin")).toBeInTheDocument();
      expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0-qa.4");
    });
    fireEvent.click(screen.getByTestId("classic-action-show-changes"));
    await waitFor(() => {
      expect(screen.getByTestId("changes-view")).toBeInTheDocument();
      expect(screen.getByText(/ComputeDampingForce/)).toBeInTheDocument();
    });
    unmount();

    // Dev-only ?demo=classic-generic hides UE UI and exposes tracker setup next to My Tasks
    window.history.replaceState({}, "", "/?demo=classic-generic");
    const resGeneric = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
      expect(screen.queryByTestId("classic-plugin-badge")).not.toBeInTheDocument();
      expect(screen.queryByTestId("classic-toolbar-action-install_plugin")).not.toBeInTheDocument();
      expect(screen.queryByTestId("classic-action-external-assets")).not.toBeInTheDocument();
      expect(screen.getByTestId("branch-my-tasks-empty")).toBeInTheDocument();
      expect(screen.getByTestId("branch-connect-tracker-link")).toHaveTextContent(
        MESSAGES.en.branchesConnectTaskTracker,
      );
    });
    // Non-current branch row exposes 1-click Switch button while current branch does not
    fireEvent.click(within(screen.getByTestId("branch-section-local")).getByRole("button", { name: "feature" }));
    expect(screen.getByTestId("branch-switch-btn-local-feature/ui-redesign")).toBeInTheDocument();
    expect(screen.queryByTestId("branch-switch-btn-local-main")).not.toBeInTheDocument();

    // Tracker setup opens Project Settings, not app settings
    fireEvent.click(screen.getByTestId("branch-connect-tracker-link"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-task-tracker")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));

    fireEvent.click(screen.getByTestId("classic-action-show-changes"));
    await waitFor(() => {
      expect(screen.getByTestId("changes-view")).toBeInTheDocument();
      expect(screen.getByText(/md:grid-cols-12/)).toBeInTheDocument();
    });
    resGeneric.unmount();

    // Dev-only ?demo=classic-empty hides the browser-mode folder-picker note for clean desktop demos
    window.history.replaceState({}, "", "/?demo=classic-empty");
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId("welcome-empty-workspace")).toBeInTheDocument();
      expect(screen.queryByTestId("classic-branch-tree-slot")).not.toBeInTheDocument();
      expect(screen.queryByTestId("welcome-desktop-picker-note")).not.toBeInTheDocument();
    });
  });

  it("renders shared Welcome screen in empty Modern layout without sidebar/duplicate version and supports Add Existing Project", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const addedProject = makeProject({
      id: "modern-repo-1a2b3c4d",
      name: "ModernRepo",
      path: "E:/Repos/ModernRepo",
      projectFile: null,
      adapterId: "generic",
    });
    let registeredProjects: ReturnType<typeof makeProject>[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "modern" });
      if (cmd === "list_projects") return { version: 1, projects: registeredProjects };
      if (cmd === "pick_directory") return "E:/Repos/ModernRepo";
      if (cmd === "add_existing_project") {
        registeredProjects = [addedProject];
        return addedProject;
      }
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          projectId: addedProject.id,
          projectName: addedProject.name,
          repoPath: addedProject.path,
          adapterId: "generic",
          adapterDisplayName: "Generic Git Repository",
          lfsLocksEnabled: false,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree(addedProject.id);
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("modern-layout")).toBeInTheDocument();
      expect(screen.getByTestId("welcome-empty-workspace")).toBeInTheDocument();
    });

    // Empty Modern workspace hides sidebar, view buttons, and UE badges, showing version only in bottom status bar
    expect(screen.queryByTestId("modern-sidebar")).not.toBeInTheDocument();
    expect(screen.queryByTestId("modern-plugin-badge")).not.toBeInTheDocument();
    expect(screen.getAllByText("v0.1.0-qa.3")).toHaveLength(1);

    fireEvent.click(screen.getByTestId("welcome-add-existing-btn"));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("pick_directory", {
        title: MESSAGES.en.projectAddExisting,
      });
      expect(invoke).toHaveBeenCalledWith("add_existing_project", { path: "E:/Repos/ModernRepo" });
      expect(screen.getByTestId("modern-sidebar")).toBeInTheDocument();
    });

    // Populated Modern sidebar does not duplicate the version badge from OperationDrawer
    expect(screen.getAllByText("v0.1.0-qa.3")).toHaveLength(1);
    expect(screen.queryByTestId("modern-plugin-badge")).not.toBeInTheDocument();
  });

  it("exposes install_plugin in Classic Unreal toolbar and clamps '+' dropdown inside viewport when tabs overflow", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projUnreal = makeProject({ id: "proj-unreal", name: "StarlightGame" });
    const installAction = {
      id: "install_plugin",
      label: "Install UE Plugin",
      i18NKey: "adapter.unreal.installPlugin",
      icon: "plugin",
      enabled: true,
      disabledReason: null,
      requiresMutationLane: false,
      isPrimary: false,
    };

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: [projUnreal] };
      if (cmd === "get_project_dashboard") {
        const base = makeDashboard();
        return { ...base, adapterActions: [...base.adapterActions, installAction] };
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "execute_adapter_action") return null;
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-toolbar-action-install_plugin")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("classic-toolbar-action-install_plugin"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("execute_adapter_action", {
        projectId: "proj-unreal",
        actionId: "install_plugin",
      });
    });

    // Simulate '+' button pushed near the right edge of a 960px window -> menu left is clamped inside viewport
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 960 });
    const addBtn = screen.getByTestId("classic-add-project-btn");
    vi.spyOn(addBtn, "getBoundingClientRect").mockReturnValue({
      x: 910,
      y: 6,
      width: 24,
      height: 24,
      top: 6,
      right: 934,
      bottom: 30,
      left: 910,
      toJSON: () => ({}),
    });
    fireEvent.click(addBtn);

    const menu = screen.getByTestId("classic-add-project-menu");
    const parsedLeft = Number.parseFloat(menu.style.left);
    expect(parsedLeft).toBeLessThanOrEqual(960 - 216 - 8);
    expect(parsedLeft).toBeGreaterThanOrEqual(8);
  });

  it("routes each Classic integration and diff button to its distinct branch-selection workflow", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const preflightCalls: string[] = [];
    const diffCalls: string[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "preflight_integrate_branch") {
        const req = (args as { request: { sourceBranch: string } }).request;
        preflightCalls.push(req.sourceBranch);
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          sourceBranch: req.sourceBranch,
          sourceOid: "1111111111111111111111111111111111111111",
          canIntegrate: true,
          alreadyMerged: false,
          olderFileWarnings: [],
          blockingIssues: [],
        };
      }
      if (cmd === "diff_with_branch") {
        const req = (args as { request: { targetBranch: string } }).request;
        diffCalls.push(req.targetBranch);
        return makeBranchDiff({ targetRef: req.targetBranch });
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    // 1. Integrate another branch to current -> clicking 'main' runs preflight_integrate_branch
    fireEvent.click(screen.getByTestId("classic-action-integrate-into-current"));
    await waitFor(() => {
      expect(screen.getByTestId("branch-workflow-banner")).toHaveAttribute(
        "data-workflow",
        "integrate-into-current",
      );
    });
    const overlay1 = screen.getByTestId("classic-overlay-dialog");
    fireEvent.click(within(within(overlay1).getByTestId("branch-row-local-main")).getAllByRole("button")[0]);
    await waitFor(() => {
      expect(preflightCalls).toEqual(["refs/heads/main"]);
      expect(screen.getByTestId("integrate-into-dialog")).toBeInTheDocument();
    });
    fireEvent.click(within(screen.getByTestId("integrate-into-dialog")).getByRole("button", { name: MESSAGES.en.dashboardCancel }));
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));

    // 2. Integrate current branch to another -> clicking 'origin/release/1.2' opens integrate-current-into dialog
    fireEvent.click(screen.getByTestId("classic-action-integrate-current-into"));
    await waitFor(() => {
      expect(screen.getByTestId("branch-workflow-banner")).toHaveAttribute(
        "data-workflow",
        "integrate-current-into",
      );
    });
    const overlay2 = screen.getByTestId("classic-overlay-dialog");
    const remotes = within(within(overlay2).getByTestId("branch-section-remotes"));
    fireEvent.click(remotes.getByRole("button", { name: /remotes/i }));
    fireEvent.click(remotes.getByRole("button", { name: "origin" }));
    fireEvent.click(remotes.getByRole("button", { name: "release" }));
    fireEvent.click(
      within(within(overlay2).getByTestId("branch-row-remote-origin/release/1.2")).getAllByRole(
        "button",
      )[0],
    );
    await waitFor(() => {
      expect(screen.getByTestId("integrate-current-into-dialog")).toBeInTheDocument();
    });
    fireEvent.click(
      within(screen.getByTestId("integrate-current-into-dialog")).getByRole("button", {
        name: MESSAGES.en.dashboardCancel,
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));

    // 3. Diff with another branch -> clicking 'main' runs diff_with_branch and renders diff panel
    fireEvent.click(screen.getByTestId("classic-action-diff-branch"));
    await waitFor(() => {
      expect(screen.getByTestId("branch-workflow-banner")).toHaveAttribute(
        "data-workflow",
        "diff-with-branch",
      );
    });
    const overlay3 = screen.getByTestId("classic-overlay-dialog");
    fireEvent.click(within(within(overlay3).getByTestId("branch-row-local-main")).getAllByRole("button")[0]);
    await waitFor(() => {
      expect(diffCalls).toEqual(["refs/heads/main"]);
    });
  });

  it("discards a deferred startup update check response after the user switches update channels", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentSettings = makeBaseSettings({ uiLayout: "classic", updateChannel: "stable" });
    let resolveStartupCheck: ((res: UpdateCheckResult) => void) | null = null;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return currentSettings;
      if (cmd === "save_app_settings") {
        currentSettings = (args as { settings: AppSettings }).settings;
        return currentSettings;
      }
      if (cmd === "get_autostart_enabled") return { enabled: false, supported: true };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "check_for_updates") {
        const ch = (args as { channel: "stable" | "qa" | null }).channel;
        if (ch === null) {
          return new Promise<UpdateCheckResult>((resolve) => {
            resolveStartupCheck = resolve;
          });
        }
        return {
          channel: ch,
          endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
          currentVersion: "0.1.0",
          updateAvailable: false,
          signaturePolicy: "Ed25519 (minisign)",
        };
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0");
      expect(resolveStartupCheck).not.toBeNull();
    });

    // User opens Updates tab and switches from stable -> qa BEFORE startup check resolves
    fireEvent.click(screen.getByTestId("status-bar-version-indicator"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-updates")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-channel-qa").querySelector("input")!);
    await waitFor(() => {
      expect(currentSettings.updateChannel).toBe("qa");
    });

    // Now the deferred startup check for 'stable' finally resolves -> MUST be ignored!
    act(() => {
      resolveStartupCheck?.({
        channel: "stable",
        endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
        currentVersion: "0.1.0",
        updateAvailable: true,
        version: "0.9.9-stale",
        signaturePolicy: "Ed25519 (minisign)",
      });
    });

    // Wait a tick and verify stale update never leaks into status bar or Updates tab
    await waitFor(() => {
      expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0");
      expect(screen.getByTestId("status-bar-version-indicator")).not.toHaveTextContent("0.9.9-stale");
      expect(screen.queryByTestId("settings-updater-available")).not.toBeInTheDocument();
    });
  });

  it("purges project-scoped errors, retry handlers, and in-flight requests when removing a project and re-adding a same-name checkout", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projA = makeProject({
      id: "sharedname-aaaa1111",
      name: "SharedName",
      path: "E:/Repos/A/SharedName",
      projectFile: null,
      adapterId: "generic",
    });
    const projB = makeProject({
      id: "sharedname-bbbb2222",
      name: "SharedName",
      path: "E:/Repos/B/SharedName",
      projectFile: null,
      adapterId: "generic",
    });

    let currentProjects = [projA];
    let resolveLateProjARefresh: ((val: ProjectDashboardResponse) => void) | null = null;
    let projADashCalls = 0;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(makeBaseSettings({ uiLayout: "classic" }));
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: currentProjects });
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === projA.id) {
          projADashCalls += 1;
          if (projADashCalls === 1) {
            return Promise.resolve(
              makeDashboard({
                projectId: projA.id,
                projectName: projA.name,
                repoPath: projA.path,
                adapterId: "generic",
                lfsLocksEnabled: false,
              }),
            );
          }
          return new Promise<ProjectDashboardResponse>((resolve) => {
            resolveLateProjARefresh = resolve;
          });
        }
        return Promise.resolve(
          makeDashboard({
            projectId: projB.id,
            projectName: projB.name,
            repoPath: projB.path,
            adapterId: "generic",
            lfsLocksEnabled: false,
            userEmail: "checkout-b@studio.dev",
          }),
        );
      }
      if (cmd === "list_branch_tree") {
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      if (cmd === "remove_project") {
        const pid = (args as { projectId: string }).projectId;
        currentProjects = currentProjects.filter((p) => p.id !== pid);
        return Promise.resolve({ version: 1, projects: currentProjects });
      }
      if (cmd === "pick_directory") return Promise.resolve(projB.path);
      if (cmd === "add_existing_project") {
        currentProjects = [projB];
        return Promise.resolve(projB);
      }
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic" },
          projects: [projA],
          activeProjectId: projA.id,
          errors: [
            {
              id: "err-proj-a",
              error: makeAppError({ title: "Old Checkout A Failure" }),
              isFallback: false,
              createdAt: "2026-12-09T10:00:00Z",
              projectId: projA.id,
              retryHandler: vi.fn(),
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Old Checkout A Failure")).toBeInTheDocument();
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    // Trigger an in-flight refresh on Checkout A right before removing it
    fireEvent.click(screen.getByRole("button", { name: new RegExp(MESSAGES.en.refresh) }));
    await waitFor(() => {
      expect(resolveLateProjARefresh).not.toBeNull();
    });

    // Remove Checkout A via tab right-click menu
    fireEvent.contextMenu(screen.getByRole("tab", { name: "SharedName" }));
    fireEvent.click(screen.getByTestId("project-tab-context-remove"));
    fireEvent.click(screen.getByTestId("remove-project-confirm-submit-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("welcome-empty-workspace")).toBeInTheDocument();
    });

    // Project A's error banner and retry handler MUST be purged immediately!
    expect(screen.queryByText("Old Checkout A Failure")).not.toBeInTheDocument();

    // Re-add a different checkout with the exact same name -> gets distinct ID and clean state
    fireEvent.click(screen.getByTestId("welcome-add-existing-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-user-email")).toHaveTextContent("checkout-b@studio.dev");
    });

    // Late in-flight response for removed Checkout A arrives -> MUST be discarded!
    act(() => {
      resolveLateProjARefresh?.(
        makeDashboard({
          projectId: projA.id,
          projectName: "STALE-A",
          userEmail: "stale-a@studio.dev",
          adapterId: "generic",
          lfsLocksEnabled: false,
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-user-email")).toHaveTextContent("checkout-b@studio.dev");
      expect(screen.queryByText("stale-a@studio.dev")).not.toBeInTheDocument();
      expect(screen.queryByText("Old Checkout A Failure")).not.toBeInTheDocument();
    });
  });

  it("does not trigger pending branch workflow on right-click and does not switch branches on double-click", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const preflightIntegrateCalls: string[] = [];
    const switchCalls: string[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "preflight_integrate_branch") {
        const req = (args as { request: { sourceBranch: string } }).request;
        preflightIntegrateCalls.push(req.sourceBranch);
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          sourceBranch: req.sourceBranch,
          sourceOid: "1111111111111111111111111111111111111111",
          canIntegrate: true,
          alreadyMerged: false,
          olderFileWarnings: [],
          blockingIssues: [],
        };
      }
      if (cmd === "preflight_switch_branch" || cmd === "switch_branch") {
        switchCalls.push(cmd);
        return null;
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("classic-action-integrate-into-current"));
    await waitFor(() => {
      expect(screen.getByTestId("branch-workflow-banner")).toHaveAttribute(
        "data-workflow",
        "integrate-into-current",
      );
    });

    const overlay = screen.getByTestId("classic-overlay-dialog");
    const mainRow = within(overlay).getByTestId("branch-row-local-main");

    // 1. Right-clicking opens the context menu WITHOUT consuming or triggering the pending workflow
    fireEvent.contextMenu(mainRow);
    await waitFor(() => {
      expect(screen.getByTestId("branch-context-menu")).toBeInTheDocument();
    });
    expect(preflightIntegrateCalls).toEqual([]);
    expect(screen.getByTestId("branch-workflow-banner")).toHaveAttribute(
      "data-workflow",
      "integrate-into-current",
    );

    // Close context menu via Escape
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByTestId("branch-context-menu")).not.toBeInTheDocument();
    });

    // 2. Double-clicking the row triggers ONLY the requested workflow and NEVER switches branches
    const mainPrimaryBtn = within(mainRow).getAllByRole("button")[0];
    fireEvent.click(mainPrimaryBtn);
    fireEvent.click(mainPrimaryBtn);
    fireEvent.doubleClick(mainPrimaryBtn);

    await waitFor(() => {
      expect(preflightIntegrateCalls).toEqual(["refs/heads/main"]);
      expect(screen.getByTestId("integrate-into-dialog")).toBeInTheDocument();
    });
    expect(switchCalls).toEqual([]);
  });

  it("discards a stale manual Stable update check after closing Settings, reopening, and switching to QA", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let savedSettings = makeBaseSettings({ uiLayout: "classic", updateChannel: "stable" });
    let resolveManualStableCheck: ((res: UpdateCheckResult) => void) | null = null;

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(savedSettings);
      if (cmd === "save_app_settings") {
        savedSettings = (args as { settings: AppSettings }).settings;
        return Promise.resolve(savedSettings);
      }
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [makeProject()] });
      if (cmd === "get_project_dashboard") return Promise.resolve(makeDashboard());
      if (cmd === "list_branch_tree") return Promise.resolve(makeBranchTree());
      if (cmd === "list_lfs_locks") return Promise.resolve(makeLfsLocks());
      if (cmd === "list_ssh_keys") return Promise.resolve([]);
      if (cmd === "get_autostart_enabled") return Promise.resolve(false);
      if (cmd === "check_for_updates") {
        const channel = (args as { channel: string | null } | undefined)?.channel ?? null;
        if (channel === null) {
          // Startup check returns up-to-date immediately
          return Promise.resolve({
            channel: "stable",
            endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
            currentVersion: "0.1.0-qa.3",
            updateAvailable: false,
            signaturePolicy: "Ed25519 (minisign)",
          });
        }
        if (channel === "stable") {
          return new Promise<UpdateCheckResult>((resolve) => {
            resolveManualStableCheck = resolve;
          });
        }
        return Promise.resolve({
          channel: "qa",
          endpoint: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
          currentVersion: "0.1.0-qa.3",
          updateAvailable: false,
          signaturePolicy: "Ed25519 (minisign)",
        });
      }
      return Promise.resolve(null);
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0-qa.3");
    });

    // Open Settings -> Updates and start a deferred manual Stable update check
    fireEvent.click(screen.getByTestId("status-bar-version-indicator"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-updates")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("settings-updater-check-btn"));
    await waitFor(() => {
      expect(resolveManualStableCheck).not.toBeNull();
    });

    // Close Settings overlay (unmounts the old SettingsView instance while Stable check is still in flight)
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));
    await waitFor(() => {
      expect(screen.queryByTestId("settings-panel-updates")).not.toBeInTheDocument();
    });

    // Reopen Settings -> Updates and switch channel to QA
    fireEvent.click(screen.getByTestId("status-bar-version-indicator"));
    await waitFor(() => {
      expect(screen.getByTestId("settings-panel-updates")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("settings-channel-qa").querySelector("input")!);
    await waitFor(() => {
      expect(savedSettings.updateChannel).toBe("qa");
    });

    // Now the stale deferred Stable response from the closed SettingsView instance resolves
    act(() => {
      resolveManualStableCheck?.({
        channel: "stable",
        endpoint: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
        currentVersion: "0.1.0-qa.3",
        updateAvailable: true,
        version: "1.9.9",
        signaturePolicy: "Ed25519 (minisign)",
      });
    });

    // Neither the bottom status bar nor the Updates panel may show the stale Stable update
    await waitFor(() => {
      expect(screen.getByTestId("status-bar-version-indicator")).toHaveTextContent("v0.1.0-qa.3");
      expect(screen.getByTestId("status-bar-version-indicator")).not.toHaveTextContent("1.9.9");
      expect(screen.getByTestId("settings-panel-updates")).not.toHaveTextContent("1.9.9");
    });
  });

  it("dismisses remove confirmation dialog and shows structured error banner on registry write failure", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "remove_project") {
        throw makeAppError({
          category: "IO",
          stage: "projects.save",
          title: "Failed to Save Projects Registry",
          message: "Could not write projects.json to disk (permission denied).",
        });
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    fireEvent.contextMenu(screen.getByRole("tab", { name: "StarlightGame" }));
    fireEvent.click(screen.getByTestId("project-tab-context-remove"));
    expect(screen.getByTestId("remove-project-confirm-dialog")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("remove-project-confirm-submit-btn"));

    await waitFor(() => {
      expect(screen.queryByTestId("remove-project-confirm-dialog")).not.toBeInTheDocument();
      expect(screen.getByText("Failed to Save Projects Registry")).toBeInTheDocument();
      expect(
        screen.getByText("Could not write projects.json to disk (permission denied)."),
      ).toBeInTheDocument();
    });
  });

  it("supports inline copy feedback on metadata rows, 1-click branch Switch in compact tree, and browser-mode picker note outside demo mode", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    const switchPreflightCalls: string[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeBaseSettings({ uiLayout: "classic" });
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "preflight_switch_branch") {
        const req = (args as { request: { targetBranch: string } }).request;
        switchPreflightCalls.push(req.targetBranch);
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          targetBranch: req.targetBranch,
          resolvedLocalBranch: "main",
          alreadyOnTarget: false,
          willCreateTrackingBranch: false,
          canSwitch: true,
          potentiallyConflictingPaths: [],
          collidingUntrackedPaths: [],
          blockingIssues: [],
        };
      }
      if (cmd === "switch_branch") {
        return {
          projectId: "proj-unreal",
          resolvedBranch: "main",
          finalized: true,
          step: { journal: makeTransactionJournal({ state: "FINALIZING" }) },
        };
      }
      return null;
    });

    const { unmount } = render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-project-pane")).toBeInTheDocument();
    });

    // Inline copy feedback on Branch row
    const copyBranchBtn = screen.getByTestId("classic-meta-copy-branch");
    expect(copyBranchBtn).toHaveAttribute("data-copied", "false");
    fireEvent.click(copyBranchBtn);
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("feature/PROJ-42");
      expect(copyBranchBtn).toHaveAttribute("data-copied", "true");
    });

    // 1-click Switch button on non-current branch row in compact sidebar
    const switchMainBtn = screen.getByTestId("branch-switch-btn-local-main");
    fireEvent.click(switchMainBtn);
    await waitFor(() => {
      expect(switchPreflightCalls).toEqual(["refs/heads/main"]);
      expect(invoke).toHaveBeenCalledWith(
        "switch_branch",
        expect.objectContaining({
          request: expect.objectContaining({
            projectId: "proj-unreal",
            targetBranch: "refs/heads/main",
          }),
        }),
      );
    });
    unmount();

    // Outside desktop AND outside demo mode -> browser-mode folder picker note IS displayed
    vi.mocked(isTauri).mockReturnValue(false);
    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic" },
          projects: [],
        }}
      />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("welcome-empty-workspace")).toBeInTheDocument();
      expect(screen.getByTestId("welcome-desktop-picker-note")).toBeInTheDocument();
    });
  });

  it("applies locale-specific pluralization rules for 1, 2, 5, 11, and 21 in both English and Russian", async () => {
    // English uses singular ONLY for 1 (11 and 21 MUST be plural!)
    expect(formatSendBadgeText(1, 1, "en", MESSAGES.en)).toBe("1 file · 1 commit");
    expect(formatSendBadgeText(2, 2, "en", MESSAGES.en)).toBe("2 files · 2 commits");
    expect(formatSendBadgeText(5, 5, "en", MESSAGES.en)).toBe("5 files · 5 commits");
    expect(formatSendBadgeText(11, 11, "en", MESSAGES.en)).toBe("11 files · 11 commits");
    expect(formatSendBadgeText(21, 21, "en", MESSAGES.en)).toBe("21 files · 21 commits");
    expect(formatSendBadgeText(21, 0, "en", MESSAGES.en)).toBe("21 files");
    expect(formatSendBadgeText(0, 21, "en", MESSAGES.en)).toBe("21 commits");

    // Russian uses Slavic plural rules (1/21 -> one, 2/22 -> few, 5/11 -> many)
    expect(formatSendBadgeText(1, 1, "ru", MESSAGES.ru)).toBe("1 файл · 1 коммит");
    expect(formatSendBadgeText(2, 2, "ru", MESSAGES.ru)).toBe("2 файла · 2 коммита");
    expect(formatSendBadgeText(5, 1, "ru", MESSAGES.ru)).toBe("5 файлов · 1 коммит");
    expect(formatSendBadgeText(11, 11, "ru", MESSAGES.ru)).toBe("11 файлов · 11 коммитов");
    expect(formatSendBadgeText(21, 21, "ru", MESSAGES.ru)).toBe("21 файл · 21 коммит");
    expect(formatSendBadgeText(22, 22, "ru", MESSAGES.ru)).toBe("22 файла · 22 коммита");

    // End-to-end render check for 21 modified files and 21 outgoing commits in EN and RU
    vi.mocked(isTauri).mockReturnValue(false);
    const dash21 = makeDashboard({
      modifiedCount: 21,
      branch: {
        oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
        head: "feature/PROJ-42",
        upstream: "origin/feature/PROJ-42",
        ahead: 21,
        behind: 0,
        detached: false,
        initial: false,
      },
    });
    const { unmount } = render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic", language: "en" },
          projects: [makeProject()],
          dashboard: dash21,
          branchTree: makeBranchTree(),
        }}
      />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("classic-send-badge")).toHaveTextContent("21 files · 21 commits");
    });
    unmount();

    render(
      <App
        initialLocale="ru"
        initialState={{
          settings: { uiLayout: "classic", language: "ru" },
          projects: [makeProject()],
          dashboard: dash21,
          branchTree: makeBranchTree(),
        }}
      />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("classic-send-badge")).toHaveTextContent("21 файл · 21 коммит");
    });
  });
});
