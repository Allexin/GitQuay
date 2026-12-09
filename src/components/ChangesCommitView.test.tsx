import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { FileDiffResponse, LocalChangesResponse } from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
  makeBranchTree,
  makeDashboard,
  makeFileDiff,
  makeLfsLocks,
  makeLocalChanges,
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

describe("ChangesCommitView", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("renders grouped flat list (Content, Source, Other, Local Ignore), searchable tree, checkboxes, LFS lock owners, async World Partition actor labels, inline text diff, and .uasset Open Diff", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const localChanges = makeLocalChanges();
    const wpPath = "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset";

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return localChanges;
      if (cmd === "get_world_partition_labels") {
        return {
          projectId: "proj-unreal",
          pluginConnected: true,
          items: [
            {
              path: wpPath,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/Actor01",
              actorLabel: "SM_BridgePillar_North",
              assetClass: "StaticMeshActor",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
          ],
        };
      }
      if (cmd === "get_file_diff") {
        const req = (args as { request: { path: string; scope: "HEAD" | "STAGED" | "UNSTAGED" } })
          .request;
        if (req.path.endsWith(".uasset")) {
          const uassetDiff: FileDiffResponse = {
            path: req.path,
            scope: req.scope,
            patch: "",
            isBinary: true,
            isUntracked: false,
            truncated: false,
            diffTool: {
              kind: "UNREAL_ASSET",
              diffCommand: "gitquay merge-proxy --mode diff",
              mergeCommand: "gitquay merge-proxy --mode merge",
              supportsLiveEditorDiff: true,
              editorExe: "C:/UE5/Engine/Binaries/Win64/UnrealEditor.exe",
              projectFile: "E:/Projects/StarlightGame/StarlightGame.uproject",
              warning: null,
            },
          };
          return uassetDiff;
        }
        return makeFileDiff({ path: req.path, scope: req.scope });
      }
      if (cmd === "launch_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return {
          projectId: "proj-unreal",
          path: req.path,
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

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          lfsLocks: makeLfsLocks(),
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("changes-flat-list")).toBeInTheDocument();
    });

    // All 4 category groups present
    expect(screen.getByTestId("changes-group-CONTENT")).toBeInTheDocument();
    expect(screen.getByTestId("changes-group-SOURCE")).toBeInTheDocument();
    expect(screen.getByTestId("changes-group-OTHER")).toBeInTheDocument();
    expect(screen.getByTestId("changes-group-LOCAL_IGNORE")).toBeInTheDocument();

    // Default checkbox selection: 4 checked, Local Ignore unchecked
    expect(screen.getByLabelText("Select Source/Vehicles/Suspension.cpp")).toBeChecked();
    expect(screen.getByLabelText("Select Config/LocalScratch.ini")).not.toBeChecked();
    expect(screen.getByTestId("changes-selected-summary")).toHaveTextContent("4 of 5 selected");

    // LFS lock owner badge rendered on Buggy.uasset
    expect(screen.getByTestId("lfs-lock-badge-Content/Vehicles/Buggy.uasset")).toHaveTextContent(
      "Locked by Nina",
    );

    // Async World Partition actor label resolves and renders
    await waitFor(() => {
      expect(screen.getByTestId(`wp-actor-badge-${wpPath}`)).toHaveTextContent(
        "SM_BridgePillar_North",
      );
    });

    // Inline text diff renders for initially selected Suspension.cpp
    await waitFor(() => {
      expect(screen.getByTestId("inline-text-diff")).toBeInTheDocument();
    });
    expect(screen.getByTestId("inline-text-diff")).toHaveTextContent(
      "+  const float tuning = 0.75f;",
      { normalizeWhitespace: false },
    );

    // Scope switcher queries STAGED scope
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.changesDiffScopeStaged }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("get_file_diff", {
        request: {
          projectId: "proj-unreal",
          path: "Source/Vehicles/Suspension.cpp",
          scope: "STAGED",
        },
      });
    });

    // Click .uasset file -> displays Unreal Asset metadata & Open Diff button
    const buggyRow = screen.getByTestId("change-row-Content/Vehicles/Buggy.uasset");
    fireEvent.click(within(buggyRow).getByText("Content/Vehicles/Buggy.uasset"));

    await waitFor(() => {
      expect(screen.getByTestId("uasset-metadata-card")).toBeInTheDocument();
    });
    expect(screen.getByTestId("uasset-metadata-card")).toHaveTextContent("/Game/Vehicles/Buggy");
    expect(screen.getByTestId("uasset-metadata-card")).toHaveTextContent(
      MESSAGES.en.changesUassetDiffModeLive,
    );

    fireEvent.click(screen.getByTestId("uasset-open-diff-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("launch_file_diff", {
        request: {
          projectId: "proj-unreal",
          path: "Content/Vehicles/Buggy.uasset",
        },
      });
      expect(screen.getByTestId("diff-launch-feedback")).toHaveTextContent(
        MESSAGES.en.changesDiffLaunchedPlugin,
      );
    });

    // Switch to searchable Tree view and search by resolved World Partition actor label!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.changesViewTree }));
    expect(screen.getByTestId("changes-tree-view")).toBeInTheDocument();

    const searchInput = screen.getByPlaceholderText(MESSAGES.en.changesSearchPlaceholder);
    fireEvent.change(searchInput, { target: { value: "SM_BridgePillar" } });
    expect(screen.getByTestId(`change-row-${wpPath}`)).toBeInTheDocument();
    expect(screen.queryByTestId("change-row-Source/Vehicles/Suspension.cpp")).not.toBeInTheDocument();
  });

  it("supports adding/removing Local Ignore, guarded Safe Revert confirmation, Commit Only, Commit & Push, Push Unpushed, and GIT_PUSH_REJECTED recovery", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentChanges: LocalChangesResponse = makeLocalChanges();

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return currentChanges;
      if (cmd === "get_world_partition_labels") {
        return { projectId: "proj-unreal", pluginConnected: false, items: [] };
      }
      if (cmd === "get_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return makeFileDiff({ path: req.path });
      }
      if (cmd === "add_local_ignore") {
        const req = (args as { request: { paths: string[] } }).request;
        currentChanges = {
          ...currentChanges,
          items: currentChanges.items.map((item) =>
            req.paths.includes(item.path)
              ? {
                  ...item,
                  category: "LOCAL_IGNORE",
                  isLocallyIgnored: true,
                  defaultSelected: false,
                }
              : item,
          ),
        };
        return ["Config/LocalScratch.ini", ...req.paths];
      }
      if (cmd === "remove_local_ignore") {
        const req = (args as { request: { paths: string[] } }).request;
        currentChanges = {
          ...currentChanges,
          items: currentChanges.items.map((item) =>
            req.paths.includes(item.path)
              ? {
                  ...item,
                  category: "OTHER",
                  isLocallyIgnored: false,
                  defaultSelected: true,
                }
              : item,
          ),
        };
        return [];
      }
      if (cmd === "revert_local_changes") {
        const req = (args as { request: { paths: string[] } }).request;
        currentChanges = {
          ...currentChanges,
          items: currentChanges.items.filter((i) => !req.paths.includes(i.path)),
        };
        return {
          projectId: "proj-unreal",
          revertedTrackedPaths: req.paths.filter((p) => p !== "docs/notes.md"),
          deletedUntrackedPaths: req.paths.filter((p) => p === "docs/notes.md"),
          unlockedLfsPaths: [],
          lfsUnlockWarnings: [],
        };
      }
      if (cmd === "commit_only") {
        return {
          projectId: "proj-unreal",
          commitHash: "1234567890abcdef",
          shortHash: "1234567",
          branch: "feature/PROJ-42",
          message: "PROJ-42 #comment Tune damping",
          appliedPrefix: "PROJ-42 #comment ",
          committedPaths: ["Source/Vehicles/Suspension.cpp"],
          unlockedLfsPaths: [],
          lfsUnlockWarnings: [],
        };
      }
      if (cmd === "commit_and_push") {
        throw makeAppError({
          category: "GIT_PUSH_REJECTED",
          stage: "push.send",
          title: "Push Rejected by Server",
          message: "Commit saved locally, but remote branch is ahead. Update from Server first.",
          recoveryActions: [{ kind: "UPDATE_FROM_SERVER" }],
        });
      }
      if (cmd === "push_unpushed") {
        return {
          projectId: "proj-unreal",
          remote: "origin",
          branch: "feature/PROJ-42",
          upstream: "origin/feature/PROJ-42",
          upToDate: false,
          pushedCommits: 2,
          pushResult: { remote: "origin", updates: [], done: true },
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
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("changes-flat-list")).toBeInTheDocument();
    });

    // 1. Add docs/notes.md to Local Ignore
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.changesAddLocalIgnore} docs/notes.md`,
      }),
    );
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("add_local_ignore", {
        request: { projectId: "proj-unreal", paths: ["docs/notes.md"] },
      });
      expect(screen.getByLabelText("Select docs/notes.md")).not.toBeChecked();
    });

    // 2. Remove Config/LocalScratch.ini from Local Ignore
    fireEvent.click(
      screen.getByRole("button", {
        name: `${MESSAGES.en.changesRemoveLocalIgnore} Config/LocalScratch.ini`,
      }),
    );
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("remove_local_ignore", {
        request: { projectId: "proj-unreal", paths: ["Config/LocalScratch.ini"] },
      });
    });

    // 3. Guarded Safe Revert opens confirmation modal first; only calls revert_local_changes after confirm
    fireEvent.click(
      screen.getByRole("button", { name: `${MESSAGES.en.changesRevertFile} docs/notes.md` }),
    );
    expect(screen.getByTestId("revert-confirm-dialog")).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("revert_local_changes", expect.anything());

    fireEvent.click(screen.getByTestId("revert-confirm-submit-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("revert_local_changes", {
        request: {
          projectId: "proj-unreal",
          paths: ["docs/notes.md"],
          confirmed: true,
        },
      });
    });

    // 4. Commit message auto-prefix preview & Commit Only
    expect(screen.getByTestId("commit-prefix-preview")).toHaveTextContent("PROJ-42 #comment");
    const msgInput = screen.getByPlaceholderText(MESSAGES.en.changesCommitPlaceholder);
    fireEvent.change(msgInput, { target: { value: "Tune damping" } });
    fireEvent.click(screen.getByTestId("commit-only-btn"));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("commit_only", {
        request: expect.objectContaining({
          projectId: "proj-unreal",
          message: "Tune damping",
          autoPrefix: true,
        }),
      });
      expect(screen.getByTestId("commit-status-banner")).toHaveTextContent("1234567");
    });

    // 5. Commit & Push non-fast-forward rejection surfaces StructuredErrorBanner with Update from Server recovery
    fireEvent.change(msgInput, { target: { value: "Follow-up tweak" } });
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toHaveTextContent(
        "Push Rejected by Server",
      );
      expect(
        screen.getByRole("button", { name: MESSAGES.en.recoveryUpdateFromServer }),
      ).toBeInTheDocument();
    });

    // 6. Push Unpushed commits
    fireEvent.click(screen.getByTestId("push-unpushed-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("push_unpushed", {
        request: { projectId: "proj-unreal", setUpstreamIfMissing: true },
      });
    });
  });

  it("renders inside Classic layout overlay dialog and supports Russian i18n", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(
      <App
        initialLocale="ru"
        initialState={{
          settings: { uiLayout: "classic", language: "ru" },
          projects: [makeProject()],
          dashboard: makeDashboard(),
          localChanges: makeLocalChanges(),
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("changes-view")).toBeInTheDocument();
    });

    expect(screen.getByText(MESSAGES.ru.changesTitle)).toBeInTheDocument();
    expect(screen.getByTestId("changes-group-LOCAL_IGNORE")).toHaveTextContent(
      MESSAGES.ru.changesCategoryLocalIgnore,
    );

    // Opening Revert confirmation modal and pressing Escape closes only the confirmation modal, not the Classic overlay
    fireEvent.click(screen.getByTestId("changes-revert-selected-btn"));
    expect(screen.getByTestId("revert-confirm-dialog")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("revert-confirm-dialog")).not.toBeInTheDocument();
    expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
  });

  it("isolates per-project state across project switches with overlapping paths and delayed IPC responses", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projA = makeProject({ id: "proj-a", name: "AlphaGame" });
    const projB = makeProject({ id: "proj-b", name: "BetaGame" });

    let resolveProjAList: ((val: LocalChangesResponse) => void) | null = null;
    let resolveProjBList: ((val: LocalChangesResponse) => void) | null = null;
    let projACalls = 0;

    const changesA = makeLocalChanges({
      projectId: "proj-a",
      items: [
        {
          ...makeLocalChanges().items[0],
          path: "Source/Shared.cpp",
        },
      ],
      totalCount: 1,
    });
    const changesB = makeLocalChanges({
      projectId: "proj-b",
      items: [
        {
          ...makeLocalChanges().items[0],
          path: "Source/Shared.cpp",
        },
        {
          ...makeLocalChanges().items[3],
          path: "Source/BetaOnly.cpp",
          category: "SOURCE",
        },
      ],
      totalCount: 2,
    });

    vi.mocked(invoke).mockImplementation((cmd, args) => {
      if (cmd === "get_app_info") {
        return Promise.resolve({ name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" });
      }
      if (cmd === "get_app_settings") return Promise.resolve(DEFAULT_SETTINGS_MOCK);
      if (cmd === "list_projects") return Promise.resolve({ version: 1, projects: [projA, projB] });
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return Promise.resolve(
          makeDashboard({ projectId: pid, projectName: pid === "proj-a" ? "AlphaGame" : "BetaGame" }),
        );
      }
      if (cmd === "list_branch_tree") {
        return Promise.resolve(makeBranchTree((args as { projectId: string }).projectId));
      }
      if (cmd === "list_lfs_locks") {
        return Promise.resolve(makeLfsLocks((args as { projectId: string }).projectId));
      }
      if (cmd === "list_local_changes") {
        const pid = (args as { projectId: string }).projectId;
        if (pid === "proj-a") {
          projACalls += 1;
          if (projACalls === 1) return Promise.resolve(changesA);
          return new Promise<LocalChangesResponse>((resolve) => {
            resolveProjAList = resolve;
          });
        }
        return new Promise<LocalChangesResponse>((resolve) => {
          resolveProjBList = resolve;
        });
      }
      if (cmd === "get_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return Promise.resolve(makeFileDiff({ path: req.path }));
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
          dashboard: makeDashboard({ projectId: "proj-a", projectName: "AlphaGame" }),
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("change-row-Source/Shared.cpp")).toBeInTheDocument();
    });

    // Type a commit message in Project A
    const msgInput = screen.getByPlaceholderText(MESSAGES.en.changesCommitPlaceholder);
    fireEvent.change(msgInput, { target: { value: "Alpha secret commit" } });
    expect(screen.getByTestId("commit-only-btn")).toBeEnabled();

    // Switch to Project B while its list_local_changes is still pending
    fireEvent.click(screen.getByRole("button", { name: /BetaGame/i }));

    // Immediately: old Project A paths & commit message MUST be cleared, and mutations disabled!
    await waitFor(() => {
      expect(screen.queryByTestId("change-row-Source/Shared.cpp")).not.toBeInTheDocument();
    });
    expect(screen.getByPlaceholderText(MESSAGES.en.changesCommitPlaceholder)).toHaveValue("");
    expect(screen.getByTestId("commit-only-btn")).toBeDisabled();
    expect(screen.getByTestId("changes-revert-selected-btn")).toBeDisabled();

    // Even if a delayed Project A response arrives now, it must NOT populate Project B's view!
    if (resolveProjAList) {
      (resolveProjAList as (val: LocalChangesResponse) => void)(changesA);
    }

    // Resolve Project B's list and confirm BetaGame's files load cleanly
    expect(resolveProjBList).not.toBeNull();
    resolveProjBList!(changesB);

    await waitFor(() => {
      expect(screen.getByTestId("change-row-Source/BetaOnly.cpp")).toBeInTheDocument();
    });
  });

  it("supports Open in Explorer, first push on a local branch without upstream, partial commit push-only retry, and Classic overlay recovery banners", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let committedOnce = false;
    let commitAndPushCalls = 0;

    const noUpstreamChanges = makeLocalChanges({
      branch: {
        oid: "95cc36763c49bd05229c0f0db0451fbbddacf167",
        head: "feature/NEW-99",
        upstream: null,
        ahead: null,
        behind: null,
        detached: false,
        initial: false,
      },
      suggestedCommitPrefix: "NEW-99 #comment ",
    });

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
          branch: noUpstreamChanges.branch,
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return noUpstreamChanges;
      if (cmd === "get_world_partition_labels") {
        return { projectId: "proj-unreal", pluginConnected: false, items: [] };
      }
      if (cmd === "get_file_diff") {
        const req = (args as { request: { path: string } }).request;
        return makeFileDiff({ path: req.path });
      }
      if (cmd === "reveal_in_explorer") return null;
      if (cmd === "commit_only") {
        committedOnce = true;
        return {
          projectId: "proj-unreal",
          commitHash: "aaaaaaaa11111111",
          shortHash: "aaaaaaa",
          branch: "feature/NEW-99",
          message: "NEW-99 #comment First local commit",
          appliedPrefix: "NEW-99 #comment ",
          committedPaths: ["Source/Vehicles/Suspension.cpp"],
          unlockedLfsPaths: [],
          lfsUnlockWarnings: [],
        };
      }
      if (cmd === "commit_and_push") {
        commitAndPushCalls += 1;
        // Simulate partial success: commit succeeded locally, then push failed with retryable + non-FF error
        throw makeAppError({
          category: "GIT_PUSH_REJECTED",
          stage: "commit_and_push.push",
          title: "Push Rejected After Local Commit",
          message: "Commit saved locally, but remote rejected push.",
          technical: {
            command: "git push --porcelain origin feature/NEW-99",
            exitCode: 1,
            stdoutTail: null,
            stderrTail: "non-fast-forward",
            filePath: null,
            lockingProcess: null,
            lockingProcesses: [],
            committedHash: "bbbbbbbb22222222",
            committedBranch: "feature/NEW-99",
          },
          recoveryActions: [{ kind: "UPDATE_FROM_SERVER" }, { kind: "RETRY" }],
        });
      }
      if (cmd === "push_unpushed") {
        return {
          projectId: "proj-unreal",
          remote: "origin",
          branch: "feature/NEW-99",
          upstream: "origin/feature/NEW-99",
          upToDate: false,
          pushedCommits: 1,
          pushResult: { remote: "origin", updates: [], done: true },
        };
      }
      if (cmd === "pull_from_server") {
        return {
          projectId: "proj-unreal",
          upToDate: true,
          targetRef: "origin/feature/NEW-99",
          targetCommit: "bbbbbbbb22222222",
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
          settings: { uiLayout: "classic" },
          projects: [makeProject()],
          dashboard: makeDashboard({ branch: noUpstreamChanges.branch }),
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("changes-flat-list")).toBeInTheDocument();
    });

    // 1. Open in Explorer action invokes reveal_in_explorer
    fireEvent.click(screen.getByTestId("reveal-explorer-Source/Vehicles/Suspension.cpp"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("reveal_in_explorer", {
        request: { projectId: "proj-unreal", path: "Source/Vehicles/Suspension.cpp" },
      });
    });

    // 2. Push Unpushed MUST be enabled on a local branch with commits and no upstream (ahead: null)
    const msgInput = screen.getByPlaceholderText(MESSAGES.en.changesCommitPlaceholder);
    fireEvent.change(msgInput, { target: { value: "First local commit" } });
    fireEvent.click(screen.getByTestId("commit-only-btn"));
    await waitFor(() => {
      expect(committedOnce).toBe(true);
    });

    const pushBtn = screen.getByTestId("push-unpushed-btn");
    expect(pushBtn).toBeEnabled();
    fireEvent.click(pushBtn);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("push_unpushed", {
        request: { projectId: "proj-unreal", setUpstreamIfMissing: true },
      });
    });

    // 3. Commit & Push partial success inside Classic overlay: banner renders INSIDE overlay dialog,
    //    commitMessage is cleared, Retry replays ONLY push_unpushed (not commit_and_push!),
    //    and Update from Server is clickable directly inside the Classic overlay!
    vi.mocked(invoke).mockClear();
    commitAndPushCalls = 0;

    fireEvent.change(msgInput, { target: { value: "Partial commit test" } });
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));

    const overlay = screen.getByTestId("classic-overlay-dialog");
    await waitFor(() => {
      expect(within(overlay).getByTestId("structured-error-banner")).toHaveTextContent(
        "Push Rejected After Local Commit",
      );
    });
    expect(msgInput).toHaveValue("");
    expect(commitAndPushCalls).toBe(1);

    // Click Retry -> MUST invoke push_unpushed bound to the original branch & commit OID, NEVER commit_and_push again!
    fireEvent.click(within(overlay).getByRole("button", { name: MESSAGES.en.recoveryRetry }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("push_unpushed", {
        request: {
          projectId: "proj-unreal",
          setUpstreamIfMissing: true,
          expectedBranch: "feature/NEW-99",
          expectedCommit: "bbbbbbbb22222222",
        },
      });
    });
    expect(commitAndPushCalls).toBe(1);

    // Trigger again and verify Update from Server is directly usable inside Classic overlay
    fireEvent.change(msgInput, { target: { value: "Trigger NFF inside Classic overlay" } });
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));
    await waitFor(() => {
      expect(
        within(overlay).getByRole("button", { name: MESSAGES.en.recoveryUpdateFromServer }),
      ).toBeInTheDocument();
    });
    fireEvent.click(
      within(overlay).getByRole("button", { name: MESSAGES.en.recoveryUpdateFromServer }),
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
    });
  });

  it("binds partial Commit & Push retry to original branch and commit even if current branch changes", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let currentBranch = "feature/NEW-99";
    const pushRequests: Array<Record<string, unknown>> = [];

    const makeBranchInfo = (name: string) => ({
      oid: name === "feature/NEW-99" ? "bbbbbbbb22222222" : "cccccccc33333333",
      head: name,
      upstream: null,
      ahead: null,
      behind: null,
      detached: false,
      initial: false,
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({ branch: makeBranchInfo(currentBranch) });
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
      if (cmd === "list_local_changes") {
        return makeLocalChanges({
          branch: makeBranchInfo(currentBranch),
          items: [makeLocalChanges().items[0]],
          totalCount: 1,
        });
      }
      if (cmd === "get_file_diff") return makeFileDiff();
      if (cmd === "commit_and_push") {
        throw makeAppError({
          category: "NETWORK",
          stage: "commit_and_push.push",
          title: "Push Failed After Local Commit",
          message: "Commit bbbbbbb was saved locally, but network timed out.",
          technical: {
            command: "git push --porcelain origin feature/NEW-99",
            exitCode: 128,
            stdoutTail: null,
            stderrTail: "connection reset",
            filePath: null,
            lockingProcess: null,
            lockingProcesses: [],
            committedHash: "bbbbbbbb22222222",
            committedBranch: "feature/NEW-99",
          },
          recoveryActions: [{ kind: "RETRY" }],
        });
      }
      if (cmd === "push_unpushed") {
        const req = (args as { request: Record<string, unknown> }).request;
        pushRequests.push(req);
        if (req.expectedBranch && req.expectedBranch !== currentBranch) {
          throw makeAppError({
            category: "INVALID_INPUT",
            stage: "push.branch_mismatch",
            title: "Active Branch Changed",
            message: `Expected branch '${String(req.expectedBranch)}', but repository is currently on '${currentBranch}'.`,
            recoveryActions: [{ kind: "COPY_DIAGNOSTIC_BUNDLE" }],
          });
        }
        return {
          projectId: "proj-unreal",
          remote: "origin",
          branch: currentBranch,
          upstream: `origin/${currentBranch}`,
          upToDate: false,
          pushedCommits: 1,
          pushResult: { remote: "origin", updates: [], done: true },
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
          dashboard: makeDashboard({ branch: makeBranchInfo("feature/NEW-99") }),
          activeView: "changes",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("changes-flat-list")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByPlaceholderText(MESSAGES.en.changesCommitPlaceholder), {
      target: { value: "Work on NEW-99" },
    });
    fireEvent.click(screen.getByTestId("commit-and-push-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("structured-error-banner")).toHaveTextContent(
        "Push Failed After Local Commit",
      );
    });

    // Simulate the user switching to another branch before clicking Retry!
    currentBranch = "feature/OTHER-200";
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRetry }));

    await waitFor(() => {
      expect(pushRequests).toHaveLength(1);
      expect(pushRequests[0]).toEqual({
        projectId: "proj-unreal",
        setUpstreamIfMissing: true,
        expectedBranch: "feature/NEW-99",
        expectedCommit: "bbbbbbbb22222222",
      });
      expect(screen.getByTestId("structured-error-banner")).toHaveTextContent(
        "Active Branch Changed",
      );
    });
  });
});
