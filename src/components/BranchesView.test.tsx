import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { BranchTreeResponse, PreviewBranchNameRequest } from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchDiff,
  makeBranchNamePreview,
  makeBranchNamingRules,
  makeBranchTree,
  makeCommitDetails,
  makeCommitHistory,
  makeDashboard,
  makeLfsLocks,
  makeProject,
  makeTaskItems,
  makeTransactionJournal,
  makeTransactionStatus,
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

describe("BranchesView & CreateBranchDialog", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("keeps the branch list, selection and scroll through refresh and tab navigation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const original = makeBranchTree();
    const other = makeProject({ id: "other", name: "Other Project" });
    let finishRefresh: ((value: BranchTreeResponse) => void) | undefined;
    let branchRequests = 0;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject(), other] };
      if (cmd === "get_project_dashboard") {
        const { projectId } = args as { projectId: string };
        return makeDashboard({ projectId });
      }
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_branch_tree") {
        if ((args as { projectId: string }).projectId === other.id) {
          return { ...original, projectId: other.id };
        }
        branchRequests++;
        return branchRequests === 1
          ? original
          : new Promise<BranchTreeResponse>((resolve) => { finishRefresh = resolve; });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);
    const mainRow = await screen.findByTestId("branch-row-local-main");
    const mainButton = within(mainRow).getByRole("button", { name: "main" });
    fireEvent.click(mainButton);
    const scroll = screen.getByTestId("branch-tree-scroll");
    scroll.scrollTop = 120;
    fireEvent.scroll(scroll);

    fireEvent.click(within(screen.getByTestId("branches-view")).getByRole("button", { name: MESSAGES.en.refresh }));
    await waitFor(() => expect(finishRefresh).toBeDefined());
    expect(screen.getByTestId("branch-row-local-main")).toBe(mainRow);
    expect(mainButton).toHaveAttribute("aria-pressed", "true");
    expect(scroll.scrollTop).toBe(120);
    await act(async () => {
      finishRefresh?.({
        ...original,
        local: [...original.local, {
          ...original.local[0],
          name: "next",
          branchName: "next",
          refname: "refs/heads/next",
          isCurrent: false,
        }],
      });
    });
    expect(await screen.findByTestId("branch-row-local-next")).toBeInTheDocument();
    expect(screen.getByTestId("branch-row-local-main")).toBe(mainRow);
    expect(scroll.scrollTop).toBe(120);

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navDashboard }));
    expect(screen.queryByTestId("branches-view")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navBranches }));

    const restored = await screen.findByTestId("branch-row-local-main");
    expect(within(restored).getByRole("button", { name: "main" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("branch-tree-scroll").scrollTop).toBe(120);
    fireEvent.click(screen.getByRole("button", { name: /Other Project/ }));
    const otherRow = await screen.findByTestId("branch-row-local-main");
    expect(within(otherRow).getByRole("button", { name: "main" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByTestId("branch-tree-scroll").scrollTop).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: /StarlightGame/ }));
    const returned = await screen.findByTestId("branch-row-local-main");
    expect(within(returned).getByRole("button", { name: "main" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("branch-tree-scroll").scrollTop).toBe(120);
    expect(branchRequests).toBe(2);
  });

  it("renders Favorites, My Tasks (empty placeholder and task status badges), Local, and Remotes tree with instant filtering", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      return null;
    });

    // 1. Graceful empty placeholder for My Tasks when no task tracker data is present
    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branches-view")).toBeInTheDocument();
      expect(screen.getByTestId("branch-row-local-feature/PROJ-42")).toBeInTheDocument();
    });

    expect(screen.getByTestId("branch-section-favorites")).toBeInTheDocument();
    expect(screen.getByTestId("branch-section-my-tasks")).toBeInTheDocument();
    expect(screen.getByTestId("branch-my-tasks-empty")).toHaveTextContent(
      MESSAGES.en.branchesMyTasksPlaceholder,
    );
    expect(within(screen.getByTestId("branch-section-favorites")).getByRole("button")).toHaveAttribute("aria-expanded", "false");
    expect(within(screen.getByTestId("branch-section-remotes")).getByRole("button")).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("branch-row-fav-main")).not.toBeInTheDocument();
    expect(screen.getByTestId("branch-row-local-main")).toBeInTheDocument();
    expect(screen.queryByTestId("branch-row-remote-origin/release/1.2")).not.toBeInTheDocument();
    expect(within(screen.getByTestId("branch-section-local")).getByRole("button", { name: "feature" })).toHaveAttribute("aria-expanded", "true");

    // Instant filtering across all sections
    const filterInput = screen.getByTestId("branch-filter-input");
    fireEvent.change(filterInput, { target: { value: "release" } });
    expect(screen.getByTestId("branch-row-remote-origin/release/1.2")).toBeInTheDocument();
    expect(screen.queryByTestId("branch-row-local-main")).not.toBeInTheDocument();
    expect(screen.queryByTestId("branch-row-fav-main")).not.toBeInTheDocument();

    // Filter by task key matches local branch carrying taskKey
    fireEvent.change(filterInput, { target: { value: "PROJ-42" } });
    expect(screen.getByTestId("branch-row-local-feature/PROJ-42")).toBeInTheDocument();
    expect(screen.queryByTestId("branch-row-remote-origin/release/1.2")).not.toBeInTheDocument();

    // 2. Populated My Tasks renders status badges and filters tasks too
    cleanup();
    render(
      <App
        initialLocale="en"
        initialState={{
          activeView: "branches",
          myTasks: makeTaskItems(),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("branch-task-row-PROJ-42")).toBeInTheDocument();
      expect(screen.getByTestId("branch-row-local-feature/PROJ-42")).toBeInTheDocument();
    });
    expect(screen.getByTestId("task-status-badge-PROJ-42")).toHaveTextContent("In Progress");
    expect(screen.getByTestId("task-status-badge-PROJ-99")).toHaveTextContent("To Do");

    fireEvent.change(screen.getByTestId("branch-filter-input"), { target: { value: "skybox" } });
    expect(screen.getByTestId("branch-task-row-PROJ-99")).toBeInTheDocument();
    expect(screen.queryByTestId("branch-task-row-PROJ-42")).not.toBeInTheDocument();
  });

  it("supports Create Branch dialog with live branchNaming preview, strict blocking, soft warning mode, and creation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let strictMode = true;
    const createCalls: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "get_branch_naming_rules") {
        return makeBranchNamingRules({
          rules: {
            defaultTemplate: "{user}/{name:PascalCase}",
            templates: {
              personal: "{user}/{name:PascalCase}",
              feature: "feature/{taskKey}",
              bugfix: "bugfix/{taskKey}",
            },
            validationRegex: "^(feature|bugfix)/[A-Z]+-[0-9]+$|^[A-Za-z0-9_-]+/[A-Z][A-Za-z0-9]+$",
            validationHint: "Use feature/PROJ-123, bugfix/PROJ-123, or User/PascalCaseName",
            strict: strictMode,
          },
        });
      }
      if (cmd === "preview_branch_name") {
        const req = (args as { request: PreviewBranchNameRequest }).request;
        if (req.customBranchName !== undefined && req.customBranchName !== null) {
          const val = req.customBranchName.trim();
          const matches = /^(feature|bugfix)\/[A-Z]+-[0-9]+$|^[A-Za-z0-9_-]+\/[A-Z][A-Za-z0-9]+$/.test(
            val,
          );
          if (!val) {
            return makeBranchNamePreview({
              candidate: "",
              usedFreeText: true,
              strict: strictMode,
              isValidGitRef: false,
              matchesRegex: false,
              blockedByStrictRule: false,
              canCreate: false,
              errors: ["Branch name must not be empty."],
              warnings: [],
            });
          }
          return makeBranchNamePreview({
            candidate: val,
            usedFreeText: true,
            strict: strictMode,
            isValidGitRef: true,
            matchesRegex: matches,
            blockedByStrictRule: !matches && strictMode,
            canCreate: matches || !strictMode,
            errors: !matches && strictMode ? ["Branch name does not match validationRegex."] : [],
            warnings: !matches && !strictMode ? ["Branch name does not match naming convention."] : [],
          });
        }
        if (req.templateKey === "feature") {
          const key = (req.taskKey ?? "").trim();
          if (!key) {
            return makeBranchNamePreview({
              candidate: "",
              selectedTemplateKey: "feature",
              selectedTemplate: "feature/{taskKey}",
              strict: strictMode,
              canCreate: false,
              missingPlaceholders: ["taskKey"],
              errors: ["Missing required value for {taskKey}."],
              warnings: [],
            });
          }
          const candidate = `feature/${key}`;
          const matches = /^feature\/[A-Z]+-[0-9]+$/.test(candidate);
          return makeBranchNamePreview({
            candidate,
            selectedTemplateKey: "feature",
            selectedTemplate: "feature/{taskKey}",
            strict: strictMode,
            matchesRegex: matches,
            blockedByStrictRule: !matches && strictMode,
            canCreate: matches || !strictMode,
            errors: !matches && strictMode ? ["Branch name does not match validationRegex."] : [],
            warnings: !matches && !strictMode ? ["Soft warning: unusual task key format."] : [],
          });
        }
        const user = (req.user ?? "Allex").trim();
        const rawName = (req.name ?? "").trim();
        if (!rawName) {
          return makeBranchNamePreview({
            candidate: "",
            selectedTemplateKey: "personal",
            selectedTemplate: "{user}/{name:PascalCase}",
            strict: strictMode,
            canCreate: false,
            missingPlaceholders: ["name"],
            errors: ["Missing required value for {name}."],
            warnings: [],
          });
        }
        const pascal = rawName
          .split(/\s+/)
          .map((w) => w.charAt(0).toUpperCase() + w.slice(1).toLowerCase())
          .join("");
        return makeBranchNamePreview({
          candidate: `${user}/${pascal}`,
          selectedTemplateKey: "personal",
          selectedTemplate: "{user}/{name:PascalCase}",
          strict: strictMode,
          matchesRegex: true,
          blockedByStrictRule: false,
          canCreate: true,
          errors: [],
          warnings: [],
        });
      }
      if (cmd === "create_branch") {
        createCalls.push((args as { request: unknown }).request);
        return {
          projectId: "proj-unreal",
          branchName: "Allex/FixVehicleCrash",
          oid: "9999999999999999999999999999999999999999",
          checkedOut: true,
          pushed: true,
          remote: "origin",
          upstream: "origin/Allex/FixVehicleCrash",
          pushResult: null,
          warnings: [],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-open-btn")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("create-branch-open-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("create-branch-input-name")).toBeInTheDocument();
    });

    // Initially missing {name} -> blocked in strict mode
    await waitFor(() => {
      expect(screen.getByTestId("create-branch-errors")).toHaveTextContent(
        "Missing required value for {name}.",
      );
      expect(screen.getByTestId("create-branch-submit-btn")).toBeDisabled();
    });

    // Typing name produces live PascalCase preview and unlocks Create
    fireEvent.change(screen.getByTestId("create-branch-input-name"), {
      target: { value: "fix vehicle crash" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-preview-candidate")).toHaveTextContent(
        "Allex/FixVehicleCrash",
      );
      expect(screen.getByTestId("create-branch-submit-btn")).not.toBeDisabled();
    });

    expect(screen.getByTestId("create-branch-validation-hint")).toHaveTextContent(
      "Use feature/PROJ-123, bugfix/PROJ-123, or User/PascalCaseName",
    );

    // Switching to Custom mode with non-matching name is hard-blocked in strict mode
    fireEvent.click(screen.getByTestId("create-branch-mode-custom"));
    fireEvent.change(screen.getByTestId("create-branch-input-custom"), {
      target: { value: "wip-random-branch" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-errors")).toHaveTextContent(
        "Branch name does not match validationRegex.",
      );
      expect(screen.getByTestId("create-branch-submit-btn")).toBeDisabled();
    });

    // Switch back to Template mode, check Push option, and create branch
    fireEvent.click(screen.getByTestId("create-branch-mode-template"));
    fireEvent.click(screen.getByTestId("create-branch-push-checkbox"));

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-submit-btn")).not.toBeDisabled();
    });

    fireEvent.click(screen.getByTestId("create-branch-submit-btn"));

    await waitFor(() => {
      expect(createCalls.length).toBe(1);
    });
    expect(createCalls[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        branchName: "Allex/FixVehicleCrash",
        templateKey: "personal",
        name: "fix vehicle crash",
        user: "Allex",
        checkout: true,
        push: true,
      }),
    );

    // Soft mode: non-matching name shows warning but allows submission
    strictMode = false;
    fireEvent.click(screen.getByTestId("create-branch-open-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("create-branch-mode-custom")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("create-branch-mode-custom"));
    fireEvent.change(screen.getByTestId("create-branch-input-custom"), {
      target: { value: "wip-soft-allowed" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-warnings")).toHaveTextContent(
        "Branch name does not match naming convention.",
      );
      expect(screen.getByTestId("create-branch-submit-btn")).not.toBeDisabled();
    });
  });

  it("exposes full branch context menu (Switch preflight, Integrate with older-file warning, Diff with Current, Review, Favorite, Delete Local, Open Task)", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    const deleteCalls: unknown[] = [];
    const integrateCurrentCalls: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "preflight_integrate_branch") {
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          sourceBranch: "refs/heads/main",
          sourceCommit: "1111111111111111111111111111111111111111",
          alreadyMerged: false,
          aheadBehind: { ahead: 2, behind: 1 },
          hasLocalChanges: false,
          olderFileWarnings: [
            {
              path: "Content/Vehicles/Buggy.uasset",
              isBinaryAsset: true,
              currentCommit: "95cc36763c49bd05229c0f0db0451fbbddacf167",
              currentCommittedAt: "2026-12-09T04:00:00Z",
              sourceCommit: "1111111111111111111111111111111111111111",
              sourceCommittedAt: "2026-12-08T04:00:00Z",
              ageDeltaSecs: 86400,
            },
          ],
          editorRunning: null,
          blockingIssues: [],
          canIntegrate: true,
        };
      }
      if (cmd === "integrate_current_into_branch") {
        integrateCurrentCalls.push((args as { request: unknown }).request);
        return {
          projectId: "proj-unreal",
          sourceBranch: "feature/PROJ-42",
          remote: "origin",
          targetBranch: "main",
          upToDate: false,
          pushResult: { remote: "origin", updates: [], done: true },
        };
      }
      if (cmd === "diff_with_branch") {
        return makeBranchDiff();
      }
      if (cmd === "get_branch_file_diff") {
        return {
          projectId: "proj-unreal",
          baseRef: "HEAD",
          targetRef: "refs/heads/main",
          path: "Source/Vehicles/Suspension.cpp",
          patch: "@@ -1,2 +1,2 @@\n-old\n+new",
          isBinary: false,
          truncated: false,
          diffTool: {
            kind: "TEXT",
            diffCommand: null,
            mergeCommand: null,
            supportsLiveEditorDiff: false,
            editorExe: null,
            projectFile: null,
            warning: null,
          },
        };
      }
      if (cmd === "delete_local_branch") {
        deleteCalls.push((args as { request: unknown }).request);
        return {
          projectId: "proj-unreal",
          branchName: "main",
          deletedOid: "1111111111111111111111111111111111111111",
          forced: true,
        };
      }
      if (cmd === "preflight_switch_branch") {
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          targetBranch: "refs/heads/main",
          resolvedLocalBranch: "main",
          willCreateTrackingBranch: false,
          targetCommit: "1111111111111111111111111111111111111111",
          alreadyOnTarget: false,
          hasLocalChanges: true,
          potentiallyConflictingPaths: ["Source/Vehicles/Suspension.cpp"],
          collidingUntrackedPaths: [],
          editorRunning: null,
          blockingIssues: [],
          canSwitch: true,
        };
      }
      if (cmd === "switch_branch") {
        return {
          projectId: "proj-unreal",
          targetBranch: "refs/heads/main",
          resolvedBranch: "main",
          createdTrackingBranch: false,
          finalized: true,
          step: {
            journal: makeTransactionJournal({ state: "READY_TO_REVIEW" }),
            conflicts: [],
            needsUserAction: false,
          },
          finalizedResult: null,
        };
      }
      if (cmd === "list_commit_history") return makeCommitHistory();
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_file_diff") {
        return {
          projectId: "proj-unreal",
          oldestCommit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          newestCommit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          baseOid: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
          path: "Source/Vehicles/Steering.cpp",
          patch: "@@ -1 +1 @@\n-a\n+b",
          isBinary: false,
          truncated: false,
          diffTool: {
            kind: "TEXT",
            diffCommand: null,
            mergeCommand: null,
            supportsLiveEditorDiff: false,
            editorExe: null,
            projectFile: null,
            warning: null,
          },
        };
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          activeView: "branches",
          myTasks: makeTaskItems(),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("branch-actions-btn-local-main")).toBeInTheDocument();
    });

    // Open context menu for local branch `main` and verify all menu items exist
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    const menu = screen.getByTestId("branch-context-menu");
    expect(within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuSwitch })).toBeEnabled();
    expect(within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuCreateFrom })).toBeEnabled();
    expect(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuIntegrateIntoCurrent }),
    ).toBeEnabled();
    expect(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuIntegrateCurrentInto }),
    ).toBeEnabled();
    expect(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuDiffWithCurrent }),
    ).toBeEnabled();
    expect(within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuReview })).toBeEnabled();
    expect(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuUnfavorite }),
    ).toBeEnabled();
    expect(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuDeleteLocal }),
    ).toBeEnabled();

    // 1. Diff with Current -> loads diff panel with explicit both-refs label + inline diff
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuDiffWithCurrent }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("branch-diff-panel")).toBeInTheDocument();
      expect(screen.getByTestId("branch-diff-refs-label")).toHaveTextContent(
        "feature/PROJ-42 ↔ main",
      );
      expect(screen.getByTestId("inline-text-diff")).toBeInTheDocument();
    });

    // Selecting a different branch clears the previous branch's diff panel instead of mismatching
    const remotes = within(screen.getByTestId("branch-section-remotes"));
    fireEvent.click(remotes.getByRole("button", { name: /remotes/i }));
    fireEvent.click(remotes.getByRole("button", { name: "origin" }));
    fireEvent.click(remotes.getByRole("button", { name: "release" }));
    const remoteRowBtn = screen
      .getByTestId("branch-row-remote-origin/release/1.2")
      .querySelector("button")!;
    fireEvent.click(remoteRowBtn);
    expect(screen.queryByTestId("branch-diff-panel")).not.toBeInTheDocument();
    expect(screen.getByTestId("selected-branch-card")).toHaveTextContent("origin/release/1.2");

    // 2. Integrate into Current -> shows preflight modal with older file warning
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuIntegrateIntoCurrent,
      }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("integrate-into-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("integrate-older-files-warning")).toHaveTextContent(
        "Content/Vehicles/Buggy.uasset",
      );
    });
    fireEvent.click(
      within(screen.getByTestId("integrate-into-dialog")).getByRole("button", {
        name: MESSAGES.en.dashboardCancel,
      }),
    );

    // 3. Integrate Current into... -> explicit confirmation
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuIntegrateCurrentInto,
      }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("integrate-current-into-dialog")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("integrate-current-into-confirm-btn"));
    await waitFor(() => {
      expect(integrateCurrentCalls.length).toBe(1);
    });
    expect(integrateCurrentCalls[0]).toEqual(
      expect.objectContaining({ targetBranch: "main", confirmed: true }),
    );

    // 4. Delete Local with confirmation + force checkbox
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuDeleteLocal,
      }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("delete-branch-confirm-dialog")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("delete-branch-force-checkbox"));
    fireEvent.click(screen.getByTestId("delete-branch-confirm-btn"));
    await waitFor(() => {
      expect(deleteCalls.length).toBe(1);
    });
    expect(deleteCalls[0]).toEqual(
      expect.objectContaining({ branchName: "main", force: true }),
    );

    // 5. Open Task on feature/PROJ-42 opens linked task URL safely
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-feature/PROJ-42"));
    const featureMenu = screen.getByTestId("branch-context-menu");
    fireEvent.click(
      within(featureMenu).getByRole("menuitem", { name: MESSAGES.en.branchesMenuOpenTask }),
    );
    expect(openSpy).toHaveBeenCalledWith(
      "https://tracker.studio.dev/browse/PROJ-42",
      "_blank",
      "noopener,noreferrer",
    );

    // 6. Review jumps to History & Review view pre-selected to that branch
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuReview,
      }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("history-view")).toBeInTheDocument();
      expect(screen.getByTestId("history-branch-select")).toHaveValue("refs/heads/main");
    });

    openSpy.mockRestore();
  });

  it("shares the categorized branch tree with context menu and Create Branch dialog inside Classic Layout and supports Russian localization", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(
      <App
        initialLocale="ru"
        initialState={{
          settings: { uiLayout: "classic", theme: "light", language: "ru" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          branchTree: makeBranchTree(),
          myTasks: makeTaskItems(),
          lfsLocks: makeLfsLocks(),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("classic-layout")).toBeInTheDocument();
      expect(screen.getByTestId("classic-branch-tree-slot")).toBeInTheDocument();
    });

    const slot = screen.getByTestId("classic-branch-tree-slot");
    expect(within(slot).getByTestId("branch-section-favorites")).toHaveTextContent(
      MESSAGES.ru.branchSectionFavorites,
    );
    expect(within(slot).getByTestId("branch-section-my-tasks")).toHaveTextContent(
      MESSAGES.ru.branchSectionMyTasks,
    );
    expect(within(slot).getByTestId("branch-section-local")).toHaveTextContent(
      MESSAGES.ru.branchSectionLocal,
    );
    expect(within(slot).getByTestId("branch-section-remotes")).toHaveTextContent(
      MESSAGES.ru.branchSectionRemotes,
    );
    expect(within(slot).getByTestId("task-status-badge-PROJ-42")).toBeInTheDocument();

    // Open Create Branch dialog directly from Classic right-split branch tree
    fireEvent.click(within(slot).getByTestId("classic-create-branch-btn"));
    await waitFor(() => {
      const dialog = screen.getByTestId("create-branch-dialog");
      expect(dialog).toBeInTheDocument();
      expect(
        within(dialog).getByRole("heading", { name: MESSAGES.ru.createBranchTitle }),
      ).toBeInTheDocument();
      expect(within(dialog).getByTestId("create-branch-errors")).toHaveTextContent(
        MESSAGES.ru.createBranchFallbackEmptyError,
      );
    });
  });

  it("submits the exact previewed branch ref when a non-default {date} override is entered", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const createCalls: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "get_branch_naming_rules") {
        return makeBranchNamingRules({
          rules: {
            defaultTemplate: "release/{date}-{name:PascalCase}",
            templates: {
              release: "release/{date}-{name:PascalCase}",
            },
            validationRegex: "^release/[0-9]{8}-[A-Z][A-Za-z0-9]+$",
            validationHint: "Use release/YYYYMMDD-PascalName",
            strict: true,
          },
          availableTemplates: [
            { key: "release", template: "release/{date}-{name:PascalCase}", isDefault: true },
          ],
        });
      }
      if (cmd === "preview_branch_name") {
        const req = (args as { request: PreviewBranchNameRequest }).request;
        const dateVal = (req.date ?? "20261209").trim() || "20261209";
        const rawName = (req.name ?? "").trim();
        if (!rawName) {
          return makeBranchNamePreview({
            candidate: "",
            selectedTemplateKey: "release",
            selectedTemplate: "release/{date}-{name:PascalCase}",
            canCreate: false,
            errors: ["Missing required value for {name}."],
          });
        }
        const pascal = rawName
          .split(/\s+/)
          .map((w) => w.charAt(0).toUpperCase() + w.slice(1).toLowerCase())
          .join("");
        const candidate = `release/${dateVal}-${pascal}`;
        const matches = /^release\/[0-9]{8}-[A-Z][A-Za-z0-9]+$/.test(candidate);
        return makeBranchNamePreview({
          candidate,
          selectedTemplateKey: "release",
          selectedTemplate: "release/{date}-{name:PascalCase}",
          matchesRegex: matches,
          blockedByStrictRule: !matches,
          canCreate: matches,
          errors: matches ? [] : ["Does not match release date format."],
        });
      }
      if (cmd === "create_branch") {
        const req = (args as { request: { branchName?: string | null } }).request;
        createCalls.push(req);
        return {
          projectId: "proj-unreal",
          branchName: req.branchName ?? "unexpected",
          oid: "9999999999999999999999999999999999999999",
          checkedOut: true,
          pushed: false,
          remote: null,
          upstream: null,
          pushResult: null,
          warnings: [],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-open-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("create-branch-open-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-input-date")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("create-branch-input-name"), {
      target: { value: "hotfix build" },
    });
    fireEvent.change(screen.getByTestId("create-branch-input-date"), {
      target: { value: "20250115" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-preview-candidate")).toHaveTextContent(
        "release/20250115-HotfixBuild",
      );
      expect(screen.getByTestId("create-branch-submit-btn")).not.toBeDisabled();
    });

    fireEvent.click(screen.getByTestId("create-branch-submit-btn"));

    await waitFor(() => {
      expect(createCalls.length).toBe(1);
    });
    expect(createCalls[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        branchName: "release/20250115-HotfixBuild",
      }),
    );
  });

  it("confirms Switch Branch and Integrate into Current and hands off paused transactions to Conflict & Update Review", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const switchCalls: unknown[] = [];
    const integrateCalls: unknown[] = [];
    let activeJournal = null as ReturnType<typeof makeTransactionJournal> | null;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: activeJournal,
          conflictsCount: activeJournal?.state === "LOCAL_CONFLICTS" ? 1 : 0,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "get_transaction_state") {
        return makeTransactionStatus({
          activeJournal,
          conflicts:
            activeJournal?.state === "LOCAL_CONFLICTS"
              ? [
                  {
                    path: "Source/Vehicles/Suspension.cpp",
                    phase: "LOCAL_CONFLICTS",
                    kind: "BOTH_MODIFIED",
                    hasBase: true,
                    hasLocal: true,
                    hasServer: true,
                  },
                ]
              : [],
        });
      }
      if (cmd === "get_transaction_file_diff") {
        return {
          path: "Source/Vehicles/Suspension.cpp",
          scope: "HEAD",
          patch: "@@ -1 +1 @@\n-old\n+new",
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: {
            kind: "TEXT",
            diffCommand: null,
            mergeCommand: null,
            supportsLiveEditorDiff: false,
            editorExe: null,
            projectFile: null,
            warning: null,
          },
        };
      }
      if (cmd === "preflight_switch_branch") {
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          targetBranch: "refs/heads/main",
          resolvedLocalBranch: "main",
          willCreateTrackingBranch: false,
          targetCommit: "1111111111111111111111111111111111111111",
          alreadyOnTarget: false,
          hasLocalChanges: true,
          potentiallyConflictingPaths: ["Source/Vehicles/Suspension.cpp"],
          collidingUntrackedPaths: [],
          editorRunning: null,
          blockingIssues: [],
          canSwitch: true,
        };
      }
      if (cmd === "switch_branch") {
        switchCalls.push((args as { request: unknown }).request);
        activeJournal = makeTransactionJournal({
          id: "tx-switch-1",
          operation: "switch_branch",
          state: "LOCAL_CONFLICTS",
          targetRef: "refs/heads/main",
        });
        return {
          projectId: "proj-unreal",
          targetBranch: "refs/heads/main",
          resolvedBranch: "main",
          createdTrackingBranch: false,
          finalized: false,
          step: {
            journal: activeJournal,
            conflicts: [
              {
                path: "Source/Vehicles/Suspension.cpp",
                phase: "LOCAL_CONFLICTS",
                kind: "BOTH_MODIFIED",
                hasBase: true,
                hasLocal: true,
                hasServer: true,
              },
            ],
            needsUserAction: true,
          },
          finalizedResult: null,
        };
      }
      if (cmd === "preflight_integrate_branch") {
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          sourceBranch: "refs/heads/main",
          sourceCommit: "1111111111111111111111111111111111111111",
          alreadyMerged: false,
          aheadBehind: { ahead: 1, behind: 2 },
          hasLocalChanges: false,
          olderFileWarnings: [
            {
              path: "Content/Vehicles/Buggy.uasset",
              isBinaryAsset: true,
              currentCommit: "95cc36763c49bd05229c0f0db0451fbbddacf167",
              currentCommittedAt: "2026-12-09T04:00:00Z",
              sourceCommit: "1111111111111111111111111111111111111111",
              sourceCommittedAt: "2026-12-08T04:00:00Z",
              ageDeltaSecs: 3600,
            },
          ],
          editorRunning: null,
          blockingIssues: [],
          canIntegrate: true,
        };
      }
      if (cmd === "integrate_branch_into_current") {
        integrateCalls.push((args as { request: unknown }).request);
        activeJournal = makeTransactionJournal({
          id: "tx-integrate-1",
          operation: "integrate",
          state: "READY_TO_REVIEW",
          targetRef: "refs/heads/main",
        });
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          sourceBranch: "refs/heads/main",
          sourceCommit: "1111111111111111111111111111111111111111",
          olderFileWarnings: [],
          finalized: false,
          step: {
            journal: activeJournal,
            conflicts: [],
            needsUserAction: true,
          },
          finalizedResult: null,
        };
      }
      return null;
    });

    // 1. Switch Branch confirmation -> paused LOCAL_CONFLICTS -> opens Conflict & Update Review
    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);
    await waitFor(() => {
      expect(screen.getByTestId("branch-actions-btn-local-main")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuSwitch,
      }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("switch-preflight-dialog")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("switch-preflight-confirm-btn"));

    await waitFor(() => {
      expect(switchCalls.length).toBe(1);
      expect(screen.getByTestId("conflicts-view")).toBeInTheDocument();
    });
    expect(switchCalls[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        targetBranch: "refs/heads/main",
      }),
    );

    // 2. Navigate back to Branches, confirm Integrate into Current -> paused READY_TO_REVIEW -> opens Conflict & Update Review
    activeJournal = null;
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navBranches }));
    await waitFor(() => {
      expect(screen.getByTestId("branch-actions-btn-local-main")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuIntegrateIntoCurrent,
      }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("integrate-into-dialog")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("integrate-into-confirm-btn"));

    await waitFor(() => {
      expect(integrateCalls.length).toBe(1);
      expect(screen.getByTestId("conflicts-view")).toBeInTheDocument();
    });
    expect(integrateCalls[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        sourceBranch: "refs/heads/main",
        autoFinalize: false,
      }),
    );
  });

  it("discards delayed preflight results when switching projects in Classic Layout so Project A never prompts or submits against Project B", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projA = makeProject({ id: "proj-a", name: "AlphaGame" });
    const projB = makeProject({ id: "proj-b", name: "BetaTools", adapterId: "generic" });

    let resolveProjAPreflight: ((value: unknown) => void) | null = null;
    const switchCalls: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") {
        return { ...DEFAULT_SETTINGS_MOCK, uiLayout: "classic" };
      }
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return makeDashboard({
          projectId: pid,
          projectName: pid === "proj-a" ? "AlphaGame" : "BetaTools",
        });
      }
      if (cmd === "list_branch_tree") {
        const pid = (args as { projectId: string }).projectId;
        return makeBranchTree(pid);
      }
      if (cmd === "list_lfs_locks") {
        const pid = (args as { projectId: string }).projectId;
        return makeLfsLocks(pid);
      }
      if (cmd === "preflight_switch_branch") {
        const req = (args as { request: { projectId: string } }).request;
        if (req.projectId === "proj-a") {
          return new Promise((resolve) => {
            resolveProjAPreflight = resolve;
          });
        }
      }
      if (cmd === "switch_branch") {
        switchCalls.push((args as { request: unknown }).request);
        return null;
      }
      return null;
    });

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByTestId("classic-layout")).toBeInTheDocument();
      expect(screen.getByTestId("branch-actions-btn-local-main")).toBeInTheDocument();
    });

    // Start Switch Branch preflight for Project A (deferred)
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuSwitch,
      }),
    );

    await waitFor(() => {
      expect(resolveProjAPreflight).not.toBeNull();
    });

    // Switch Classic project tab to Project B BEFORE Project A's preflight resolves
    fireEvent.click(screen.getByRole("tab", { name: "BetaTools" }));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "BetaTools" })).toHaveAttribute(
        "aria-selected",
        "true",
      );
    });

    // Now resolve Project A's stale preflight
    resolveProjAPreflight!({
      projectId: "proj-a",
      currentBranch: "feature/PROJ-42",
      targetBranch: "refs/heads/main",
      resolvedLocalBranch: "main",
      willCreateTrackingBranch: false,
      targetCommit: "1111111111111111111111111111111111111111",
      alreadyOnTarget: false,
      hasLocalChanges: true,
      potentiallyConflictingPaths: ["Source/Vehicles/Suspension.cpp"],
      collidingUntrackedPaths: [],
      editorRunning: null,
      blockingIssues: [],
      canSwitch: true,
    });

    // Give microtasks time to settle and assert Project A's stale preflight never opened a dialog or mutated Project B
    await new Promise((r) => setTimeout(r, 30));
    expect(screen.queryByTestId("switch-preflight-dialog")).not.toBeInTheDocument();
    expect(switchCalls.length).toBe(0);
  });

  it("still marks a paused transaction live and refreshes the workspace if user navigates away while Switch Branch is in flight", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let resolveSwitch: ((value: unknown) => void) | null = null;
    let activeJournal: ReturnType<typeof makeTransactionJournal> | null = null;

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: activeJournal,
          recovery: activeJournal
            ? {
                kind: "TRANSACTION_RECOVERY_REQUIRED",
                journal: activeJournal,
                interruptedState: "READY_TO_REVIEW",
                unmergedFiles: [],
                canRollback: true,
                canResume: true,
                canMarkResolved: true,
              }
            : { kind: "CLEAN" },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "preflight_switch_branch") {
        return {
          projectId: "proj-unreal",
          currentBranch: "feature/PROJ-42",
          targetBranch: "refs/heads/main",
          resolvedLocalBranch: "main",
          willCreateTrackingBranch: false,
          targetCommit: "1111111111111111111111111111111111111111",
          alreadyOnTarget: false,
          hasLocalChanges: false,
          potentiallyConflictingPaths: [],
          collidingUntrackedPaths: [],
          editorRunning: null,
          blockingIssues: [],
          canSwitch: true,
        };
      }
      if (cmd === "switch_branch") {
        return new Promise((resolve) => {
          resolveSwitch = resolve;
        });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);
    await waitFor(() => {
      expect(screen.getByTestId("branch-actions-btn-local-main")).toBeInTheDocument();
    });

    // Start Switch Branch (clean preflight immediately invokes switch_branch)
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-main"));
    fireEvent.click(
      within(screen.getByTestId("branch-context-menu")).getByRole("menuitem", {
        name: MESSAGES.en.branchesMenuSwitch,
      }),
    );

    await waitFor(() => {
      expect(resolveSwitch).not.toBeNull();
    });

    // Navigate away to Dashboard (unmounting BranchesView) before switch_branch finishes
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.navDashboard }));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
      expect(screen.queryByTestId("branches-view")).not.toBeInTheDocument();
    });

    // Resolve switch_branch with a paused READY_TO_REVIEW transaction
    activeJournal = makeTransactionJournal({
      id: "tx-bg-switch",
      operation: "switch_branch",
      state: "READY_TO_REVIEW",
      targetRef: "refs/heads/main",
    });
    resolveSwitch!({
      projectId: "proj-unreal",
      targetBranch: "refs/heads/main",
      resolvedBranch: "main",
      createdTrackingBranch: false,
      finalized: false,
      step: {
        journal: activeJournal,
        conflicts: [],
        needsUserAction: true,
      },
      finalizedResult: null,
    });

    // Workspace must mark tx live & refresh Dashboard so user sees Live Review banner (not crash recovery!)
    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.liveTxBannerTitle)).toBeInTheDocument();
    });
    expect(screen.queryByText(MESSAGES.en.recoveryTxMarkResolved)).not.toBeInTheDocument();
  });

  it("surfaces create_branch errors inline inside CreateBranchDialog so the user can correct the input without closing it", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let attempt = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "get_branch_naming_rules") return makeBranchNamingRules();
      if (cmd === "preview_branch_name") {
        const req = (args as { request: PreviewBranchNameRequest }).request;
        const raw = (req.name ?? "").trim();
        if (!raw) {
          return makeBranchNamePreview({ candidate: "", canCreate: false, errors: ["Missing {name}"] });
        }
        return makeBranchNamePreview({
          candidate: `Allex/${raw.replace(/\s+/g, "")}`,
          canCreate: true,
          errors: [],
        });
      }
      if (cmd === "create_branch") {
        attempt += 1;
        if (attempt === 1) {
          throw makeAppError({
            category: "INVALID_INPUT",
            stage: "branch.create.exists",
            title: "Branch Already Exists",
            message: "Local branch 'Allex/Existing' already exists.",
            recoveryActions: [],
          });
        }
        return {
          projectId: "proj-unreal",
          branchName: "Allex/NewName",
          oid: "9999999999999999999999999999999999999999",
          checkedOut: true,
          pushed: false,
          remote: null,
          upstream: null,
          pushResult: null,
          warnings: [],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);
    await waitFor(() => {
      expect(screen.getByTestId("create-branch-open-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("create-branch-open-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("create-branch-input-name")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("create-branch-input-name"), {
      target: { value: "Existing" },
    });
    await waitFor(() => {
      expect(screen.getByTestId("create-branch-submit-btn")).toBeEnabled();
    });
    fireEvent.click(screen.getByTestId("create-branch-submit-btn"));

    // Error must appear INSIDE the open CreateBranchDialog
    await waitFor(() => {
      const dialog = screen.getByTestId("create-branch-dialog");
      const errBox = within(dialog).getByTestId("create-branch-submit-error");
      expect(errBox).toHaveTextContent("Branch Already Exists");
      expect(errBox).toHaveTextContent("Local branch 'Allex/Existing' already exists.");
    });

    // Editing the input clears the inline error and allows creating the corrected branch
    fireEvent.change(screen.getByTestId("create-branch-input-name"), {
      target: { value: "NewName" },
    });
    await waitFor(() => {
      expect(screen.queryByTestId("create-branch-submit-error")).not.toBeInTheDocument();
      expect(screen.getByTestId("create-branch-submit-btn")).toBeEnabled();
    });

    fireEvent.click(screen.getByTestId("create-branch-submit-btn"));
    await waitFor(() => {
      expect(screen.queryByTestId("create-branch-dialog")).not.toBeInTheDocument();
      expect(screen.getByTestId("branches-status-banner")).toHaveTextContent("Allex/NewName");
    });
  });
});
