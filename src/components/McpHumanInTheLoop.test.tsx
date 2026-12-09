import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  AppSettings,
  McpUiCancelledEvent,
  McpUiRequestEvent,
  ResolveMcpUiRequest,
} from "../bindings";
import {
  makeAppError,
  makeBranchNamingRules,
  makeBranchTree,
  makeDashboard,
  makeLocalChanges,
  makeProject,
} from "../test/fixtures";

type EventCallback = (event: { payload: unknown }) => void;
const mockListeners = new Map<string, EventCallback[]>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((eventName: string, cb: EventCallback) => {
    const existing = mockListeners.get(eventName) ?? [];
    existing.push(cb);
    mockListeners.set(eventName, existing);
    return Promise.resolve(() => {
      const list = mockListeners.get(eventName) ?? [];
      mockListeners.set(
        eventName,
        list.filter((fn) => fn !== cb),
      );
    });
  }),
  once: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(() => Promise.resolve()),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";

function emitTauriEvent(eventName: string, payload: unknown) {
  const callbacks = mockListeners.get(eventName) ?? [];
  for (const cb of callbacks) {
    cb({ payload });
  }
}

const BASE_SETTINGS: AppSettings = {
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
};

function setupTauriMocks(options: {
  pendingMcpRequests?: McpUiRequestEvent[];
  resolvedPayloads: ResolveMcpUiRequest[];
  savedSettings?: AppSettings[];
  layout?: "modern" | "classic";
  getBranchHead?: () => string;
  getChanges?: () => ReturnType<typeof makeLocalChanges>;
  getTasks?: (projectId: string) => Array<{
    key: string;
    title: string;
    taskType: string;
    branchHint: string;
    statusLabel: string;
    statusCategory: string;
    priority: string;
    url: string;
  }>;
  onCreateBranch?: (req: { projectId: string; branchName: string }) => Promise<unknown>;
  onGetTransitions?: () => void;
  onTransitionTask?: (req: { taskKey: string; transitionId: string }) => Promise<unknown>;
  onCommitOnly?: (req: {
    projectId: string;
    message: string;
    paths?: string[] | null;
    autoPrefix?: boolean;
  }) => Promise<unknown>;
  onCommitAndPush?: (req: {
    projectId: string;
    message: string;
    paths?: string[] | null;
    autoPrefix?: boolean;
  }) => Promise<unknown>;
  onPushUnpushed?: (req: {
    projectId: string;
    expectedBranch?: string | null;
    expectedCommit?: string | null;
  }) => Promise<unknown>;
  onGetFileDiff?: (req: { path: string }) => Promise<unknown>;
  onResolveMcpUiRequest?: (req: ResolveMcpUiRequest) => Promise<unknown>;
}) {
  vi.mocked(isTauri).mockReturnValue(true);

  const projA = makeProject({ id: "proj-a", name: "ProjectA", adapterId: "generic" });
  const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
  const dashA = makeDashboard({ projectId: "proj-a", projectName: "ProjectA", adapterId: "generic" });
  const dashB = makeDashboard({ projectId: "proj-b", projectName: "ProjectB", adapterId: "generic" });
  const changesB = makeLocalChanges({
    projectId: "proj-b",
    suggestedCommitPrefix: "PROJ-42 #comment ",
    autoPrefixEnabled: true,
    items: [
      {
        path: "src/engine.rs",
        origPath: null,
        kind: "ORDINARY",
        xy: " M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "src/unused.rs",
        origPath: null,
        kind: "ORDINARY",
        xy: " M",
        indexStatus: ".",
        worktreeStatus: "M",
        staged: false,
        unstaged: true,
        isUntracked: false,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "SOURCE",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
      {
        path: "docs/notes.md",
        origPath: null,
        kind: "UNTRACKED",
        xy: "??",
        indexStatus: "?",
        worktreeStatus: "?",
        staged: false,
        unstaged: true,
        isUntracked: true,
        isUnmerged: false,
        isBinaryAsset: false,
        category: "OTHER",
        isLocallyIgnored: false,
        defaultSelected: true,
        score: null,
      },
    ],
    totalCount: 3,
    unstagedCount: 2,
    untrackedCount: 1,
  });

  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    const a = (args ?? {}) as Record<string, unknown>;
    switch (cmd) {
      case "get_app_info":
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      case "get_app_settings":
        return { ...BASE_SETTINGS, uiLayout: options.layout ?? "modern" };
      case "save_app_settings": {
        const next = a.settings as AppSettings;
        options.savedSettings?.push(next);
        return next;
      }
      case "list_projects":
        return { version: 1, projects: [projA, projB] };
      case "get_project_dashboard": {
        if (a.projectId === "proj-b") {
          const head = options.getBranchHead ? options.getBranchHead() : dashB.branch.head;
          return {
            ...dashB,
            branch: {
              ...dashB.branch,
              head,
              upstream: head ? `origin/${head}` : null,
            },
          };
        }
        return dashA;
      }
      case "list_branch_tree":
        return makeBranchTree(String(a.projectId ?? "proj-a"));
      case "fetch_tracker_tasks":
        return {
          projectId: String(a.projectId ?? "proj-a"),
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
            getActions: false,
            runAction: false,
          },
          tasks: options.getTasks
            ? options.getTasks(String(a.projectId ?? "proj-a"))
            : [
                {
                  key: "PROJ-42",
                  title: "Implement MCP server",
                  taskType: "Story",
                  branchHint: "feature/PROJ-42",
                  statusLabel: "To Do",
                  statusCategory: "todo",
                  priority: "High",
                  url: "https://jira.studio.dev/browse/PROJ-42",
                },
              ],
        };
      case "list_pending_mcp_ui_requests":
        return options.pendingMcpRequests ?? [];
      case "resolve_mcp_ui_request": {
        const req = a.request as ResolveMcpUiRequest;
        if (options.onResolveMcpUiRequest) {
          return options.onResolveMcpUiRequest(req).then((res) => {
            options.resolvedPayloads.push(req);
            return res;
          });
        }
        options.resolvedPayloads.push(req);
        return { requestId: req.requestId, resolved: true };
      }
      case "get_branch_naming_rules":
        return makeBranchNamingRules({ projectId: String(a.projectId ?? "proj-b") });
      case "preview_branch_name": {
        const req = a.request as { projectId: string; customBranchName?: string };
        const candidate = (req.customBranchName ?? "").trim();
        return {
          projectId: req.projectId,
          candidate,
          selectedTemplateKey: null,
          selectedTemplate: null,
          usedFreeText: true,
          isConfigured: true,
          strict: false,
          isValidGitRef: candidate.length > 0,
          matchesRegex: true,
          blockedByStrictRule: false,
          canCreate: candidate.length > 0,
          missingPlaceholders: [],
          unknownPlaceholders: [],
          validationHint: "Use feature/PROJ-123",
          errors: [],
          warnings: [],
        };
      }
      case "create_branch": {
        const req = a.request as { projectId: string; branchName: string };
        if (options.onCreateBranch) {
          return options.onCreateBranch(req);
        }
        return {
          projectId: req.projectId,
          branchName: req.branchName,
          oid: "deadbeef1234",
          checkedOut: true,
          pushed: false,
          remote: null,
          upstream: null,
          pushResult: null,
          warnings: [],
        };
      }
      case "list_local_changes": {
        const base = options.getChanges ? options.getChanges() : changesB;
        if (options.getBranchHead) {
          const head = options.getBranchHead();
          return {
            ...base,
            branch: {
              ...base.branch,
              head,
              upstream: head ? `origin/${head}` : null,
            },
          };
        }
        return base;
      }
      case "get_file_diff": {
        const req = a.request as { path: string };
        if (options.onGetFileDiff) {
          return options.onGetFileDiff(req);
        }
        return {
          path: req.path,
          scope: "HEAD",
          patch: `@@ -1,1 +1,2 @@\n-old\n+new for ${req.path}`,
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
        };
      }
      case "commit_only": {
        const req = a.request as {
          projectId: string;
          message: string;
          paths?: string[] | null;
          autoPrefix?: boolean;
        };
        if (options.onCommitOnly) {
          return options.onCommitOnly(req);
        }
        return {
          projectId: req.projectId,
          commitHash: "1122334455667788",
          shortHash: "1122334",
          branch: options.getBranchHead ? options.getBranchHead() : "feature/PROJ-42",
          message: req.message,
          appliedPrefix: null,
          committedPaths: req.paths ?? [],
          unlockedLfsPaths: [],
          lfsUnlockWarnings: [],
        };
      }
      case "commit_and_push": {
        const req = a.request as {
          projectId: string;
          message: string;
          paths?: string[] | null;
          autoPrefix?: boolean;
        };
        if (options.onCommitAndPush) {
          return options.onCommitAndPush(req);
        }
        return {
          commit: {
            projectId: "proj-b",
            commitHash: "abc1234567890",
            shortHash: "abc1234",
            branch: "feature/PROJ-42",
            message: req.message,
            appliedPrefix: null,
            committedPaths: req.paths ?? ["src/engine.rs", "docs/notes.md"],
            unlockedLfsPaths: [],
            lfsUnlockWarnings: [],
          },
          push: {
            projectId: "proj-b",
            remote: "origin",
            branch: "feature/PROJ-42",
            pushedCommits: 1,
          },
        };
      }
      case "push_unpushed": {
        const req = a.request as {
          projectId: string;
          expectedBranch?: string | null;
          expectedCommit?: string | null;
        };
        if (options.onPushUnpushed) {
          return options.onPushUnpushed(req);
        }
        return {
          projectId: "proj-b",
          remote: "origin",
          branch: options.getBranchHead ? options.getBranchHead() : "feature/PROJ-42",
          pushedCommits: 1,
        };
      }
      case "get_tracker_transitions":
        options.onGetTransitions?.();
        return {
          projectId: "proj-b",
          taskKey: "PROJ-42",
          transitions: [
            {
              id: "tr-start",
              name: "Start Work",
              targetStatus: "In Progress",
              targetCategory: "in_progress",
              fields: [],
            },
            {
              id: "tr-review",
              name: "Send to Review",
              targetStatus: "In Review",
              targetCategory: "review",
              fields: [
                {
                  id: "reviewer",
                  label: "Reviewer",
                  type: "text",
                  required: true,
                  options: [],
                  defaultValue: null,
                },
              ],
            },
          ],
        };
      case "transition_tracker_task": {
        const req = a.request as { taskKey: string; transitionId: string };
        if (options.onTransitionTask) {
          return options.onTransitionTask(req);
        }
        return {
          taskKey: req.taskKey,
          transitionId: req.transitionId,
          success: true,
          newStatusLabel: req.transitionId === "tr-review" ? "In Review" : "In Progress",
          newStatusCategory: req.transitionId === "tr-review" ? "review" : "in_progress",
          message: null,
          fieldErrors: {},
          taskUrl: "https://jira.studio.dev/browse/PROJ-42",
        };
      }
      case "add_tracker_comment": {
        const req = a.request as { taskKey: string; text: string };
        return {
          taskKey: req.taskKey,
          commentId: "cmt-555",
          message: `Added: ${req.text}`,
        };
      }
      default:
        return null;
    }
  });
}

describe("MCP Human-in-the-Loop UI Flows", () => {
  afterEach(() => {
    cleanup();
    mockListeners.clear();
    vi.clearAllMocks();
  });

  it("prepare_create_branch switches project, pre-fills branchName, creates branch + transitions task, and resolves created", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({ resolvedPayloads: resolved });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-branch-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_CREATE_BRANCH",
          branchName: "feature/PROJ-42",
          taskKey: "PROJ-42",
          transitionToInProgress: true,
          validationPreview: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const dialog = await screen.findByTestId("create-branch-dialog");
    expect(within(dialog).getByTestId("mcp-create-branch-banner")).toBeInTheDocument();

    const customInput = await within(dialog).findByTestId("create-branch-input-custom");
    expect(customInput).toHaveValue("feature/PROJ-42");

    const transitionCheckbox = within(dialog).getByTestId(
      "create-branch-mcp-transition-checkbox",
    ) as HTMLInputElement;
    expect(transitionCheckbox.checked).toBe(true);

    const submitBtn = within(dialog).getByTestId("create-branch-submit-btn");
    await waitFor(() => expect(submitBtn).not.toBeDisabled());
    fireEvent.click(submitBtn);

    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-branch-1",
      outcome: {
        kind: "CREATE_BRANCH",
        status: "created",
        branchName: "feature/PROJ-42",
        taskTransitioned: true,
        taskTransitionError: null,
      },
    });
  });

  it("prepare_commit switches project to Changes view, pre-checks exact files, pre-fills message with tracker prefix (deduplicated), and resolves pushed / cancelled", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    const submittedCommitMessages: Array<{ message: string; autoPrefix?: boolean }> = [];
    setupTauriMocks({
      resolvedPayloads: resolved,
      onCommitAndPush: async (req) => {
        submittedCommitMessages.push({ message: req.message, autoPrefix: req.autoPrefix });
        return {
          commit: {
            projectId: "proj-b",
            commitHash: "abc1234567890",
            shortHash: "abc1234",
            branch: "feature/PROJ-42",
            message: req.message,
            appliedPrefix: null,
            committedPaths: req.paths ?? [],
            unlockedLfsPaths: [],
            lfsUnlockWarnings: [],
          },
          push: {
            projectId: "proj-b",
            remote: "origin",
            branch: "feature/PROJ-42",
            pushedCommits: 1,
          },
        };
      },
      onCommitOnly: async (req) => {
        submittedCommitMessages.push({ message: req.message, autoPrefix: req.autoPrefix });
        return {
          projectId: "proj-b",
          commitHash: "998877665544",
          shortHash: "9988776",
          branch: "feature/PROJ-42",
          message: req.message,
          appliedPrefix: null,
          committedPaths: req.paths ?? [],
          unlockedLfsPaths: [],
          lfsUnlockWarnings: [],
        };
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    // 1. Push confirm flow: prefix must be pre-filled in editable draft & submitted verbatim
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-commit-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs", "docs/notes.md"],
          message: "Update engine and notes",
          push: true,
          suggestedPrefix: "PROJ-42 #comment ",
        },
      } satisfies McpUiRequestEvent);
    });

    const banner = await screen.findByTestId("mcp-commit-banner");
    expect(banner).toBeInTheDocument();

    // Verify exact files are checked (src/engine.rs & docs/notes.md checked; src/unused.rs unchecked)
    await waitFor(() => {
      const engineRow = screen.getByTestId("change-row-src/engine.rs");
      const unusedRow = screen.getByTestId("change-row-src/unused.rs");
      const notesRow = screen.getByTestId("change-row-docs/notes.md");
      expect(within(engineRow).getByRole("checkbox")).toBeChecked();
      expect(within(notesRow).getByRole("checkbox")).toBeChecked();
      expect(within(unusedRow).getByRole("checkbox")).not.toBeChecked();
    });

    const commitPanel = screen.getByTestId("commit-panel");
    const msgBox = within(commitPanel).getByRole("textbox") as HTMLTextAreaElement;
    expect(msgBox.value).toBe("PROJ-42 #comment Update engine and notes");

    fireEvent.click(screen.getByTestId("commit-and-push-btn"));

    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(submittedCommitMessages[0]).toEqual({
      message: "PROJ-42 #comment Update engine and notes",
      autoPrefix: false,
    });
    expect(resolved[0]).toEqual({
      requestId: "req-commit-1",
      outcome: {
        kind: "COMMIT",
        status: "pushed",
        commitHash: "abc1234567890",
      },
    });

    // 2. Deduplication check: message already starting with task key must NOT be double-prefixed
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-commit-dedup",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "PROJ-42: Already prefixed fix",
          push: false,
          suggestedPrefix: "PROJ-42 #comment ",
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => {
      const dedupBox = within(screen.getByTestId("commit-panel")).getByRole(
        "textbox",
      ) as HTMLTextAreaElement;
      expect(dedupBox.value).toBe("PROJ-42: Already prefixed fix");
    });

    fireEvent.click(screen.getByTestId("commit-only-btn"));
    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(submittedCommitMessages[1]).toEqual({
      message: "PROJ-42: Already prefixed fix",
      autoPrefix: false,
    });
    expect(resolved[1]).toEqual({
      requestId: "req-commit-dedup",
      outcome: {
        kind: "COMMIT",
        status: "committed",
        commitHash: "998877665544",
      },
    });

    // 3. Cancel flow
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-commit-2",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/unused.rs"],
          message: "Cancelled draft",
          push: false,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const cancelBtn = await screen.findByTestId("mcp-commit-cancel-btn");
    fireEvent.click(cancelBtn);

    await waitFor(() => expect(resolved).toHaveLength(3));
    expect(resolved[2]).toEqual({
      requestId: "req-commit-2",
      outcome: {
        kind: "COMMIT",
        status: "cancelled",
      },
    });
  });

  it("show_diff navigates to Changes view, selects file, and resolves shown", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({ resolvedPayloads: resolved });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/unused.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-diff-1",
      outcome: {
        kind: "SHOW_DIFF",
        status: "shown",
        filePath: "src/unused.rs",
      },
    });
  });

  it("transition_task and add_task_comment open confirmation dialogs pre-filled and resolve confirm / cancel + external cancel event", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({ resolvedPayloads: resolved });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    // 1. transition_task with pre-selected transitionId & pre-filled required field
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-tr-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "TRANSITION_TASK",
          taskKey: "PROJ-42",
          transitionId: "tr-review",
          fields: {
            reviewer: { kind: "text", value: "Allex" },
          },
          reason: "Please verify reviewer before transitioning.",
        },
      } satisfies McpUiRequestEvent);
    });

    const trDialog = await screen.findByTestId("task-transition-dialog");
    expect(within(trDialog).getByTestId("mcp-transition-banner")).toBeInTheDocument();
    const reviewerInput = await within(trDialog).findByTestId("transition-field-reviewer");
    expect(reviewerInput).toHaveValue("Allex");

    fireEvent.click(within(trDialog).getByTestId("transition-submit-btn"));
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-tr-1",
      outcome: {
        kind: "TRANSITION_TASK",
        status: "transitioned",
        taskKey: "PROJ-42",
        transitionId: "tr-review",
        newStatusLabel: "In Review",
        newStatusCategory: "review",
      },
    });

    // 2. add_task_comment confirm flow
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-cmt-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "ADD_TASK_COMMENT",
          taskKey: "PROJ-42",
          text: "Implemented MCP server.",
        },
      } satisfies McpUiRequestEvent);
    });

    const cmtDialog = await screen.findByTestId("mcp-comment-dialog");
    const textarea = within(cmtDialog).getByTestId("mcp-comment-textarea") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Implemented MCP server.");

    fireEvent.click(within(cmtDialog).getByTestId("mcp-comment-submit-btn"));
    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1]).toEqual({
      requestId: "req-cmt-1",
      outcome: {
        kind: "ADD_TASK_COMMENT",
        status: "commented",
        taskKey: "PROJ-42",
        commentId: "cmt-555",
        message: "Added: Implemented MCP server.",
      },
    });

    // 3. External cancellation event dismisses stale dialog cleanly
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-cmt-stale",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "ADD_TASK_COMMENT",
          taskKey: "PROJ-42",
          text: "Will be cancelled externally",
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-comment-dialog");
    act(() => {
      emitTauriEvent("mcp-ui-cancelled-event", {
        requestId: "req-cmt-stale",
        reason: "MCP client disconnected",
      } satisfies McpUiCancelledEvent);
    });

    await waitFor(() => expect(screen.queryByTestId("mcp-comment-dialog")).not.toBeInTheDocument());
  });

  it("Classic layout handles prepare_create_branch cancel and closing Changes overlay cancels prepare_commit", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({ resolvedPayloads: resolved, layout: "classic" });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("classic-layout")).toBeInTheDocument());

    // 1. Cancel Create Branch dialog in Classic layout
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-classic-br",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_CREATE_BRANCH",
          branchName: "feature/PROJ-88",
          taskKey: "PROJ-88",
          transitionToInProgress: false,
          validationPreview: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const brDialog = await screen.findByTestId("create-branch-dialog");
    const cancelButtons = within(brDialog).getAllByRole("button", { name: /cancel/i });
    fireEvent.click(cancelButtons[0]);

    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-classic-br",
      outcome: {
        kind: "CREATE_BRANCH",
        status: "cancelled",
        branchName: "feature/PROJ-88",
      },
    });

    // 2. Closing Classic Changes overlay cancels active prepare_commit
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-classic-commit",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Classic overlay cancel test",
          push: false,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    const overlay = screen.getByTestId("classic-overlay-dialog");
    fireEvent.click(within(overlay).getByRole("button", { name: /close/i }));

    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1]).toEqual({
      requestId: "req-classic-commit",
      outcome: {
        kind: "COMMIT",
        status: "cancelled",
      },
    });
  });

  it("Settings view persists MCP confirmation policies cleanly", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    const savedSettings: AppSettings[] = [];
    setupTauriMocks({ resolvedPayloads: resolved, savedSettings });

    render(<App initialState={{ activeView: "settings" }} />);

    const transitionSelect = (await screen.findByTestId(
      "settings-mcp-transition-policy",
    )) as HTMLSelectElement;
    const commentSelect = screen.getByTestId("settings-mcp-comment-policy") as HTMLSelectElement;
    expect(transitionSelect.value).toBe("always_confirm");
    expect(commentSelect.value).toBe("always_confirm");

    fireEvent.change(transitionSelect, { target: { value: "auto_approve" } });
    await waitFor(() => expect(savedSettings.length).toBeGreaterThanOrEqual(1));
    expect(savedSettings.at(-1)?.mcp?.taskTransitionPolicy).toBe("auto_approve");
    expect(savedSettings.at(-1)?.mcp?.taskCommentPolicy).toBe("always_confirm");
  });

  it("prepare_commit preserves reviewed selection across filesystem refresh without auto-checking newly changed files", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let includeNewFile = false;
    setupTauriMocks({
      resolvedPayloads: resolved,
      getChanges: () =>
        makeLocalChanges({
          projectId: "proj-b",
          items: [
            {
              path: "src/engine.rs",
              origPath: null,
              kind: "ORDINARY",
              xy: " M",
              indexStatus: ".",
              worktreeStatus: "M",
              staged: false,
              unstaged: true,
              isUntracked: false,
              isUnmerged: false,
              isBinaryAsset: false,
              category: "SOURCE",
              isLocallyIgnored: false,
              defaultSelected: true,
              score: null,
            },
            {
              path: "src/unused.rs",
              origPath: null,
              kind: "ORDINARY",
              xy: " M",
              indexStatus: ".",
              worktreeStatus: "M",
              staged: false,
              unstaged: true,
              isUntracked: false,
              isUnmerged: false,
              isBinaryAsset: false,
              category: "SOURCE",
              isLocallyIgnored: false,
              defaultSelected: true,
              score: null,
            },
            ...(includeNewFile
              ? [
                  {
                    path: "src/background-edit.rs",
                    origPath: null,
                    kind: "ORDINARY" as const,
                    xy: " M",
                    indexStatus: ".",
                    worktreeStatus: "M",
                    staged: false,
                    unstaged: true,
                    isUntracked: false,
                    isUnmerged: false,
                    isBinaryAsset: false,
                    category: "SOURCE" as const,
                    isLocallyIgnored: false,
                    defaultSelected: true,
                    score: null,
                  },
                ]
              : []),
          ],
          totalCount: includeNewFile ? 3 : 2,
          unstagedCount: includeNewFile ? 3 : 2,
        }),
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-commit-refresh",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Reviewed single file",
          push: false,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => {
      expect(within(screen.getByTestId("change-row-src/engine.rs")).getByRole("checkbox")).toBeChecked();
      expect(within(screen.getByTestId("change-row-src/unused.rs")).getByRole("checkbox")).not.toBeChecked();
    });

    // Simulate a filesystem watcher refresh introducing a newly modified file.
    includeNewFile = true;
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "FS_CHANGED",
        online: null,
      });
    });

    const newRow = await screen.findByTestId("change-row-src/background-edit.rs");
    expect(within(newRow).getByRole("checkbox")).not.toBeChecked();
    expect(within(screen.getByTestId("change-row-src/engine.rs")).getByRole("checkbox")).toBeChecked();
    expect(within(screen.getByTestId("change-row-src/unused.rs")).getByRole("checkbox")).not.toBeChecked();
  });

  it("blocks Escape, Cancel, and Classic overlay Close while mutations are in flight", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let finishBranch!: () => void;
    let finishTransition!: () => void;
    let finishCommit!: () => void;

    setupTauriMocks({
      resolvedPayloads: resolved,
      layout: "classic",
      onCreateBranch: (req) =>
        new Promise((resolve) => {
          finishBranch = () =>
            resolve({
              projectId: req.projectId,
              branchName: req.branchName,
              oid: "deadbeef1234",
              checkedOut: true,
              pushed: false,
              remote: null,
              upstream: null,
              pushResult: null,
              warnings: [],
            });
        }),
      onTransitionTask: (req) =>
        new Promise((resolve) => {
          finishTransition = () =>
            resolve({
              taskKey: req.taskKey,
              transitionId: req.transitionId,
              success: true,
              newStatusLabel: "In Progress",
              newStatusCategory: "in_progress",
              message: null,
              fieldErrors: {},
              taskUrl: null,
            });
        }),
      onCommitAndPush: () =>
        new Promise((resolve) => {
          finishCommit = () =>
            resolve({
              commit: {
                projectId: "proj-b",
                commitHash: "ff0011223344",
                shortHash: "ff00112",
                branch: "feature/PROJ-42",
                message: "Delayed commit",
                appliedPrefix: null,
                committedPaths: ["src/engine.rs"],
                unlockedLfsPaths: [],
                lfsUnlockWarnings: [],
              },
              push: {
                projectId: "proj-b",
                remote: "origin",
                branch: "feature/PROJ-42",
                pushedCommits: 1,
              },
            });
        }),
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("classic-layout")).toBeInTheDocument());

    // 1. Delayed create_branch: Escape & Cancel buttons must be blocked while submitting
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-delay-branch",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_CREATE_BRANCH",
          branchName: "feature/PROJ-500",
          taskKey: null,
          transitionToInProgress: false,
          validationPreview: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const brDialog = await screen.findByTestId("create-branch-dialog");
    const brSubmit = within(brDialog).getByTestId("create-branch-submit-btn");
    await waitFor(() => expect(brSubmit).not.toBeDisabled());
    fireEvent.click(brSubmit);

    // Attempt Escape + Cancel while in flight
    fireEvent.keyDown(window, { key: "Escape" });
    for (const btn of within(brDialog).getAllByRole("button", { name: /cancel/i })) {
      expect(btn).toBeDisabled();
      fireEvent.click(btn);
    }
    expect(resolved).toHaveLength(0);

    act(() => finishBranch());
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0].outcome.status).toBe("created");

    // 2. Delayed transition_task: Escape & Cancel buttons must be blocked while submitting
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-delay-tr",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "TRANSITION_TASK",
          taskKey: "PROJ-42",
          transitionId: "tr-start",
          fields: {},
          reason: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const trDialog = await screen.findByTestId("task-transition-dialog");
    const trSubmit = within(trDialog).getByTestId("transition-submit-btn");
    await waitFor(() => expect(trSubmit).not.toBeDisabled());
    fireEvent.click(trSubmit);

    fireEvent.keyDown(window, { key: "Escape" });
    for (const btn of within(trDialog).getAllByRole("button", { name: /cancel/i })) {
      expect(btn).toBeDisabled();
      fireEvent.click(btn);
    }
    expect(resolved).toHaveLength(1);

    act(() => finishTransition());
    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1].outcome.status).toBe("transitioned");

    // 3. Delayed commit_and_push in Classic layout: Classic Close button, Escape, and MCP Cancel all blocked!
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-delay-commit",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Delayed commit",
          push: true,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    const pushBtn = screen.getByTestId("commit-and-push-btn");
    await waitFor(() => expect(pushBtn).not.toBeDisabled());
    fireEvent.click(pushBtn);

    const overlay = screen.getByTestId("classic-overlay-dialog");
    const closeBtn = within(overlay).getByRole("button", { name: /close/i });
    await waitFor(() => expect(closeBtn).toBeDisabled());
    expect(screen.getByTestId("mcp-commit-cancel-btn")).toBeDisabled();

    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(closeBtn);
    fireEvent.click(screen.getByTestId("mcp-commit-cancel-btn"));
    expect(resolved).toHaveLength(2);

    act(() => finishCommit());
    await waitFor(() => expect(resolved).toHaveLength(3));
    expect(resolved[2]).toEqual({
      requestId: "req-delay-commit",
      outcome: {
        kind: "COMMIT",
        status: "pushed",
        commitHash: "ff0011223344",
      },
    });
  });

  it("resolves partial commit failure with pushed on retry success or committed on dismiss (never cancelled)", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let nextCommittedHash = "deadbeef12345678";

    setupTauriMocks({
      resolvedPayloads: resolved,
      onCommitAndPush: async () => {
        throw makeAppError({
          category: "GIT_PUSH_REJECTED",
          stage: "commit_and_push.push",
          title: "Push Rejected",
          message: "Commit created locally, but remote rejected push.",
          technical: {
            command: "git push",
            exitCode: 1,
            stdoutTail: null,
            stderrTail: "non-fast-forward",
            filePath: null,
            lockingProcess: null,
            lockingProcesses: [],
            committedHash: nextCommittedHash,
            committedBranch: "feature/PROJ-42",
          },
          recoveryActions: [{ kind: "RETRY" }],
        });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    // Case A: Push fails after local commit -> user clicks Retry Push -> resolves "pushed" with commitHash!
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-partial-retry",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Commit before push rejection",
          push: true,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    const commitPushBtn = screen.getByTestId("commit-and-push-btn");
    await waitFor(() => expect(commitPushBtn).not.toBeDisabled());
    fireEvent.click(commitPushBtn);

    await screen.findByTestId("mcp-commit-partial-notice");
    expect(resolved).toHaveLength(0);

    // Click Push Unpushed to retry push
    fireEvent.click(screen.getByTestId("push-unpushed-btn"));
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-partial-retry",
      outcome: {
        kind: "COMMIT",
        status: "pushed",
        commitHash: "deadbeef12345678",
      },
    });

    // Case B: Push fails after local commit -> user clicks Finish/Cancel -> resolves "committed" with commitHash!
    nextCommittedHash = "cafebabe87654321";
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-partial-finish",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Commit left local",
          push: true,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => expect(screen.getByTestId("commit-and-push-btn")).not.toBeDisabled());
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));

    await screen.findByTestId("mcp-commit-partial-notice");
    fireEvent.click(screen.getByTestId("mcp-commit-cancel-btn"));

    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1]).toEqual({
      requestId: "req-partial-finish",
      outcome: {
        kind: "COMMIT",
        status: "committed",
        commitHash: "cafebabe87654321",
      },
    });
  });

  it("show_diff waits for async get_file_diff completion and reports load failures", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let resolveDelayedDiff!: () => void;

    setupTauriMocks({
      resolvedPayloads: resolved,
      onGetFileDiff: (req) => {
        if (req.path === "src/unused.rs") {
          return new Promise((resolve) => {
            resolveDelayedDiff = () =>
              resolve({
                path: req.path,
                scope: "HEAD",
                patch: "@@ -1,1 +1,1 @@\n-a\n+b",
                isBinary: false,
                isUntracked: false,
                truncated: false,
                diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
              });
          });
        }
        if (req.path === "src/missing.rs") {
          return Promise.reject(
            makeAppError({
              category: "IO",
              stage: "diff.inline",
              title: "Diff Failed",
              message: "File src/missing.rs could not be read.",
            }),
          );
        }
        return Promise.resolve({
          path: req.path,
          scope: "HEAD",
          patch: "@@ -1 +1 @@\n-x\n+y",
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
        });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    // 1. Delayed diff must NOT resolve until get_file_diff completes
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-async",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/unused.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(resolveDelayedDiff).toBeTypeOf("function"));
    expect(resolved).toHaveLength(0);

    act(() => resolveDelayedDiff());
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-diff-async",
      outcome: {
        kind: "SHOW_DIFF",
        status: "shown",
        filePath: "src/unused.rs",
      },
    });

    // 2. Failed diff fetch must resolve with status "failed" + error message
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-fail",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/missing.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1]).toEqual({
      requestId: "req-diff-fail",
      outcome: {
        kind: "SHOW_DIFF",
        status: "failed",
        filePath: "src/missing.rs",
        error: "File src/missing.rs could not be read.",
      },
    });
  });

  it("TaskTransitionDialog rejects stale MCP transitionId without preselecting an unrelated transition", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({ resolvedPayloads: resolved });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-tr-stale",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "TRANSITION_TASK",
          taskKey: "PROJ-42",
          transitionId: "stale-id-999",
          fields: {
            reviewer: { kind: "text", value: "ShouldNotAutoFillUnrelatedTransition" },
          },
          reason: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const trDialog = await screen.findByTestId("task-transition-dialog");
    const unavailableAlert = await within(trDialog).findByTestId("transition-unavailable-error");
    expect(unavailableAlert).toHaveTextContent("stale-id-999");

    // Neither available transition may be preselected, and Submit must stay disabled.
    expect(within(trDialog).getByTestId("transition-option-tr-start")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(trDialog).getByTestId("transition-option-tr-review")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(trDialog).getByTestId("transition-submit-btn")).toBeDisabled();

    // Selecting an explicit replacement clears the warning and does NOT blindly copy stale MCP fields.
    fireEvent.click(within(trDialog).getByTestId("transition-option-tr-review"));
    expect(within(trDialog).queryByTestId("transition-unavailable-error")).not.toBeInTheDocument();
    const reviewerInput = within(trDialog).getByTestId("transition-field-reviewer") as HTMLInputElement;
    expect(reviewerInput.value).toBe("");
    expect(within(trDialog).getByTestId("transition-submit-btn")).not.toBeDisabled();
  });

  it("branch switch before push retry does not falsely resolve original MCP commit as pushed", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let currentBranch = "feature/PROJ-42";
    const pushCalls: Array<{ expectedBranch?: string | null; expectedCommit?: string | null }> = [];

    setupTauriMocks({
      resolvedPayloads: resolved,
      getBranchHead: () => currentBranch,
      onCommitAndPush: async () => {
        throw makeAppError({
          category: "GIT_PUSH_REJECTED",
          stage: "commit_and_push.push",
          title: "Push Rejected",
          message: "Commit created locally on feature/PROJ-42, but push failed.",
          technical: {
            command: "git push",
            exitCode: 1,
            stdoutTail: null,
            stderrTail: "non-fast-forward",
            filePath: null,
            lockingProcess: null,
            lockingProcesses: [],
            committedHash: "deadbeef12345678",
            committedBranch: "feature/PROJ-42",
          },
          recoveryActions: [{ kind: "RETRY" }],
        });
      },
      onPushUnpushed: async (req) => {
        pushCalls.push({
          expectedBranch: req.expectedBranch ?? null,
          expectedCommit: req.expectedCommit ?? null,
        });
        return {
          projectId: req.projectId,
          remote: "origin",
          branch: currentBranch,
          pushedCommits: 1,
        };
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-branch-guard",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Commit on feature/PROJ-42",
          push: true,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => expect(screen.getByTestId("commit-and-push-btn")).not.toBeDisabled());
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));
    await screen.findByTestId("mcp-commit-partial-notice");

    // Simulate user switching branches to "main" before clicking Push Unpushed.
    currentBranch = "main";
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "MUTATION_FINISHED",
        online: true,
      });
    });
    await waitFor(() =>
      expect(within(screen.getByTestId("changes-view")).getByText("main")).toBeInTheDocument(),
    );

    fireEvent.click(screen.getByTestId("push-unpushed-btn"));
    await waitFor(() => expect(pushCalls).toHaveLength(1));
    // Pushing "main" must NOT pass feature/PROJ-42 guard and MUST NOT resolve the original MCP commit!
    expect(pushCalls[0]).toEqual({ expectedBranch: null, expectedCommit: null });
    expect(resolved).toHaveLength(0);

    // Switch back to feature/PROJ-42 and push -> passes exact expectedBranch & expectedCommit and resolves!
    currentBranch = "feature/PROJ-42";
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "MUTATION_FINISHED",
        online: true,
      });
    });
    await waitFor(() =>
      expect(
        within(screen.getByTestId("changes-view")).getByText("feature/PROJ-42"),
      ).toBeInTheDocument(),
    );

    fireEvent.click(screen.getByTestId("push-unpushed-btn"));
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(pushCalls[1]).toEqual({
      expectedBranch: "feature/PROJ-42",
      expectedCommit: "deadbeef12345678",
    });
    expect(resolved[0]).toEqual({
      requestId: "req-branch-guard",
      outcome: {
        kind: "COMMIT",
        status: "pushed",
        commitHash: "deadbeef12345678",
      },
    });
  });

  it("background tracker refreshes and newly queued MCP requests do not re-enable Cancel during delayed mutations", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let finishBranch!: () => void;
    let finishTransition!: () => void;
    let taskRefreshVersion = 1;
    let transitionLoadCount = 0;

    setupTauriMocks({
      resolvedPayloads: resolved,
      getTasks: () => [
        {
          key: "PROJ-42",
          title: `Implement MCP server v${taskRefreshVersion}`,
          taskType: "Story",
          branchHint: "feature/PROJ-42",
          statusLabel: "To Do",
          statusCategory: "todo",
          priority: "High",
          url: "https://jira.studio.dev/browse/PROJ-42",
        },
      ],
      onCreateBranch: (req) =>
        new Promise((resolve) => {
          finishBranch = () =>
            resolve({
              projectId: req.projectId,
              branchName: req.branchName,
              oid: "deadbeef1234",
              checkedOut: true,
              pushed: false,
              remote: null,
              upstream: null,
              pushResult: null,
              warnings: [],
            });
        }),
      onGetTransitions: () => {
        transitionLoadCount += 1;
      },
      onTransitionTask: (req) =>
        new Promise((resolve) => {
          finishTransition = () =>
            resolve({
              taskKey: req.taskKey,
              transitionId: req.transitionId,
              success: true,
              newStatusLabel: "In Review",
              newStatusCategory: "review",
              message: null,
              fieldErrors: {},
              taskUrl: null,
            });
        }),
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    // 1. Delayed create_branch with linked taskKey + background tracker refresh + queued 2nd request
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-bg-branch",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_CREATE_BRANCH",
          branchName: "feature/PROJ-42",
          taskKey: "PROJ-42",
          transitionToInProgress: false,
          validationPreview: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const brDialog = await screen.findByTestId("create-branch-dialog");
    const brSubmit = within(brDialog).getByTestId("create-branch-submit-btn");
    await waitFor(() => expect(brSubmit).not.toBeDisabled());
    fireEvent.click(brSubmit);

    // Trigger a background project/tracker update AND enqueue a second MCP request while submitting!
    taskRefreshVersion = 2;
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "REMOTE_UPDATED",
        online: true,
      });
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-bg-transition",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "TRANSITION_TASK",
          taskKey: "PROJ-42",
          transitionId: "tr-review",
          fields: {
            reviewer: { kind: "text", value: "Allex" },
          },
          reason: null,
        },
      } satisfies McpUiRequestEvent);
    });

    // Cancel & Escape MUST remain blocked during submission!
    for (const btn of within(brDialog).getAllByRole("button", { name: /cancel/i })) {
      expect(btn).toBeDisabled();
      fireEvent.click(btn);
    }
    fireEvent.keyDown(window, { key: "Escape" });
    expect(resolved).toHaveLength(0);

    act(() => finishBranch());
    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-bg-branch",
      outcome: {
        kind: "CREATE_BRANCH",
        status: "created",
        branchName: "feature/PROJ-42",
        taskTransitioned: null,
        taskTransitionError: null,
      },
    });

    // 2. Now the queued transition_task with non-empty fields opens -> start delayed submit
    const trDialog = await screen.findByTestId("task-transition-dialog");
    await within(trDialog).findByTestId("transition-field-reviewer");
    const loadsBeforeSubmit = transitionLoadCount;
    fireEvent.click(within(trDialog).getByTestId("transition-submit-btn"));

    // Trigger another background refresh + enqueue a 3rd request while transition is in flight!
    taskRefreshVersion = 3;
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "REMOTE_UPDATED",
        online: true,
      });
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-bg-comment",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "ADD_TASK_COMMENT",
          taskKey: "PROJ-42",
          text: "Follow-up comment",
        },
      } satisfies McpUiRequestEvent);
    });

    expect(transitionLoadCount).toBe(loadsBeforeSubmit);
    for (const btn of within(trDialog).getAllByRole("button", { name: /cancel/i })) {
      expect(btn).toBeDisabled();
      fireEvent.click(btn);
    }
    fireEvent.keyDown(window, { key: "Escape" });
    expect(resolved).toHaveLength(1);

    act(() => finishTransition());
    await waitFor(() => expect(resolved).toHaveLength(2));
    expect(resolved[1].outcome.status).toBe("transitioned");
  });

  it("finishing first queued commit with delayed resolve IPC does not erase the next same-project commit draft", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let releaseFirstResolve!: () => void;

    setupTauriMocks({
      resolvedPayloads: resolved,
      onResolveMcpUiRequest: (req) => {
        if (req.requestId === "req-q-commit-1") {
          return new Promise((resolve) => {
            releaseFirstResolve = () => resolve({ requestId: req.requestId, resolved: true });
          });
        }
        return Promise.resolve({ requestId: req.requestId, resolved: true });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-q-commit-1",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "First queued commit",
          push: false,
          suggestedPrefix: "PROJ-42 #comment ",
        },
      } satisfies McpUiRequestEvent);
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-q-commit-2",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/unused.rs"],
          message: "Second queued commit",
          push: false,
          suggestedPrefix: "PROJ-42 #comment ",
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => {
      const box = within(screen.getByTestId("commit-panel")).getByRole(
        "textbox",
      ) as HTMLTextAreaElement;
      expect(box.value).toBe("PROJ-42 #comment First queued commit");
    });

    fireEvent.click(screen.getByTestId("commit-only-btn"));
    await waitFor(() => expect(releaseFirstResolve).toBeTypeOf("function"));

    // Release the delayed resolve IPC for the first commit.
    act(() => releaseFirstResolve());
    await waitFor(() => expect(resolved).toHaveLength(1));

    // The second queued commit's pre-filled message & exact selection MUST stay intact!
    await waitFor(() => {
      const box = within(screen.getByTestId("commit-panel")).getByRole(
        "textbox",
      ) as HTMLTextAreaElement;
      expect(box.value).toBe("PROJ-42 #comment Second queued commit");
      expect(within(screen.getByTestId("change-row-src/unused.rs")).getByRole("checkbox")).toBeChecked();
      expect(within(screen.getByTestId("change-row-src/engine.rs")).getByRole("checkbox")).not.toBeChecked();
    });
  });

  it("cancels an in-flight inline show_diff when user selects another file or closes Classic overlay", async () => {
    // Part A: Selecting another file during delayed get_file_diff in Modern layout
    const resolvedModern: ResolveMcpUiRequest[] = [];
    let resolveDelayedUnused!: () => void;

    setupTauriMocks({
      resolvedPayloads: resolvedModern,
      layout: "modern",
      onGetFileDiff: (req) => {
        if (req.path === "src/unused.rs") {
          return new Promise((resolve) => {
            resolveDelayedUnused = () =>
              resolve({
                path: req.path,
                scope: "HEAD",
                patch: "@@ -1 +1 @@\n-a\n+b",
                isBinary: false,
                isUntracked: false,
                truncated: false,
                diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
              });
          });
        }
        return Promise.resolve({
          path: req.path,
          scope: "HEAD",
          patch: "@@ -1 +1 @@\n-x\n+y",
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
        });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-switch",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/unused.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(resolveDelayedUnused).toBeTypeOf("function"));
    expect(resolvedModern).toHaveLength(0);

    // Click another file while src/unused.rs diff is still loading -> cancels req-diff-switch!
    const engineRow = screen.getByTestId("change-row-src/engine.rs");
    fireEvent.click(within(engineRow).getByText("src/engine.rs"));

    await waitFor(() => expect(resolvedModern).toHaveLength(1));
    expect(resolvedModern[0]).toEqual({
      requestId: "req-diff-switch",
      outcome: {
        kind: "SHOW_DIFF",
        status: "cancelled",
        filePath: "src/unused.rs",
      },
    });

    // Settling the stale fetch afterwards must NOT emit a duplicate resolution.
    act(() => resolveDelayedUnused());
    await new Promise((r) => setTimeout(r, 20));
    expect(resolvedModern).toHaveLength(1);

    cleanup();
    mockListeners.clear();
    vi.clearAllMocks();

    // Part B: Closing Classic overlay while get_file_diff is still loading cancels show_diff!
    const resolvedClassic: ResolveMcpUiRequest[] = [];
    let classicFetchStarted = false;
    setupTauriMocks({
      resolvedPayloads: resolvedClassic,
      layout: "classic",
      onGetFileDiff: (req) => {
        if (req.path === "src/unused.rs") {
          classicFetchStarted = true;
          return new Promise(() => {
            // Stays pending until overlay is closed
          });
        }
        return Promise.resolve({
          path: req.path,
          scope: "HEAD",
          patch: "@@ -1 +1 @@\n-x\n+y",
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
        });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("classic-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-classic-close",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/unused.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(classicFetchStarted).toBe(true));
    const overlay = screen.getByTestId("classic-overlay-dialog");
    fireEvent.click(within(overlay).getByRole("button", { name: /close/i }));

    await waitFor(() => expect(resolvedClassic).toHaveLength(1));
    expect(resolvedClassic[0]).toEqual({
      requestId: "req-diff-classic-close",
      outcome: {
        kind: "SHOW_DIFF",
        status: "cancelled",
        filePath: "src/unused.rs",
      },
    });
  });

  it("error-banner Retry preserves branch and commit guard after a failed guarded Push Unpushed and branch switch", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let currentBranch = "feature/PROJ-42";
    const pushCalls: Array<{ expectedBranch?: string | null; expectedCommit?: string | null }> = [];

    setupTauriMocks({
      resolvedPayloads: resolved,
      getBranchHead: () => currentBranch,
      onCommitAndPush: async () => {
        throw makeAppError({
          category: "GIT_PUSH_REJECTED",
          stage: "commit_and_push.push",
          title: "Push Rejected",
          message: "Commit created locally on feature/PROJ-42, but push failed.",
          technical: {
            command: "git push",
            exitCode: 1,
            stdoutTail: null,
            stderrTail: "non-fast-forward",
            filePath: null,
            lockingProcess: null,
            lockingProcesses: [],
            committedHash: "deadbeef12345678",
            committedBranch: "feature/PROJ-42",
          },
          recoveryActions: [{ kind: "RETRY" }],
        });
      },
      onPushUnpushed: async (req) => {
        pushCalls.push({
          expectedBranch: req.expectedBranch ?? null,
          expectedCommit: req.expectedCommit ?? null,
        });
        if (pushCalls.length === 1) {
          // First guarded push attempt fails transiently with a Retry action.
          throw makeAppError({
            category: "NETWORK",
            stage: "push.send",
            title: "Temporary Network Error",
            message: "Network timeout during push.",
            recoveryActions: [{ kind: "RETRY" }],
          });
        }
        // Second attempt happens after branch switch; backend enforces expectedBranch guard.
        if (req.expectedBranch && req.expectedBranch !== currentBranch) {
          throw makeAppError({
            category: "INVALID_INPUT",
            stage: "push.guard",
            title: "Branch Changed",
            message: `Expected branch ${req.expectedBranch}, but HEAD is on ${currentBranch}.`,
            recoveryActions: [],
          });
        }
        return {
          projectId: req.projectId,
          remote: "origin",
          branch: currentBranch,
          pushedCommits: 1,
        };
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-guarded-retry",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "PREPARE_COMMIT",
          files: ["src/engine.rs"],
          message: "Commit requiring guarded retry",
          push: true,
          suggestedPrefix: null,
        },
      } satisfies McpUiRequestEvent);
    });

    await screen.findByTestId("mcp-commit-banner");
    await waitFor(() => expect(screen.getByTestId("commit-and-push-btn")).not.toBeDisabled());
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));
    await screen.findByTestId("mcp-commit-partial-notice");

    // 1. Click Push Unpushed button -> derives guard, fails transiently with "Temporary Network Error".
    fireEvent.click(screen.getByTestId("push-unpushed-btn"));
    await waitFor(() => expect(pushCalls).toHaveLength(1));
    expect(pushCalls[0]).toEqual({
      expectedBranch: "feature/PROJ-42",
      expectedCommit: "deadbeef12345678",
    });

    // 2. User switches branches to "main" before clicking Retry on the error banner!
    currentBranch = "main";
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "MUTATION_FINISHED",
        online: true,
      });
    });
    await waitFor(() =>
      expect(within(screen.getByTestId("changes-view")).getByText("main")).toBeInTheDocument(),
    );

    // Click Retry inside the Temporary Network Error card (the newest banner).
    const retryButtons = await screen.findAllByRole("button", { name: /^retry$/i });
    fireEvent.click(retryButtons[0]);

    await waitFor(() => expect(pushCalls).toHaveLength(2));
    // Retry MUST still carry the original feature/PROJ-42 + deadbeef12345678 guard!
    expect(pushCalls[1]).toEqual({
      expectedBranch: "feature/PROJ-42",
      expectedCommit: "deadbeef12345678",
    });
    expect(resolved).toHaveLength(0);
  });

  it("cancels pending inline show_diff when a background refresh removes the requested file from Changes", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    let includeUnused = true;
    let resolveStaleDiff!: () => void;

    setupTauriMocks({
      resolvedPayloads: resolved,
      getChanges: () =>
        makeLocalChanges({
          projectId: "proj-b",
          items: [
            {
              path: "src/engine.rs",
              origPath: null,
              kind: "ORDINARY",
              xy: " M",
              indexStatus: ".",
              worktreeStatus: "M",
              staged: false,
              unstaged: true,
              isUntracked: false,
              isUnmerged: false,
              isBinaryAsset: false,
              category: "SOURCE",
              isLocallyIgnored: false,
              defaultSelected: true,
              score: null,
            },
            ...(includeUnused
              ? [
                  {
                    path: "src/unused.rs",
                    origPath: null,
                    kind: "ORDINARY" as const,
                    xy: " M",
                    indexStatus: ".",
                    worktreeStatus: "M",
                    staged: false,
                    unstaged: true,
                    isUntracked: false,
                    isUnmerged: false,
                    isBinaryAsset: false,
                    category: "SOURCE" as const,
                    isLocallyIgnored: false,
                    defaultSelected: true,
                    score: null,
                  },
                ]
              : []),
          ],
          totalCount: includeUnused ? 2 : 1,
          unstagedCount: includeUnused ? 2 : 1,
        }),
      onGetFileDiff: (req) => {
        if (req.path === "src/unused.rs") {
          return new Promise((resolve) => {
            resolveStaleDiff = () =>
              resolve({
                path: req.path,
                scope: "HEAD",
                patch: "@@ -1 +1 @@\n-a\n+b",
                isBinary: false,
                isUntracked: false,
                truncated: false,
                diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
              });
          });
        }
        return Promise.resolve({
          path: req.path,
          scope: "HEAD",
          patch: "@@ -1 +1 @@\n-x\n+y",
          isBinary: false,
          isUntracked: false,
          truncated: false,
          diffTool: { kind: "INTERNAL_TEXT", command: null, label: "Inline Diff" },
        });
      },
    });

    render(<App />);
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());

    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-diff-reverted",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "SHOW_DIFF",
          filePath: "src/unused.rs",
        },
      } satisfies McpUiRequestEvent);
    });

    await waitFor(() => expect(resolveStaleDiff).toBeTypeOf("function"));
    expect(resolved).toHaveLength(0);

    // Simulate external revert removing src/unused.rs during the delayed diff fetch.
    includeUnused = false;
    act(() => {
      emitTauriEvent("project-update-event", {
        projectId: "proj-b",
        kind: "FS_CHANGED",
        online: null,
      });
    });

    await waitFor(() => expect(resolved).toHaveLength(1));
    expect(resolved[0]).toEqual({
      requestId: "req-diff-reverted",
      outcome: {
        kind: "SHOW_DIFF",
        status: "cancelled",
        filePath: "src/unused.rs",
      },
    });

    // Settling the stale fetch afterwards must not emit a duplicate resolution.
    act(() => resolveStaleDiff());
    await new Promise((r) => setTimeout(r, 20));
    expect(resolved).toHaveLength(1);
  });

  it("cross-project MCP transition_task displays metadata strictly from the requested project when both share a task key", async () => {
    const resolved: ResolveMcpUiRequest[] = [];
    setupTauriMocks({
      resolvedPayloads: resolved,
      getTasks: (projectId) =>
        projectId === "proj-a"
          ? [
              {
                key: "PROJ-42",
                title: "ProjectA Wrong Title",
                taskType: "Bug",
                branchHint: "bugfix/PROJ-42",
                statusLabel: "BlockedOnA",
                statusCategory: "blocked",
                priority: "Low",
                url: "https://tracker-a.dev/browse/PROJ-42",
              },
            ]
          : [
              {
                key: "PROJ-42",
                title: "ProjectB Actual Title",
                taskType: "Story",
                branchHint: "feature/PROJ-42",
                statusLabel: "ReadyOnB",
                statusCategory: "todo",
                priority: "High",
                url: "https://tracker-b.dev/browse/PROJ-42",
              },
            ],
    });

    render(<App />);
    // Wait until proj-a is active and its PROJ-42 task is loaded into the sidebar.
    await waitFor(() => expect(screen.getByTestId("modern-layout")).toBeInTheDocument());
    await waitFor(() =>
      expect(within(screen.getByTestId("sidebar-my-tasks-slot")).getByText("BlockedOnA")).toBeInTheDocument(),
    );

    // Emit a cross-project TRANSITION_TASK request for proj-b using the same taskKey "PROJ-42".
    act(() => {
      emitTauriEvent("mcp-ui-request-event", {
        requestId: "req-cross-proj-tr",
        projectId: "proj-b",
        createdAt: new Date().toISOString(),
        payload: {
          kind: "TRANSITION_TASK",
          taskKey: "PROJ-42",
          transitionId: "tr-review",
          fields: {
            reviewer: { kind: "text", value: "Allex" },
          },
          reason: null,
        },
      } satisfies McpUiRequestEvent);
    });

    const trDialog = await screen.findByTestId("task-transition-dialog");
    // Must NEVER display proj-a's title or status!
    expect(within(trDialog).queryByText("ProjectA Wrong Title")).not.toBeInTheDocument();
    expect(within(trDialog).queryByText("BlockedOnA")).not.toBeInTheDocument();

    // Once proj-b's tasks load, MUST display proj-b's exact title and status!
    await waitFor(() => {
      expect(within(trDialog).getByText("ProjectB Actual Title")).toBeInTheDocument();
      expect(within(trDialog).getByText("ReadyOnB")).toBeInTheDocument();
    });
    expect(within(trDialog).queryByText("ProjectA Wrong Title")).not.toBeInTheDocument();
    expect(within(trDialog).queryByText("BlockedOnA")).not.toBeInTheDocument();
  });
});
