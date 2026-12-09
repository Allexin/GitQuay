import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  CodeReviewFileDiffRequest,
  CodeReviewRangeRequest,
  CommitHistoryRequest,
  ResetToCommitRequest,
} from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeCodeReviewDiff,
  makeCodeReviewFileDiff,
  makeCommitDetails,
  makeCommitHistory,
  makeCommitList,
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

describe("HistoryReviewView", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("renders --first-parent commit log with Load More pagination, single-commit diff, contiguous range Code Review diff, and .uasset external diff launch", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const commits = makeCommitList();
    const olderCommit = {
      hash: "dddddddddddddddddddddddddddddddddddddddd",
      shortHash: "ddddddd",
      authorName: "Allex",
      authorEmail: "allex@studio.dev",
      authoredAt: "2026-12-06T12:00:00Z",
      subject: "PROJ-40 Base vehicle physics setup",
      body: "",
    };

    const rangeRequests: CodeReviewRangeRequest[] = [];
    const launchRequests: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") {
        const req = (args as { request: CommitHistoryRequest }).request;
        if ((req.skip ?? 0) === 0) {
          return makeCommitHistory({ commits, skip: 0, limit: 50, hasMore: true });
        }
        return makeCommitHistory({
          resolvedOid: commits[0].hash,
          commits: [olderCommit],
          skip: 3,
          limit: 50,
          hasMore: false,
        });
      }
      if (cmd === "get_commit_details") {
        return makeCommitDetails();
      }
      if (cmd === "get_code_review_diff") {
        const req = (args as { request: CodeReviewRangeRequest }).request;
        rangeRequests.push(req);
        return makeCodeReviewDiff({
          oldestCommit: req.oldestCommit,
          newestCommit: req.newestCommit,
        });
      }
      if (cmd === "get_code_review_file_diff") {
        const req = (args as { request: CodeReviewFileDiffRequest }).request;
        if (req.path.endsWith(".uasset")) {
          return makeCodeReviewFileDiff({
            path: req.path,
            patch: "",
            isBinary: true,
            diffTool: {
              kind: "UNREAL_ASSET",
              diffCommand: "gitquay merge-proxy --mode diff",
              mergeCommand: "gitquay merge-proxy --mode merge",
              supportsLiveEditorDiff: true,
              editorExe: "C:/UE5/Engine/Binaries/Win64/UnrealEditor.exe",
              projectFile: "E:/Projects/StarlightGame/StarlightGame.uproject",
              warning: null,
            },
          });
        }
        return makeCodeReviewFileDiff({ path: req.path });
      }
      if (cmd === "launch_code_review_file_diff") {
        const req = (args as { request: unknown }).request;
        launchRequests.push(req);
        return {
          projectId: "proj-unreal",
          path: "Content/Vehicles/Buggy.uasset",
          method: "LIVE_UNREAL_EDITOR_PLUGIN",
          diffTool: {
            kind: "UNREAL_ASSET",
            diffCommand: "gitquay merge-proxy --mode diff",
            mergeCommand: "gitquay merge-proxy --mode merge",
            supportsLiveEditorDiff: true,
            editorExe: null,
            projectFile: null,
            warning: null,
          },
          pid: null,
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    // First-parent commits & single commit details + inline diff load automatically
    await waitFor(() => {
      expect(screen.getByTestId("history-view")).toBeInTheDocument();
      expect(screen.getByTestId("history-commit-row-aaaaaaa")).toBeInTheDocument();
      expect(screen.getByTestId("history-commit-summary")).toBeInTheDocument();
      expect(screen.getByTestId("inline-text-diff")).toBeInTheDocument();
    });

    expect(
      within(screen.getByTestId("history-commit-summary")).getByText(
        "PROJ-42 Refine steering response curve",
      ),
    ).toBeInTheDocument();
    expect(
      within(screen.getByTestId("history-commit-summary")).getByText(
        "Adjusted high-speed steering damping curve.",
      ),
    ).toBeInTheDocument();

    // Load More pagination appends older commit
    fireEvent.click(screen.getByTestId("history-load-more-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-ddddddd")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("history-load-more-btn")).not.toBeInTheDocument();

    // Select contiguous commit range from aaaaaaa (newest) through ccccccc (oldest)
    fireEvent.click(screen.getByTestId("history-range-btn-ccccccc"));

    await waitFor(() => {
      expect(screen.getByTestId("history-range-badge")).toHaveTextContent("Range: 3 commits");
      expect(screen.getByTestId("history-range-summary")).toBeInTheDocument();
      expect(screen.getByTestId("history-file-row-Content/Vehicles/Buggy.uasset")).toBeInTheDocument();
    });

    expect(rangeRequests[0]).toEqual(
      expect.objectContaining({
        projectId: "proj-unreal",
        oldestCommit: commits[2].hash,
        newestCommit: commits[0].hash,
      }),
    );

    // Inspect .uasset file in range and trigger external Unreal asset diff
    fireEvent.click(screen.getByTestId("history-file-row-Content/Vehicles/Buggy.uasset"));
    await waitFor(() => {
      expect(screen.getByTestId("uasset-metadata-card")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("uasset-open-diff-btn"));
    await waitFor(() => {
      expect(launchRequests.length).toBe(1);
      expect(screen.getByTestId("diff-launch-feedback")).toHaveTextContent(
        MESSAGES.en.changesDiffLaunchedPlugin,
      );
    });

    // Clear range returns to single-commit inspection
    fireEvent.click(screen.getByTestId("history-clear-range-btn"));
    await waitFor(() => {
      expect(screen.queryByTestId("history-range-badge")).not.toBeInTheDocument();
      expect(screen.getByTestId("history-commit-summary")).toBeInTheDocument();
    });

    // Shift+Click selects a contiguous commit range directly as well
    const secondCommitButton = screen
      .getByTestId("history-commit-row-bbbbbbb")
      .querySelector("button")!;
    fireEvent.click(secondCommitButton, { shiftKey: true });
    await waitFor(() => {
      expect(screen.getByTestId("history-range-badge")).toHaveTextContent("Range: 2 commits");
    });
  });

  it("opens Safe Reset to Commit confirmation dialog explaining preserved local changes and invokes reset_to_commit with confirmed: true", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const commits = makeCommitList();
    const resetRequests: ResetToCommitRequest[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          branch: {
            oid: commits[0].hash,
            head: "feature/PROJ-42",
            upstream: "origin/feature/PROJ-42",
            ahead: 2,
            behind: 0,
            detached: false,
            initial: false,
          },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") return makeCommitHistory({ commits });
      if (cmd === "get_commit_details") {
        const req = (args as { request: { commit: string } }).request;
        const found = commits.find((c) => c.hash === req.commit) ?? commits[0];
        return makeCommitDetails({ commit: found });
      }
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      if (cmd === "reset_to_commit") {
        const req = (args as { request: ResetToCommitRequest }).request;
        resetRequests.push(req);
        return {
          projectId: "proj-unreal",
          branch: "feature/PROJ-42",
          previousHead: commits[0].hash,
          newHead: req.targetCommit,
          shortHash: "bbbbbbb",
          mode: "mixed",
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-bbbbbbb")).toBeInTheDocument();
    });

    // Click second commit bbbbbbb
    const commitRow = screen.getByTestId("history-commit-row-bbbbbbb");
    fireEvent.click(commitRow.querySelector("button")!);

    await waitFor(() => {
      expect(screen.getByTestId("history-commit-summary")).toHaveTextContent(
        "PROJ-42 Update buggy chassis asset",
      );
    });

    // Open Reset to Commit confirmation dialog
    fireEvent.click(screen.getByTestId("history-reset-commit-btn"));

    const dialog = screen.getByTestId("reset-commit-confirm-dialog");
    expect(dialog).toBeInTheDocument();
    expect(dialog).toHaveTextContent(MESSAGES.en.historyResetPreservesNote);
    expect(dialog).toHaveTextContent("bbbbbbb");

    // Confirm safe --mixed reset
    fireEvent.click(screen.getByTestId("reset-commit-confirm-btn"));

    await waitFor(() => {
      expect(resetRequests.length).toBe(1);
    });
    expect(resetRequests[0]).toEqual({
      projectId: "proj-unreal",
      targetCommit: commits[1].hash,
      confirmed: true,
      expectedBranch: "feature/PROJ-42",
      expectedHead: commits[0].hash,
    });

    await waitFor(() => {
      expect(screen.getByTestId("history-status-banner")).toHaveTextContent("bbbbbbb");
    });
  });

  it("preserves loaded pages and active contiguous review range across routine project update refreshes when history tip is unchanged", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const commits = makeCommitList();
    const olderCommit = {
      hash: "dddddddddddddddddddddddddddddddddddddddd",
      shortHash: "ddddddd",
      authorName: "Allex",
      authorEmail: "allex@studio.dev",
      authoredAt: "2026-12-06T12:00:00Z",
      subject: "PROJ-40 Base vehicle physics setup",
      body: "",
    };

    let projectUpdateCb: ((ev: { payload: { projectId: string; kind: string } }) => void) | null =
      null;
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        projectUpdateCb = cb as typeof projectUpdateCb;
      }
      return () => {};
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          branch: {
            oid: commits[0].hash,
            head: "feature/PROJ-42",
            upstream: "origin/feature/PROJ-42",
            ahead: 2,
            behind: 0,
            detached: false,
            initial: false,
          },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") {
        const req = (args as { request: CommitHistoryRequest }).request;
        if ((req.skip ?? 0) === 0) {
          return makeCommitHistory({ commits, skip: 0, limit: req.limit ?? 50, hasMore: true });
        }
        return makeCommitHistory({
          resolvedOid: commits[0].hash,
          commits: [olderCommit],
          skip: 3,
          limit: req.limit ?? 50,
          hasMore: false,
        });
      }
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_diff") {
        const req = (args as { request: CodeReviewRangeRequest }).request;
        return makeCodeReviewDiff({
          oldestCommit: req.oldestCommit,
          newestCommit: req.newestCommit,
        });
      }
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("history-load-more-btn")).toBeInTheDocument();
    });

    // Load page 2 and select a 3-commit contiguous review range
    fireEvent.click(screen.getByTestId("history-load-more-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-ddddddd")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("history-range-btn-ccccccc"));
    await waitFor(() => {
      expect(screen.getByTestId("history-range-badge")).toHaveTextContent("Range: 3 commits");
      expect(screen.getByTestId("history-file-row-Content/Vehicles/Buggy.uasset")).toBeInTheDocument();
    });

    // Trigger routine FS_CHANGED project update event while HEAD OID is unchanged
    expect(projectUpdateCb).not.toBeNull();
    projectUpdateCb!({ payload: { projectId: "proj-unreal", kind: "FS_CHANGED" } });

    await new Promise((r) => setTimeout(r, 40));

    // Loaded page 2 and active 3-commit review range must remain completely intact
    expect(screen.getByTestId("history-commit-row-ddddddd")).toBeInTheDocument();
    expect(screen.getByTestId("history-range-badge")).toHaveTextContent("Range: 3 commits");
    expect(screen.getByTestId("history-file-row-Content/Vehicles/Buggy.uasset")).toBeInTheDocument();
  });

  it("scopes Reset to Commit to checked-out history and never replays a failed confirmed reset via Retry", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const commits = makeCommitList();
    let resetAttempts = 0;

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          branch: {
            oid: commits[0].hash,
            head: "feature/PROJ-42",
            upstream: "origin/feature/PROJ-42",
            ahead: 2,
            behind: 0,
            detached: false,
            initial: false,
          },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") return makeCommitHistory({ commits });
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      if (cmd === "reset_to_commit") {
        resetAttempts += 1;
        throw makeAppError({
          category: "EDITOR_RUNNING",
          stage: "history.reset",
          title: "Unreal Editor Running",
          message: "Close Unreal Editor before resetting HEAD.",
          recoveryActions: [{ kind: "RETRY" }],
        });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("history-reset-commit-btn")).toBeEnabled();
    });

    // Switch dropdown to a remote branch -> Reset must be disabled
    fireEvent.change(screen.getByTestId("history-branch-select"), {
      target: { value: "refs/remotes/origin/release/1.2" },
    });

    await waitFor(() => {
      const btn = screen.getByTestId("history-reset-commit-btn");
      expect(btn).toBeDisabled();
      expect(btn).toHaveAttribute("title", MESSAGES.en.historyResetOnlyCheckedOutTooltip);
    });

    // Switch back to Current HEAD -> Reset is re-enabled
    fireEvent.change(screen.getByTestId("history-branch-select"), {
      target: { value: "" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("history-reset-commit-btn")).toBeEnabled();
    });

    // Open Reset dialog, confirm, fail -> dialog closes and clicking Retry on the error banner must NOT replay reset_to_commit
    fireEvent.click(screen.getByTestId("history-reset-commit-btn"));
    expect(screen.getByTestId("reset-commit-confirm-dialog")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("reset-commit-confirm-btn"));

    await waitFor(() => {
      expect(resetAttempts).toBe(1);
      expect(screen.queryByTestId("reset-commit-confirm-dialog")).not.toBeInTheDocument();
      expect(screen.getByText("Unreal Editor Running")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRetry }));
    await new Promise((r) => setTimeout(r, 30));
    expect(resetAttempts).toBe(1);
  });

  it("blocks Reset to Commit when displayed history tip does not match dashboard HEAD", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const commits = makeCommitList();
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          branch: {
            oid: "9999999999999999999999999999999999999999",
            head: "main",
            upstream: "origin/main",
            ahead: 0,
            behind: 0,
            detached: false,
            initial: false,
          },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") {
        return makeCommitHistory({
          branch: "feature/PROJ-42",
          resolvedOid: commits[0].hash,
          commits,
        });
      }
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("history-commit-summary")).toBeInTheDocument();
    });
    expect(screen.getByTestId("history-reset-commit-btn")).toBeDisabled();
  });

  it("allows a deferred Load More page on a non-current branch to finish and clear loadingMore when an unchanged-tip refresh probe overlaps", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const mainCommits = makeCommitList();
    const page2Commit = {
      hash: "dddddddddddddddddddddddddddddddddddddddd",
      shortHash: "ddddddd",
      authorName: "Allex",
      authorEmail: "allex@studio.dev",
      authoredAt: "2026-12-06T12:00:00Z",
      subject: "PROJ-40 Base physics commit on main",
      body: "",
    };

    let resolvePage2: ((value: unknown) => void) | null = null;
    let probeCount = 0;
    let projectUpdateCb: ((ev: { payload: { projectId: string; kind: string } }) => void) | null =
      null;

    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        projectUpdateCb = cb as typeof projectUpdateCb;
      }
      return () => {};
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") {
        const req = (args as { request: CommitHistoryRequest }).request;
        if (req.branch === "refs/heads/main" && req.limit === 1 && (req.skip ?? 0) === 0) {
          probeCount += 1;
          return makeCommitHistory({
            branch: "refs/heads/main",
            resolvedOid: mainCommits[0].hash,
            commits: [mainCommits[0]],
            skip: 0,
            limit: 1,
            hasMore: true,
          });
        }
        if (req.branch === "refs/heads/main" && (req.skip ?? 0) > 0) {
          return new Promise((resolve) => {
            resolvePage2 = resolve;
          });
        }
        return makeCommitHistory({
          branch: req.branch ?? "feature/PROJ-42",
          resolvedOid: mainCommits[0].hash,
          commits: mainCommits,
          skip: 0,
          limit: req.limit ?? 50,
          hasMore: true,
        });
      }
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByRole("option", { name: "main" })).toBeInTheDocument();
    });

    // Switch to non-current branch refs/heads/main
    fireEvent.change(screen.getByTestId("history-branch-select"), {
      target: { value: "refs/heads/main" },
    });

    await waitFor(() => {
      expect(screen.getByTestId("history-branch-select")).toHaveValue("refs/heads/main");
      expect(screen.getByTestId("history-load-more-btn")).toBeEnabled();
    });

    // Click Load More (deferred)
    fireEvent.click(screen.getByTestId("history-load-more-btn"));
    await waitFor(() => {
      expect(resolvePage2).not.toBeNull();
      expect(screen.getByTestId("history-load-more-btn")).toBeDisabled();
    });

    // Trigger routine project update while Load More is still pending -> runs unchanged-tip probe
    expect(projectUpdateCb).not.toBeNull();
    projectUpdateCb!({ payload: { projectId: "proj-unreal", kind: "FS_CHANGED" } });

    await waitFor(() => {
      expect(probeCount).toBeGreaterThanOrEqual(1);
    });

    // Resolve the deferred Load More page -> page 2 commits MUST append and loadingMore MUST clear!
    resolvePage2!(
      makeCommitHistory({
        branch: "refs/heads/main",
        resolvedOid: mainCommits[0].hash,
        commits: [page2Commit],
        skip: 3,
        limit: 50,
        hasMore: true,
      }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-ddddddd")).toBeInTheDocument();
      expect(screen.getByTestId("history-load-more-btn")).toBeEnabled();
    });
  });

  it("discards stale Load More results and reloads from offset 0 when the branch tip moves between pages", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const oldCommits = makeCommitList();
    const newTipHash = "ffffffffffffffffffffffffffffffffffffffff";
    const newSecondHash = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const staleOffsetHash = "9999999999999999999999999999999999999999";

    const newCommits = [
      {
        hash: newTipHash,
        shortHash: "fffffff",
        authorName: "Allex",
        authorEmail: "allex@studio.dev",
        authoredAt: "2026-12-09T11:30:00Z",
        subject: "PROJ-50 Force-pushed replacement tip",
        body: "",
      },
      {
        hash: newSecondHash,
        shortHash: "eeeeeee",
        authorName: "Allex",
        authorEmail: "allex@studio.dev",
        authoredAt: "2026-12-09T11:00:00Z",
        subject: "PROJ-49 New parent commit",
        body: "",
      },
    ];
    const staleOffsetCommit = {
      hash: staleOffsetHash,
      shortHash: "9999999",
      authorName: "Allex",
      authorEmail: "allex@studio.dev",
      authoredAt: "2026-12-05T10:00:00Z",
      subject: "Stale offset commit from moved history",
      body: "",
    };

    let branchMoved = false;
    const historyCalls: Array<{ branch: string | null; skip: number }> = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          branch: {
            oid: oldCommits[0].hash,
            head: "feature/PROJ-42",
            upstream: "origin/feature/PROJ-42",
            ahead: 2,
            behind: 0,
            detached: false,
            initial: false,
          },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_commit_history") {
        const req = (args as { request: CommitHistoryRequest }).request;
        const skip = req.skip ?? 0;
        historyCalls.push({ branch: req.branch ?? null, skip });
        if (skip > 0) {
          // Simulate a fetch/checkout moving the branch tip before the page 2 request executes
          branchMoved = true;
          return makeCommitHistory({
            branch: req.branch ?? "feature/PROJ-42",
            resolvedOid: newTipHash,
            commits: [staleOffsetCommit],
            skip,
            limit: req.limit ?? 50,
            hasMore: false,
          });
        }
        if (branchMoved) {
          return makeCommitHistory({
            branch: req.branch ?? "feature/PROJ-42",
            resolvedOid: newTipHash,
            commits: newCommits,
            skip: 0,
            limit: req.limit ?? 50,
            hasMore: false,
          });
        }
        return makeCommitHistory({
          branch: req.branch ?? "feature/PROJ-42",
          resolvedOid: oldCommits[0].hash,
          commits: oldCommits,
          skip: 0,
          limit: req.limit ?? 50,
          hasMore: true,
        });
      }
      if (cmd === "get_commit_details") return makeCommitDetails();
      if (cmd === "get_code_review_file_diff") return makeCodeReviewFileDiff();
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "history" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-aaaaaaa")).toBeInTheDocument();
      expect(screen.getByTestId("history-load-more-btn")).toBeEnabled();
    });

    // Click Load More; backend returns a different resolvedOid for the moved branch tip
    fireEvent.click(screen.getByTestId("history-load-more-btn"));

    // The view must discard the stale commits and reload cleanly from offset 0
    await waitFor(() => {
      expect(screen.getByTestId("history-commit-row-fffffff")).toBeInTheDocument();
      expect(screen.getByTestId("history-commit-row-eeeeeee")).toBeInTheDocument();
    });

    // Neither the old history commits nor the mismatched offset commit may remain mixed in
    expect(screen.queryByTestId("history-commit-row-aaaaaaa")).not.toBeInTheDocument();
    expect(screen.queryByTestId("history-commit-row-bbbbbbb")).not.toBeInTheDocument();
    expect(screen.queryByTestId("history-commit-row-9999999")).not.toBeInTheDocument();

    // Verify the sequence: initial load (skip 0) -> load more (skip 3) -> automatic reload (skip 0)
    expect(historyCalls.map((c) => c.skip)).toEqual([0, 3, 0]);
  });
});
