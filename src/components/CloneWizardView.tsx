import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type CloneStage,
  type GitHostingProvider,
  type ParsedGitUrl,
  type ProjectRootCandidate,
  type RemoteBranchInfo,
  type SshConfigUpdateStatus,
  type SshKeyDiscoveryResponse,
  type SshKeyInfo,
} from "../bindings";
import { useI18n, type Messages } from "../i18n";
import { copyTextToClipboard } from "../lib/diagnostics";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";

type WizardStep = 1 | 2 | 3 | 4;
type DiscoveryStatus = "idle" | "loading" | "succeeded" | "failed";

function formatProviderName(provider: GitHostingProvider): string {
  switch (provider) {
    case "GIT_HUB":
      return "GitHub";
    case "GIT_LAB":
      return "GitLab";
    case "BITBUCKET":
      return "Bitbucket";
    case "AZURE_DEV_OPS":
      return "Azure DevOps";
    case "GITEA_OR_FORGEJO":
      return "Gitea / Forgejo";
    case "CUSTOM":
      return "Custom Git";
  }
}

function formatCloneStage(stage: CloneStage, t: Messages): string {
  switch (stage) {
    case "PREPARING":
      return t.cloneStagePreparing;
    case "CLONING":
      return t.cloneStageCloning;
    case "CONFIGURING":
      return t.cloneStageConfiguring;
    case "DETECTING_PROJECT":
      return t.cloneStageDetecting;
    case "COMPLETED":
      return t.cloneStageCompleted;
    case "CANCELLED":
      return t.cloneStageCancelled;
    case "FAILED":
      return t.cloneStageFailed;
  }
}

function formatSshConfigStatus(
  status: SshConfigUpdateStatus,
  path: string,
  t: Messages,
): string {
  switch (status) {
    case "CREATED":
      return t.cloneSshConfigStatusCreated.replace("{path}", path);
    case "UPDATED":
      return t.cloneSshConfigStatusUpdated.replace("{path}", path);
    case "ALREADY_CONFIGURED":
      return t.cloneSshConfigStatusAlready.replace("{path}", path);
  }
}

export function CloneWizardView() {
  const { t } = useI18n();
  const {
    pushError,
    selectProject,
    setActiveView,
    activeCloneSession,
    startClone,
    cancelActiveClone,
    resetActiveClone,
  } = useWorkspace();

  const [step, setStep] = useState<WizardStep>(() => (activeCloneSession ? 4 : 1));

  // Step 1: URL, Folder & Email
  const [urlInput, setUrlInput] = useState(() => activeCloneSession?.request.url ?? "");
  const [parsedUrl, setParsedUrl] = useState<ParsedGitUrl | null>(null);
  const [parsedForUrl, setParsedForUrl] = useState<string>("");
  const [parsingUrl, setParsingUrl] = useState(false);
  const [destinationDir, setDestinationDir] = useState(
    () => activeCloneSession?.request.destinationDir ?? "",
  );
  const [userName, setUserName] = useState(() => activeCloneSession?.request.userName ?? "");
  const [userEmail, setUserEmail] = useState(() => activeCloneSession?.request.userEmail ?? "");
  const [step1Error, setStep1Error] = useState<string | null>(null);

  // Step 2: SSH Key Setup
  const [sshDiscovery, setSshDiscovery] = useState<SshKeyDiscoveryResponse | null>(null);
  const [sshLoading, setSshLoading] = useState(false);
  const [selectedSshKeyPath, setSelectedSshKeyPath] = useState<string | null>(
    () => activeCloneSession?.request.sshKeyPath ?? null,
  );
  const [sshKeyName, setSshKeyName] = useState("id_ed25519");
  const [sshComment, setSshComment] = useState("");
  const [sshConfigureOnGen, setSshConfigureOnGen] = useState(true);
  const [sshOverwrite, setSshOverwrite] = useState(false);
  const [sshGenerating, setSshGenerating] = useState(false);
  const [sshConfiguring, setSshConfiguring] = useState(false);
  const [sshConfigFeedback, setSshConfigFeedback] = useState<string | null>(null);
  const [copiedKeyName, setCopiedKeyName] = useState<string | null>(null);
  const copiedKeyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (copiedKeyTimerRef.current) {
        clearTimeout(copiedKeyTimerRef.current);
      }
    };
  }, []);

  // Step 3: Branch & Project Root Selection (explicitly keyed & invalidated on input changes)
  const [branches, setBranches] = useState<RemoteBranchInfo[]>([]);
  const [defaultBranch, setDefaultBranch] = useState<string | null>(null);
  const [branchesStatus, setBranchesStatus] = useState<DiscoveryStatus>("idle");
  const [branchesDiscoveredForKey, setBranchesDiscoveredForKey] = useState<string | null>(null);
  const [branchFilter, setBranchFilter] = useState("");
  const [selectedBranch, setSelectedBranch] = useState<string | null>(null);

  const [rootCandidates, setRootCandidates] = useState<ProjectRootCandidate[]>([]);
  const [rootsInspectedCount, setRootsInspectedCount] = useState<number>(0);
  const [rootsStatus, setRootsStatus] = useState<DiscoveryStatus>("idle");
  const [rootsDiscoveredForKey, setRootsDiscoveredForKey] = useState<string | null>(null);
  const [selectedCandidateIndex, setSelectedCandidateIndex] = useState<number>(0);
  const [shallowDepth, setShallowDepth] = useState("");
  const [registerProject, setRegisterProject] = useState(true);

  // Sequence guards for async Step 1–3 requests
  const parseSeqRef = useRef(0);
  const sshSeqRef = useRef(0);
  const branchSeqRef = useRef(0);
  const rootSeqRef = useRef(0);

  // If a clone is actively running in the store, always show Step 4 so progress & Cancel remain accessible.
  useEffect(() => {
    if (activeCloneSession?.status === "running" && step !== 4) {
      setStep(4);
    }
  }, [activeCloneSession?.status, step]);

  // Prevent Escape from accidentally dismissing the Classic overlay while a clone is actively running.
  useEffect(() => {
    if (activeCloneSession?.status !== "running") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [activeCloneSession?.status]);

  const invalidateRootDiscovery = useCallback(() => {
    rootSeqRef.current += 1;
    setRootCandidates([]);
    setRootsInspectedCount(0);
    setSelectedCandidateIndex(0);
    setRootsStatus("idle");
    setRootsDiscoveredForKey(null);
  }, []);

  const invalidateBranchAndRootDiscovery = useCallback(() => {
    branchSeqRef.current += 1;
    setBranches([]);
    setDefaultBranch(null);
    setSelectedBranch(null);
    setBranchesStatus("idle");
    setBranchesDiscoveredForKey(null);
    invalidateRootDiscovery();
  }, [invalidateRootDiscovery]);

  const handleSelectSshKeyPath = useCallback(
    (nextKeyPath: string | null) => {
      setSelectedSshKeyPath((prev) => {
        if (prev !== nextKeyPath) {
          invalidateBranchAndRootDiscovery();
        }
        return nextKeyPath;
      });
    },
    [invalidateBranchAndRootDiscovery],
  );

  const detectUrl = useCallback(
    async (rawUrl: string): Promise<ParsedGitUrl | null> => {
      const trimmed = rawUrl.trim();
      if (!trimmed) {
        setParsedUrl(null);
        setParsedForUrl("");
        invalidateBranchAndRootDiscovery();
        return null;
      }

      if (!isTauri()) {
        const isSsh = trimmed.startsWith("git@") || trimmed.startsWith("ssh://");
        const repoSegment = trimmed.split("/").pop()?.replace(/\.git$/i, "") || "repository";
        const preview: ParsedGitUrl = {
          originalUrl: trimmed,
          normalizedUrl: trimmed,
          protocol: isSsh ? "SSH" : "HTTPS",
          host: "github.com",
          port: null,
          user: isSsh ? "git" : null,
          owner: null,
          repoName: repoSegment,
          suggestedFolderName: repoSegment,
          provider: trimmed.includes("gitlab") ? "GIT_LAB" : "GIT_HUB",
          sshSettingsUrl: trimmed.includes("gitlab")
            ? "https://gitlab.com/-/user_settings/ssh_keys"
            : "https://github.com/settings/keys",
          requiresSshSetup: isSsh,
        };
        setParsedUrl(preview);
        setParsedForUrl(trimmed);
        return preview;
      }

      const seq = ++parseSeqRef.current;
      setParsingUrl(true);
      try {
        const res = await commands.parseCloneUrl(trimmed);
        if (parseSeqRef.current !== seq) return null;
        if (res.status === "ok") {
          setParsedUrl(res.data);
          setParsedForUrl(trimmed);
          setStep1Error(null);
          return res.data;
        }
        const normalized = normalizeIpcError(res.error, "clone.parse_url", "parse_clone_url");
        setStep1Error(normalized.error.message);
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return null;
      } catch (err: unknown) {
        if (parseSeqRef.current !== seq) return null;
        const normalized = normalizeIpcError(err, "clone.parse_url", "parse_clone_url");
        setStep1Error(normalized.error.message);
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        return null;
      } finally {
        if (parseSeqRef.current === seq) {
          setParsingUrl(false);
        }
      }
    },
    [invalidateBranchAndRootDiscovery, pushError],
  );

  const loadSshKeys = useCallback(
    async (host: string | null) => {
      if (!isTauri()) {
        setSshDiscovery({
          sshDir: "~/.ssh",
          sshConfigPath: "~/.ssh/config",
          keys: [],
          hostConfiguredInSshConfig: false,
          configuredIdentityFile: null,
        });
        return;
      }
      const seq = ++sshSeqRef.current;
      setSshLoading(true);
      try {
        const res = await commands.listSshKeys(host);
        if (sshSeqRef.current !== seq) return;
        if (res.status === "ok") {
          setSshDiscovery(res.data);
          setSelectedSshKeyPath((curr) => {
            let next: string | null;
            if (curr && res.data.keys.some((k) => k.privateKeyPath === curr)) {
              next = curr;
            } else if (res.data.configuredIdentityFile) {
              const matched = res.data.keys.find(
                (k) => k.privateKeyPath === res.data.configuredIdentityFile,
              );
              next = matched ? matched.privateKeyPath : (res.data.keys[0]?.privateKeyPath ?? null);
            } else {
              next = res.data.keys[0]?.privateKeyPath ?? null;
            }
            if (next !== curr) {
              invalidateBranchAndRootDiscovery();
            }
            return next;
          });
        } else {
          const normalized = normalizeIpcError(res.error, "clone.ssh.list", "list_ssh_keys");
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        }
      } catch (err: unknown) {
        if (sshSeqRef.current !== seq) return;
        const normalized = normalizeIpcError(err, "clone.ssh.list", "list_ssh_keys");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      } finally {
        if (sshSeqRef.current === seq) {
          setSshLoading(false);
        }
      }
    },
    [invalidateBranchAndRootDiscovery, pushError],
  );

  const loadProjectRoots = useCallback(
    async (effectiveUrl: string, branch: string | null, sshKeyPath: string | null) => {
      const rootKey = `${effectiveUrl}\0${branch ?? ""}\0${sshKeyPath ?? ""}`;
      const seq = ++rootSeqRef.current;
      setRootCandidates([]);
      setRootsInspectedCount(0);
      setSelectedCandidateIndex(0);
      setRootsDiscoveredForKey(null);

      if (!isTauri()) {
        setRootCandidates([
          {
            adapterId: "generic",
            adapterDisplayName: "Generic Git",
            projectName: parsedUrl?.repoName ?? "Repository",
            projectRoot: ".",
            projectFile: null,
            isRecommended: true,
            metadata: {},
          },
        ]);
        setRootsInspectedCount(1);
        setSelectedCandidateIndex(0);
        setRootsStatus("succeeded");
        setRootsDiscoveredForKey(rootKey);
        return;
      }

      setRootsStatus("loading");
      try {
        const res = await commands.detectCloneProjectRoots({
          url: effectiveUrl,
          branch,
          sshKeyPath,
          repoName: parsedUrl?.repoName ?? null,
        });
        if (rootSeqRef.current !== seq) return;
        if (res.status === "ok") {
          setRootCandidates(res.data.candidates);
          setRootsInspectedCount(res.data.inspectedFileCount);
          const recIdx = res.data.candidates.findIndex((c) => c.isRecommended);
          setSelectedCandidateIndex(recIdx >= 0 ? recIdx : 0);
          setRootsStatus("succeeded");
          setRootsDiscoveredForKey(rootKey);
        } else {
          setRootCandidates([]);
          setRootsStatus("failed");
          setRootsDiscoveredForKey(null);
          const normalized = normalizeIpcError(
            res.error,
            "clone.detect_roots",
            "detect_clone_project_roots",
          );
          pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        }
      } catch (err: unknown) {
        if (rootSeqRef.current !== seq) return;
        setRootCandidates([]);
        setRootsStatus("failed");
        setRootsDiscoveredForKey(null);
        const normalized = normalizeIpcError(
          err,
          "clone.detect_roots",
          "detect_clone_project_roots",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    },
    [parsedUrl?.repoName, pushError],
  );

  const loadRemoteBranches = useCallback(
    async (effectiveUrl: string, sshKeyPath: string | null) => {
      const branchKey = `${effectiveUrl}\0${sshKeyPath ?? ""}`;
      invalidateBranchAndRootDiscovery();
      const seq = ++branchSeqRef.current;

      if (!isTauri()) {
        const mockBranches: RemoteBranchInfo[] = [
          { name: "main", refname: "refs/heads/main", oid: "1111111", isDefault: true },
        ];
        setBranches(mockBranches);
        setDefaultBranch("main");
        setSelectedBranch("main");
        setBranchesStatus("succeeded");
        setBranchesDiscoveredForKey(branchKey);
        void loadProjectRoots(effectiveUrl, "main", sshKeyPath);
        return;
      }

      setBranchesStatus("loading");
      try {
        const res = await commands.listRemoteBranches({
          url: effectiveUrl,
          sshKeyPath,
        });
        if (branchSeqRef.current !== seq) return;
        if (res.status === "ok") {
          setBranches(res.data.branches);
          setDefaultBranch(res.data.defaultBranch ?? null);
          const initialBranch =
            res.data.defaultBranch ??
            res.data.branches.find((b) => b.isDefault)?.name ??
            res.data.branches[0]?.name ??
            null;
          setSelectedBranch(initialBranch);
          setBranchesStatus("succeeded");
          setBranchesDiscoveredForKey(branchKey);
          // Even for an empty remote repository (`initialBranch === null`), detect_clone_project_roots
          // returns the valid Generic repository-root candidate and marks discovery succeeded.
          void loadProjectRoots(effectiveUrl, initialBranch, sshKeyPath);
        } else {
          setBranches([]);
          setSelectedBranch(null);
          setBranchesStatus("failed");
          setBranchesDiscoveredForKey(null);
          invalidateRootDiscovery();
          const normalized = normalizeIpcError(
            res.error,
            "clone.ls_remote",
            "list_remote_branches",
          );
          pushError(normalized.error, {
            isFallback: normalized.isFallback,
            projectId: null,
            retryHandler: () => loadRemoteBranches(effectiveUrl, sshKeyPath),
          });
        }
      } catch (err: unknown) {
        if (branchSeqRef.current !== seq) return;
        setBranches([]);
        setSelectedBranch(null);
        setBranchesStatus("failed");
        setBranchesDiscoveredForKey(null);
        invalidateRootDiscovery();
        const normalized = normalizeIpcError(err, "clone.ls_remote", "list_remote_branches");
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: null,
          retryHandler: () => loadRemoteBranches(effectiveUrl, sshKeyPath),
        });
      }
    },
    [invalidateBranchAndRootDiscovery, invalidateRootDiscovery, loadProjectRoots, pushError],
  );

  // Navigation handlers between steps
  const handleProceedFromStep1 = async (targetStep: 2 | 3 = 2) => {
    const trimmedUrl = urlInput.trim();
    const trimmedDir = destinationDir.trim();
    if (!trimmedUrl) {
      setStep1Error(t.cloneValidationMissingUrl);
      return;
    }
    if (!trimmedDir) {
      setStep1Error(t.cloneValidationMissingFolder);
      return;
    }
    setStep1Error(null);

    let resolved = parsedUrl;
    if (!resolved || parsedForUrl !== trimmedUrl) {
      resolved = await detectUrl(trimmedUrl);
      if (!resolved) {
        return;
      }
    }

    if (!sshComment && userEmail.trim()) {
      setSshComment(userEmail.trim());
    }

    if (targetStep === 2) {
      setStep(2);
      setSshConfigFeedback(null);
      void loadSshKeys(resolved.host ?? null);
    } else {
      setStep(3);
      void loadRemoteBranches(resolved.normalizedUrl, selectedSshKeyPath);
    }
  };

  const handleProceedToStep3 = () => {
    const effectiveUrl = parsedUrl?.normalizedUrl ?? urlInput.trim();
    setStep(3);
    void loadRemoteBranches(effectiveUrl, selectedSshKeyPath);
  };

  const handleSelectBranch = (branchName: string) => {
    setSelectedBranch(branchName);
    const effectiveUrl = parsedUrl?.normalizedUrl ?? urlInput.trim();
    void loadProjectRoots(effectiveUrl, branchName, selectedSshKeyPath);
  };

  const handleCopyPublicKey = async (key: SshKeyInfo) => {
    if (!key.publicKeyText) return;
    const ok = await copyTextToClipboard(key.publicKeyText);
    if (ok) {
      setCopiedKeyName(key.name);
      if (copiedKeyTimerRef.current) {
        clearTimeout(copiedKeyTimerRef.current);
      }
      copiedKeyTimerRef.current = setTimeout(() => {
        copiedKeyTimerRef.current = null;
        setCopiedKeyName((curr) => (curr === key.name ? null : curr));
      }, 2000);
    }
  };

  const handleGenerateSshKey = async () => {
    if (!isTauri()) return;
    setSshGenerating(true);
    setSshConfigFeedback(null);
    try {
      const res = await commands.generateSshKey({
        keyName: sshKeyName.trim() || "id_ed25519",
        comment: sshComment.trim() || userEmail.trim() || null,
        overwrite: sshOverwrite,
        configureHost: sshConfigureOnGen && parsedUrl?.host ? parsedUrl.host : null,
        port: parsedUrl?.port ?? null,
        user: parsedUrl?.user ?? null,
      });
      if (res.status === "ok") {
        handleSelectSshKeyPath(res.data.key.privateKeyPath);
        if (res.data.sshConfigUpdated && res.data.hostEntryStatus && res.data.sshConfigPath) {
          setSshConfigFeedback(
            formatSshConfigStatus(res.data.hostEntryStatus, res.data.sshConfigPath, t),
          );
        }
        await loadSshKeys(parsedUrl?.host ?? null);
        handleSelectSshKeyPath(res.data.key.privateKeyPath);
      } else {
        const normalized = normalizeIpcError(res.error, "clone.ssh.generate", "generate_ssh_key");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "clone.ssh.generate", "generate_ssh_key");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshGenerating(false);
    }
  };

  const handleConfigureSshHost = async () => {
    if (!isTauri() || !parsedUrl?.host || !selectedSshKeyPath) return;
    setSshConfiguring(true);
    setSshConfigFeedback(null);
    try {
      const res = await commands.setupSshConfigHost({
        host: parsedUrl.host,
        identityFile: selectedSshKeyPath,
        user: parsedUrl.user ?? "git",
        port: parsedUrl.port ?? null,
        identitiesOnly: true,
      });
      if (res.status === "ok") {
        setSshConfigFeedback(formatSshConfigStatus(res.data.status, res.data.configPath, t));
        await loadSshKeys(parsedUrl.host);
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "clone.ssh.config",
          "setup_ssh_config_host",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "clone.ssh.config", "setup_ssh_config_host");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshConfiguring(false);
    }
  };

  const effectiveUrl = parsedUrl?.normalizedUrl ?? urlInput.trim();
  const currentBranchKey = `${effectiveUrl}\0${selectedSshKeyPath ?? ""}`;
  const currentRootKey = `${effectiveUrl}\0${selectedBranch ?? ""}\0${selectedSshKeyPath ?? ""}`;
  const branchesLoading = branchesStatus === "loading";
  const rootsLoading = rootsStatus === "loading";

  const canStartClone =
    Boolean(effectiveUrl) &&
    Boolean(destinationDir.trim()) &&
    branchesStatus === "succeeded" &&
    branchesDiscoveredForKey === currentBranchKey &&
    rootsStatus === "succeeded" &&
    rootsDiscoveredForKey === currentRootKey;

  const handleStartClone = async () => {
    if (!canStartClone) {
      return;
    }

    const chosenCandidate = rootCandidates[selectedCandidateIndex] ?? null;
    const parsedDepth = shallowDepth.trim() ? Number.parseInt(shallowDepth.trim(), 10) : null;
    const validDepth =
      parsedDepth !== null && Number.isFinite(parsedDepth) && parsedDepth > 0 ? parsedDepth : null;

    setStep(4);
    await startClone({
      url: effectiveUrl,
      destinationDir: destinationDir.trim(),
      branch: selectedBranch,
      userName: userName.trim() || null,
      userEmail: userEmail.trim() || null,
      sshKeyPath: selectedSshKeyPath,
      depth: validDepth,
      adapterId: chosenCandidate?.adapterId ?? null,
      projectFile: chosenCandidate?.projectFile ?? null,
      registerProject,
    });
  };

  const handleRetryActiveClone = async () => {
    if (!activeCloneSession || activeCloneSession.status === "running") return;
    const { cloneId: _ignored, ...reqWithoutId } = activeCloneSession.request;
    await startClone(reqWithoutId);
  };

  const handleBackToStep3FromStep4 = () => {
    if (activeCloneSession?.status === "running") return;
    resetActiveClone();
    setStep(3);
  };

  const handleResetWizard = () => {
    if (activeCloneSession?.status === "running") return;
    resetActiveClone();
    setStep(1);
    setUrlInput("");
    setParsedUrl(null);
    setParsedForUrl("");
    setDestinationDir("");
    setStep1Error(null);
    setSshConfigFeedback(null);
    invalidateBranchAndRootDiscovery();
  };

  const handleOpenClonedProject = () => {
    const regId = activeCloneSession?.result?.registeredProjectId;
    if (regId) {
      selectProject(regId);
    }
    resetActiveClone();
    setActiveView("dashboard");
  };

  const filteredBranches = useMemo(() => {
    const q = branchFilter.trim().toLowerCase();
    if (!q) return branches;
    return branches.filter((b) => b.name.toLowerCase().includes(q));
  }, [branches, branchFilter]);

  const handleAppendSuggestedFolder = () => {
    if (!parsedUrl?.suggestedFolderName) return;
    const base = destinationDir.trim().replace(/[\\/]+$/, "");
    if (!base) {
      setDestinationDir(parsedUrl.suggestedFolderName);
      return;
    }
    if (base.toLowerCase().endsWith(`/${parsedUrl.suggestedFolderName.toLowerCase()}`)) {
      return;
    }
    setDestinationDir(`${base}/${parsedUrl.suggestedFolderName}`);
  };

  const stepsMeta: Array<{ id: WizardStep; title: string }> = [
    { id: 1, title: t.cloneStep1Title },
    { id: 2, title: t.cloneStep2Title },
    { id: 3, title: t.cloneStep3Title },
    { id: 4, title: t.cloneStep4Title },
  ];

  const validProviderSshUrl =
    parsedUrl?.sshSettingsUrl && /^https?:\/\//i.test(parsedUrl.sshSettingsUrl)
      ? parsedUrl.sshSettingsUrl
      : null;

  const downloadStatus = activeCloneSession?.status ?? "idle";
  const cloneStage = activeCloneSession?.stage ?? "PREPARING";
  const gitProgress = activeCloneSession?.progress ?? null;
  const cloneMessage = activeCloneSession?.message ?? null;
  const liveLogs = activeCloneSession?.liveLogs ?? [];
  const cancelling = activeCloneSession?.cancelRequested ?? false;
  const cloneResult = activeCloneSession?.result ?? null;
  const cloneError = activeCloneSession?.error ?? null;

  return (
    <div data-testid="clone-wizard-view" className="max-w-4xl space-y-5">
      {/* Header */}
      <div>
        <h2 className="text-xl font-semibold tracking-tight">{t.cloneTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)] mt-0.5">{t.cloneSubtitle}</p>
      </div>

      {/* 4-Step Progress Stepper */}
      <nav
        aria-label={t.cloneStepIndicator.replace("{current}", String(step))}
        data-testid="clone-wizard-stepper"
        className="grid grid-cols-2 sm:grid-cols-4 gap-2"
      >
        {stepsMeta.map((item) => {
          const isCurrent = step === item.id;
          const isCompleted = step > item.id || (item.id === 4 && downloadStatus === "completed");
          return (
            <div
              key={item.id}
              data-testid={`clone-stepper-step-${item.id}`}
              data-active={isCurrent ? "true" : "false"}
              className={`rounded-xl border px-3 py-2.5 text-xs flex items-center gap-2 ${
                isCurrent
                  ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] font-semibold"
                  : isCompleted
                    ? "border-[var(--gq-success)]/40 bg-[var(--gq-success-soft)] text-[var(--gq-success)] font-medium"
                    : "border-[var(--gq-border)] bg-[var(--gq-surface)] text-[var(--gq-text-muted)]"
              }`}
            >
              <span className="h-5 w-5 rounded-full border border-current flex items-center justify-center text-[11px] font-mono shrink-0">
                {isCompleted && !isCurrent ? "✓" : item.id}
              </span>
              <span className="truncate">{item.title}</span>
            </div>
          );
        })}
      </nav>

      {/* STEP 1: URL, Folder & Email */}
      {step === 1 && (
        <section
          data-testid="clone-step-1"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5"
        >
          {/* Repository URL + Protocol Detection */}
          <div className="space-y-2">
            <label htmlFor="clone-url-input" className="block text-xs font-semibold">
              {t.cloneUrlLabel}
            </label>
            <div className="flex flex-wrap items-center gap-2">
              <input
                id="clone-url-input"
                data-testid="clone-url-input"
                type="text"
                value={urlInput}
                onChange={(e) => {
                  const val = e.target.value;
                  setUrlInput(val);
                  if (val.trim() !== parsedForUrl) {
                    setParsedUrl(null);
                    invalidateBranchAndRootDiscovery();
                  }
                  if (step1Error) setStep1Error(null);
                }}
                onBlur={() => {
                  if (urlInput.trim() && urlInput.trim() !== parsedForUrl) {
                    void detectUrl(urlInput);
                  }
                }}
                placeholder={t.cloneUrlPlaceholder}
                className="flex-1 min-w-64 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
              />
              <button
                type="button"
                data-testid="clone-detect-url-btn"
                disabled={parsingUrl || !urlInput.trim()}
                onClick={() => void detectUrl(urlInput)}
                className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3.5 py-2 text-xs font-medium cursor-pointer"
              >
                {parsingUrl ? t.cloneDetectingUrl : t.cloneDetectUrl}
              </button>
            </div>

            {parsedUrl && (
              <div
                data-testid="clone-url-detected-card"
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs"
              >
                <div className="flex flex-wrap items-center gap-3">
                  <span>
                    <span className="text-[var(--gq-text-subtle)]">{t.cloneProtocolLabel}: </span>
                    <strong data-testid="clone-detected-protocol" className="font-mono">
                      {parsedUrl.protocol}
                    </strong>
                  </span>
                  <span>
                    <span className="text-[var(--gq-text-subtle)]">{t.cloneProviderLabel}: </span>
                    <strong>{formatProviderName(parsedUrl.provider)}</strong>
                  </span>
                  {parsedUrl.host && (
                    <span>
                      <span className="text-[var(--gq-text-subtle)]">{t.cloneHostLabel}: </span>
                      <span className="font-mono">{parsedUrl.host}</span>
                    </span>
                  )}
                  <span>
                    <span className="text-[var(--gq-text-subtle)]">{t.cloneRepoNameLabel}: </span>
                    <span className="font-mono">{parsedUrl.repoName}</span>
                  </span>
                </div>
                <span
                  className={
                    parsedUrl.requiresSshSetup
                      ? "rounded-full bg-[var(--gq-accent-soft)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--gq-accent-text)]"
                      : "rounded-full bg-[var(--gq-surface-subtle)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--gq-text-muted)]"
                  }
                >
                  {parsedUrl.requiresSshSetup ? t.cloneSshRequiredBadge : t.cloneSshOptionalBadge}
                </span>
              </div>
            )}
          </div>

          {/* Target Folder */}
          <div className="space-y-2">
            <label htmlFor="clone-folder-input" className="block text-xs font-semibold">
              {t.cloneFolderLabel}
            </label>
            <div className="flex flex-wrap items-center gap-2">
              <input
                id="clone-folder-input"
                data-testid="clone-folder-input"
                type="text"
                value={destinationDir}
                onChange={(e) => {
                  setDestinationDir(e.target.value);
                  if (step1Error) setStep1Error(null);
                }}
                placeholder={t.cloneFolderPlaceholder}
                className="flex-1 min-w-64 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
              />
              {parsedUrl?.suggestedFolderName && (
                <button
                  type="button"
                  data-testid="clone-append-suggested-folder-btn"
                  onClick={handleAppendSuggestedFolder}
                  className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3 py-2 text-xs font-mono cursor-pointer"
                >
                  {t.cloneUseSuggestedName.replace("{name}", parsedUrl.suggestedFolderName)}
                </button>
              )}
            </div>
            {parsedUrl?.suggestedFolderName && (
              <p className="text-[11px] text-[var(--gq-text-subtle)]">
                {t.cloneFolderSuggestedHint.replace("{name}", parsedUrl.suggestedFolderName)}
              </p>
            )}
          </div>

          {/* Local Repo Identity (User Name & Email) */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 pt-2 border-t border-[var(--gq-border)]">
            <div className="space-y-1.5">
              <label htmlFor="clone-email-input" className="block text-xs font-semibold">
                {t.cloneUserEmailLabel}
              </label>
              <input
                id="clone-email-input"
                data-testid="clone-email-input"
                type="email"
                value={userEmail}
                onChange={(e) => setUserEmail(e.target.value)}
                placeholder={t.cloneUserEmailPlaceholder}
                className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono text-[var(--gq-text)]"
              />
            </div>
            <div className="space-y-1.5">
              <label htmlFor="clone-username-input" className="block text-xs font-semibold">
                {t.cloneUserNameLabel}
              </label>
              <input
                id="clone-username-input"
                data-testid="clone-username-input"
                type="text"
                value={userName}
                onChange={(e) => setUserName(e.target.value)}
                placeholder={t.cloneUserNamePlaceholder}
                className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
              />
            </div>
          </div>
          <p className="text-[11px] text-[var(--gq-text-subtle)]">{t.cloneLocalIdentityNote}</p>

          {step1Error && (
            <p role="alert" data-testid="clone-step1-error" className="text-xs text-[var(--gq-danger)]">
              {step1Error}
            </p>
          )}

          <div className="flex flex-wrap items-center justify-end gap-2 pt-2 border-t border-[var(--gq-border)]">
            {parsedUrl && !parsedUrl.requiresSshSetup && (
              <button
                type="button"
                data-testid="clone-skip-ssh-btn"
                onClick={() => void handleProceedFromStep1(3)}
                className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium cursor-pointer"
              >
                {t.cloneSkipSsh}
              </button>
            )}
            <button
              type="button"
              data-testid="clone-step1-next-btn"
              disabled={parsingUrl}
              onClick={() => void handleProceedFromStep1(2)}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
            >
              {t.cloneNext} →
            </button>
          </div>
        </section>
      )}

      {/* STEP 2: SSH Key Setup */}
      {step === 2 && (
        <section
          data-testid="clone-step-2"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5"
        >
          {parsedUrl && !parsedUrl.requiresSshSetup && (
            <div
              data-testid="clone-ssh-optional-notice"
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3.5 py-2.5 text-xs text-[var(--gq-text-muted)]"
            >
              {t.cloneSshOptionalNotice.replace("{protocol}", parsedUrl.protocol)}
            </div>
          )}

          {/* Host status & Provider SSH settings link */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-1">
              <h3 className="text-sm font-semibold">{t.cloneSshSelectKeyTitle}</h3>
              {parsedUrl?.host && sshDiscovery && (
                <p
                  data-testid="clone-ssh-host-status"
                  className={`text-xs ${
                    sshDiscovery.hostConfiguredInSshConfig
                      ? "text-[var(--gq-success)]"
                      : "text-[var(--gq-warning)]"
                  }`}
                >
                  {sshDiscovery.hostConfiguredInSshConfig
                    ? t.cloneSshHostConfigured.replace("{host}", parsedUrl.host)
                    : t.cloneSshHostNotConfigured.replace("{host}", parsedUrl.host)}
                </p>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              {validProviderSshUrl && parsedUrl && (
                <button
                  type="button"
                  data-testid="clone-open-provider-ssh-btn"
                  onClick={() =>
                    window.open(validProviderSshUrl, "_blank", "noopener,noreferrer")
                  }
                  className="rounded-lg border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)] px-3 py-1.5 text-xs font-medium text-[var(--gq-accent-text)] hover:opacity-90 cursor-pointer"
                >
                  {t.cloneSshOpenProviderSettings.replace(
                    "{provider}",
                    formatProviderName(parsedUrl.provider),
                  )}
                </button>
              )}
              <button
                type="button"
                disabled={sshLoading}
                onClick={() => void loadSshKeys(parsedUrl?.host ?? null)}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3 py-1.5 text-xs cursor-pointer"
              >
                {t.sshRefreshKeys}
              </button>
            </div>
          </div>

          {/* Discovered SSH keys */}
          {sshLoading ? (
            <p className="text-xs text-[var(--gq-text-muted)]">{t.sshKeysLoading}</p>
          ) : (
            <div className="space-y-2" role="radiogroup" aria-label={t.cloneSshSelectKeyTitle}>
              <label className="flex items-start gap-2.5 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2.5 text-xs cursor-pointer">
                <input
                  type="radio"
                  name="clone-ssh-key"
                  checked={selectedSshKeyPath === null}
                  onChange={() => handleSelectSshKeyPath(null)}
                  className="mt-0.5"
                />
                <div>
                  <p className="font-medium">{t.cloneSshUseDefaultKey}</p>
                  <p className="text-[11px] text-[var(--gq-text-subtle)]">
                    {t.cloneSshUseDefaultKeyHint}
                  </p>
                </div>
              </label>

              {(sshDiscovery?.keys ?? []).length === 0 ? (
                <p className="text-xs text-[var(--gq-text-muted)] px-1">{t.sshKeysEmpty}</p>
              ) : (
                (sshDiscovery?.keys ?? []).map((key) => {
                  const selected = selectedSshKeyPath === key.privateKeyPath;
                  return (
                    <div
                      key={key.privateKeyPath}
                      data-testid={`clone-ssh-key-${key.name}`}
                      className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2.5 text-xs ${
                        selected
                          ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50"
                          : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]"
                      }`}
                    >
                      <label className="flex items-start gap-2.5 min-w-0 flex-1 cursor-pointer">
                        <input
                          type="radio"
                          name="clone-ssh-key"
                          checked={selected}
                          onChange={() => handleSelectSshKeyPath(key.privateKeyPath)}
                          className="mt-0.5"
                        />
                        <div className="min-w-0">
                          <p className="font-mono font-medium">
                            {key.name}{" "}
                            <span className="text-[var(--gq-text-subtle)]">({key.keyType})</span>
                            {key.comment && (
                              <span className="ml-1.5 text-[11px] text-[var(--gq-text-muted)]">
                                {key.comment}
                              </span>
                            )}
                          </p>
                          <p className="text-[11px] font-mono text-[var(--gq-text-subtle)] truncate">
                            {key.privateKeyPath}
                          </p>
                        </div>
                      </label>

                      {key.publicKeyText && (
                        <button
                          type="button"
                          data-testid={`clone-copy-pubkey-${key.name}`}
                          onClick={() => void handleCopyPublicKey(key)}
                          className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                        >
                          {copiedKeyName === key.name ? t.copied : t.sshCopyPublicKey}
                        </button>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          )}

          {/* Configure ~/.ssh/config button */}
          {parsedUrl?.host && selectedSshKeyPath && (
            <div className="flex flex-wrap items-center gap-3">
              <button
                type="button"
                data-testid="clone-configure-ssh-config-btn"
                disabled={sshConfiguring}
                onClick={() => void handleConfigureSshHost()}
                className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-medium cursor-pointer"
              >
                {sshConfiguring
                  ? t.cloneSshConfiguringHost
                  : t.cloneSshConfigureHost.replace("{host}", parsedUrl.host)}
              </button>
            </div>
          )}

          {sshConfigFeedback && (
            <p
              role="status"
              data-testid="clone-ssh-config-feedback"
              className="text-xs text-[var(--gq-success)]"
            >
              {sshConfigFeedback}
            </p>
          )}

          {/* Generate ed25519 keypair */}
          <div className="space-y-3 pt-3 border-t border-[var(--gq-border)]">
            <h4 className="text-xs font-semibold">{t.cloneSshGenerateTitle}</h4>
            <div className="flex flex-wrap items-end gap-2">
              <label className="space-y-1 text-xs">
                <span className="block text-[var(--gq-text-subtle)]">{t.sshKeyNameLabel}</span>
                <input
                  type="text"
                  data-testid="clone-ssh-keyname-input"
                  value={sshKeyName}
                  onChange={(e) => setSshKeyName(e.target.value)}
                  className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
                />
              </label>
              <label className="space-y-1 text-xs flex-1 min-w-44">
                <span className="block text-[var(--gq-text-subtle)]">{t.sshCommentLabel}</span>
                <input
                  type="text"
                  data-testid="clone-ssh-comment-input"
                  value={sshComment}
                  onChange={(e) => setSshComment(e.target.value)}
                  placeholder={t.dashboardEmailPlaceholder}
                  className="w-full rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
                />
              </label>
              <button
                type="button"
                data-testid="clone-generate-ssh-key-btn"
                disabled={sshGenerating}
                onClick={() => void handleGenerateSshKey()}
                className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
              >
                {sshGenerating ? t.sshGeneratingKey : t.sshGenerateKey}
              </button>
            </div>

            <div className="flex flex-wrap items-center gap-4 text-xs text-[var(--gq-text-muted)]">
              {parsedUrl?.host && (
                <label className="inline-flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={sshConfigureOnGen}
                    onChange={(e) => setSshConfigureOnGen(e.target.checked)}
                  />
                  <span>{t.cloneSshConfigureOnGenerate.replace("{host}", parsedUrl.host)}</span>
                </label>
              )}
              <label className="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={sshOverwrite}
                  onChange={(e) => setSshOverwrite(e.target.checked)}
                />
                <span>{t.cloneSshOverwriteExisting}</span>
              </label>
            </div>
          </div>

          {/* Step 2 Navigation */}
          <div className="flex items-center justify-between pt-3 border-t border-[var(--gq-border)]">
            <button
              type="button"
              data-testid="clone-step2-back-btn"
              onClick={() => setStep(1)}
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium cursor-pointer"
            >
              ← {t.cloneBack}
            </button>
            <button
              type="button"
              data-testid="clone-step2-next-btn"
              onClick={handleProceedToStep3}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
            >
              {t.cloneNext} →
            </button>
          </div>
        </section>
      )}

      {/* STEP 3: Branch & Project Root Selection */}
      {step === 3 && (
        <section
          data-testid="clone-step-3"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5"
        >
          {/* Remote Branches */}
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-semibold">{t.cloneBranchesTitle}</h3>
              <button
                type="button"
                data-testid="clone-branches-refresh-btn"
                disabled={branchesLoading}
                onClick={() => void loadRemoteBranches(effectiveUrl, selectedSshKeyPath)}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs cursor-pointer"
              >
                {t.cloneBranchesRefresh}
              </button>
            </div>

            <input
              type="search"
              data-testid="clone-branch-filter-input"
              value={branchFilter}
              onChange={(e) => setBranchFilter(e.target.value)}
              placeholder={t.cloneBranchesFilterPlaceholder}
              className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs"
            />

            {branchesLoading ? (
              <p data-testid="clone-branches-loading" className="text-xs text-[var(--gq-text-muted)]">
                {t.cloneBranchesLoading}
              </p>
            ) : branchesStatus === "failed" ? (
              <div
                role="alert"
                data-testid="clone-branches-failed"
                className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--gq-danger)]"
              >
                <span>{t.cloneBranchesEmpty}</span>
                <button
                  type="button"
                  onClick={() => void loadRemoteBranches(effectiveUrl, selectedSshKeyPath)}
                  className="rounded-md border border-rose-500/40 bg-[var(--gq-surface)] px-2.5 py-1 text-xs font-medium cursor-pointer"
                >
                  {t.recoveryRetry}
                </button>
              </div>
            ) : filteredBranches.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.cloneBranchesEmpty}</p>
            ) : (
              <div
                role="radiogroup"
                aria-label={t.cloneBranchesTitle}
                className="max-h-48 overflow-y-auto space-y-1.5 pr-1"
              >
                {filteredBranches.map((branch) => {
                  const isSelected = selectedBranch === branch.name;
                  return (
                    <label
                      key={branch.refname}
                      data-testid={`clone-branch-option-${branch.name}`}
                      className={`flex items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs cursor-pointer ${
                        isSelected
                          ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50 font-semibold"
                          : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)]"
                      }`}
                    >
                      <span className="flex items-center gap-2 min-w-0">
                        <input
                          type="radio"
                          name="clone-branch"
                          checked={isSelected}
                          onChange={() => handleSelectBranch(branch.name)}
                        />
                        <span className="font-mono truncate">{branch.name}</span>
                        {(branch.isDefault || branch.name === defaultBranch) && (
                          <span className="rounded-full bg-[var(--gq-accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-accent-text)]">
                            {t.cloneBranchesDefaultBadge}
                          </span>
                        )}
                      </span>
                      <span className="text-[11px] font-mono text-[var(--gq-text-subtle)] shrink-0">
                        {branch.oid.slice(0, 7)}
                      </span>
                    </label>
                  );
                })}
              </div>
            )}
          </div>

          {/* Detected Project Roots */}
          <div className="space-y-3 pt-3 border-t border-[var(--gq-border)]">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-semibold">{t.cloneRootsTitle}</h3>
              {rootsInspectedCount > 0 && (
                <span className="text-[11px] font-mono text-[var(--gq-text-subtle)]">
                  {t.cloneRootsInspectedSummary.replace("{count}", String(rootsInspectedCount))}
                </span>
              )}
            </div>

            {rootsLoading ? (
              <p data-testid="clone-roots-loading" className="text-xs text-[var(--gq-text-muted)]">
                {t.cloneRootsLoading}
              </p>
            ) : rootsStatus === "failed" ? (
              <div
                role="alert"
                data-testid="clone-roots-failed"
                className="rounded-lg border border-rose-500/40 bg-[var(--gq-danger-soft)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--gq-danger)]"
              >
                <span>{t.cloneRootsEmpty}</span>
                <button
                  type="button"
                  onClick={() =>
                    void loadProjectRoots(effectiveUrl, selectedBranch, selectedSshKeyPath)
                  }
                  className="rounded-md border border-rose-500/40 bg-[var(--gq-surface)] px-2.5 py-1 text-xs font-medium cursor-pointer"
                >
                  {t.recoveryRetry}
                </button>
              </div>
            ) : rootCandidates.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.cloneRootsEmpty}</p>
            ) : (
              <div role="radiogroup" aria-label={t.cloneRootsTitle} className="space-y-2">
                {rootCandidates.map((cand, idx) => {
                  const isSelected = selectedCandidateIndex === idx;
                  return (
                    <label
                      key={`${cand.adapterId}-${cand.projectRoot}-${cand.projectFile ?? ""}`}
                      data-testid={`clone-root-candidate-${idx}`}
                      className={`flex items-start justify-between gap-3 rounded-lg border px-3.5 py-2.5 text-xs cursor-pointer ${
                        isSelected
                          ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50"
                          : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)]"
                      }`}
                    >
                      <span className="flex items-start gap-2.5 min-w-0">
                        <input
                          type="radio"
                          name="clone-project-root"
                          checked={isSelected}
                          onChange={() => setSelectedCandidateIndex(idx)}
                          className="mt-0.5"
                        />
                        <span className="space-y-0.5 min-w-0">
                          <span className="flex flex-wrap items-center gap-2">
                            <strong className="font-semibold">{cand.projectName}</strong>
                            <span className="rounded bg-[var(--gq-surface)] px-1.5 py-0.5 text-[10px] font-mono text-[var(--gq-text-muted)]">
                              {cand.adapterDisplayName}
                            </span>
                            {cand.isRecommended && (
                              <span className="rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]">
                                {t.cloneRootsRecommendedBadge}
                              </span>
                            )}
                          </span>
                          <span className="block text-[11px] font-mono text-[var(--gq-text-subtle)]">
                            {t.cloneRootsPathLabel}: {cand.projectRoot}
                            {cand.projectFile
                              ? ` · ${t.cloneRootsFileLabel}: ${cand.projectFile}`
                              : ""}
                          </span>
                        </span>
                      </span>
                    </label>
                  );
                })}
              </div>
            )}
          </div>

          {/* Clone Options */}
          <div className="space-y-3 pt-3 border-t border-[var(--gq-border)]">
            <h4 className="text-xs font-semibold">{t.cloneOptionsTitle}</h4>
            <div className="flex flex-wrap items-center gap-4 text-xs">
              <label className="flex items-center gap-2">
                <span className="text-[var(--gq-text-muted)]">{t.cloneDepthLabel}</span>
                <input
                  type="number"
                  min={1}
                  data-testid="clone-depth-input"
                  value={shallowDepth}
                  onChange={(e) => setShallowDepth(e.target.value)}
                  placeholder={t.cloneDepthPlaceholder}
                  className="w-44 rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1 text-xs font-mono"
                />
              </label>

              <label className="inline-flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  data-testid="clone-register-checkbox"
                  checked={registerProject}
                  onChange={(e) => setRegisterProject(e.target.checked)}
                />
                <span>{t.cloneRegisterProjectLabel}</span>
              </label>
            </div>
          </div>

          {/* Step 3 Navigation */}
          <div className="flex items-center justify-between pt-3 border-t border-[var(--gq-border)]">
            <button
              type="button"
              data-testid="clone-step3-back-btn"
              onClick={() => setStep(2)}
              className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium cursor-pointer"
            >
              ← {t.cloneBack}
            </button>
            <button
              type="button"
              data-testid="clone-start-btn"
              disabled={!canStartClone}
              onClick={() => void handleStartClone()}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-5 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
            >
              {t.cloneStartButton}
            </button>
          </div>
        </section>
      )}

      {/* STEP 4: Download with Live Streaming Progress & Cancel (backed by persistent WorkspaceStore session) */}
      {step === 4 && (
        <section
          data-testid="clone-step-4"
          className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-1">
              <div className="flex items-center gap-2">
                <h3 className="text-sm font-semibold">{t.cloneDownloadTitle}</h3>
                <span
                  data-testid="clone-stage-badge"
                  className={`rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${
                    downloadStatus === "completed"
                      ? "bg-[var(--gq-success-soft)] text-[var(--gq-success)]"
                      : downloadStatus === "cancelled"
                        ? "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]"
                        : downloadStatus === "failed"
                          ? "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]"
                          : "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]"
                  }`}
                >
                  {formatCloneStage(cloneStage, t)}
                </span>
              </div>
              {activeCloneSession && (
                <p className="text-[11px] font-mono text-[var(--gq-text-subtle)]">
                  {activeCloneSession.request.url} → {activeCloneSession.request.destinationDir}
                </p>
              )}
            </div>

            {downloadStatus === "running" && (
              <button
                type="button"
                data-testid="clone-cancel-btn"
                disabled={cancelling}
                onClick={() => void cancelActiveClone()}
                className="rounded-lg border border-rose-500/50 bg-rose-500/10 hover:bg-rose-500/20 disabled:opacity-50 px-4 py-1.5 text-xs font-semibold text-rose-700 dark:text-rose-200 cursor-pointer"
              >
                {cancelling ? t.cloneCancellingButton : t.cloneCancelButton}
              </button>
            )}
          </div>

          {/* Progress Bar */}
          <div className="space-y-2">
            <div className="flex items-center justify-between text-xs">
              <span data-testid="clone-progress-phase" className="font-medium">
                {gitProgress?.phase ?? cloneMessage ?? formatCloneStage(cloneStage, t)}
              </span>
              <span
                data-testid="clone-progress-percent"
                className="font-mono tabular-nums text-[var(--gq-text-muted)]"
              >
                {downloadStatus === "completed"
                  ? "100%"
                  : gitProgress?.percent !== null && gitProgress?.percent !== undefined
                    ? `${gitProgress.percent}%`
                    : ""}
                {gitProgress?.throughput ? ` · ${gitProgress.throughput}` : ""}
              </span>
            </div>

            <div
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={
                downloadStatus === "completed" ? 100 : (gitProgress?.percent ?? undefined)
              }
              className="h-2.5 w-full overflow-hidden rounded-full bg-[var(--gq-surface-subtle)]"
            >
              <div
                className={`h-full transition-all duration-200 ${
                  downloadStatus === "completed"
                    ? "bg-[var(--gq-success)]"
                    : downloadStatus === "cancelled"
                      ? "bg-[var(--gq-warning)]"
                      : downloadStatus === "failed"
                        ? "bg-[var(--gq-danger)]"
                        : "bg-[var(--gq-accent)]"
                }`}
                style={{
                  width:
                    downloadStatus === "completed"
                      ? "100%"
                      : gitProgress?.percent !== null && gitProgress?.percent !== undefined
                        ? `${Math.max(0, Math.min(100, gitProgress.percent))}%`
                        : downloadStatus === "running"
                          ? "35%"
                          : "0%",
                }}
              />
            </div>
          </div>

          {/* Live Log Output */}
          <div className="space-y-1.5">
            <h4 className="text-xs font-semibold text-[var(--gq-text-muted)]">
              {t.cloneLiveLogsTitle}
            </h4>
            <div
              data-testid="clone-live-logs"
              className="max-h-40 overflow-y-auto rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 font-mono text-[11px] space-y-1"
            >
              {liveLogs.length === 0 ? (
                <p className="text-[var(--gq-text-subtle)]">{t.cloneLiveLogsEmpty}</p>
              ) : (
                liveLogs.map((line, i) => (
                  <p
                    key={`${i}-${line.slice(0, 16)}`}
                    className="text-[var(--gq-text-muted)] break-all"
                  >
                    {line}
                  </p>
                ))
              )}
            </div>
          </div>

          {/* Completed Summary */}
          {downloadStatus === "completed" && cloneResult && (
            <div
              data-testid="clone-success-card"
              className="rounded-xl border border-emerald-500/40 bg-[var(--gq-success-soft)] p-4 space-y-3"
            >
              <div>
                <h4 className="text-sm font-semibold text-[var(--gq-success)]">
                  {t.cloneSuccessTitle}
                </h4>
                <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">
                  {t.cloneSuccessDescription}
                </p>
              </div>
              <dl className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-xs">
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.cloneSuccessPathLabel}</dt>
                  <dd className="font-mono break-all">{cloneResult.repoPath}</dd>
                </div>
                {cloneResult.branch && (
                  <div>
                    <dt className="text-[var(--gq-text-subtle)]">{t.cloneSuccessBranchLabel}</dt>
                    <dd className="font-mono">{cloneResult.branch}</dd>
                  </div>
                )}
                {cloneResult.headOid && (
                  <div>
                    <dt className="text-[var(--gq-text-subtle)]">{t.cloneSuccessHeadLabel}</dt>
                    <dd className="font-mono">{cloneResult.headOid.slice(0, 7)}</dd>
                  </div>
                )}
                {cloneResult.detectedProject && (
                  <div>
                    <dt className="text-[var(--gq-text-subtle)]">{t.cloneSuccessProjectLabel}</dt>
                    <dd className="font-mono">
                      {cloneResult.detectedProject.projectName} (
                      {cloneResult.detectedProject.adapterId})
                    </dd>
                  </div>
                )}
              </dl>
              <div className="flex flex-wrap items-center gap-2 pt-1">
                {cloneResult.registeredProjectId && (
                  <button
                    type="button"
                    data-testid="clone-open-project-btn"
                    onClick={handleOpenClonedProject}
                    className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                  >
                    {t.cloneOpenProjectButton}
                  </button>
                )}
                <button
                  type="button"
                  data-testid="clone-another-btn"
                  onClick={handleResetWizard}
                  className="rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium cursor-pointer"
                >
                  {t.cloneAnotherButton}
                </button>
              </div>
            </div>
          )}

          {/* Cancelled Summary */}
          {downloadStatus === "cancelled" && (
            <div
              data-testid="clone-cancelled-card"
              className="rounded-xl border border-amber-500/40 bg-[var(--gq-warning-soft)] p-4 space-y-3"
            >
              <div>
                <h4 className="text-sm font-semibold text-[var(--gq-warning)]">
                  {t.cloneCancelledTitle}
                </h4>
                <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">
                  {t.cloneCancelledDescription}
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-testid="clone-retry-btn"
                  onClick={() => void handleRetryActiveClone()}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {t.cloneRetryButton}
                </button>
                <button
                  type="button"
                  onClick={handleBackToStep3FromStep4}
                  className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-4 py-1.5 text-xs font-medium cursor-pointer"
                >
                  ← {t.cloneBack}
                </button>
              </div>
            </div>
          )}

          {/* Failed Summary */}
          {downloadStatus === "failed" && (
            <div
              data-testid="clone-failed-card"
              className="rounded-xl border border-rose-500/40 bg-[var(--gq-danger-soft)] p-4 space-y-3"
            >
              <div>
                <h4 className="text-sm font-semibold text-[var(--gq-danger)]">
                  {cloneError?.title ?? t.cloneFailedTitle}
                </h4>
                {cloneError?.message && (
                  <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">{cloneError.message}</p>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-testid="clone-retry-btn"
                  onClick={() => void handleRetryActiveClone()}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {t.cloneRetryButton}
                </button>
                <button
                  type="button"
                  onClick={handleBackToStep3FromStep4}
                  className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-4 py-1.5 text-xs font-medium cursor-pointer"
                >
                  ← {t.cloneBack}
                </button>
              </div>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
