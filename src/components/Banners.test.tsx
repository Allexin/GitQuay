import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { ProjectUpdateEvent } from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeExternalGitState,
  makeProject,
  makeTransactionRecoveryState,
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

describe("Structured Error Banner and Recovery / External Git State Banners", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("executes real recovery actions: Trust Repository, Open SSH Key Manager, and Focus Editor false/error outcomes", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "focus_editor_window") return false;
      if (cmd === "trust_repository") return ["E:/Projects/StarlightGame"];
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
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
              publicKeyText: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest allex@studio.dev",
              comment: "allex@studio.dev",
              hasPublicKey: true,
            },
          ],
          hostConfiguredInSshConfig: true,
          configuredIdentityFile: "C:/Users/Allex/.ssh/id_ed25519",
        };
      }
      return null;
    });

    const lockError = makeAppError({
      category: "EDITOR_RUNNING",
      stage: "pull.preflight",
      title: "Unreal Editor Is Running",
      message: "Close Unreal Editor before updating assets.",
      technical: {
        command: "git merge origin/feature/PROJ-42",
        exitCode: 1,
        stdoutTail: null,
        stderrTail: "Permission denied on Content/Map.umap",
        filePath: "Content/Map.umap",
        lockingProcess: "UnrealEditor.exe (PID 14220)",
        lockingProcesses: [
          {
            pid: 14220,
            name: "UnrealEditor.exe",
            appType: "MAIN_WINDOW",
            serviceShortName: null,
          },
        ],
      },
      recoveryActions: [
        { kind: "FOCUS_EDITOR", pid: 14220, processName: "UnrealEditor.exe" },
        { kind: "TRUST_REPOSITORY", repoPath: "E:/Projects/StarlightGame" },
        { kind: "OPEN_SSH_KEY_MANAGER" },
      ],
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          errors: [
            {
              id: "err-lock",
              error: lockError,
              isFallback: false,
              projectId: "proj-unreal",
              createdAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toBeInTheDocument();
    });

    // Expand technical details
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.errorTechnicalShow }));
    expect(screen.getByTestId("structured-error-technical")).toHaveTextContent(
      "UnrealEditor.exe (PID 14220, MAIN_WINDOW)",
    );

    // 1. Focus Editor returning `false` surfaces clear structured platform feedback!
    fireEvent.click(screen.getByRole("button", { name: /Focus Editor/i }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("focus_editor_window", { pid: 14220 });
      expect(screen.getByText(MESSAGES.en.focusEditorNotFoundTitle)).toBeInTheDocument();
    });

    // 2. Open SSH Key Manager opens Settings with SSH Key Manager focused and loads keys
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryOpenSshKeyManager }));
    await waitFor(() => {
      expect(screen.getByTestId("settings-ssh-key-manager")).toHaveAttribute("data-focused", "true");
      expect(invoke).toHaveBeenCalledWith("list_ssh_keys", { host: null });
      expect(screen.getAllByText(/id_ed25519/).length).toBeGreaterThan(0);
    });

    // 3. Trust Repository invokes trust_repository with per-invocation safe.directory path and refreshes
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryTrustRepo }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("trust_repository", {
        repoPath: "E:/Projects/StarlightGame",
      });
      expect(invoke).toHaveBeenCalledWith("get_project_dashboard", { projectId: "proj-unreal" });
    });
  });

  it("hides unsafe Mark Resolved action in MERGING_REMOTE / APPLYING_LOCAL even with zero unmerged files, and exposes it only in clean READY_TO_REVIEW", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    // Crash in MERGING_REMOTE after worktree cleanup (0 unmerged files!)
    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            recovery: makeTransactionRecoveryState([], {
              interruptedState: "MERGING_REMOTE",
              canRollback: true,
              canResume: false,
              canMarkResolved: false,
            }),
          }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("recovery-required-banner")).toBeInTheDocument();
    });

    expect(
      screen.getByRole("button", { name: MESSAGES.en.recoveryTxRollback }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: MESSAGES.en.recoveryTxMarkResolved }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: MESSAGES.en.recoveryTxResume }),
    ).not.toBeInTheDocument();

    cleanup();

    // Clean READY_TO_REVIEW safely offers Rollback, Resume, and Mark Resolved
    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            recovery: makeTransactionRecoveryState([], {
              interruptedState: "READY_TO_REVIEW",
              canRollback: true,
              canResume: true,
              canMarkResolved: true,
            }),
          }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("recovery-required-banner")).toBeInTheDocument();
    });
    expect(
      screen.getByRole("button", { name: MESSAGES.en.recoveryTxRollback }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: MESSAGES.en.recoveryTxResume }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: MESSAGES.en.recoveryTxMarkResolved }),
    ).toBeInTheDocument();
  });

  it("scopes global error recovery actions (Update / Rollback) to the originating project even after switching projects", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const projA = makeProject({ id: "proj-a", name: "ProjectA" });
    const projB = makeProject({ id: "proj-b", name: "ProjectB", adapterId: "generic" });
    const dashA = makeDashboard({ projectId: "proj-a", projectName: "ProjectA" });
    const dashB = makeDashboard({ projectId: "proj-b", projectName: "ProjectB" });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return pid === "proj-a" ? dashA : dashB;
      }
      if (cmd === "list_branch_tree") return makeBranchTree((args as { projectId: string }).projectId);
      if (cmd === "cancel_transaction") return {};
      if (cmd === "pull_from_server") {
        return {
          projectId: "proj-a",
          upToDate: true,
          targetRef: "origin/main",
          targetCommit: "95cc367",
          finalized: true,
          step: null,
          finalizedResult: null,
        };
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
          errors: [
            {
              id: "err-proj-a",
              error: makeAppError({
                recoveryActions: [
                  { kind: "ROLLBACK_TRANSACTION" },
                  { kind: "UPDATE_FROM_SERVER" },
                ],
              }),
              isFallback: false,
              projectId: "proj-a",
              transactionId: "tx-proj-a-1",
              createdAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toBeInTheDocument();
    });

    // Switch active project to Project B!
    fireEvent.click(screen.getByRole("button", { name: /ProjectB/i }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "ProjectB" })).toBeInTheDocument();
    });

    // Click Rollback Safely on Project A's error banner -> MUST target proj-a & tx-proj-a-1, NOT proj-b!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRollbackTransaction }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_transaction", {
        request: {
          projectId: "proj-a",
          transactionId: "tx-proj-a-1",
        },
      });
    });
  });

  it("surfaces External Git State banner with project-scoped one-click Abort action", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const cleanDashboard = makeDashboard({ recovery: { kind: "CLEAN" } });
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "abort_external_git_state") return { kind: "MERGE", markerPath: ".git/MERGE_HEAD" };
      if (cmd === "get_project_dashboard") return cleanDashboard;
      if (cmd === "list_branch_tree") return makeBranchTree();
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            recovery: makeExternalGitState("MERGE"),
          }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("external-git-state-banner")).toBeInTheDocument();
    });

    expect(screen.getByText(MESSAGES.en.recoveryExtTitle)).toBeInTheDocument();
    expect(screen.getByText(/MERGE_HEAD/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Abort External Merge" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("abort_external_git_state", {
        projectId: "proj-unreal",
      });
    });
  });

  it("never rolls back a newer transaction when an old error lacks transactionId or carries a stale transactionId", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    const proj = makeProject({ id: "proj-a", name: "ProjectA" });
    const dashWithNewTx = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      recovery: makeTransactionRecoveryState(["Content/Hero.uasset"], {
        interruptedState: "MERGE_CONFLICTS",
        canRollback: true,
        canResume: true,
        canMarkResolved: false,
      }),
    });

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [proj] };
      if (cmd === "get_project_dashboard") return dashWithNewTx;
      if (cmd === "list_branch_tree") return makeBranchTree("proj-a");
      if (cmd === "cancel_transaction") return {};
      return null;
    });

    // Case 1: Old error without transactionId MUST NOT invoke cancel_transaction
    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-a",
          activeView: "settings",
          dashboard: dashWithNewTx,
          errors: [
            {
              id: "err-no-tx-id",
              error: makeAppError({
                title: "Stale Failure",
                recoveryActions: [{ kind: "ROLLBACK_TRANSACTION" }],
              }),
              isFallback: false,
              projectId: "proj-a",
              transactionId: null,
              createdAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRollbackTransaction }));

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.recoveryRollbackStaleTitle)).toBeInTheDocument();
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });
    expect(invoke).not.toHaveBeenCalledWith("cancel_transaction", expect.anything());

    cleanup();
    vi.clearAllMocks();

    // Case 2: Old error bound to tx-old-1 MUST pass tx-old-1, never active tx-new-2
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [proj] };
      if (cmd === "get_project_dashboard") return dashWithNewTx;
      if (cmd === "list_branch_tree") return makeBranchTree("proj-a");
      if (cmd === "cancel_transaction") return {};
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-a",
          dashboard: dashWithNewTx,
          errors: [
            {
              id: "err-old-tx",
              error: makeAppError({
                title: "Old TX Error",
                recoveryActions: [{ kind: "ROLLBACK_TRANSACTION" }],
              }),
              isFallback: false,
              projectId: "proj-a",
              transactionId: "tx-old-1",
              createdAt: "2026-12-08T12:00:00Z",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRollbackTransaction }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_transaction", {
        request: {
          projectId: "proj-a",
          transactionId: "tx-old-1",
        },
      });
    });
  });

  it("localizes Recovery Required badge, transaction operation, and interrupted state in Russian", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(
      <App
        initialLocale="ru"
        initialState={{
          settings: { uiLayout: "modern", language: "ru" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            recovery: makeTransactionRecoveryState(["Content/Hero.uasset"], {
              interruptedState: "MERGE_CONFLICTS",
              canRollback: true,
              canResume: true,
              canMarkResolved: false,
            }),
          }),
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("recovery-required-banner")).toBeInTheDocument();
    });

    const banner = screen.getByTestId("recovery-required-banner");
    expect(banner).toHaveTextContent(MESSAGES.ru.recoveryBadgeRequired);
    expect(banner).toHaveTextContent(MESSAGES.ru.txOpPull);
    expect(banner).toHaveTextContent(MESSAGES.ru.txStateMergeConflicts);
    expect(banner).not.toHaveTextContent("RECOVERY_REQUIRED");
    expect(banner).not.toHaveTextContent("MERGE_CONFLICTS");
  });

  it("keeps an unscoped error arriving via pushError unscoped even after the cached dashboard advances to a newer transaction", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    let updateHandler: ((event: { payload: ProjectUpdateEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        updateHandler = cb as unknown as (event: { payload: ProjectUpdateEvent }) => void;
      }
      return () => {};
    });

    const proj = makeProject({ id: "proj-a", name: "ProjectA" });
    const initialDash = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      recovery: { kind: "CLEAN" },
      activeTransaction: null,
      lfsLocksEnabled: false,
    });
    const newerRecovery = makeTransactionRecoveryState(["Content/Hero.uasset"], {
      interruptedState: "MERGE_CONFLICTS",
      canRollback: true,
      canResume: true,
      canMarkResolved: false,
    });
    const newerJournal =
      newerRecovery.kind === "TRANSACTION_RECOVERY_REQUIRED" ? newerRecovery.journal : null;
    const advancedDash = makeDashboard({
      projectId: "proj-a",
      projectName: "ProjectA",
      recovery: newerRecovery,
      activeTransaction: newerJournal,
      lfsLocksEnabled: false,
    });

    let rejectEarlyPull: ((err: unknown) => void) | null = null;

    vi.mocked(invoke).mockImplementation((cmd) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [proj] });
      if (cmd === "get_project_dashboard") return Promise.resolve(advancedDash);
      if (cmd === "list_branch_tree") return Promise.resolve(makeBranchTree("proj-a"));
      if (cmd === "pull_from_server") {
        return new Promise((_resolve, reject) => {
          rejectEarlyPull = reject;
        });
      }
      if (cmd === "cancel_transaction") return Promise.resolve({});
      return Promise.resolve(null);
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [proj],
          activeProjectId: "proj-a",
          dashboard: initialDash,
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
      expect(updateHandler).not.toBeNull();
    });

    // 1. Start an earlier operation (Update from Server) while no transaction is active.
    fireEvent.click(screen.getByRole("button", { name: /Update from Server/i }));
    await waitFor(() => {
      expect(rejectEarlyPull).not.toBeNull();
    });

    // 2. While the earlier operation is still in flight, the cached dashboard advances to a NEW transaction!
    act(() => {
      updateHandler?.({
        payload: {
          projectId: "proj-a",
          kind: "FS_CHANGED",
          online: true,
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("recovery-required-banner")).toBeInTheDocument();
      expect(screen.getByTestId("recovery-required-banner")).toHaveTextContent(
        newerJournal!.id,
      );
    });

    // 3. Now the earlier operation fails with a ROLLBACK_TRANSACTION error flowing through pushError!
    act(() => {
      rejectEarlyPull?.(
        makeAppError({
          category: "TRANSACTION_FAILED",
          stage: "pull.execute",
          title: "Earlier Pull Failed",
          message: "Earlier operation failed without a bound transaction ID.",
          recoveryActions: [{ kind: "ROLLBACK_TRANSACTION" }],
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByText("Earlier Pull Failed")).toBeInTheDocument();
    });

    // 4. Clicking Rollback Safely on the error banner MUST NOT bind or cancel the newer active transaction!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRollbackTransaction }));

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.recoveryRollbackStaleTitle)).toBeInTheDocument();
    });
    expect(invoke).not.toHaveBeenCalledWith("cancel_transaction", expect.anything());
  });
});
