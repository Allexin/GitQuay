import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  AddTaskCommentRequest,
  AppSettings,
  FetchTasksResponse,
  GetTaskUrlRequest,
  RunTaskActionRequest,
  TaskActionsResponse,
  TaskDetailsResponse,
  TaskTransitionsResponse,
  TransitionTaskRequest,
} from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchNamingRules,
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

const DEFAULT_SETTINGS: AppSettings = {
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

function makeFetchTasksResponse(
  overrides: Partial<FetchTasksResponse> = {},
): FetchTasksResponse {
  return {
    projectId: "proj-unreal",
    configured: true,
    providerType: "jira",
    scriptSource: "BUNDLED",
    capabilities: {
      contractVersion: "V2",
      fetchTasks: true,
      getTaskUrlForBranch: true,
      getTaskDetails: true,
      getTransitions: true,
      transitionTask: true,
      addComment: true,
      getBranchNameForTask: true,
      getCommitPrefix: true,
      getActions: true,
      runAction: true,
    },
    tasks: [
      {
        key: "PROJ-42",
        title: "Tune vehicle suspension damping",
        taskType: "Story",
        branchHint: "feature/PROJ-42",
        statusLabel: "In Progress",
        statusCategory: "in_progress",
        priority: "High",
        url: "https://jira.studio.dev/browse/PROJ-42",
      },
      {
        key: "PROJ-99",
        title: "Fix skybox fog regression",
        taskType: "Bug",
        branchHint: "bugfix/PROJ-99",
        statusLabel: "To Do",
        statusCategory: "todo",
        priority: "Critical",
        url: "https://jira.studio.dev/browse/PROJ-99",
      },
    ],
    ...overrides,
  };
}

function makeTaskDetailsResponse(): TaskDetailsResponse {
  return {
    projectId: "proj-unreal",
    details: {
      key: "PROJ-42",
      title: "Tune vehicle suspension damping",
      description: "Adjust spring stiffness across off-road vehicles.",
      statusLabel: "In Progress",
      statusCategory: "in_progress",
      taskType: "Story",
      assignee: "Allex",
      reporter: "Lead Designer",
      priority: "High",
      url: "https://jira.studio.dev/browse/PROJ-42",
      labels: ["physics", "vehicles"],
      checklist: [
        { label: "Profile tire friction", completed: true },
        { label: "Verify off-road grip", completed: false },
      ],
      links: [
        {
          label: "blocks: PROJ-50 — Milestone build",
          url: "https://jira.studio.dev/browse/PROJ-50",
          kind: "blocks",
        },
      ],
      comments: [
        {
          id: "c-1",
          author: "QA Engineer",
          body: "Initial pass feels great on gravel",
          createdAt: "2026-12-08T10:00:00Z",
        },
      ],
    },
  };
}

function makeTransitionsResponse(): TaskTransitionsResponse {
  return {
    projectId: "proj-unreal",
    taskKey: "PROJ-42",
    transitions: [
      {
        id: "31",
        name: "Resolve Issue",
        targetStatus: "Done",
        targetCategory: "ready",
        fields: [
          {
            id: "resolution",
            label: "Resolution",
            type: "select",
            required: true,
            options: [
              { value: "10000", label: "Done" },
              { value: "10001", label: "Won't Do" },
            ],
            defaultValue: null,
          },
          {
            id: "customfield_multi",
            label: "Platforms",
            type: "multi_select",
            required: true,
            options: [
              { value: "301", label: "Win64" },
              { value: "302", label: "Linux" },
            ],
            defaultValue: null,
          },
          {
            id: "customfield_points",
            label: "Story Points",
            type: "number",
            required: true,
            options: [],
            defaultValue: null,
          },
          {
            id: "customfield_verified",
            label: "Requires Hotfix",
            type: "boolean",
            required: true,
            options: [],
            defaultValue: "false",
          },
          {
            id: "comment",
            label: "Transition Comment",
            type: "textarea",
            required: false,
            options: [],
            defaultValue: null,
          },
        ],
      },
      {
        id: "21",
        name: "Send to Review",
        targetStatus: "In Review",
        targetCategory: "review",
        fields: [],
      },
    ],
  };
}

describe("Task Tracker UI (Task Card, Task Transition Dialog & Branch Mapping)", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    vi.restoreAllMocks();
  });

  it("loads live tasks, displays inline Task Card (description, assignee, checklist, links, comments), posts comments, and runs custom provider actions", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    const postedComments: AddTaskCommentRequest[] = [];
    const executedActions: RunTaskActionRequest[] = [];
    const detailsResp = makeTaskDetailsResponse();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return makeFetchTasksResponse();
      if (cmd === "get_tracker_task_details") return detailsResp;
      if (cmd === "get_tracker_actions") {
        return {
          projectId: "proj-unreal",
          taskKey: "PROJ-42",
          actions: [
            {
              id: "create-pr",
              label: "Create Pull Request",
              description: "Open a PR for PROJ-42",
              requiresConfirmation: true,
            },
          ],
        } satisfies TaskActionsResponse;
      }
      if (cmd === "add_tracker_comment") {
        const req = (args as { request: AddTaskCommentRequest }).request;
        postedComments.push(req);
        detailsResp.details.comments = [
          ...(detailsResp.details.comments ?? []),
          {
            id: "c-2",
            author: "Allex",
            body: req.text,
            createdAt: "2026-12-09T09:00:00Z",
          },
        ];
        return { taskKey: req.taskKey, commentId: "c-2", message: "Comment posted to PROJ-42" };
      }
      if (cmd === "run_tracker_action") {
        const req = (args as { request: RunTaskActionRequest }).request;
        executedActions.push(req);
        return {
          actionId: req.actionId,
          taskKey: req.task.key,
          success: true,
          message: "Pull request created",
          openUrl: "https://git.studio.dev/pr/42",
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branch-task-row-PROJ-42")).toBeInTheDocument();
      expect(screen.getByTestId("branch-task-row-PROJ-99")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("branch-task-select-PROJ-42"));

    await waitFor(() => {
      expect(screen.getByTestId("task-details-card")).toBeInTheDocument();
      expect(screen.getByTestId("task-card-description")).toHaveTextContent(
        "Adjust spring stiffness across off-road vehicles.",
      );
    });

    expect(screen.getByTestId("task-card-assignee")).toHaveTextContent("Allex");
    expect(screen.getByTestId("task-card-priority")).toHaveTextContent("High");
    expect(screen.getByTestId("task-card-checklist")).toHaveTextContent("Checklist (1/2)");
    expect(screen.getByTestId("task-card-links")).toHaveTextContent("blocks: PROJ-50");
    expect(screen.getByTestId("task-card-comments")).toHaveTextContent(
      "Initial pass feels great on gravel",
    );

    fireEvent.change(screen.getByTestId("task-card-comment-input"), {
      target: { value: "Ready for QA verification" },
    });
    fireEvent.click(screen.getByTestId("task-card-comment-submit"));

    await waitFor(() => {
      expect(postedComments).toHaveLength(1);
      expect(postedComments[0].text).toBe("Ready for QA verification");
      expect(screen.getByTestId("task-card-feedback")).toHaveTextContent(
        "Comment posted to PROJ-42",
      );
    });

    fireEvent.click(screen.getByTestId("task-action-create-pr"));
    expect(screen.getByTestId("task-action-confirm-box")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("task-action-confirm-btn"));

    await waitFor(() => {
      expect(executedActions).toHaveLength(1);
      expect(executedActions[0].actionId).toBe("create-pr");
      expect(screen.getByTestId("task-card-feedback")).toHaveTextContent("Pull request created");
      expect(openSpy).toHaveBeenCalledWith(
        "https://git.studio.dev/pr/42",
        "_blank",
        "noopener,noreferrer",
      );
    });
  });

  it("preserves typed transition fields (select, multi_select, number, required boolean=false), handles server field errors, localizes RU count, and opens browser fallback", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    let rejectFirstServerCall = true;
    const transitionCalls: TransitionTaskRequest[] = [];
    const fetchResp = makeFetchTasksResponse();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return { ...DEFAULT_SETTINGS, language: "ru" };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return fetchResp;
      if (cmd === "get_tracker_transitions") return makeTransitionsResponse();
      if (cmd === "transition_tracker_task") {
        const req = (args as { request: TransitionTaskRequest }).request;
        transitionCalls.push(req);
        if (rejectFirstServerCall) {
          rejectFirstServerCall = false;
          return {
            taskKey: req.taskKey,
            transitionId: req.transitionId,
            success: false,
            message: "Server rejected resolution choice",
            fieldErrors: { resolution: "Must choose Done for Story issues" },
            taskUrl: "https://jira.studio.dev/browse/PROJ-42",
          };
        }
        fetchResp.tasks[0].statusLabel = "Done";
        fetchResp.tasks[0].statusCategory = "ready";
        return {
          taskKey: req.taskKey,
          transitionId: req.transitionId,
          success: true,
          newStatusLabel: "Done",
          newStatusCategory: "ready",
          message: "Moved PROJ-42 to Done",
          fieldErrors: {},
          taskUrl: "https://jira.studio.dev/browse/PROJ-42",
        };
      }
      return null;
    });

    render(<App initialLocale="ru" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branch-task-transition-PROJ-42")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("branch-task-transition-PROJ-42"));

    await waitFor(() => {
      expect(screen.getByTestId("task-transition-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("transition-field-resolution")).toBeInTheDocument();
    });

    // Russian localized required field count
    expect(screen.getByTestId("transition-option-31")).toHaveTextContent(
      MESSAGES.ru.trackerTransitionRequiredCount.replace("{count}", "4"),
    );

    // 1. Missing required select/multi_select/number blocks submit (while required boolean=false is valid!)
    fireEvent.click(screen.getByTestId("transition-submit-btn"));
    expect(screen.getByTestId("transition-field-error-resolution")).toBeInTheDocument();
    expect(screen.getByTestId("transition-field-error-customfield_multi")).toBeInTheDocument();
    expect(screen.getByTestId("transition-field-error-customfield_points")).toBeInTheDocument();
    expect(screen.queryByTestId("transition-field-error-customfield_verified")).not.toBeInTheDocument();
    expect(transitionCalls).toHaveLength(0);

    // 2. Open in Browser fallback link works directly from dialog
    fireEvent.click(screen.getByTestId("transition-open-browser-btn"));
    expect(openSpy).toHaveBeenCalledWith(
      "https://jira.studio.dev/browse/PROJ-42",
      "_blank",
      "noopener,noreferrer",
    );

    // 3. Fill required fields (leaving required boolean=false!) -> server rejects first call
    fireEvent.change(screen.getByTestId("transition-field-resolution"), {
      target: { value: "10001" },
    });
    fireEvent.click(screen.getByTestId("transition-field-customfield_multi-opt-301"));
    fireEvent.click(screen.getByTestId("transition-field-customfield_multi-opt-302"));
    fireEvent.change(screen.getByTestId("transition-field-customfield_points"), {
      target: { value: "3.5" },
    });
    fireEvent.click(screen.getByTestId("transition-submit-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("transition-validation-error")).toHaveTextContent(
        "Server rejected resolution choice",
      );
      expect(screen.getByTestId("transition-field-error-resolution")).toHaveTextContent(
        "Must choose Done for Story issues",
      );
    });

    // 4. Correct to Done + add comment -> submits exact typed TransitionFieldValue payload
    fireEvent.change(screen.getByTestId("transition-field-resolution"), {
      target: { value: "10000" },
    });
    fireEvent.change(screen.getByTestId("transition-field-comment"), {
      target: { value: "All vehicle tests green" },
    });
    fireEvent.click(screen.getByTestId("transition-submit-btn"));

    await waitFor(() => {
      expect(screen.queryByTestId("task-transition-dialog")).not.toBeInTheDocument();
      expect(screen.getByTestId("task-status-badge-PROJ-42")).toHaveTextContent("Done");
    });

    expect(transitionCalls).toHaveLength(2);
    expect(transitionCalls[1].fields).toEqual({
      resolution: { kind: "text", value: "10000" },
      customfield_multi: { kind: "string_list", value: ["301", "302"] },
      customfield_points: { kind: "number", value: 3.5 },
      customfield_verified: { kind: "boolean", value: false },
      comment: { kind: "text", value: "All vehicle tests green" },
    });
  });

  it("scopes TaskCard state strictly to (projectId, taskKey) when switching directly between tasks while the second details request is pending or fails", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    let rejectSecondDetails: ((err: unknown) => void) | null = null;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return makeFetchTasksResponse();
      if (cmd === "get_tracker_transitions") {
        return { projectId: "proj-unreal", taskKey: "PROJ-99", transitions: [] };
      }
      if (cmd === "get_tracker_task_details") {
        const key = (args as { request: { taskKey: string } }).request.taskKey;
        if (key === "PROJ-42") {
          return makeTaskDetailsResponse();
        }
        return new Promise((_resolve, reject) => {
          rejectSecondDetails = reject;
        });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branch-task-select-PROJ-42")).toBeInTheDocument();
    });

    // 1. Load PROJ-42 details completely
    fireEvent.click(screen.getByTestId("branch-task-select-PROJ-42"));
    await waitFor(() => {
      expect(screen.getByTestId("task-card-description")).toHaveTextContent(
        "Adjust spring stiffness across off-road vehicles.",
      );
    });

    // 2. Switch directly to PROJ-99 while its details request is STILL PENDING
    fireEvent.click(screen.getByTestId("branch-task-select-PROJ-99"));

    await waitFor(() => {
      expect(screen.getByTestId("task-card-key")).toHaveTextContent("PROJ-99");
      expect(screen.getByTestId("task-card-loading")).toBeInTheDocument();
    });

    // Must NOT show PROJ-42's description or open PROJ-42's URL!
    expect(screen.queryByTestId("task-card-description")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("task-card-open-browser-btn"));
    expect(openSpy).toHaveBeenLastCalledWith(
      "https://jira.studio.dev/browse/PROJ-99",
      "_blank",
      "noopener,noreferrer",
    );

    // 3. Reject PROJ-99 details request -> card must STILL stay bound to PROJ-99 URL (never PROJ-42!)
    await act(async () => {
      rejectSecondDetails?.(
        makeAppError({
          category: "NETWORK",
          stage: "tracker.task_details",
          title: "Details Failed",
          message: "Simulated failure loading PROJ-99",
        }),
      );
    });

    await waitFor(() => {
      expect(screen.queryByTestId("task-card-loading")).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId("task-card-description")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("task-card-open-browser-btn"));
    expect(openSpy).toHaveBeenLastCalledWith(
      "https://jira.studio.dev/browse/PROJ-99",
      "_blank",
      "noopener,noreferrer",
    );

    // Opening Transition Dialog must also receive PROJ-99's URL for browser fallback
    fireEvent.click(screen.getByTestId("task-card-transition-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("task-transition-dialog")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("transition-open-browser-btn"));
    expect(openSpy).toHaveBeenLastCalledWith(
      "https://jira.studio.dev/browse/PROJ-99",
      "_blank",
      "noopener,noreferrer",
    );
  });

  it("allows provider getTaskUrlForBranch for a branch with no built-in key and surfaces IPC errors", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    const tree = makeBranchTree();
    tree.local.push({
      name: "fix/checkout",
      refname: "refs/heads/fix/checkout",
      oid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      kind: "LOCAL",
      remoteName: null,
      branchName: "fix/checkout",
      upstream: null,
      isCurrent: false,
      isFavorite: false,
      taskKey: null, // No built-in Jira-style key and NOT in myTasks!
    });

    const urlCalls: GetTaskUrlRequest[] = [];
    let failNextUrlLookup = false;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return tree;
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return makeFetchTasksResponse();
      if (cmd === "get_tracker_task_url") {
        const req = (args as { request: GetTaskUrlRequest }).request;
        urlCalls.push(req);
        if (failNextUrlLookup) {
          throw makeAppError({
            category: "NETWORK",
            stage: "tracker.task_url",
            title: "Task URL Resolution Failed",
            message: "Tracker endpoint unreachable",
          });
        }
        return {
          projectId: req.projectId,
          branchName: req.branchName,
          url: "https://tracker.studio.dev/custom/checkout-fix",
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branch-row-local-fix/checkout")).toBeInTheDocument();
      expect(screen.getByTestId("branch-task-row-PROJ-42")).toBeInTheDocument();
    });

    // 1. Select `fix/checkout` and use Open Task from the branch action bar
    const checkoutRow = screen.getByTestId("branch-row-local-fix/checkout");
    fireEvent.click(within(checkoutRow).getAllByRole("button")[0]);

    await waitFor(() => {
      expect(screen.getByTestId("selected-branch-open-task-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("selected-branch-open-task-btn"));

    await waitFor(() => {
      expect(urlCalls).toHaveLength(1);
      expect(urlCalls[0].branchName).toBe("fix/checkout");
      expect(openSpy).toHaveBeenCalledWith(
        "https://tracker.studio.dev/custom/checkout-fix",
        "_blank",
        "noopener,noreferrer",
      );
    });

    // 2. Context menu Open Task also works on `fix/checkout` and surfaces IPC errors
    failNextUrlLookup = true;
    fireEvent.click(screen.getByTestId("branch-actions-btn-local-fix/checkout"));
    const menu = screen.getByTestId("branch-context-menu");
    const openTaskMenuItem = within(menu).getByRole("menuitem", {
      name: MESSAGES.en.branchesMenuOpenTask,
    });
    expect(openTaskMenuItem).not.toBeDisabled();
    fireEvent.click(openTaskMenuItem);

    await waitFor(() => {
      expect(urlCalls).toHaveLength(2);
      expect(screen.getByText("Task URL Resolution Failed")).toBeInTheDocument();
    });
  });

  it("shows provider getBranchNameForTask suggestion inside CreateBranchDialog when creating a branch from a task", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return makeFetchTasksResponse();
      if (cmd === "get_branch_naming_rules") return makeBranchNamingRules();
      if (cmd === "get_tracker_branch_name") {
        return {
          projectId: "proj-unreal",
          taskKey: "PROJ-99",
          branchName: "bugfix/PROJ-99-skybox",
          fromProvider: true,
        };
      }
      if (cmd === "preview_branch_name") {
        return {
          projectId: "proj-unreal",
          candidate: "bugfix/PROJ-99-skybox",
          selectedTemplateKey: null,
          selectedTemplate: null,
          usedFreeText: true,
          isConfigured: true,
          strict: false,
          isValidGitRef: true,
          matchesRegex: true,
          blockedByStrictRule: false,
          canCreate: true,
          missingPlaceholders: [],
          unknownPlaceholders: [],
          validationHint: null,
          errors: [],
          warnings: [],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "branches" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("branch-task-row-PROJ-99")).toBeInTheDocument();
    });

    const taskRow = screen.getByTestId("branch-task-row-PROJ-99");
    fireEvent.click(within(taskRow).getByText(MESSAGES.en.branchesMyTasksCreateBranch));

    await waitFor(() => {
      expect(screen.getByTestId("create-branch-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("create-branch-tracker-suggestion")).toHaveTextContent(
        "bugfix/PROJ-99-skybox",
      );
    });

    fireEvent.click(screen.getByTestId("create-branch-use-tracker-suggestion-btn"));
    expect(screen.getByTestId("create-branch-input-custom")).toHaveValue("bugfix/PROJ-99-skybox");
  });

  it("displays every approved origin and script SHA-256 in Settings, submits reviewed fingerprint, and reloads on stale approval error", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const approvalRequests: Array<{
      projectId: string;
      expected: {
        providerType: string;
        scriptSource: string;
        scriptSha256: string;
        allowedOrigins: string[];
      };
    }> = [];

    let settingsSnapshot: {
      projectId: string;
      configSource: string;
      isConfigured: boolean;
      provider: {
        providerType: string;
        helpUrl: string | null;
        configSummary: Record<string, string>;
      };
      fields: Array<{
        key: string;
        label: string;
        secret: boolean;
        required: boolean;
        defaultValue: string | null;
        value: string | null;
        hasSecret: boolean;
      }>;
      proxy: null;
      hasProxyPassword: boolean;
      trustApproved: boolean;
      trustRequiresApproval: boolean;
      trustReason: string | null;
      resolvedScriptSource: string;
      resolvedScriptSha256: string;
      resolvedDestinationOrigin: string;
      resolvedAllowedOrigins: string[];
    } = {
      projectId: "proj-unreal",
      configSource: "GIT_QUAY_JSON",
      isConfigured: true,
      provider: {
        providerType: "mytracker",
        helpUrl: null,
        configSummary: {
          baseUrl: "https://tracker.a.example",
          allowedOrigins: '["https://assets.b.example"]',
        },
      },
      fields: [
        {
          key: "apiToken",
          label: "API Token",
          secret: true,
          required: true,
          defaultValue: null,
          value: null,
          hasSecret: true,
        },
      ],
      proxy: null,
      hasProxyPassword: false,
      trustApproved: false,
      trustRequiresApproval: true,
      trustReason: "Repository-local task tracker provider requires explicit approval.",
      resolvedScriptSource: "REPO_LOCAL",
      resolvedScriptSha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      resolvedDestinationOrigin: "https://tracker.a.example",
      resolvedAllowedOrigins: ["https://assets.b.example", "https://tracker.a.example"],
    };

    let approveAttempt = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") return makeFetchTasksResponse();
      if (cmd === "get_branch_naming_rules") return makeBranchNamingRules();
      if (cmd === "get_task_tracker_settings") return settingsSnapshot;
      if (cmd === "approve_task_tracker_trust") {
        const req = (args as { request: (typeof approvalRequests)[number] }).request;
        approvalRequests.push(req);
        approveAttempt += 1;
        if (approveAttempt === 1) {
          // Simulate a checkout changing script + origins before Approve arrived
          settingsSnapshot = {
            ...settingsSnapshot,
            resolvedScriptSha256:
              "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            resolvedAllowedOrigins: [
              "https://new-assets.c.example",
              "https://tracker.a.example",
            ],
          };
          throw {
            category: "INVALID_INPUT",
            stage: "tracker.trust.stale",
            title: "Task Tracker Configuration Changed",
            message: "The provider script or origins changed on disk since Settings loaded.",
            technical: {},
            recoveryActions: [],
            recoverable: true,
          };
        }
        settingsSnapshot = {
          ...settingsSnapshot,
          trustApproved: true,
          trustReason: null,
        };
        return settingsSnapshot;
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-tab-task-tracker")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-tab-task-tracker"));

    // Verify SHA-256 and EVERY origin are displayed before approval
    await waitFor(() => {
      expect(screen.getByTestId("settings-tracker-trust-banner")).toBeInTheDocument();
      expect(screen.getByTestId("settings-tracker-trust-sha")).toHaveTextContent(
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      );
      expect(screen.getByTestId("settings-tracker-trust-origins")).toHaveTextContent(
        "https://assets.b.example",
      );
      expect(screen.getByTestId("settings-tracker-trust-origins")).toHaveTextContent(
        "https://tracker.a.example",
      );
    });

    // Click Approve -> submits exact reviewed fingerprint, backend rejects as stale & UI reloads
    fireEvent.click(screen.getByTestId("settings-tracker-approve-btn"));

    await waitFor(() => {
      expect(approvalRequests).toHaveLength(1);
      expect(approvalRequests[0]).toEqual({
        projectId: "proj-unreal",
        expected: {
          providerType: "mytracker",
          scriptSource: "REPO_LOCAL",
          scriptSha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          allowedOrigins: ["https://assets.b.example", "https://tracker.a.example"],
        },
      });
      // UI automatically reloaded and now shows the updated SHA-256 + updated origins
      expect(screen.getByTestId("settings-tracker-trust-sha")).toHaveTextContent(
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      );
      expect(screen.getByTestId("settings-tracker-trust-origins")).toHaveTextContent(
        "https://new-assets.c.example",
      );
    });

    // Click Approve again after reviewing updated fingerprint -> succeeds
    fireEvent.click(screen.getByTestId("settings-tracker-approve-btn"));

    await waitFor(() => {
      expect(approvalRequests).toHaveLength(2);
      expect(approvalRequests[1].expected.scriptSha256).toBe(
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      );
      expect(approvalRequests[1].expected.allowedOrigins).toEqual([
        "https://new-assets.c.example",
        "https://tracker.a.example",
      ]);
      expect(screen.getByTestId("settings-tracker-trust-approved")).toBeInTheDocument();
    });
  });

  it("does not silently auto-approve when saving the first credential for a bundled provider and requires explicit approval", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const savedRequests: Array<Record<string, unknown>> = [];
    const approvalRequests: Array<{
      projectId: string;
      expected: {
        providerType: string;
        scriptSource: string;
        scriptSha256: string;
        allowedOrigins: string[];
      };
    }> = [];
    let trackerFetchCalls = 0;

    const bundledSha =
      "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    let settingsSnapshot: {
      projectId: string;
      configSource: string;
      isConfigured: boolean;
      provider: {
        providerType: string;
        helpUrl: string | null;
        configSummary: Record<string, string>;
      };
      fields: Array<{
        key: string;
        label: string;
        secret: boolean;
        required: boolean;
        defaultValue: string | null;
        value: string | null;
        hasSecret: boolean;
      }>;
      proxy: null;
      hasProxyPassword: boolean;
      trustApproved: boolean;
      trustRequiresApproval: boolean;
      trustReason: string | null;
      resolvedScriptSource: string;
      resolvedScriptSha256: string;
      resolvedDestinationOrigin: string;
      resolvedAllowedOrigins: string[];
    } = {
      projectId: "proj-unreal",
      configSource: "GIT_QUAY_JSON",
      isConfigured: true,
      provider: {
        providerType: "jira",
        helpUrl: null,
        configSummary: {
          baseUrl: "https://jira.studio.example",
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
      // Initially no credential is saved for the bundled provider, so no approval banner is shown
      trustApproved: true,
      trustRequiresApproval: false,
      trustReason: null,
      resolvedScriptSource: "BUNDLED",
      resolvedScriptSha256: bundledSha,
      resolvedDestinationOrigin: "https://jira.studio.example",
      resolvedAllowedOrigins: ["https://jira.studio.example"],
    };

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "fetch_tracker_tasks") {
        trackerFetchCalls += 1;
        return makeFetchTasksResponse();
      }
      if (cmd === "get_branch_naming_rules") return makeBranchNamingRules();
      if (cmd === "get_task_tracker_settings") return settingsSnapshot;
      if (cmd === "save_task_tracker_settings") {
        const req = (args as { request: Record<string, unknown> }).request;
        savedRequests.push(req);
        // Ordinary save stores the first credential WITHOUT recording trust approval
        settingsSnapshot = {
          ...settingsSnapshot,
          fields: [
            { ...settingsSnapshot.fields[0], value: "allex@studio.example" },
            { ...settingsSnapshot.fields[1], hasSecret: true },
          ],
          trustRequiresApproval: true,
          trustApproved: false,
          trustReason:
            "Task tracker provider 'jira' targeting https://jira.studio.example requires approval before accessing saved OS Keyring credentials.",
        };
        return settingsSnapshot;
      }
      if (cmd === "approve_task_tracker_trust") {
        const req = (args as { request: (typeof approvalRequests)[number] }).request;
        approvalRequests.push(req);
        settingsSnapshot = {
          ...settingsSnapshot,
          trustRequiresApproval: true,
          trustApproved: true,
          trustReason: null,
        };
        return settingsSnapshot;
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "settings" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-tab-task-tracker")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("settings-tab-task-tracker"));

    await waitFor(() => {
      expect(screen.getByTestId("tracker-field-apiToken")).toBeInTheDocument();
    });

    // Approval banner is initially hidden (no credential saved yet for bundled provider)
    expect(screen.queryByTestId("settings-tracker-trust-banner")).not.toBeInTheDocument();
    const fetchCallsBeforeSave = trackerFetchCalls;

    // Enter first credential and perform an ordinary Settings save
    fireEvent.change(screen.getByTestId("tracker-field-email"), {
      target: { value: "allex@studio.example" },
    });
    fireEvent.change(screen.getByTestId("tracker-field-apiToken"), {
      target: { value: "first-secret-token" },
    });
    fireEvent.click(screen.getByTestId("settings-tracker-repo-save"));

    // Ordinary save MUST NOT submit `expectedTrust`, MUST NOT auto-approve, and MUST reveal
    // the explicit approval banner with full SHA-256 and origins before fetching tasks.
    await waitFor(() => {
      expect(savedRequests).toHaveLength(1);
      expect(savedRequests[0]).not.toHaveProperty("expectedTrust");
      expect(screen.getByTestId("settings-tracker-trust-banner")).toBeInTheDocument();
      expect(screen.getByTestId("settings-tracker-trust-source")).toHaveTextContent("BUNDLED");
      expect(screen.getByTestId("settings-tracker-trust-sha")).toHaveTextContent(bundledSha);
      expect(screen.getByTestId("settings-tracker-trust-origins")).toHaveTextContent(
        "https://jira.studio.example",
      );
    });
    expect(approvalRequests).toHaveLength(0);
    expect(trackerFetchCalls).toBe(fetchCallsBeforeSave);

    // Explicit approval submits the reviewed fingerprint & origins and unlocks task refresh
    fireEvent.click(screen.getByTestId("settings-tracker-approve-btn"));

    await waitFor(() => {
      expect(approvalRequests).toHaveLength(1);
      expect(approvalRequests[0]).toEqual({
        projectId: "proj-unreal",
        expected: {
          providerType: "jira",
          scriptSource: "BUNDLED",
          scriptSha256: bundledSha,
          allowedOrigins: ["https://jira.studio.example"],
        },
      });
      expect(screen.getByTestId("settings-tracker-trust-approved")).toBeInTheDocument();
      expect(trackerFetchCalls).toBeGreaterThan(fetchCallsBeforeSave);
    });
  });
});
