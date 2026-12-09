import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type { ProjectUpdateEvent, WorldPartitionLabelsRequest } from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeBranchTree,
  makeDashboard,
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

const WP_ACTOR_PATH = "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset";
const WP_OBJECT_PATH = "Content/__ExternalObjects__/Maps/CityDistrict/0/FF/Obj02.uasset";

describe("WorldPartitionView", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("enumerates __ExternalActors__ and __ExternalObjects__ on a clean Unreal checkout, resolves async metadata, and supports search, folder filters, sorting, and diff/reveal actions", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const wpRequests: WorldPartitionLabelsRequest[] = [];
    const launchDiffCalls: unknown[] = [];
    const revealCalls: unknown[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard({ modifiedCount: 0 });
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      // Clean checkout: ZERO local working-tree modifications!
      if (cmd === "list_local_changes") return makeLocalChanges({ items: [], totalCount: 0 });
      if (cmd === "list_world_partition_assets") {
        return {
          projectId: "proj-unreal",
          isUnreal: true,
          pluginConnected: true,
          paths: [WP_ACTOR_PATH, WP_OBJECT_PATH],
          totalCount: 2,
        };
      }
      if (cmd === "get_world_partition_labels") {
        const req = (args as { request: WorldPartitionLabelsRequest }).request;
        wpRequests.push(req);
        return {
          projectId: req.projectId,
          pluginConnected: true,
          items: [
            {
              path: WP_ACTOR_PATH,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/Actor01",
              actorLabel: "HeroSpawnPoint",
              assetClass: "PlayerStart",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
            {
              path: WP_OBJECT_PATH,
              packagePath: "/Game/__ExternalObjects__/Maps/CityDistrict/0/FF/Obj02",
              actorLabel: "TrafficSplineComponent",
              assetClass: "SplineMeshComponent",
              outerMap: "/Game/Maps/CityDistrict",
              error: null,
            },
          ],
        };
      }
      if (cmd === "reveal_in_explorer") {
        revealCalls.push(args);
        return null;
      }
      if (cmd === "launch_file_diff") {
        launchDiffCalls.push(args);
        return {
          projectId: "proj-unreal",
          path: WP_ACTOR_PATH,
          method: "LIVE_UNREAL_EDITOR_PLUGIN",
          diffTool: {
            kind: "UNREAL_ASSET",
            diffCommand: null,
            mergeCommand: null,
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

    render(<App initialLocale="en" initialState={{ activeView: "world-partition" }} />);

    // Even on a 100% clean checkout, both __ExternalActors__ and __ExternalObjects__ appear with metadata
    await waitFor(() => {
      expect(screen.getByTestId("world-partition-table")).toBeInTheDocument();
      expect(screen.getByText("HeroSpawnPoint")).toBeInTheDocument();
      expect(screen.getByText("TrafficSplineComponent")).toBeInTheDocument();
    });

    const actorRow = screen.getByTestId(`world-partition-row-${WP_ACTOR_PATH}`);
    expect(within(actorRow).getByText(WP_ACTOR_PATH)).toBeInTheDocument();
    expect(within(actorRow).getByText("HeroSpawnPoint")).toBeInTheDocument();
    expect(within(actorRow).getByText("PlayerStart")).toBeInTheDocument();
    expect(within(actorRow).getByText("/Game/Maps/MainArena")).toBeInTheDocument();

    expect(wpRequests[0].paths).toEqual([WP_ACTOR_PATH, WP_OBJECT_PATH]);

    // Search by Level / Actor Label / Class on clean checkout
    const searchInput = screen.getByTestId("world-partition-search");
    fireEvent.change(searchInput, { target: { value: "CityDistrict" } });
    expect(screen.queryByTestId(`world-partition-row-${WP_ACTOR_PATH}`)).not.toBeInTheDocument();
    expect(screen.getByTestId(`world-partition-row-${WP_OBJECT_PATH}`)).toBeInTheDocument();

    // Clear search and verify folder filter pills
    fireEvent.change(searchInput, { target: { value: "" } });
    fireEvent.click(screen.getByTestId("world-partition-filter-actors"));
    expect(screen.getByTestId(`world-partition-row-${WP_ACTOR_PATH}`)).toBeInTheDocument();
    expect(screen.queryByTestId(`world-partition-row-${WP_OBJECT_PATH}`)).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("world-partition-filter-all"));
    expect(screen.getByTestId(`world-partition-row-${WP_OBJECT_PATH}`)).toBeInTheDocument();

    // Sort column toggle
    fireEvent.click(screen.getByTestId("world-partition-sort-actorLabel"));
    expect(
      screen.getByTestId("world-partition-sort-actorLabel").closest("th"),
    ).toHaveAttribute("aria-sort", "ascending");

    // Reveal in Explorer & Open Diff row actions
    fireEvent.click(
      within(screen.getByTestId(`world-partition-row-${WP_ACTOR_PATH}`)).getByRole("button", {
        name: MESSAGES.en.changesRevealInExplorer,
      }),
    );
    await waitFor(() => {
      expect(revealCalls.length).toBe(1);
    });

    fireEvent.click(
      within(screen.getByTestId(`world-partition-row-${WP_ACTOR_PATH}`)).getByRole("button", {
        name: MESSAGES.en.wpOpenDiff,
      }),
    );
    await waitFor(() => {
      expect(launchDiffCalls.length).toBe(1);
      expect(screen.getByTestId("world-partition-feedback")).toHaveTextContent(
        MESSAGES.en.changesDiffLaunchedPlugin,
      );
    });
  });

  it("automatically requeries metadata when GitQuayEditorPlugin transitions from offline to online while the view stays open", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const projectUpdateListeners: Array<(ev: { payload: ProjectUpdateEvent }) => void> = [];
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "project-update-event") {
        projectUpdateListeners.push(cb as unknown as (ev: { payload: ProjectUpdateEvent }) => void);
      }
      return () => {};
    });

    let pluginOnline = false;
    let labelQueryCount = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({
          pluginStatus: pluginOnline
            ? {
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
              }
            : { connected: false, session: null },
        });
      }
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return makeLocalChanges({ items: [], totalCount: 0 });
      if (cmd === "list_world_partition_assets") {
        return {
          projectId: "proj-unreal",
          isUnreal: true,
          pluginConnected: pluginOnline,
          paths: [WP_ACTOR_PATH],
          totalCount: 1,
        };
      }
      if (cmd === "get_world_partition_labels") {
        labelQueryCount += 1;
        const req = (args as { request: WorldPartitionLabelsRequest }).request;
        if (!pluginOnline) {
          return { projectId: req.projectId, pluginConnected: false, items: [] };
        }
        return {
          projectId: req.projectId,
          pluginConnected: true,
          items: [
            {
              path: WP_ACTOR_PATH,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/Actor01",
              actorLabel: "ReconnectedHeroActor",
              assetClass: "Character",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
          ],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "world-partition" }} />);

    // Initially offline: banner visible, file listed, metadata unresolved
    await waitFor(() => {
      expect(screen.getByTestId("world-partition-disconnected-banner")).toBeInTheDocument();
      expect(screen.getByTestId(`world-partition-row-${WP_ACTOR_PATH}`)).toBeInTheDocument();
    });
    expect(screen.queryByText("ReconnectedHeroActor")).not.toBeInTheDocument();
    const callsWhileOffline = labelQueryCount;

    // Unreal Editor starts and plugin connects -> backend emits PLUGIN_STATUS_CHANGED
    pluginOnline = true;
    act(() => {
      for (const listener of projectUpdateListeners) {
        listener({
          payload: {
            projectId: null,
            kind: "PLUGIN_STATUS_CHANGED",
            online: null,
          },
        });
      }
    });

    // Without clicking Refresh, badge turns Connected AND metadata automatically populates!
    await waitFor(() => {
      expect(screen.getByTestId("world-partition-plugin-status")).toHaveTextContent(
        MESSAGES.en.wpPluginConnectedBadge,
      );
      expect(screen.getByText("ReconnectedHeroActor")).toBeInTheDocument();
      expect(screen.getByText("Character")).toBeInTheDocument();
      expect(screen.getByText("/Game/Maps/MainArena")).toBeInTheDocument();
    });
    expect(labelQueryCount).toBeGreaterThan(callsWhileOffline);
  });

  it("renders graceful non-Unreal state and hides World Partition nav item for Generic Git projects", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    const genericProj = makeProject({
      id: "proj-generic",
      name: "BackendTools",
      adapterId: "generic",
      projectFile: null,
    });
    const genericDash = makeDashboard({
      projectId: "proj-generic",
      projectName: "BackendTools",
      adapterId: "generic",
      adapterDisplayName: "Generic Git",
      pluginStatus: { connected: false, session: null },
    });

    render(
      <App
        initialLocale="en"
        initialState={{
          settings: { uiLayout: "modern" },
          projects: [genericProj],
          activeProjectId: genericProj.id,
          dashboard: genericDash,
          branchTree: makeBranchTree("proj-generic"),
          activeView: "world-partition",
        }}
      />,
    );

    expect(await screen.findByTestId("world-partition-non-unreal")).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.en.wpNonUnrealTitle)).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: MESSAGES.en.navWorldPartition }),
    ).not.toBeInTheDocument();
  });

  it("shows graceful empty state when repository has no World Partition assets and supports manual path lookup", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const wpRequests: WorldPartitionLabelsRequest[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return makeLocalChanges({ items: [], totalCount: 0 });
      if (cmd === "list_world_partition_assets") {
        return {
          projectId: "proj-unreal",
          isUnreal: true,
          pluginConnected: true,
          paths: [],
          totalCount: 0,
        };
      }
      if (cmd === "get_world_partition_labels") {
        const req = (args as { request: WorldPartitionLabelsRequest }).request;
        wpRequests.push(req);
        return {
          projectId: req.projectId,
          pluginConnected: true,
          items: [
            {
              path: WP_ACTOR_PATH,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/Actor01",
              actorLabel: "ManualResolvedLamp",
              assetClass: "PointLight",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
          ],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "world-partition" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("world-partition-empty")).toBeInTheDocument();
    });

    // Invalid path shows validation message
    fireEvent.change(screen.getByTestId("world-partition-lookup-input"), {
      target: { value: "Source/MyActor.cpp" },
    });
    fireEvent.click(screen.getByTestId("world-partition-lookup-btn"));
    expect(screen.getByText(MESSAGES.en.wpLookupInvalidPath)).toBeInTheDocument();

    // Valid __ExternalActors__ path resolves via plugin
    fireEvent.change(screen.getByTestId("world-partition-lookup-input"), {
      target: { value: WP_ACTOR_PATH },
    });
    fireEvent.click(screen.getByTestId("world-partition-lookup-btn"));

    await waitFor(() => {
      expect(screen.getByText("ManualResolvedLamp")).toBeInTheDocument();
      expect(screen.getByText("PointLight")).toBeInTheDocument();
    });
    expect(wpRequests.at(-1)?.paths).toEqual([WP_ACTOR_PATH]);
  });

  it("rejects absolute Explorer paths and backend-rejected manual paths without polluting inventory or breaking Refresh", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const wpRequests: WorldPartitionLabelsRequest[] = [];
    const BAD_REL_PATH = "Content/__ExternalActors__/Maps/MainArena/Bad/Rejected.uasset";

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "list_local_changes") return makeLocalChanges({ items: [], totalCount: 0 });
      if (cmd === "list_world_partition_assets") {
        return {
          projectId: "proj-unreal",
          isUnreal: true,
          pluginConnected: true,
          paths: [WP_ACTOR_PATH],
          totalCount: 1,
        };
      }
      if (cmd === "get_world_partition_labels") {
        const req = (args as { request: WorldPartitionLabelsRequest }).request;
        wpRequests.push(req);
        if (req.paths.includes(BAD_REL_PATH)) {
          throw {
            category: "INVALID_INPUT",
            stage: "world_partition.labels.validate",
            title: "Invalid Path",
            message: "Path rejected by backend validator.",
            technical: {
              command: null,
              exitCode: null,
              stdoutTail: null,
              stderrTail: null,
              filePath: null,
              lockingProcess: null,
              lockingProcesses: [],
            },
            recoveryActions: [],
            recoverable: true,
          };
        }
        return {
          projectId: req.projectId,
          pluginConnected: true,
          items: [
            {
              path: WP_ACTOR_PATH,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/Actor01",
              actorLabel: "HealthyHeroActor",
              assetClass: "PlayerStart",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
          ],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "world-partition" }} />);

    await waitFor(() => {
      expect(screen.getByText("HealthyHeroActor")).toBeInTheDocument();
    });
    const requestsBeforeManual = wpRequests.length;

    // 1. Absolute Windows Explorer path containing __ExternalActors__ is rejected client-side
    fireEvent.change(screen.getByTestId("world-partition-lookup-input"), {
      target: {
        value: "C:\\Projects\\StarlightGame\\Content\\__ExternalActors__\\Maps\\Main\\A.uasset",
      },
    });
    fireEvent.click(screen.getByTestId("world-partition-lookup-btn"));
    expect(screen.getByText(MESSAGES.en.wpLookupInvalidPath)).toBeInTheDocument();
    expect(wpRequests.length).toBe(requestsBeforeManual);

    // 2. Relative path rejected by backend shows inline error without polluting extraPaths
    fireEvent.change(screen.getByTestId("world-partition-lookup-input"), {
      target: { value: BAD_REL_PATH },
    });
    fireEvent.click(screen.getByTestId("world-partition-lookup-btn"));
    await waitFor(() => {
      expect(screen.getByText("Path rejected by backend validator.")).toBeInTheDocument();
    });

    // Normal table row remains healthy, and clicking Refresh succeeds without sending BAD_REL_PATH!
    expect(screen.getByText("HealthyHeroActor")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("world-partition-refresh-btn"));
    await waitFor(() => {
      expect(wpRequests.at(-1)?.paths).toEqual([WP_ACTOR_PATH]);
    });
    expect(screen.getByText("HealthyHeroActor")).toBeInTheDocument();
  });

  it("uses repo-wide listLocalChanges only to annotate the selected project's scoped inventory and never leaks modified sibling-project assets", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const GAME_A_ACTOR = "GameA/Content/__ExternalActors__/Maps/MainArena/A/BC/ActorA.uasset";
    const GAME_B_ACTOR = "GameB/Content/__ExternalActors__/Maps/MainArena/A/BC/ActorB.uasset";
    const wpRequests: WorldPartitionLabelsRequest[] = [];

    const gameAProject = makeProject({
      id: "proj-game-a",
      name: "GameA",
      path: "E:/Projects/Monorepo",
      projectFile: "E:/Projects/Monorepo/GameA/GameA.uproject",
      adapterId: "unreal",
    });

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [gameAProject] };
      if (cmd === "get_project_dashboard") {
        return makeDashboard({ projectId: "proj-game-a", projectName: "GameA", modifiedCount: 2 });
      }
      if (cmd === "list_branch_tree") return makeBranchTree("proj-game-a");
      if (cmd === "list_lfs_locks") return makeLfsLocks("proj-game-a");
      // Repo-wide git status reports BOTH GameA and sibling GameB modified external actors!
      if (cmd === "list_local_changes") {
        return makeLocalChanges({
          projectId: "proj-game-a",
          totalCount: 2,
          items: [
            {
              path: GAME_A_ACTOR,
              origPath: null,
              kind: "ORDINARY",
              xy: ".M",
              indexStatus: ".",
              worktreeStatus: "M",
              staged: false,
              unstaged: true,
              isUntracked: false,
              isUnmerged: false,
              isBinaryAsset: true,
              category: "CONTENT",
              isLocallyIgnored: false,
              defaultSelected: true,
              score: null,
            },
            {
              path: GAME_B_ACTOR,
              origPath: null,
              kind: "ORDINARY",
              xy: ".M",
              indexStatus: ".",
              worktreeStatus: "M",
              staged: false,
              unstaged: true,
              isUntracked: false,
              isUnmerged: false,
              isBinaryAsset: true,
              category: "CONTENT",
              isLocallyIgnored: false,
              defaultSelected: true,
              score: null,
            },
          ],
        });
      }
      // Backend scopes inventory strictly to GameA.
      if (cmd === "list_world_partition_assets") {
        return {
          projectId: "proj-game-a",
          isUnreal: true,
          pluginConnected: true,
          paths: [GAME_A_ACTOR],
          totalCount: 1,
        };
      }
      if (cmd === "get_world_partition_labels") {
        const req = (args as { request: WorldPartitionLabelsRequest }).request;
        wpRequests.push(req);
        return {
          projectId: req.projectId,
          pluginConnected: true,
          items: [
            {
              path: GAME_A_ACTOR,
              packagePath: "/Game/__ExternalActors__/Maps/MainArena/A/BC/ActorA",
              actorLabel: "GameAScopedActor",
              assetClass: "StaticMeshActor",
              outerMap: "/Game/Maps/MainArena",
              error: null,
            },
          ],
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "world-partition" }} />);

    // GameA's modified actor appears with metadata AND its local-change "M" badge
    await waitFor(() => {
      expect(screen.getByText("GameAScopedActor")).toBeInTheDocument();
    });
    const gameARow = screen.getByTestId(`world-partition-row-${GAME_A_ACTOR}`);
    expect(within(gameARow).getByText("M")).toBeInTheDocument();

    // Sibling GameB's modified actor MUST NOT appear in GameA's table or metadata queries!
    expect(screen.queryByTestId(`world-partition-row-${GAME_B_ACTOR}`)).not.toBeInTheDocument();
    expect(screen.queryByText(GAME_B_ACTOR)).not.toBeInTheDocument();
    expect(wpRequests.length).toBeGreaterThanOrEqual(1);
    for (const req of wpRequests) {
      expect(req.paths).toEqual([GAME_A_ACTOR]);
    }
  });
});
