import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { RecoveryState, TransactionStatusResponse } from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeFileDiff,
  makeProject,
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

describe("ConflictReviewView", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("displays Phase 1/2 indicator, categorized change tree, Keep Local / Use Server / 3-Way Merge controls, Phase continuation, and Apply Update", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentStatus: TransactionStatusResponse = makeTransactionStatus();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: currentStatus.activeJournal,
          conflictsCount: currentStatus.conflicts.length,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "get_transaction_state") return currentStatus;
      if (cmd === "get_transaction_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return makeFileDiff({ path: req.path });
      }
      if (cmd === "resolve_transaction_conflict") {
        const req = (args as { request: { paths: string[] } }).request;
        const remaining = currentStatus.conflicts.filter((c) => !req.paths.includes(c.path));
        currentStatus = {
          ...currentStatus,
          conflicts: remaining,
          reviewItems: (currentStatus.reviewItems ?? []).filter((i) => !req.paths.includes(i.path)),
        };
        return {
          journal: currentStatus.activeJournal!,
          conflicts: remaining,
        };
      }
      if (cmd === "launch_transaction_merge_tool") {
        const req = (args as { request: { path: string } }).request;
        // First call simulates unresolved markers warning; second call resolves
        if (req.path === "Content/Vehicles/Buggy.uasset") {
          const remaining = currentStatus.conflicts.filter((c) => c.path !== req.path);
          currentStatus = {
            ...currentStatus,
            conflicts: remaining,
            reviewItems: (currentStatus.reviewItems ?? []).filter((i) => i.path !== req.path),
          };
          return {
            mergeResult: {
              path: req.path,
              resolved: true,
              status: "RESOLVED",
              exitCode: 0,
              message: "Resolved via 3-Way Merge Tool.",
            },
            step: {
              journal: currentStatus.activeJournal!,
              conflicts: remaining,
            },
          };
        }
        return {
          mergeResult: {
            path: req.path,
            resolved: false,
            status: "CONFLICT_MARKERS_REMAIN",
            exitCode: 0,
            message: "Conflict markers remain.",
          },
          step: {
            journal: currentStatus.activeJournal!,
            conflicts: currentStatus.conflicts,
          },
        };
      }
      if (cmd === "continue_transaction") {
        if (currentStatus.activeJournal?.state === "MERGE_CONFLICTS") {
          // Move to Phase 2 (LOCAL_CONFLICTS)
          const phase2Conflict = {
            path: "Source/Vehicles/Suspension.cpp",
            phase: "LOCAL_CONFLICTS" as const,
            kind: "BOTH_MODIFIED" as const,
            hasBase: true,
            hasLocal: true,
            hasServer: true,
          };
          const phase2Journal = makeTransactionJournal({
            state: "LOCAL_CONFLICTS",
            pendingLocalConflicts: [phase2Conflict.path],
          });
          currentStatus = makeTransactionStatus({
            activeJournal: phase2Journal,
            conflicts: [phase2Conflict],
          });
          return { journal: phase2Journal, conflicts: [phase2Conflict] };
        }
        // Move from Phase 2 -> READY_TO_REVIEW
        const reviewJournal = makeTransactionJournal({
          state: "READY_TO_REVIEW",
          pendingLocalConflicts: [],
        });
        currentStatus = makeTransactionStatus({
          activeJournal: reviewJournal,
          conflicts: [],
        });
        return { journal: reviewJournal, conflicts: [] };
      }
      if (cmd === "apply_transaction") {
        const finalizedJournal = makeTransactionJournal({ state: "FINALIZING" });
        currentStatus = {
          projectId: "proj-unreal",
          recovery: { kind: "CLEAN" },
          activeJournal: null,
          conflicts: [],
          reviewItems: [],
        };
        return {
          journal: finalizedJournal,
          changedFiles: [
            {
              status: "MODIFIED",
              score: null,
              path: "Source/Vehicles/Suspension.cpp",
              oldPath: null,
            },
          ],
          afterUpdateWarning: null,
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
          dashboard: makeDashboard({
            activeTransaction: currentStatus.activeJournal,
            conflictsCount: 2,
          }),
          activeView: "conflicts",
        }}
      />,
    );

    // Phase 1 indicator active
    await waitFor(() => {
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "MERGE_CONFLICTS",
      );
    });
    expect(screen.getByTestId("phase-step-1")).toHaveAttribute("data-status", "active");
    expect(screen.getByTestId("phase-step-2")).toHaveAttribute("data-status", "pending");

    // All 6 categorized review sections rendered
    expect(screen.getByTestId("review-category-CONFLICTS")).toBeInTheDocument();
    expect(screen.getByTestId("review-category-AUTO_MERGED")).toBeInTheDocument();
    expect(screen.getByTestId("review-category-UPDATED")).toBeInTheDocument();
    expect(screen.getByTestId("review-category-ADDED")).toBeInTheDocument();
    expect(screen.getByTestId("review-category-DELETED")).toBeInTheDocument();
    expect(screen.getByTestId("review-category-RENAMED")).toBeInTheDocument();

    // Apply Update disabled while conflicts remain
    expect(screen.getByTestId("apply-update-btn")).toBeDisabled();

    // 1. 3-Way Merge on Suspension.cpp returns CONFLICT_MARKERS_REMAIN warning
    fireEvent.click(screen.getByTestId("three-way-merge-Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(screen.getByTestId("conflict-feedback-banner")).toHaveTextContent(
        "still contains Git conflict markers",
      );
    });

    // 2. Resolve Suspension.cpp with Keep Local
    fireEvent.click(screen.getByTestId("keep-local-Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("resolve_transaction_conflict", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
          paths: ["Source/Vehicles/Suspension.cpp"],
          resolution: "KEEP_LOCAL",
        },
      });
    });

    // 3. Resolve Buggy.uasset via 3-Way Merge (succeeds)
    fireEvent.click(screen.getByTestId("three-way-merge-Content/Vehicles/Buggy.uasset"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("launch_transaction_merge_tool", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
          path: "Content/Vehicles/Buggy.uasset",
        },
      });
      expect(screen.getByTestId("continue-phase-btn")).toBeEnabled();
    });

    // 4. Advance from Phase 1 -> Phase 2 (LOCAL_CONFLICTS)
    fireEvent.click(screen.getByTestId("continue-phase-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "LOCAL_CONFLICTS",
      );
      expect(screen.getByTestId("phase-step-1")).toHaveAttribute("data-status", "completed");
      expect(screen.getByTestId("phase-step-2")).toHaveAttribute("data-status", "active");
    });

    // 5. Resolve Phase 2 conflict with Use Server
    fireEvent.click(screen.getByTestId("use-server-Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("resolve_transaction_conflict", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
          paths: ["Source/Vehicles/Suspension.cpp"],
          resolution: "USE_SERVER",
        },
      });
      expect(screen.getByTestId("continue-phase-btn")).toBeEnabled();
    });

    // 6. Advance from Phase 2 -> READY_TO_REVIEW
    fireEvent.click(screen.getByTestId("continue-phase-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "READY_TO_REVIEW",
      );
      expect(screen.getByTestId("apply-update-btn")).toBeEnabled();
    });

    // 7. Click Apply Update
    fireEvent.click(screen.getByTestId("apply-update-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("apply_transaction", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
        },
      });
      expect(screen.getByTestId("conflicts-empty-state")).toBeInTheDocument();
      expect(screen.getByTestId("conflict-feedback-banner")).toHaveTextContent(
        "Update applied cleanly (1 file(s) changed).",
      );
    });
  });

  it("enforces confirmation dialogs for Bulk Resolve and Cancel & Rollback in Classic layout", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentStatus: TransactionStatusResponse = makeTransactionStatus();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") {
        return { ...DEFAULT_SETTINGS_MOCK, uiLayout: "classic" };
      }
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: currentStatus.activeJournal,
          conflictsCount: currentStatus.conflicts.length,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "get_transaction_state") return currentStatus;
      if (cmd === "get_transaction_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return makeFileDiff({ path: req.path });
      }
      if (cmd === "resolve_transaction_conflict") {
        const req = (args as { request: { paths: string[] } }).request;
        const remaining = currentStatus.conflicts.filter((c) => !req.paths.includes(c.path));
        currentStatus = { ...currentStatus, conflicts: remaining };
        return { journal: currentStatus.activeJournal!, conflicts: remaining };
      }
      if (cmd === "cancel_transaction") {
        const rolledBack = currentStatus.activeJournal!;
        currentStatus = {
          projectId: "proj-unreal",
          recovery: { kind: "CLEAN" },
          activeJournal: null,
          conflicts: [],
          reviewItems: [],
        };
        return rolledBack;
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic" },
          projects: [makeProject()],
          dashboard: makeDashboard({
            activeTransaction: currentStatus.activeJournal,
            conflictsCount: 2,
          }),
          activeView: "conflicts",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("conflict-bulk-toolbar")).toBeInTheDocument();
    });

    // Bulk Use Server opens confirmation dialog; cancelling does not invoke IPC
    fireEvent.click(screen.getByTestId("bulk-use-server-btn"));
    expect(screen.getByTestId("bulk-resolve-confirm-dialog")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.dashboardCancel }));
    expect(screen.queryByTestId("bulk-resolve-confirm-dialog")).not.toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("resolve_transaction_conflict", expect.anything());

    // Confirming bulk resolve sends both conflicted paths
    fireEvent.click(screen.getByTestId("bulk-keep-local-btn"));
    fireEvent.click(screen.getByTestId("bulk-resolve-confirm-submit-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("resolve_transaction_conflict", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
          paths: ["Source/Vehicles/Suspension.cpp", "Content/Vehicles/Buggy.uasset"],
          resolution: "KEEP_LOCAL",
        },
      });
    });

    // Cancel & Rollback requires confirmation and calls cancel_transaction
    fireEvent.click(screen.getByTestId("cancel-rollback-btn"));
    expect(screen.getByTestId("rollback-confirm-dialog")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("rollback-confirm-submit-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("cancel_transaction", {
        request: {
          projectId: "proj-unreal",
          transactionId: "20261209-010000-abcdef",
        },
      });
      expect(screen.getByTestId("conflicts-empty-state")).toBeInTheDocument();
      expect(screen.getByTestId("conflict-feedback-banner")).toHaveTextContent(
        MESSAGES.en.conflictsRolledBackSuccess,
      );
    });
  });

  it("navigates automatically to Conflict & Update Review when Update from Server pauses with conflicts", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const pausedStatus = makeTransactionStatus();

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: pausedStatus.activeJournal,
          conflictsCount: pausedStatus.conflicts.length,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "pull_from_server") {
        return {
          projectId: "proj-unreal",
          upToDate: false,
          targetRef: "origin/feature/PROJ-42",
          targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
          finalized: false,
          step: {
            journal: pausedStatus.activeJournal,
            conflicts: pausedStatus.conflicts,
          },
          finalizedResult: null,
        };
      }
      if (cmd === "get_transaction_state") return pausedStatus;
      if (cmd === "get_transaction_file_diff") return makeFileDiff();
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          activeView: "dashboard",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: new RegExp(MESSAGES.en.dashboardActionUpdate) }));

    await waitFor(() => {
      expect(screen.getByTestId("conflicts-view")).toBeInTheDocument();
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "MERGE_CONFLICTS",
      );
    });
  });

  it("opens Conflict & Update Review on a clean conflict-free incoming update, previews committed incoming diff via transaction diff IPC, and applies the update", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const reviewJournal = makeTransactionJournal({
      state: "READY_TO_REVIEW",
      hasLocalChanges: false,
    });
    let activeStatus: TransactionStatusResponse = {
      projectId: "proj-unreal",
      recovery: { kind: "CLEAN" },
      activeJournal: reviewJournal,
      conflicts: [],
      reviewItems: [
        {
          path: "Source/Vehicles/Chassis.cpp",
          oldPath: null,
          category: "UPDATED",
          changeCategory: "SOURCE",
          isBinaryAsset: false,
          resolved: true,
          conflict: null,
        },
      ],
    };

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: activeStatus.activeJournal,
          conflictsCount: 0,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "pull_from_server") {
        return {
          projectId: "proj-unreal",
          upToDate: false,
          targetRef: "origin/feature/PROJ-42",
          targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
          finalized: false,
          step: {
            journal: reviewJournal,
            conflicts: [],
          },
          finalizedResult: null,
        };
      }
      if (cmd === "get_transaction_state") return activeStatus;
      if (cmd === "get_transaction_file_diff") {
        const req = (args as { request: { transactionId: string; path: string } }).request;
        return makeFileDiff({
          path: req.path,
          patch: [
            `diff --git a/${req.path} b/${req.path}`,
            `--- a/${req.path}`,
            `+++ b/${req.path}`,
            "@@ -1,1 +1,1 @@",
            "-const float mass = 1000.0f;",
            "+const float mass = 1250.0f;",
          ].join("\n"),
        });
      }
      if (cmd === "launch_transaction_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return {
          projectId: "proj-unreal",
          path: req.path,
          method: "EXTERNAL_DIFF_TOOL",
          diffTool: {
            kind: "TEXT",
            diffCommand: "code --diff $REMOTE $LOCAL",
            mergeCommand: null,
            supportsLiveEditorDiff: false,
            editorExe: null,
            projectFile: null,
            warning: null,
          },
          pid: 555,
        };
      }
      if (cmd === "apply_transaction") {
        activeStatus = {
          projectId: "proj-unreal",
          recovery: { kind: "CLEAN" },
          activeJournal: null,
          conflicts: [],
          reviewItems: [],
        };
        return {
          journal: makeTransactionJournal({ state: "FINALIZING" }),
          changedFiles: [
            {
              status: "MODIFIED",
              score: null,
              path: "Source/Vehicles/Chassis.cpp",
              oldPath: null,
            },
          ],
          afterUpdateWarning: null,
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
          activeView: "dashboard",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // Click Update from Server -> MUST pass autoFinalize: false so clean updates pause in READY_TO_REVIEW
    fireEvent.click(
      screen.getByRole("button", { name: new RegExp(MESSAGES.en.dashboardActionUpdate) }),
    );

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith(
        "pull_from_server",
        expect.objectContaining({
          request: expect.objectContaining({
            projectId: "proj-unreal",
            autoFinalize: false,
          }),
        }),
      );
      expect(screen.getByTestId("conflicts-view")).toBeInTheDocument();
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "READY_TO_REVIEW",
      );
    });

    // Committed incoming edit MUST be previewed via get_transaction_file_diff (NOT get_file_diff)
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("get_transaction_file_diff", {
        request: {
          projectId: "proj-unreal",
          transactionId: reviewJournal.id,
          path: "Source/Vehicles/Chassis.cpp",
          oldPath: null,
        },
      });
      expect(screen.getByTestId("inline-text-diff")).toHaveTextContent(
        "+const float mass = 1250.0f;",
      );
    });
    expect(invoke).not.toHaveBeenCalledWith("get_file_diff", expect.anything());

    // External diff launcher MUST also use launch_transaction_file_diff
    fireEvent.click(screen.getByTestId("external-diff-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("launch_transaction_file_diff", {
        request: {
          projectId: "proj-unreal",
          transactionId: reviewJournal.id,
          path: "Source/Vehicles/Chassis.cpp",
          oldPath: null,
        },
      });
    });

    // Apply Update finalizes cleanly
    fireEvent.click(screen.getByTestId("apply-update-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("apply_transaction", {
        request: {
          projectId: "proj-unreal",
          transactionId: reviewJournal.id,
        },
      });
      expect(screen.getByTestId("conflicts-empty-state")).toBeInTheDocument();
    });
  });

  it("hides crash-recovery Mark as Manually Resolved during a live clean pull review in Modern & Classic layouts", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const reviewJournal = makeTransactionJournal({
      id: "tx-live-review",
      state: "READY_TO_REVIEW",
      hasLocalChanges: false,
    });
    let txActive = false;

    const makeLiveRecovery = (): RecoveryState =>
      txActive
        ? {
            kind: "TRANSACTION_RECOVERY_REQUIRED",
            journal: reviewJournal,
            interruptedState: "READY_TO_REVIEW",
            unmergedFiles: [],
            canRollback: true,
            canResume: true,
            canMarkResolved: true,
          }
        : { kind: "CLEAN" };

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return { ...DEFAULT_SETTINGS_MOCK, uiLayout: "classic" };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          recovery: makeLiveRecovery(),
          activeTransaction: txActive ? reviewJournal : null,
          conflictsCount: 0,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "pull_from_server") {
        txActive = true;
        return {
          projectId: "proj-unreal",
          upToDate: false,
          targetRef: "origin/feature/PROJ-42",
          targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
          finalized: false,
          step: { journal: reviewJournal, conflicts: [] },
          finalizedResult: null,
        };
      }
      if (cmd === "get_transaction_state") {
        return {
          projectId: "proj-unreal",
          recovery: makeLiveRecovery(),
          activeJournal: txActive ? reviewJournal : null,
          conflicts: [],
          reviewItems: txActive
            ? [
                {
                  path: "Source/Vehicles/Chassis.cpp",
                  oldPath: null,
                  category: "UPDATED",
                  changeCategory: "SOURCE",
                  isBinaryAsset: false,
                  resolved: true,
                  conflict: null,
                },
              ]
            : [],
        };
      }
      if (cmd === "get_transaction_file_diff") {
        return makeFileDiff({ path: "Source/Vehicles/Chassis.cpp" });
      }
      return null;
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "classic" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          activeView: "dashboard",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // Trigger clean pull -> enters live READY_TO_REVIEW inside Classic overlay
    fireEvent.click(
      screen.getByRole("button", { name: new RegExp(MESSAGES.en.dashboardActionUpdate) }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("conflicts-view")).toBeInTheDocument();
    });

    // Crash recovery banner and Mark as Manually Resolved MUST NOT appear during a live review!
    expect(screen.queryByTestId("recovery-required-banner")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: MESSAGES.en.recoveryTxMarkResolved }),
    ).not.toBeInTheDocument();

    // Close overlay back to Dashboard -> shows live-transaction-banner (Open Review / Cancel & Rollback),
    // STILL without Mark as Manually Resolved!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));
    await waitFor(() => {
      expect(screen.getByTestId("live-transaction-banner")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("recovery-required-banner")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: MESSAGES.en.recoveryTxMarkResolved }),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("live-tx-open-review-btn")).toBeInTheDocument();
  });

  it("distinguishes failed review load and failed diff preview from empty states with retry", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const reviewJournal = makeTransactionJournal({
      id: "tx-err-ui",
      state: "READY_TO_REVIEW",
      hasLocalChanges: false,
    });
    let stateFailOnce = true;
    let diffFailOnce = true;

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({ activeTransaction: reviewJournal, conflictsCount: 0 });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "get_transaction_state") {
        if (stateFailOnce) {
          stateFailOnce = false;
          throw makeAppError({
            category: "GIT_COMMAND_FAILED",
            stage: "tx.review.diff",
            title: "Unable to Compute Transaction Summary",
            message: "git diff failed due to corrupt commit reference",
          });
        }
        return {
          projectId: "proj-unreal",
          recovery: { kind: "CLEAN" },
          activeJournal: reviewJournal,
          conflicts: [],
          reviewItems: [
            {
              path: "Source/Vehicles/Chassis.cpp",
              oldPath: null,
              category: "UPDATED",
              changeCategory: "SOURCE",
              isBinaryAsset: false,
              resolved: true,
              conflict: null,
            },
          ],
        };
      }
      if (cmd === "get_transaction_file_diff") {
        if (diffFailOnce) {
          diffFailOnce = false;
          throw makeAppError({
            category: "GIT_COMMAND_FAILED",
            stage: "tx.diff.inline",
            title: "Failed to Compute Diff Preview",
            message: "Unable to read blob object for Chassis.cpp",
          });
        }
        return makeFileDiff({
          path: "Source/Vehicles/Chassis.cpp",
          patch: [
            "diff --git a/Source/Vehicles/Chassis.cpp b/Source/Vehicles/Chassis.cpp",
            "--- a/Source/Vehicles/Chassis.cpp",
            "+++ b/Source/Vehicles/Chassis.cpp",
            "@@ -1,1 +1,1 @@",
            "-int oldVal = 1;",
            "+int newVal = 2;",
          ].join("\n"),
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
          dashboard: makeDashboard({ activeTransaction: reviewJournal }),
          activeView: "conflicts",
        }}
      />,
    );

    // 1. Failed get_transaction_state MUST show conflicts-load-error (NOT conflicts-empty-state)
    await waitFor(() => {
      expect(screen.getByTestId("conflicts-load-error")).toHaveTextContent(
        "Unable to Compute Transaction Summary",
      );
    });
    expect(screen.queryByTestId("conflicts-empty-state")).not.toBeInTheDocument();

    // Click Retry -> review loads, then diff preview fails on first attempt
    fireEvent.click(screen.getByTestId("conflicts-retry-load-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("inline-diff-error")).toHaveTextContent(
        "Failed to Compute Diff Preview",
      );
    });
    expect(screen.queryByText(MESSAGES.en.changesDiffEmpty)).not.toBeInTheDocument();

    // Click Retry on diff error -> diff succeeds and renders lines!
    fireEvent.click(screen.getByTestId("inline-diff-retry-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("inline-text-diff")).toHaveTextContent("+int newVal = 2;");
    });
  });

  it("does not hijack Project B's active view when a pull started in Project A pauses for review after switching", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projA = makeProject({ id: "proj-a", name: "AlphaGame", path: "E:/Projects/AlphaGame" });
    const projB = makeProject({ id: "proj-b", name: "BetaGame", path: "E:/Projects/BetaGame" });
    const reviewJournalA = makeTransactionJournal({
      id: "tx-proj-a",
      state: "READY_TO_REVIEW",
      hasLocalChanges: false,
    });

    let resolvePullA: ((val: unknown) => void) | null = null;
    const pullAPromise = new Promise((resolve) => {
      resolvePullA = resolve;
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [projA, projB] };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return makeDashboard({
          projectId: pid,
          projectName: pid === "proj-a" ? "AlphaGame" : "BetaGame",
          activeTransaction: pid === "proj-a" ? reviewJournalA : null,
        });
      }
      if (cmd === "list_branch_tree") {
        const pid = (args as { projectId: string }).projectId;
        return makeBranchTree(pid);
      }
      if (cmd === "list_lfs_locks") {
        const pid = (args as { request: { projectId: string } }).request.projectId;
        return {
          projectId: pid,
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "pull_from_server") {
        return pullAPromise;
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
          dashboard: makeDashboard({ projectId: "proj-a", projectName: "AlphaGame" }),
          activeView: "dashboard",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // Start Update from Server on Project A
    fireEvent.click(
      screen.getByRole("button", { name: new RegExp(MESSAGES.en.dashboardActionUpdate) }),
    );

    // Switch to Project B while Project A's pull is still in flight
    fireEvent.click(screen.getByRole("button", { name: /BetaGame/ }));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    // Resolve Project A's pull into READY_TO_REVIEW -> MUST NOT navigate Project B to conflicts-view!
    resolvePullA!({
      projectId: "proj-a",
      upToDate: false,
      targetRef: "origin/main",
      targetCommit: "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
      finalized: false,
      step: { journal: reviewJournalA, conflicts: [] },
      finalizedResult: null,
    });

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("get_project_dashboard", { projectId: "proj-a" });
    });
    expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    expect(screen.queryByTestId("conflicts-view")).not.toBeInTheDocument();
  });

  it("preserves Phase 2 Use Server resolution through Ready to Review instead of mislabeling as Auto-Merged", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let phase: "LOCAL_CONFLICTS" | "READY_TO_REVIEW" = "LOCAL_CONFLICTS";
    let resolvedUseServer = false;

    const makeCurrentJournal = () =>
      makeTransactionJournal({
        id: "tx-p2-modmod",
        state: phase,
        hasLocalChanges: true,
        ...(resolvedUseServer
          ? { resolvedConflicts: { "Source/Vehicles/Suspension.cpp": "USE_SERVER" as const } }
          : {}),
      });

    const p2Conflict = {
      path: "Source/Vehicles/Suspension.cpp",
      kind: "BOTH_MODIFIED" as const,
      phase: "LOCAL_CONFLICTS" as const,
      hasBase: true,
      hasLocal: true,
      hasServer: true,
      oursStage: "2",
      theirsStage: "3",
    };

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          activeTransaction: makeCurrentJournal(),
          conflictsCount: resolvedUseServer ? 0 : 1,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") {
        return {
          projectId: "proj-unreal",
          locks: [],
          totalCount: 0,
          verified: true,
          policy: { enabled: false, autoUnlockOnCommit: false, autoUnlockOnRevert: false },
        };
      }
      if (cmd === "get_transaction_state") {
        return {
          projectId: "proj-unreal",
          recovery: { kind: "CLEAN" },
          activeJournal: makeCurrentJournal(),
          conflicts: resolvedUseServer ? [] : [p2Conflict],
          reviewItems: [
            ...(resolvedUseServer
              ? [
                  {
                    path: "Source/Vehicles/Suspension.cpp",
                    oldPath: null,
                    category: "UPDATED" as const,
                    changeCategory: "SOURCE" as const,
                    isBinaryAsset: false,
                    resolved: true,
                    resolution: "USE_SERVER" as const,
                    conflict: null,
                  },
                ]
              : [
                  {
                    path: "Source/Vehicles/Suspension.cpp",
                    oldPath: null,
                    category: "CONFLICTS" as const,
                    changeCategory: "SOURCE" as const,
                    isBinaryAsset: false,
                    resolved: false,
                    resolution: null,
                    conflict: p2Conflict,
                  },
                ]),
            {
              path: "Source/Vehicles/AutoMerged.cpp",
              oldPath: null,
              category: "AUTO_MERGED" as const,
              changeCategory: "SOURCE" as const,
              isBinaryAsset: false,
              resolved: true,
              resolution: null,
              conflict: null,
            },
          ],
        };
      }
      if (cmd === "resolve_transaction_conflict") {
        resolvedUseServer = true;
        return { journal: makeCurrentJournal(), conflicts: [] };
      }
      if (cmd === "continue_transaction") {
        phase = "READY_TO_REVIEW";
        return { journal: makeCurrentJournal(), conflicts: [] };
      }
      if (cmd === "get_transaction_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return makeFileDiff({
          path: req.path,
          patch: [
            `diff --git a/${req.path} b/${req.path}`,
            `--- a/${req.path}`,
            `+++ b/${req.path}`,
            "@@ -1,1 +1,1 @@",
            "-const float stiffness = 1.0f; // local",
            "+const float stiffness = 2.5f; // server",
          ].join("\n"),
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
          dashboard: makeDashboard({ activeTransaction: makeCurrentJournal(), conflictsCount: 1 }),
          activeView: "conflicts",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("use-server-Source/Vehicles/Suspension.cpp")).toBeInTheDocument();
    });

    // 1. Choose Use Server on the Phase 2 modify/modify conflict
    fireEvent.click(screen.getByTestId("use-server-Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(screen.getByTestId("continue-phase-btn")).toBeEnabled();
      expect(screen.getByTestId("review-status-Source/Vehicles/Suspension.cpp")).toHaveTextContent(
        `${MESSAGES.en.conflictsStatusResolved} · ${MESSAGES.en.conflictsUseServer}`,
      );
    });

    // 2. Advance to READY_TO_REVIEW -> Use Server resolution MUST stay preserved under UPDATED (NOT AUTO_MERGED!)
    fireEvent.click(screen.getByTestId("continue-phase-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("conflict-phase-indicator")).toHaveAttribute(
        "data-active-phase",
        "READY_TO_REVIEW",
      );
    });

    const updatedBucket = screen.getByTestId("review-category-UPDATED");
    const autoMergedBucket = screen.getByTestId("review-category-AUTO_MERGED");

    expect(updatedBucket).toHaveTextContent("Source/Vehicles/Suspension.cpp");
    expect(autoMergedBucket).not.toHaveTextContent("Source/Vehicles/Suspension.cpp");
    expect(autoMergedBucket).toHaveTextContent("Source/Vehicles/AutoMerged.cpp");

    const statusBadge = screen.getByTestId("review-status-Source/Vehicles/Suspension.cpp");
    expect(statusBadge).toHaveAttribute("data-resolution", "USE_SERVER");
    expect(statusBadge).toHaveTextContent(
      `${MESSAGES.en.conflictsStatusResolved} · ${MESSAGES.en.conflictsUseServer}`,
    );

    // Clicking the file displays the local->server replacement diff
    fireEvent.click(within(updatedBucket).getByText("Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(screen.getByTestId("inline-text-diff")).toHaveTextContent(
        "-const float stiffness = 1.0f; // local",
      );
      expect(screen.getByTestId("inline-text-diff")).toHaveTextContent(
        "+const float stiffness = 2.5f; // server",
      );
    });
  });
});
