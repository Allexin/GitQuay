import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import type {
  CloneProgressEvent,
  CloneRepositoryRequest,
  DetectProjectRootsRequest,
  GenerateSshKeyRequest,
  ListRemoteBranchesRequest,
  SetupSshConfigRequest,
} from "../bindings";
import { MESSAGES } from "../i18n";
import {
  makeAppError,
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

describe("CloneWizardView", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("completes the full 4-step SSH clone workflow: URL detection, SSH key generation/copy/config & provider link, ls-remote branches & project root detection, live progress, and project registration", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    const writeTextMock = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: writeTextMock },
      configurable: true,
    });

    const cloneEventListeners: Array<(ev: { payload: CloneProgressEvent }) => void> = [];
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "clone-progress-event") {
        cloneEventListeners.push(cb as unknown as (ev: { payload: CloneProgressEvent }) => void);
      }
      return () => {};
    });

    const generateCalls: GenerateSshKeyRequest[] = [];
    const sshConfigCalls: SetupSshConfigRequest[] = [];
    const cloneCalls: CloneRepositoryRequest[] = [];
    let projectsList = [makeProject()];

    let resolveClonePromise!: (val: unknown) => void;
    let generatedKeyAdded = false;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: projectsList };
      if (cmd === "get_project_dashboard") {
        const pid = (args as { projectId: string }).projectId;
        return makeDashboard({
          projectId: pid,
          projectName: pid === "proj-new-game" ? "NewUnrealGame" : "StarlightGame",
        });
      }
      if (cmd === "list_branch_tree") {
        const pid = (args as { projectId: string }).projectId;
        return makeBranchTree(pid);
      }
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "parse_clone_url") {
        return {
          originalUrl: "git@github.com:Studio/NewUnrealGame.git",
          normalizedUrl: "git@github.com:Studio/NewUnrealGame.git",
          protocol: "SSH",
          host: "github.com",
          port: null,
          user: "git",
          owner: "Studio",
          repoName: "NewUnrealGame",
          suggestedFolderName: "NewUnrealGame",
          provider: "GIT_HUB",
          sshSettingsUrl: "https://github.com/settings/keys",
          requiresSshSetup: true,
        };
      }
      if (cmd === "list_ssh_keys") {
        const keys = [
          {
            name: "id_rsa",
            privateKeyPath: "C:/Users/Allex/.ssh/id_rsa",
            publicKeyPath: "C:/Users/Allex/.ssh/id_rsa.pub",
            keyType: "rsa",
            publicKeyText: "ssh-rsa AAAAB3Nza existing@studio.dev",
            comment: "existing@studio.dev",
            hasPublicKey: true,
          },
        ];
        if (generatedKeyAdded) {
          keys.unshift({
            name: "id_ed25519",
            privateKeyPath: "C:/Users/Allex/.ssh/id_ed25519",
            publicKeyPath: "C:/Users/Allex/.ssh/id_ed25519.pub",
            keyType: "ed25519",
            publicKeyText: "ssh-ed25519 AAAAC3Nza allex@studio.dev",
            comment: "allex@studio.dev",
            hasPublicKey: true,
          });
        }
        return {
          sshDir: "C:/Users/Allex/.ssh",
          sshConfigPath: "C:/Users/Allex/.ssh/config",
          keys,
          hostConfiguredInSshConfig: generatedKeyAdded,
          configuredIdentityFile: generatedKeyAdded ? "C:/Users/Allex/.ssh/id_ed25519" : null,
        };
      }
      if (cmd === "generate_ssh_key") {
        const req = (args as { request: GenerateSshKeyRequest }).request;
        generateCalls.push(req);
        generatedKeyAdded = true;
        return {
          key: {
            name: req.keyName ?? "id_ed25519",
            privateKeyPath: "C:/Users/Allex/.ssh/id_ed25519",
            publicKeyPath: "C:/Users/Allex/.ssh/id_ed25519.pub",
            keyType: "ed25519",
            publicKeyText: "ssh-ed25519 AAAAC3Nza allex@studio.dev",
            comment: req.comment ?? "allex@studio.dev",
            hasPublicKey: true,
          },
          sshConfigUpdated: true,
          sshConfigPath: "C:/Users/Allex/.ssh/config",
          hostEntryStatus: "CREATED",
        };
      }
      if (cmd === "setup_ssh_config_host") {
        const req = (args as { request: SetupSshConfigRequest }).request;
        sshConfigCalls.push(req);
        return {
          configPath: "C:/Users/Allex/.ssh/config",
          host: req.host,
          identityFile: req.identityFile,
          status: "UPDATED",
        };
      }
      if (cmd === "list_remote_branches") {
        return {
          url: "git@github.com:Studio/NewUnrealGame.git",
          defaultBranch: "main",
          branches: [
            { name: "main", refname: "refs/heads/main", oid: "1111111111111", isDefault: true },
            {
              name: "develop",
              refname: "refs/heads/develop",
              oid: "2222222222222",
              isDefault: false,
            },
          ],
        };
      }
      if (cmd === "detect_clone_project_roots") {
        return {
          url: "git@github.com:Studio/NewUnrealGame.git",
          branch: "develop",
          candidates: [
            {
              adapterId: "unreal",
              adapterDisplayName: "Unreal Engine",
              projectName: "NewUnrealGame",
              projectRoot: "Game",
              projectFile: "Game/NewUnrealGame.uproject",
              isRecommended: true,
              metadata: { engineAssociation: "5.4" },
            },
            {
              adapterId: "generic",
              adapterDisplayName: "Generic Git",
              projectName: "NewUnrealGame",
              projectRoot: ".",
              projectFile: null,
              isRecommended: false,
              metadata: {},
            },
          ],
          inspectedFileCount: 142,
          usedBloblessFilter: true,
        };
      }
      if (cmd === "clone_repository") {
        const req = (args as { request: CloneRepositoryRequest }).request;
        cloneCalls.push(req);
        return new Promise((resolve) => {
          resolveClonePromise = resolve;
        });
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "dashboard" }} />);

    // Open Clone Project Wizard from Modern Sidebar button
    await waitFor(() => {
      expect(screen.getByTestId("modern-clone-project-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("modern-clone-project-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-wizard-view")).toBeInTheDocument();
      expect(screen.getByTestId("clone-step-1")).toBeInTheDocument();
    });

    // Step 1: Enter URL, detect protocol, append suggested folder, enter email
    fireEvent.change(screen.getByTestId("clone-url-input"), {
      target: { value: "git@github.com:Studio/NewUnrealGame.git" },
    });
    fireEvent.click(screen.getByTestId("clone-detect-url-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-detected-protocol")).toHaveTextContent("SSH");
    });

    fireEvent.change(screen.getByTestId("clone-folder-input"), {
      target: { value: "E:/Projects" },
    });
    fireEvent.click(screen.getByTestId("clone-append-suggested-folder-btn"));
    expect(screen.getByTestId("clone-folder-input")).toHaveValue("E:/Projects/NewUnrealGame");

    fireEvent.change(screen.getByTestId("clone-email-input"), {
      target: { value: "allex@studio.dev" },
    });
    fireEvent.click(screen.getByTestId("clone-step1-next-btn"));

    // Step 2: SSH Key Setup
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-2")).toBeInTheDocument();
      expect(screen.getByTestId("clone-ssh-key-id_rsa")).toBeInTheDocument();
    });

    // Provider SSH settings link opens GitHub keys URL
    fireEvent.click(screen.getByTestId("clone-open-provider-ssh-btn"));
    expect(openSpy).toHaveBeenCalledWith(
      "https://github.com/settings/keys",
      "_blank",
      "noopener,noreferrer",
    );

    // Generate new ed25519 key (with comment pre-filled from email)
    fireEvent.click(screen.getByTestId("clone-generate-ssh-key-btn"));
    await waitFor(() => {
      expect(generateCalls.length).toBe(1);
      expect(screen.getByTestId("clone-ssh-key-id_ed25519")).toBeInTheDocument();
      expect(screen.getByTestId("clone-ssh-config-feedback")).toBeInTheDocument();
    });

    // Copy public key
    fireEvent.click(screen.getByTestId("clone-copy-pubkey-id_ed25519"));
    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith("ssh-ed25519 AAAAC3Nza allex@studio.dev");
    });

    // Explicitly configure ~/.ssh/config host entry
    fireEvent.click(screen.getByTestId("clone-configure-ssh-config-btn"));
    await waitFor(() => {
      expect(sshConfigCalls.length).toBe(1);
      expect(sshConfigCalls[0]).toEqual(
        expect.objectContaining({
          host: "github.com",
          identityFile: "C:/Users/Allex/.ssh/id_ed25519",
        }),
      );
    });

    // Advance to Step 3: Branch & Project Root Selection
    fireEvent.click(screen.getByTestId("clone-step2-next-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-3")).toBeInTheDocument();
      expect(screen.getByTestId("clone-branch-option-main")).toBeInTheDocument();
      expect(screen.getByTestId("clone-branch-option-develop")).toBeInTheDocument();
      expect(screen.getByTestId("clone-root-candidate-0")).toBeInTheDocument();
    });

    // Select develop branch and verify recommended Unreal project root
    fireEvent.click(
      screen.getByTestId("clone-branch-option-develop").querySelector("input")!,
    );
    await waitFor(() => {
      expect(screen.getByTestId("clone-root-candidate-0")).toHaveTextContent(
        "Game/NewUnrealGame.uproject",
      );
      expect(screen.getByTestId("clone-start-btn")).not.toBeDisabled();
    });

    // Start Clone -> Step 4
    fireEvent.click(screen.getByTestId("clone-start-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-4")).toBeInTheDocument();
      expect(cloneCalls.length).toBe(1);
    });

    const sentReq = cloneCalls[0];
    expect(sentReq).toEqual(
      expect.objectContaining({
        url: "git@github.com:Studio/NewUnrealGame.git",
        destinationDir: "E:/Projects/NewUnrealGame",
        branch: "develop",
        userEmail: "allex@studio.dev",
        sshKeyPath: "C:/Users/Allex/.ssh/id_ed25519",
        adapterId: "unreal",
        projectFile: "Game/NewUnrealGame.uproject",
        registerProject: true,
      }),
    );

    // Emit live streaming CloneProgressEvent
    act(() => {
      for (const listener of cloneEventListeners) {
        listener({
          payload: {
            cloneId: sentReq.cloneId!,
            stage: "CLONING",
            progress: {
              phase: "Receiving objects",
              percent: 64,
              current: 64,
              total: 100,
              throughput: "12.4 MiB | 4.2 MiB/s",
              done: false,
              raw: "Receiving objects: 64% (64/100), 12.4 MiB | 4.2 MiB/s",
            },
            message: null,
          },
        });
      }
    });

    await waitFor(() => {
      expect(screen.getByTestId("clone-progress-phase")).toHaveTextContent("Receiving objects");
      expect(screen.getByTestId("clone-progress-percent")).toHaveTextContent("64%");
      expect(screen.getByTestId("clone-live-logs")).toHaveTextContent("Receiving objects: 64%");
    });

    // Complete clone and verify project registration reloads projects list
    projectsList = [
      ...projectsList,
      makeProject({
        id: "proj-new-game",
        name: "NewUnrealGame",
        path: "E:/Projects/NewUnrealGame",
        projectFile: "Game/NewUnrealGame.uproject",
      }),
    ];

    act(() => {
      resolveClonePromise({
        cloneId: sentReq.cloneId!,
        repoPath: "E:/Projects/NewUnrealGame",
        branch: "develop",
        headOid: "2222222222222222222222222222222222222222",
        detectedProject: {
          adapterId: "unreal",
          projectName: "NewUnrealGame",
          projectRoot: "E:/Projects/NewUnrealGame/Game",
          projectFile: "Game/NewUnrealGame.uproject",
          engineAssociation: "5.4",
          metadata: {},
        },
        registeredProjectId: "proj-new-game",
        progressEventsCount: 5,
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("clone-success-card")).toBeInTheDocument();
      expect(screen.getByTestId("clone-open-project-btn")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("clone-open-project-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("dashboard-view")).toBeInTheDocument();
    });

    openSpy.mockRestore();
  });

  it("keeps an active clone accessible across Classic overlay close/reopen AND retries an immediate startup Cancel after backend registers cloneId", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const cloneEventListeners: Array<(ev: { payload: CloneProgressEvent }) => void> = [];
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "clone-progress-event") {
        cloneEventListeners.push(cb as unknown as (ev: { payload: CloneProgressEvent }) => void);
      }
      return () => {};
    });

    let rejectClonePromise!: (err: unknown) => void;
    let capturedCloneId = "";
    let cancelAttempts = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return { ...DEFAULT_SETTINGS_MOCK, uiLayout: "classic" };
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "parse_clone_url") {
        return {
          originalUrl: "https://github.com/Studio/BigRepo.git",
          normalizedUrl: "https://github.com/Studio/BigRepo.git",
          protocol: "HTTPS",
          host: "github.com",
          port: null,
          user: null,
          owner: "Studio",
          repoName: "BigRepo",
          suggestedFolderName: "BigRepo",
          provider: "GIT_HUB",
          sshSettingsUrl: "https://github.com/settings/keys",
          requiresSshSetup: false,
        };
      }
      if (cmd === "list_remote_branches") {
        return {
          url: "https://github.com/Studio/BigRepo.git",
          defaultBranch: "main",
          branches: [
            { name: "main", refname: "refs/heads/main", oid: "1111111", isDefault: true },
          ],
        };
      }
      if (cmd === "detect_clone_project_roots") {
        return {
          url: "https://github.com/Studio/BigRepo.git",
          branch: "main",
          candidates: [
            {
              adapterId: "generic",
              adapterDisplayName: "Generic Git",
              projectName: "BigRepo",
              projectRoot: ".",
              projectFile: null,
              isRecommended: true,
              metadata: {},
            },
          ],
          inspectedFileCount: 10,
          usedBloblessFilter: true,
        };
      }
      if (cmd === "clone_repository") {
        const req = (args as { request: CloneRepositoryRequest }).request;
        capturedCloneId = req.cloneId ?? "";
        return new Promise((_, reject) => {
          rejectClonePromise = reject;
        });
      }
      if (cmd === "cancel_clone") {
        cancelAttempts += 1;
        const cid = (args as { cloneId: string }).cloneId;
        // First attempt hits startup race BEFORE backend registered cloneId!
        if (cancelAttempts === 1) {
          return { cloneId: cid, cancelled: false };
        }
        return { cloneId: cid, cancelled: true };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "dashboard" }} />);

    // Open Clone Wizard via compact '+' dropdown in Classic Layout
    await waitFor(() => {
      expect(screen.getByTestId("classic-add-project-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("classic-add-project-btn"));
    fireEvent.click(screen.getByTestId("classic-menu-clone-repo"));

    await waitFor(() => {
      expect(screen.getByTestId("classic-overlay-dialog")).toBeInTheDocument();
      expect(screen.getByTestId("clone-step-1")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("clone-url-input"), {
      target: { value: "https://github.com/Studio/BigRepo.git" },
    });
    fireEvent.click(screen.getByTestId("clone-detect-url-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-skip-ssh-btn")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("clone-folder-input"), {
      target: { value: "E:/Projects/BigRepo" },
    });

    fireEvent.click(screen.getByTestId("clone-skip-ssh-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-step-3")).toBeInTheDocument();
      expect(screen.getByTestId("clone-start-btn")).not.toBeDisabled();
    });

    fireEvent.click(screen.getByTestId("clone-start-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-cancel-btn")).toBeInTheDocument();
    });

    // Navigate away by closing Classic overlay dialog while clone is running
    fireEvent.click(screen.getByRole("button", { name: MESSAGES.en.classicCloseDialog }));
    expect(screen.queryByTestId("classic-overlay-dialog")).not.toBeInTheDocument();

    // Classic top strip shows active clone indicator; clicking it resumes Step 4 (not Step 1!)
    expect(screen.getByTestId("classic-add-project-btn")).toHaveTextContent(
      `${MESSAGES.en.cloneStageCloning}...`,
    );
    fireEvent.click(screen.getByTestId("classic-add-project-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-step-4")).toBeInTheDocument();
      expect(screen.getByTestId("clone-cancel-btn")).toBeInTheDocument();
    });

    // Click Cancel IMMEDIATELY before first backend CloneProgressEvent (startup race: returns cancelled: false)
    // Simulate a slow Git/LFS startup probe that outlasts >5 seconds (>40 retries) before registering cloneId!
    const origSetTimeout = globalThis.setTimeout;
    const setTimeoutSpy = vi
      .spyOn(globalThis, "setTimeout")
      .mockImplementation(((fn: (...a: unknown[]) => void, ms?: number, ...rest: unknown[]) => {
        // Compress only retry backoff delays (50..250ms) so waitFor timeouts stay intact
        // while we exercise >45 retries (>10s simulated startup) rapidly.
        return origSetTimeout(fn, ms && ms >= 50 && ms <= 500 ? 2 : ms, ...rest);
      }) as typeof setTimeout);

    let backendRegisteredNow = false;
    const prevImpl = vi.mocked(invoke).getMockImplementation()!;
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "cancel_clone") {
        cancelAttempts += 1;
        const cid = (args as { cloneId: string }).cloneId;
        if (!backendRegisteredNow) {
          return { cloneId: cid, cancelled: false };
        }
        return { cloneId: cid, cancelled: true };
      }
      return prevImpl(cmd, args);
    });

    fireEvent.click(screen.getByTestId("clone-cancel-btn"));

    // Verify early cancel stays pending well past 45 retries (previously dropped after 40 retries / ~2s!)
    await waitFor(
      () => {
        expect(cancelAttempts).toBeGreaterThanOrEqual(45);
      },
      { timeout: 4000 },
    );
    expect(screen.getByTestId("clone-cancel-btn")).toBeDisabled();
    expect(screen.getByTestId("clone-cancel-btn")).toHaveTextContent(
      MESSAGES.en.cloneCancellingButton,
    );

    // Backend finally finishes slow Git/LFS probing, registers cloneId, and emits first progress event!
    backendRegisteredNow = true;
    const attemptsBeforeRegister = cancelAttempts;
    act(() => {
      for (const listener of cloneEventListeners) {
        listener({
          payload: {
            cloneId: capturedCloneId,
            stage: "PREPARING",
            progress: null,
            message: "Cloning into repository...",
          },
        });
      }
    });

    await waitFor(() => {
      expect(cancelAttempts).toBeGreaterThan(attemptsBeforeRegister);
    });

    setTimeoutSpy.mockRestore();

    act(() => {
      rejectClonePromise(
        makeAppError({
          category: "CANCELLED",
          stage: "clone.execute",
          title: "Clone Cancelled",
          message: "Clone operation was cancelled by the user.",
          recoveryActions: [],
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId("clone-cancelled-card")).toBeInTheDocument();
      expect(screen.getByText(MESSAGES.en.cloneCancelledTitle)).toBeInTheDocument();
      expect(screen.getByTestId("clone-retry-btn")).toBeInTheDocument();
    });
  });

  it("invalidates stale project-root candidates when URL changes and ls-remote fails, and enables Start only once discovery succeeds (including valid empty remotes)", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    let failRepoBOnce = true;
    const cloneCalls: CloneRepositoryRequest[] = [];

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "parse_clone_url") {
        const url = (args as { url: string }).url;
        const isRepoA = url.includes("RepoA");
        return {
          originalUrl: url,
          normalizedUrl: url,
          protocol: "HTTPS",
          host: "github.com",
          port: null,
          user: null,
          owner: "Studio",
          repoName: isRepoA ? "RepoA" : "EmptyRepoB",
          suggestedFolderName: isRepoA ? "RepoA" : "EmptyRepoB",
          provider: "GIT_HUB",
          sshSettingsUrl: "https://github.com/settings/keys",
          requiresSshSetup: false,
        };
      }
      if (cmd === "list_remote_branches") {
        const req = (args as { request: ListRemoteBranchesRequest }).request;
        if (req.url.includes("RepoA")) {
          return {
            url: req.url,
            defaultBranch: "main",
            branches: [
              { name: "main", refname: "refs/heads/main", oid: "1111111", isDefault: true },
            ],
          };
        }
        // RepoB fails on first attempt, then succeeds as a valid empty remote repository
        if (failRepoBOnce) {
          failRepoBOnce = false;
          throw makeAppError({
            category: "NETWORK",
            stage: "clone.ls_remote",
            title: "Network Error",
            message: "Transient timeout contacting remote.",
          });
        }
        return {
          url: req.url,
          defaultBranch: null,
          branches: [],
        };
      }
      if (cmd === "detect_clone_project_roots") {
        const req = (args as { request: DetectProjectRootsRequest }).request;
        if (req.url.includes("RepoA")) {
          return {
            url: req.url,
            branch: "main",
            candidates: [
              {
                adapterId: "unreal",
                adapterDisplayName: "Unreal Engine",
                projectName: "RepoA",
                projectRoot: "Game",
                projectFile: "Game/RepoA.uproject",
                isRecommended: true,
                metadata: {},
              },
            ],
            inspectedFileCount: 50,
            usedBloblessFilter: true,
          };
        }
        return {
          url: req.url,
          branch: null,
          candidates: [
            {
              adapterId: "generic",
              adapterDisplayName: "Generic Git",
              projectName: "EmptyRepoB",
              projectRoot: ".",
              projectFile: null,
              isRecommended: true,
              metadata: {},
            },
          ],
          inspectedFileCount: 0,
          usedBloblessFilter: false,
        };
      }
      if (cmd === "clone_repository") {
        const req = (args as { request: CloneRepositoryRequest }).request;
        cloneCalls.push(req);
        return {
          cloneId: req.cloneId ?? "cid",
          repoPath: req.destinationDir,
          branch: null,
          headOid: null,
          detectedProject: null,
          registeredProjectId: null,
          progressEventsCount: 1,
        };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "clone" }} />);

    // Step 1 -> Step 3 for RepoA (Unreal)
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-1")).toBeInTheDocument();
    });
    fireEvent.change(screen.getByTestId("clone-url-input"), {
      target: { value: "https://github.com/Studio/RepoA.git" },
    });
    fireEvent.change(screen.getByTestId("clone-folder-input"), {
      target: { value: "E:/Projects/RepoA" },
    });
    fireEvent.click(screen.getByTestId("clone-detect-url-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-skip-ssh-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("clone-skip-ssh-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-root-candidate-0")).toHaveTextContent("Game/RepoA.uproject");
      expect(screen.getByTestId("clone-start-btn")).not.toBeDisabled();
    });

    // Go back to Step 1, change URL to EmptyRepoB, and advance to Step 3 where ls-remote fails
    fireEvent.click(screen.getByTestId("clone-step3-back-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-2")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("clone-step2-back-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-step-1")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("clone-url-input"), {
      target: { value: "https://github.com/Studio/EmptyRepoB.git" },
    });
    fireEvent.change(screen.getByTestId("clone-folder-input"), {
      target: { value: "E:/Projects/EmptyRepoB" },
    });
    fireEvent.click(screen.getByTestId("clone-detect-url-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-skip-ssh-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("clone-skip-ssh-btn"));

    // RepoA's .uproject candidate MUST be invalidated and Start Clone MUST be disabled!
    await waitFor(() => {
      expect(screen.getByTestId("clone-branches-failed")).toBeInTheDocument();
    });
    expect(screen.queryByText(/RepoA\.uproject/)).not.toBeInTheDocument();
    expect(screen.getByTestId("clone-start-btn")).toBeDisabled();

    // Retry branch lookup -> EmptyRepoB succeeds as a valid empty remote
    fireEvent.click(screen.getByTestId("clone-branches-refresh-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("clone-root-candidate-0")).toHaveTextContent("EmptyRepoB");
      expect(screen.getByTestId("clone-start-btn")).not.toBeDisabled();
    });

    // Start Clone sends EmptyRepoB's generic descriptor (never stale RepoA.uproject!)
    fireEvent.click(screen.getByTestId("clone-start-btn"));
    await waitFor(() => {
      expect(cloneCalls.length).toBe(1);
    });
    expect(cloneCalls[0]).toEqual(
      expect.objectContaining({
        url: "https://github.com/Studio/EmptyRepoB.git",
        branch: null,
        adapterId: "generic",
        projectFile: null,
      }),
    );
  });

  it("retries a startup Cancel whose pre-registration IPC resolves with cancelled: false AFTER the first CloneProgressEvent arrives", async () => {
    vi.mocked(isTauri).mockReturnValue(true);

    const cloneEventListeners: Array<(ev: { payload: CloneProgressEvent }) => void> = [];
    vi.mocked(listen).mockImplementation(async (eventName, cb) => {
      if (eventName === "clone-progress-event") {
        cloneEventListeners.push(cb as unknown as (ev: { payload: CloneProgressEvent }) => void);
      }
      return () => {};
    });

    let rejectClonePromise!: (err: unknown) => void;
    let resolveFirstCancel!: (val: { cloneId: string; cancelled: boolean }) => void;
    let capturedCloneId = "";
    let cancelAttempts = 0;

    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_info") {
        return { name: "GitQuay", version: "0.1.0", os: "windows", arch: "x86_64" };
      }
      if (cmd === "get_app_settings") return DEFAULT_SETTINGS_MOCK;
      if (cmd === "list_projects") return { version: 1, projects: [makeProject()] };
      if (cmd === "get_project_dashboard") return makeDashboard();
      if (cmd === "list_branch_tree") return makeBranchTree();
      if (cmd === "list_lfs_locks") return makeLfsLocks();
      if (cmd === "parse_clone_url") {
        return {
          originalUrl: "https://github.com/Studio/RaceRepo.git",
          normalizedUrl: "https://github.com/Studio/RaceRepo.git",
          protocol: "HTTPS",
          host: "github.com",
          port: null,
          user: null,
          owner: "Studio",
          repoName: "RaceRepo",
          suggestedFolderName: "RaceRepo",
          provider: "GIT_HUB",
          sshSettingsUrl: "https://github.com/settings/keys",
          requiresSshSetup: false,
        };
      }
      if (cmd === "list_remote_branches") {
        return {
          url: "https://github.com/Studio/RaceRepo.git",
          defaultBranch: "main",
          branches: [
            { name: "main", refname: "refs/heads/main", oid: "1111111", isDefault: true },
          ],
        };
      }
      if (cmd === "detect_clone_project_roots") {
        return {
          url: "https://github.com/Studio/RaceRepo.git",
          branch: "main",
          candidates: [
            {
              adapterId: "generic",
              adapterDisplayName: "Generic Git",
              projectName: "RaceRepo",
              projectRoot: ".",
              projectFile: null,
              isRecommended: true,
              metadata: {},
            },
          ],
          inspectedFileCount: 5,
          usedBloblessFilter: true,
        };
      }
      if (cmd === "clone_repository") {
        const req = (args as { request: CloneRepositoryRequest }).request;
        capturedCloneId = req.cloneId ?? "";
        return new Promise((_, reject) => {
          rejectClonePromise = reject;
        });
      }
      if (cmd === "cancel_clone") {
        cancelAttempts += 1;
        const cid = (args as { cloneId: string }).cloneId;
        if (cancelAttempts === 1) {
          // Hold call #1 in flight so the first CloneProgressEvent arrives BEFORE it resolves!
          return new Promise<{ cloneId: string; cancelled: boolean }>((resolve) => {
            resolveFirstCancel = resolve;
          });
        }
        return { cloneId: cid, cancelled: true };
      }
      return null;
    });

    render(<App initialLocale="en" initialState={{ activeView: "clone" }} />);

    await waitFor(() => {
      expect(screen.getByTestId("clone-step-1")).toBeInTheDocument();
    });

    fireEvent.change(screen.getByTestId("clone-url-input"), {
      target: { value: "https://github.com/Studio/RaceRepo.git" },
    });
    fireEvent.change(screen.getByTestId("clone-folder-input"), {
      target: { value: "E:/Projects/RaceRepo" },
    });
    fireEvent.click(screen.getByTestId("clone-detect-url-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-skip-ssh-btn")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("clone-skip-ssh-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-start-btn")).not.toBeDisabled();
    });
    fireEvent.click(screen.getByTestId("clone-start-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("clone-cancel-btn")).toBeInTheDocument();
      expect(capturedCloneId).not.toBe("");
    });

    // 1. User clicks Cancel BEFORE registration; call #1 stays in flight.
    fireEvent.click(screen.getByTestId("clone-cancel-btn"));
    await waitFor(() => {
      expect(cancelAttempts).toBe(1);
    });

    // 2. First CloneProgressEvent arrives WHILE call #1 is still pending (event-triggered retry sees in-flight).
    act(() => {
      for (const listener of cloneEventListeners) {
        listener({
          payload: {
            cloneId: capturedCloneId,
            stage: "PREPARING",
            progress: null,
            message: "Cloning into repository...",
          },
        });
      }
    });
    expect(cancelAttempts).toBe(1);

    // 3. Now resolve the older pre-registration call #1 with `cancelled: false`.
    //    The store MUST recognize that call #1 started before registration and immediately retry!
    act(() => {
      resolveFirstCancel({ cloneId: capturedCloneId, cancelled: false });
    });

    await waitFor(() => {
      expect(cancelAttempts).toBe(2);
    });
    expect(screen.getByTestId("clone-cancel-btn")).toBeDisabled();
    expect(screen.getByTestId("clone-cancel-btn")).toHaveTextContent(
      MESSAGES.en.cloneCancellingButton,
    );

    // 4. Backend cancels the clone and rejects clone_repository with CANCELLED.
    act(() => {
      rejectClonePromise(
        makeAppError({
          category: "CANCELLED",
          stage: "clone.execute",
          title: "Clone Cancelled",
          message: "Clone operation was cancelled by the user.",
          recoveryActions: [],
        }),
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId("clone-cancelled-card")).toBeInTheDocument();
    });
  });
});
