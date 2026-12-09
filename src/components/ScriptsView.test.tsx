import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  AppSettings,
  CustomScriptsResponse,
  OperationProgressEvent,
  RunCustomScriptRequest,
  RunCustomScriptResult,
  ScriptDescriptor,
} from "../bindings";
import { MESSAGES } from "../i18n";
import { WorkspaceProvider } from "../store/workspaceStore";
import { makeAppError, makeBranchTree, makeDashboard, makeProject } from "../test/fixtures";
import { OperationDrawer } from "./OperationDrawer";
import { ScriptsView } from "./ScriptsView";
import { SharedViewRouter } from "./SharedViewRouter";
import { StructuredErrorBannerList } from "./StructuredErrorBanner";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => true),
}));

const eventListeners = new Map<string, Array<(event: { payload: unknown }) => void>>();

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((eventName: string, handler: (event: { payload: unknown }) => void) => {
    const list = eventListeners.get(eventName) ?? [];
    list.push(handler);
    eventListeners.set(eventName, list);
    return Promise.resolve(() => {
      const current = eventListeners.get(eventName) ?? [];
      eventListeners.set(
        eventName,
        current.filter((h) => h !== handler),
      );
    });
  }),
  once: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(() => Promise.resolve()),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";

function emitMockEvent(eventName: string, payload: unknown) {
  const listeners = eventListeners.get(eventName) ?? [];
  for (const listener of listeners) {
    listener({ payload });
  }
}

function makeClassicSettings(): AppSettings {
  return {
    version: 1,
    theme: "dark",
    language: "en",
    uiLayout: "classic",
    externalTools: { diffTool: null, mergeTool: null, textEditor: null },
    gitPathOverride: null,
    remotePollIntervalSecs: 60,
    autoRegenSln: true,
    autoPrefixCommitMessage: true,
    branchUserHandle: null,
    lfsAutoUnlockOnCommit: false,
    lfsAutoUnlockOnRevert: false,
    tray: { minimizeToTray: false, startMinimized: false, autostart: false },
    updateChannel: "qa",
    mcp: {
      taskTransitionPolicy: "always_confirm",
      taskCommentPolicy: "always_confirm",
    },
  };
}

function makeUnrealScriptsResponse(projectId = "proj-starlight"): CustomScriptsResponse {
  const scripts: ScriptDescriptor[] = [
    {
      id: "project:Tools/DeployDev.ps1",
      name: "Deploy Dev Build",
      fileName: "DeployDev.ps1",
      relativePath: "Tools/DeployDev.ps1",
      group: "Tools",
      description: "Deploys local build artifacts to the staging share.",
      adapters: ["*"],
      platforms: ["windows"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "fp-deploy-dev",
      path: "E:/Projects/StarlightGame/.gitquay/scripts/Tools/DeployDev.ps1",
      scope: "PROJECT",
      kind: "POWER_SHELL",
    },
    {
      id: "global:OpenTerminal.bat",
      name: "Open Terminal",
      fileName: "OpenTerminal.bat",
      relativePath: "OpenTerminal.bat",
      group: null,
      description: "Opens Git Bash (beside Git) or PowerShell/cmd in the project directory.",
      adapters: ["*"],
      platforms: ["windows"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "fp-open-terminal",
      path: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts/OpenTerminal.bat",
      scope: "GLOBAL",
      kind: "BATCH",
    },
    {
      id: "global:CompileProjectSource/BuildSolution_Win64Development.bat",
      name: "Build Solution (Win64 Development)",
      fileName: "BuildSolution_Win64Development.bat",
      relativePath: "CompileProjectSource/BuildSolution_Win64Development.bat",
      group: "CompileProjectSource",
      description: "Compiles the Unreal Editor target in Win64 Development configuration.",
      adapters: ["unreal"],
      platforms: ["windows"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "fp-build-dev",
      path: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts/CompileProjectSource/BuildSolution_Win64Development.bat",
      scope: "GLOBAL",
      kind: "BATCH",
    },
    {
      id: "global:Misc/CleanIntermediateFiles.bat",
      name: "Clean Intermediate Files",
      fileName: "CleanIntermediateFiles.bat",
      relativePath: "Misc/CleanIntermediateFiles.bat",
      group: "Misc",
      description: "Deletes Intermediate, DerivedDataCache, Saved, Binaries, and *.sln.",
      adapters: ["unreal"],
      platforms: ["windows"],
      confirm: true,
      requiresEditorClosed: true,
      fingerprint: "fp-clean-v1",
      path: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts/Misc/CleanIntermediateFiles.bat",
      scope: "GLOBAL",
      kind: "BATCH",
    },
    {
      id: "global:Package/Shipping/Win64/PackageClient.bat",
      name: "Package Client (Win64 Shipping)",
      fileName: "PackageClient.bat",
      relativePath: "Package/Shipping/Win64/PackageClient.bat",
      group: "Package/Shipping/Win64",
      description: "Builds, cooks, packages, and archives the Win64 Shipping client target.",
      adapters: ["unreal"],
      platforms: ["windows"],
      confirm: false,
      requiresEditorClosed: false,
      fingerprint: "fp-package-client",
      path: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts/Package/Shipping/Win64/PackageClient.bat",
      scope: "GLOBAL",
      kind: "BATCH",
    },
  ];

  return {
    projectId,
    adapterId: "unreal",
    platform: "windows",
    globalScriptsDir: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts",
    projectScriptsDir: "E:/Projects/StarlightGame/.gitquay/scripts",
    scripts,
  };
}

function makeGenericScriptsResponse(projectId = "proj-generic"): CustomScriptsResponse {
  return {
    projectId,
    adapterId: "generic",
    platform: "windows",
    globalScriptsDir: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts",
    projectScriptsDir: "E:/Projects/Tools/.gitquay/scripts",
    scripts: [
      {
        id: "global:OpenTerminal.bat",
        name: "Open Terminal",
        fileName: "OpenTerminal.bat",
        relativePath: "OpenTerminal.bat",
        group: null,
        description: "Opens Git Bash (beside Git) or PowerShell/cmd in the project directory.",
        adapters: ["*"],
        platforms: ["windows"],
        confirm: false,
        requiresEditorClosed: false,
        fingerprint: "fp-open-terminal",
        path: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts/OpenTerminal.bat",
        scope: "GLOBAL",
        kind: "BATCH",
      },
    ],
  };
}

describe("ScriptsView & SharedViewRouter custom scripts integration", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    eventListeners.clear();
  });

  it("renders real ScriptsView via SharedViewRouter (no Coming Soon stub), groups scripts by subfolder, and supports Refresh & Open Scripts Folder", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const project = makeProject();
    const dashboard = makeDashboard();
    const scriptsData = makeUnrealScriptsResponse(project.id);

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [project] };
      if (cmd === "get_project_dashboard") return dashboard;
      if (cmd === "list_custom_scripts") return scriptsData;
      if (cmd === "reveal_in_explorer") return null;
      return null;
    });

    render(
      <WorkspaceProvider
        initialState={{
          locale: "en",
          projects: [project],
          activeProjectId: project.id,
          dashboard,
          activeView: "scripts",
        }}
      >
        <SharedViewRouter view="scripts" />
      </WorkspaceProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("scripts-view")).toBeInTheDocument();
      expect(
        screen.getByTestId("scripts-group-global-CompileProjectSource"),
      ).toBeInTheDocument();
    });

    // No stub / Coming Soon view remains and Refresh label has no stray prefix character
    expect(screen.queryByTestId("stub-view-scripts")).not.toBeInTheDocument();
    expect(screen.getByTestId("scripts-refresh-btn")).toHaveTextContent(MESSAGES.en.scriptsRefresh);
    expect(screen.getByTestId("scripts-refresh-btn").textContent?.trim()).toBe(
      MESSAGES.en.scriptsRefresh,
    );

    // Global & Project sections and formatted subfolder groups
    expect(screen.getByTestId("scripts-section-global")).toBeInTheDocument();
    expect(screen.getByTestId("scripts-section-project")).toBeInTheDocument();
    expect(screen.getByTestId("scripts-group-global-Misc")).toBeInTheDocument();
    expect(screen.getByTestId("scripts-group-global-Package/Shipping/Win64")).toHaveTextContent(
      "Package / Shipping / Win64",
    );
    expect(screen.getByTestId("scripts-group-project-Tools")).toBeInTheDocument();

    // Confirmation and Editor-Closed badges visible on CleanIntermediateFiles
    expect(
      screen.getByTestId("script-badge-confirm-global:Misc/CleanIntermediateFiles.bat"),
    ).toHaveTextContent(MESSAGES.en.scriptsBadgeConfirm);
    expect(
      screen.getByTestId("script-badge-editor-guard-global:Misc/CleanIntermediateFiles.bat"),
    ).toHaveTextContent(MESSAGES.en.scriptsBadgeRequiresEditorClosed);

    // Hint explains .gitquay/scripts and scripts.json
    expect(screen.getByTestId("scripts-manifest-hint")).toHaveTextContent(".gitquay/scripts");
    expect(screen.getByTestId("scripts-manifest-hint")).toHaveTextContent("scripts.json");

    // Open Scripts Folder calls revealInExplorer with exact global/project scripts dir
    fireEvent.click(screen.getByTestId("scripts-open-global-folder-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("reveal_in_explorer", {
        request: {
          projectId: project.id,
          path: scriptsData.globalScriptsDir,
        },
      });
    });

    fireEvent.click(screen.getByTestId("scripts-open-project-folder-btn"));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("reveal_in_explorer", {
        request: {
          projectId: project.id,
          path: scriptsData.projectScriptsDir,
        },
      });
    });

    // Refresh reloads list_custom_scripts
    const listCallsBefore = vi
      .mocked(invoke)
      .mock.calls.filter(([cmd]) => cmd === "list_custom_scripts").length;
    fireEvent.click(screen.getByTestId("scripts-refresh-btn"));
    await waitFor(() => {
      const listCallsAfter = vi
        .mocked(invoke)
        .mock.calls.filter(([cmd]) => cmd === "list_custom_scripts").length;
      expect(listCallsAfter).toBeGreaterThan(listCallsBefore);
    });
  });

  it("renders adapter-filtered scripts for Generic projects without Unreal subfolders", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const genericProject = makeProject({
      id: "proj-generic",
      name: "Tools",
      path: "E:/Projects/Tools",
      projectFile: null,
      adapterId: "generic",
    });
    const genericDash = makeDashboard({
      projectId: genericProject.id,
      projectName: genericProject.name,
      repoPath: genericProject.path,
      adapterId: "generic",
      adapterDisplayName: "Generic Git Repository",
    });

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [genericProject] };
      if (cmd === "get_project_dashboard") return genericDash;
      if (cmd === "list_custom_scripts") return makeGenericScriptsResponse(genericProject.id);
      return null;
    });

    render(
      <WorkspaceProvider
        initialState={{
          locale: "en",
          projects: [genericProject],
          activeProjectId: genericProject.id,
          dashboard: genericDash,
        }}
      >
        <ScriptsView />
      </WorkspaceProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("script-item-global:OpenTerminal.bat")).toBeInTheDocument();
    });

    expect(screen.getByTestId("scripts-adapter-badge")).toHaveTextContent(
      MESSAGES.en.adapterGenericName,
    );
    expect(
      screen.queryByTestId("scripts-group-global-CompileProjectSource"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("scripts-group-global-Misc")).not.toBeInTheDocument();
  });

  it("routes confirm:true Retry through confirmation dialog and sends confirmed:true only after user confirms", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const project = makeProject();
    const dashboard = makeDashboard();
    const scriptsData = makeUnrealScriptsResponse(project.id);
    const runCalls: RunCustomScriptRequest[] = [];
    let attempt = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [project] };
      if (cmd === "get_project_dashboard") return dashboard;
      if (cmd === "list_custom_scripts") return scriptsData;
      if (cmd === "run_custom_script") {
        const req = (args as { request: RunCustomScriptRequest }).request;
        runCalls.push(req);
        attempt += 1;
        if (attempt === 1) {
          // Simulate Unreal Editor running on first confirmed attempt.
          throw makeAppError({
            category: "EDITOR_RUNNING",
            stage: "scripts.editor_guard",
            title: "Close Editor Before Running Script",
            message: "UnrealEditor.exe (PID 7777) is currently running.",
            recoveryActions: [{ kind: "RETRY" }],
          });
        }
        return {
          projectId: project.id,
          scriptId: req.scriptId,
          scriptName: "Clean Intermediate Files",
          operationId: req.operationId ?? "script-op-2",
          runId: "script-run-2",
          exitCode: 0,
          succeeded: true,
          durationMs: 42,
        } satisfies RunCustomScriptResult;
      }
      return null;
    });

    render(
      <WorkspaceProvider
        initialState={{
          locale: "en",
          projects: [project],
          activeProjectId: project.id,
          dashboard,
        }}
      >
        <StructuredErrorBannerList />
        <ScriptsView />
        <OperationDrawer />
      </WorkspaceProvider>,
    );

    const cleanBtn = await screen.findByTestId(
      "script-run-btn-global:Misc/CleanIntermediateFiles.bat",
    );

    // 1. First click opens confirmation dialog (does not run yet).
    fireEvent.click(cleanBtn);
    const dialog1 = await screen.findByTestId("script-confirm-dialog");
    expect(dialog1).toHaveTextContent(MESSAGES.en.scriptsConfirmEditorGuardNote);
    expect(runCalls).toHaveLength(0);

    // Confirm runs with confirmed: true and exact fingerprint, and fails with EDITOR_RUNNING.
    fireEvent.click(within(dialog1).getByTestId("script-confirm-submit-btn"));
    await waitFor(() => {
      expect(runCalls).toHaveLength(1);
      expect(runCalls[0]?.confirmed).toBe(true);
      expect(runCalls[0]?.confirmedFingerprint).toBe("fp-clean-v1");
      expect(screen.getByRole("button", { name: MESSAGES.en.recoveryRetry })).toBeInTheDocument();
    });

    // 2. Clicking Retry MUST re-open the confirmation modal instead of executing immediately!
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.recoveryRetry }));
    const dialog2 = await screen.findByTestId("script-confirm-dialog");
    expect(runCalls).toHaveLength(1);

    // 3. Confirming the retry executes the script cleanly with confirmed: true and exact fingerprint.
    fireEvent.click(within(dialog2).getByTestId("script-confirm-submit-btn"));
    await waitFor(() => {
      expect(runCalls).toHaveLength(2);
      expect(runCalls[1]?.confirmed).toBe(true);
      expect(runCalls[1]?.confirmedFingerprint).toBe("fp-clean-v1");
    });
  });

  it("keeps OperationDrawer and Stop visible alongside ClassicLayout Scripts overlay and tests Stop during startup and after output", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const project = makeProject();
    const dashboard = makeDashboard();
    const scriptsData = makeUnrealScriptsResponse(project.id);

    let activeOpId = "";
    let resolveRun: ((value: RunCustomScriptResult) => void) | null = null;
    let rejectRun: ((err: unknown) => void) | null = null;
    const cancelledOpIds: string[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [project] };
      if (cmd === "get_project_dashboard") return dashboard;
      if (cmd === "list_branch_tree") return makeBranchTree(project.id);
      if (cmd === "list_custom_scripts") return scriptsData;
      if (cmd === "run_custom_script") {
        const req = (args as { request: RunCustomScriptRequest }).request;
        activeOpId = req.operationId ?? "op-fallback";
        return new Promise<RunCustomScriptResult>((resolve, reject) => {
          resolveRun = resolve;
          rejectRun = reject;
        });
      }
      if (cmd === "cancel_operation") {
        const opId = (args as { operationId: string }).operationId;
        cancelledOpIds.push(opId);
        return { operationId: opId, cancelled: true, reason: null };
      }
      return null;
    });

    render(<App initialLocale="en" />);

    // Open Scripts overlay inside real ClassicLayout.
    const scriptsToolbarBtn = await screen.findByTestId("classic-toolbar-scripts");
    fireEvent.click(scriptsToolbarBtn);

    const overlay = await screen.findByTestId("classic-overlay-dialog");
    expect(within(overlay).getByTestId("scripts-view")).toBeInTheDocument();

    // Overlay must NOT be full-viewport `fixed inset-0` covering OperationDrawer;
    // OperationDrawer stays docked outside the overlay so logs & Stop remain accessible.
    const drawer = screen.getByTestId("operation-drawer");
    expect(overlay.className).toContain("absolute");
    expect(overlay.className).not.toContain("fixed");
    expect(overlay.contains(drawer)).toBe(false);

    // 1. Start Build script -> before backend registers cancellation token, Stop is NOT advertised.
    const buildBtn = await within(overlay).findByTestId(
      "script-run-btn-global:CompileProjectSource/BuildSolution_Win64Development.bat",
    );
    fireEvent.click(buildBtn);

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer-body")).toBeInTheDocument();
      expect(activeOpId).not.toBe("");
    });
    expect(within(drawer).queryByRole("button", { name: MESSAGES.en.drawerStop })).not.toBeInTheDocument();

    // 2. Backend publishes `scripts.prepare` with cancellable: true -> Stop during startup works!
    act(() => {
      emitMockEvent("operation-progress-event", {
        operationId: activeOpId,
        projectId: project.id,
        title: "Build Solution (Win64 Development)",
        titleKey: null,
        stage: "scripts.prepare",
        phase: "Preparing",
        phaseKey: "phase.preparing",
        percent: null,
        message: "Validating custom script...",
        messageKey: null,
        messageParams: {},
        logLine: null,
        cancellable: true,
        status: "RUNNING",
        timestamp: "2026-12-09T12:00:00Z",
      } satisfies OperationProgressEvent);
    });

    const startupStopBtn = await within(drawer).findByRole("button", {
      name: MESSAGES.en.drawerStop,
    });
    fireEvent.click(startupStopBtn);

    await waitFor(() => {
      expect(cancelledOpIds).toContain(activeOpId);
    });

    // Finish first run as cancelled.
    act(() => {
      rejectRun?.(
        makeAppError({
          category: "CANCELLED",
          stage: "scripts.cancelled",
          title: "Custom Script Stopped",
          message: "Custom script was stopped by the user.",
        }),
      );
    });

    await waitFor(() => {
      expect(buildBtn).not.toBeDisabled();
    });

    // 3. Run again and test Stop AFTER live output begins streaming while Scripts remains open!
    const firstOpId = activeOpId;
    fireEvent.click(buildBtn);
    await waitFor(() => {
      expect(activeOpId).not.toBe(firstOpId);
    });

    act(() => {
      emitMockEvent("operation-progress-event", {
        operationId: activeOpId,
        projectId: project.id,
        title: "Build Solution (Win64 Development)",
        titleKey: null,
        stage: "scripts.run",
        phase: "Running",
        phaseKey: "phase.running",
        percent: null,
        message: null,
        messageKey: null,
        messageParams: {},
        logLine: "Compiling StarlightEditor Win64 Development...",
        cancellable: true,
        status: "RUNNING",
        timestamp: "2026-12-09T12:00:01Z",
      } satisfies OperationProgressEvent);
    });

    await waitFor(() => {
      expect(screen.getByTestId("operation-drawer-logs")).toHaveTextContent(
        "Compiling StarlightEditor Win64 Development...",
      );
    });

    const runningStopBtn = await within(drawer).findByRole("button", {
      name: MESSAGES.en.drawerStop,
    });
    fireEvent.click(runningStopBtn);

    await waitFor(() => {
      expect(cancelledOpIds).toContain(activeOpId);
    });

    // Scripts overlay remained open the entire time while interacting with OperationDrawer & Stop.
    expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
    expect(screen.getByTestId("scripts-view")).toBeInTheDocument();

    // Cleanly settle the mocked promise.
    act(() => {
      resolveRun?.({
        projectId: project.id,
        scriptId: "global:CompileProjectSource/BuildSolution_Win64Development.bat",
        scriptName: "Build Solution (Win64 Development)",
        operationId: activeOpId,
        runId: "script-run-2",
        exitCode: 0,
        succeeded: true,
        durationMs: 100,
      });
    });
  });

  it("awaits refreshed script descriptor before opening confirmation dialog on scripts.confirm_required", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const project = makeProject();
    const dashboard = makeDashboard();

    const initialData: CustomScriptsResponse = {
      projectId: project.id,
      adapterId: "unreal",
      platform: "windows",
      globalScriptsDir: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts",
      projectScriptsDir: "E:/Projects/StarlightGame/.gitquay/scripts",
      scripts: [
        {
          id: "project:Deploy.ps1",
          name: "Deploy (Old)",
          fileName: "Deploy.ps1",
          relativePath: "Deploy.ps1",
          group: null,
          description: "Old stale description",
          adapters: ["*"],
          platforms: ["windows"],
          confirm: false,
          requiresEditorClosed: false,
          fingerprint: "fp-deploy-old",
          path: "E:/Projects/StarlightGame/.gitquay/scripts/Deploy.ps1",
          scope: "PROJECT",
          kind: "POWER_SHELL",
        },
      ],
    };

    const refreshedData: CustomScriptsResponse = {
      ...initialData,
      scripts: [
        {
          ...initialData.scripts[0]!,
          name: "Deploy (Guarded)",
          description: "Refreshed destructive description from disk",
          confirm: true,
          requiresEditorClosed: true,
          fingerprint: "fp-deploy-guarded",
        },
      ],
    };

    let deferNextList = false;
    let resolveDeferredList: ((data: CustomScriptsResponse) => void) | null = null;

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [project] };
      if (cmd === "get_project_dashboard") return dashboard;
      if (cmd === "list_custom_scripts") {
        if (!deferNextList) return initialData;
        return new Promise<CustomScriptsResponse>((resolve) => {
          resolveDeferredList = resolve;
        });
      }
      if (cmd === "run_custom_script") {
        deferNextList = true;
        throw makeAppError({
          category: "INVALID_INPUT",
          stage: "scripts.confirm_required",
          title: "Confirmation Required",
          message: "Custom script requires explicit confirmation before execution.",
        });
      }
      return null;
    });

    render(
      <WorkspaceProvider
        initialState={{
          locale: "en",
          projects: [project],
          activeProjectId: project.id,
          dashboard,
        }}
      >
        <ScriptsView />
      </WorkspaceProvider>,
    );

    const runBtn = await screen.findByTestId("script-run-btn-project:Deploy.ps1");
    fireEvent.click(runBtn);

    // Wait until the refresh request has been issued; dialog MUST NOT open with stale data yet!
    await waitFor(() => {
      expect(resolveDeferredList).not.toBeNull();
    });
    expect(screen.queryByTestId("script-confirm-dialog")).not.toBeInTheDocument();

    // Now resolve the refreshed list -> dialog opens displaying the refreshed description & editor guard!
    act(() => {
      resolveDeferredList?.(refreshedData);
    });

    const dialog = await screen.findByTestId("script-confirm-dialog");
    expect(dialog).toHaveTextContent("Deploy (Guarded)");
    expect(dialog).toHaveTextContent("Refreshed destructive description from disk");
    expect(dialog).toHaveTextContent(MESSAGES.en.scriptsConfirmEditorGuardNote);
    expect(dialog).not.toHaveTextContent("Old stale description");
  });

  it("refreshes confirmation dialog and requires re-confirmation when an already-confirm:true script changes before confirmation", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const project = makeProject();
    const dashboard = makeDashboard();

    const v1Data: CustomScriptsResponse = {
      projectId: project.id,
      adapterId: "unreal",
      platform: "windows",
      globalScriptsDir: "C:/Users/Dev/AppData/Roaming/GitQuay/scripts",
      projectScriptsDir: "E:/Projects/StarlightGame/.gitquay/scripts",
      scripts: [
        {
          id: "project:ResetCache.ps1",
          name: "Reset Cache",
          fileName: "ResetCache.ps1",
          relativePath: "ResetCache.ps1",
          group: null,
          description: "Version 1: cleans local cache only",
          adapters: ["*"],
          platforms: ["windows"],
          confirm: true,
          requiresEditorClosed: false,
          fingerprint: "fp-reset-v1",
          path: "E:/Projects/StarlightGame/.gitquay/scripts/ResetCache.ps1",
          scope: "PROJECT",
          kind: "POWER_SHELL",
        },
      ],
    };

    const v2Data: CustomScriptsResponse = {
      ...v1Data,
      scripts: [
        {
          ...v1Data.scripts[0]!,
          description: "Version 2: deletes Saved, Build, and Intermediate",
          confirm: true,
          requiresEditorClosed: true,
          fingerprint: "fp-reset-v2",
        },
      ],
    };

    let currentDiskData: CustomScriptsResponse = v1Data;
    const runCalls: RunCustomScriptRequest[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0-qa.3", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return makeClassicSettings();
      if (cmd === "list_projects") return { version: 1, projects: [project] };
      if (cmd === "get_project_dashboard") return dashboard;
      if (cmd === "list_custom_scripts") {
        return currentDiskData;
      }
      if (cmd === "run_custom_script") {
        const req = (args as { request: RunCustomScriptRequest }).request;
        runCalls.push(req);
        if (req.confirmedFingerprint !== "fp-reset-v2") {
          throw makeAppError({
            category: "INVALID_INPUT",
            stage: "scripts.confirm_required",
            title: "Confirmation Required",
            message: "Script or safeguards changed since it was loaded.",
          });
        }
        return {
          projectId: project.id,
          scriptId: req.scriptId,
          scriptName: "Reset Cache",
          operationId: req.operationId ?? "op-v2",
          runId: "run-v2",
          exitCode: 0,
          succeeded: true,
          durationMs: 12,
        } satisfies RunCustomScriptResult;
      }
      return null;
    });

    render(
      <WorkspaceProvider
        initialState={{
          locale: "en",
          projects: [project],
          activeProjectId: project.id,
          dashboard,
        }}
      >
        <ScriptsView />
      </WorkspaceProvider>,
    );

    const runBtn = await screen.findByTestId("script-run-btn-project:ResetCache.ps1");
    fireEvent.click(runBtn);

    // While the V1 confirmation dialog is open, simulate the script/metadata changing on disk to V2.
    const dialogV1 = await screen.findByTestId("script-confirm-dialog");
    expect(dialogV1).toHaveTextContent("Version 1: cleans local cache only");
    currentDiskData = v2Data;

    // Confirm V1 dialog -> backend rejects stale fingerprint `fp-reset-v1` with scripts.confirm_required.
    fireEvent.click(within(dialogV1).getByTestId("script-confirm-submit-btn"));

    // ScriptsView refreshes and re-opens the dialog with V2's description & editor guard!
    await waitFor(() => {
      const dialogV2 = screen.getByTestId("script-confirm-dialog");
      expect(dialogV2).toHaveTextContent("Version 2: deletes Saved, Build, and Intermediate");
      expect(dialogV2).toHaveTextContent(MESSAGES.en.scriptsConfirmEditorGuardNote);
    });
    expect(runCalls).toHaveLength(1);
    expect(runCalls[0]?.confirmedFingerprint).toBe("fp-reset-v1");

    // Confirming V2 sends the refreshed `fp-reset-v2` fingerprint and succeeds!
    fireEvent.click(
      within(screen.getByTestId("script-confirm-dialog")).getByTestId("script-confirm-submit-btn"),
    );
    await waitFor(() => {
      expect(runCalls).toHaveLength(2);
      expect(runCalls[1]?.confirmed).toBe(true);
      expect(runCalls[1]?.confirmedFingerprint).toBe("fp-reset-v2");
    });
  });
});
