import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  events,
  type BranchNamingRulesResponse,
  type McpTaskActionPolicy,
  type ProjectEntry,
  type ProjectPreferences,
  type RepoConfigSource,
  type SshConfigUpdateStatus,
  type SshKeyInfo,
  type TaskTrackerSettingsResponse,
  type ThemeMode,
  type TrackerTrustFingerprint,
  type UiLayout,
  type UpdateChannel,
  type UpdateCheckResult,
  type UpdateInstallResult,
  type UpdateProgressEvent,
} from "../bindings";
import { useI18n, type Locale, type Messages } from "../i18n";
import { copyTextToClipboard } from "../lib/diagnostics";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";
import { RemoveProjectConfirmDialog } from "./RemoveProjectConfirmDialog";

type SettingsTabId = "general" | "git-tools" | "updates";

const UPDATER_ENDPOINTS: Record<UpdateChannel, string> = {
  stable: "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json",
  qa: "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json",
};

function resolveTabForSection(section: string | null): SettingsTabId {
  if (!section) return "general";
  const normalized = section.trim().toLowerCase();
  if (
    normalized === "ssh" ||
    normalized === "git" ||
    normalized === "tools" ||
    normalized === "git-tools" ||
    normalized === "diff"
  ) {
    return "git-tools";
  }
  if (normalized === "updates" || normalized === "update" || normalized === "about") {
    return "updates";
  }
  return "general";
}

function formatRepoConfigSource(source: RepoConfigSource, t: Messages): string {
  switch (source) {
    case "GIT_QUAY_JSON":
      return t.settingsTrackerConfigSourceGitQuay;
    case "LEGACY_DGS_JSON":
      return t.settingsTrackerConfigSourceLegacyDgs;
    case "CACHED":
      return t.settingsTrackerConfigSourceCached;
    case "DEFAULT":
      return t.settingsTrackerConfigSourceDefault;
  }
}

function formatSshHostStatus(status: SshConfigUpdateStatus, path: string, t: Messages): string {
  switch (status) {
    case "CREATED":
      return t.cloneSshConfigStatusCreated.replace("{path}", path);
    case "UPDATED":
      return t.cloneSshConfigStatusUpdated.replace("{path}", path);
    case "ALREADY_CONFIGURED":
      return t.cloneSshConfigStatusAlready.replace("{path}", path);
  }
}

function getDisplayedApprovedOrigins(settings: TaskTrackerSettingsResponse | null): string[] {
  if (!settings) return [];
  if (settings.resolvedAllowedOrigins && settings.resolvedAllowedOrigins.length > 0) {
    return settings.resolvedAllowedOrigins;
  }
  if (settings.resolvedDestinationOrigin) {
    return [settings.resolvedDestinationOrigin];
  }
  return [];
}

function buildExpectedTrackerTrust(
  settings: TaskTrackerSettingsResponse | null,
): TrackerTrustFingerprint | null {
  if (
    !settings ||
    !settings.provider.providerType ||
    !settings.resolvedScriptSource ||
    !settings.resolvedScriptSha256
  ) {
    return null;
  }
  return {
    providerType: settings.provider.providerType,
    scriptSource: settings.resolvedScriptSource,
    scriptSha256: settings.resolvedScriptSha256,
    allowedOrigins: getDisplayedApprovedOrigins(settings),
  };
}

export function SettingsView({ projectScope = false }: { projectScope?: boolean }) {
  const { t, locale } = useI18n();
  const {
    appInfo,
    isDesktopRuntime,
    projects,
    activeProjectId,
    activeProject,
    removeProject,
    removingProjectId,
    updateCheck,
    setUpdateCheck,
    beginUpdateCheck,
    commitUpdateCheck,
    isUpdateCheckCurrent,
    settings,
    layout,
    themeMode,
    settingsSection,
    setSettingsSection,
    updateSettings,
    setLayout,
    setThemeMode,
    setLocale,
    pushError,
    refreshTasks,
  } = useWorkspace();

  const [projectToRemove, setProjectToRemove] = useState<ProjectEntry | null>(null);

  const [appTab, setActiveTab] = useState(() => resolveTabForSection(settingsSection));
  const activeTab = projectScope ? "task-tracker" : appTab;

  // Sync tab when deep-linked via OPEN_SETTINGS / OPEN_SSH_KEY_MANAGER
  useEffect(() => {
    if (settingsSection) {
      setActiveTab(resolveTabForSection(settingsSection));
    }
  }, [settingsSection]);

  // Saved toast feedback
  const [savedToastVisible, setSavedToastVisible] = useState(false);
  const [saving, setSaving] = useState(false);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copiedKeyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (toastTimerRef.current) {
        clearTimeout(toastTimerRef.current);
      }
      if (copiedKeyTimerRef.current) {
        clearTimeout(copiedKeyTimerRef.current);
      }
    };
  }, []);

  const flashSavedToast = useCallback(() => {
    setSavedToastVisible(true);
    if (toastTimerRef.current) {
      clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = setTimeout(() => {
      setSavedToastVisible(false);
    }, 2200);
  }, []);

  // Draft inputs synced with persisted settings. Guarded with last-synced refs so the initial
  // mount passive effect (or an unrelated re-render) never clobbers a user edit in flight.
  const initialPollVal = String(settings.remotePollIntervalSecs ?? 60);
  const initialGitPathVal = settings.gitPathOverride ?? "";
  const initialDiffToolVal = settings.externalTools?.diffTool ?? "";
  const initialMergeToolVal = settings.externalTools?.mergeTool ?? "";
  const initialTextEditorVal = settings.externalTools?.textEditor ?? "";

  const [pollIntervalDraft, setPollIntervalDraft] = useState<string>(initialPollVal);
  const [gitPathDraft, setGitPathDraft] = useState<string>(initialGitPathVal);
  const [diffToolDraft, setDiffToolDraft] = useState<string>(initialDiffToolVal);
  const [mergeToolDraft, setMergeToolDraft] = useState<string>(initialMergeToolVal);
  const [textEditorDraft, setTextEditorDraft] = useState<string>(initialTextEditorVal);
  const [projectPreferences, setProjectPreferences] = useState<ProjectPreferences | null>(null);
  const [branchHandleDraft, setBranchHandleDraft] = useState("");
  const [autoPrefixDraft, setAutoPrefixDraft] = useState(true);

  const lastSyncedPollRef = useRef<string>(initialPollVal);
  const lastSyncedGitPathRef = useRef<string>(initialGitPathVal);
  const lastSyncedToolsRef = useRef<{ diff: string; merge: string; editor: string }>({
    diff: initialDiffToolVal,
    merge: initialMergeToolVal,
    editor: initialTextEditorVal,
  });

  useEffect(() => {
    const next = String(settings.remotePollIntervalSecs ?? 60);
    if (lastSyncedPollRef.current !== next) {
      lastSyncedPollRef.current = next;
      setPollIntervalDraft(next);
    }
  }, [settings.remotePollIntervalSecs]);

  useEffect(() => {
    const next = settings.gitPathOverride ?? "";
    if (lastSyncedGitPathRef.current !== next) {
      lastSyncedGitPathRef.current = next;
      setGitPathDraft(next);
    }
  }, [settings.gitPathOverride]);

  useEffect(() => {
    const nextDiff = settings.externalTools?.diffTool ?? "";
    const nextMerge = settings.externalTools?.mergeTool ?? "";
    const nextEditor = settings.externalTools?.textEditor ?? "";
    if (
      lastSyncedToolsRef.current.diff !== nextDiff ||
      lastSyncedToolsRef.current.merge !== nextMerge ||
      lastSyncedToolsRef.current.editor !== nextEditor
    ) {
      lastSyncedToolsRef.current = { diff: nextDiff, merge: nextMerge, editor: nextEditor };
      setDiffToolDraft(nextDiff);
      setMergeToolDraft(nextMerge);
      setTextEditorDraft(nextEditor);
    }
  }, [
    settings.externalTools?.diffTool,
    settings.externalTools?.mergeTool,
    settings.externalTools?.textEditor,
  ]);

  // SSH Key Manager state
  const [sshKeys, setSshKeys] = useState<SshKeyInfo[]>([]);
  const [sshLoading, setSshLoading] = useState(false);
  const [sshGenerating, setSshGenerating] = useState(false);
  const [sshKeyName, setSshKeyName] = useState("id_ed25519");
  const [sshComment, setSshComment] = useState("");
  const [sshHostDraft, setSshHostDraft] = useState("");
  const [sshHostBusyPath, setSshHostBusyPath] = useState<string | null>(null);
  const [sshHostFeedback, setSshHostFeedback] = useState<string | null>(null);
  const [copiedKeyName, setCopiedKeyName] = useState<string | null>(null);

  // OS Autostart live status
  const [osAutostartEnabled, setOsAutostartEnabled] = useState<boolean | null>(null);
  const [autostartSyncing, setAutostartSyncing] = useState(false);

  // Signed GitHub Releases Updater state (Stable / QA channels)
  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateCheckResult, setUpdateCheckResult] = useState<UpdateCheckResult | null>(() =>
    updateCheck && updateCheck.channel === (settings.updateChannel ?? "stable")
      ? updateCheck
      : null,
  );
  const [updateInstalling, setUpdateInstalling] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressEvent | null>(null);
  const [updateInstallResult, setUpdateInstallResult] = useState<UpdateInstallResult | null>(null);
  const [updateRestarting, setUpdateRestarting] = useState(false);
  const updaterReqSeqRef = useRef(0);

  // Sync silent startup updateCheck into Updates tab if no manual check has run yet.
  useEffect(() => {
    if (
      updateCheck &&
      !updateChecking &&
      !updateCheckResult &&
      !updateInstallResult &&
      updateCheck.channel === (settings.updateChannel ?? "stable")
    ) {
      setUpdateCheckResult(updateCheck);
    }
  }, [updateCheck, updateChecking, updateCheckResult, updateInstallResult, settings.updateChannel]);

  // Task Tracker repo config & per-repo user settings (state.json + OS Keyring),
  // strictly scoped to the originating project so switching projects mid-save can never leak drafts.
  const activeProjectIdRef = useRef<string | null>(activeProjectId);
  activeProjectIdRef.current = activeProjectId;

  const [repoRules, setRepoRules] = useState<BranchNamingRulesResponse | null>(null);
  const [trackerSettings, setTrackerSettings] = useState<TaskTrackerSettingsResponse | null>(null);
  const [trackerLoading, setTrackerLoading] = useState(false);
  const [trackerSavingProjectId, setTrackerSavingProjectId] = useState<string | null>(null);
  const [trackerApprovingProjectId, setTrackerApprovingProjectId] = useState<string | null>(null);
  const [trackerValuesDraft, setTrackerValuesDraft] = useState<Record<string, string>>({});
  const [trackerSecretsDraft, setTrackerSecretsDraft] = useState<Record<string, string>>({});
  const [trackerSecretsCleared, setTrackerSecretsCleared] = useState<Record<string, boolean>>({});
  const [proxyUrlDraft, setProxyUrlDraft] = useState("");
  const [proxyUserDraft, setProxyUserDraft] = useState("");
  const [proxyPasswordDraft, setProxyPasswordDraft] = useState("");
  const [proxyPasswordCleared, setProxyPasswordCleared] = useState(false);
  const repoRulesSeqRef = useRef(0);
  const trackerSaveSeqRef = useRef(0);

  const resetTrackerDrafts = useCallback(() => {
    setTrackerValuesDraft({});
    setTrackerSecretsDraft({});
    setTrackerSecretsCleared({});
    setProxyUrlDraft("");
    setProxyUserDraft("");
    setProxyPasswordDraft("");
    setProxyPasswordCleared(false);
  }, []);

  const hydrateTrackerDrafts = useCallback((data: TaskTrackerSettingsResponse) => {
    const nextValues: Record<string, string> = {};
    for (const field of data.fields) {
      if (!field.secret) {
        nextValues[field.key] = field.value ?? "";
      }
    }
    setTrackerValuesDraft(nextValues);
    setTrackerSecretsDraft({});
    setTrackerSecretsCleared({});
    setProxyUrlDraft(data.proxy?.url ?? "");
    setProxyUserDraft(data.proxy?.username ?? "");
    setProxyPasswordDraft("");
    setProxyPasswordCleared(false);
  }, []);

  const loadSshKeys = useCallback(async () => {
    if (!isTauri()) {
      return;
    }
    setSshLoading(true);
    try {
      const res = await commands.listSshKeys(null);
      if (res.status === "ok") {
        setSshKeys(res.data.keys);
      } else {
        const normalized = normalizeIpcError(res.error, "settings.ssh.list", "list_ssh_keys");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.ssh.list", "list_ssh_keys");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshLoading(false);
    }
  }, [pushError]);

  useEffect(() => {
    if (isTauri() && activeTab === "git-tools") {
      void loadSshKeys();
    }
  }, [activeTab, loadSshKeys]);

  // Query real OS autostart registration state when viewing General settings on desktop.
  useEffect(() => {
    if (!isTauri() || activeTab !== "general") {
      return;
    }
    let active = true;
    setAutostartSyncing(true);
    void commands
      .getAutostartEnabled()
      .then((res) => {
        if (!active) return;
        if (res.status === "ok" && res.data && typeof res.data.enabled === "boolean") {
          setOsAutostartEnabled(res.data.enabled);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (active) {
          setAutostartSyncing(false);
        }
      });
    return () => {
      active = false;
    };
  }, [activeTab]);

  // Listen for signed updater download/verification/install progress events.
  useEffect(() => {
    if (projectScope || !isTauri()) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void events.updateProgressEvent
      .listen((event) => {
        if (!active) return;
        setUpdateProgress(event.payload);
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {});
    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
    };
  }, [projectScope]);

  const loadRepoTrackerConfig = useCallback(
    async (originProjectId: string) => {
      if (!isTauri()) return;
      const seq = ++repoRulesSeqRef.current;
      setTrackerLoading(true);
      try {
        const [trackerRes, rulesRes] = await Promise.all([
          commands.getTaskTrackerSettings(originProjectId).catch(() => null),
          commands.getBranchNamingRules(originProjectId).catch(() => null),
        ]);
        if (repoRulesSeqRef.current !== seq || activeProjectIdRef.current !== originProjectId) {
          return;
        }
        if (trackerRes && trackerRes.status === "ok") {
          if (trackerRes.data.projectId === originProjectId) {
            setTrackerSettings(trackerRes.data);
            hydrateTrackerDrafts(trackerRes.data);
          }
        } else {
          setTrackerSettings(null);
          resetTrackerDrafts();
          if (trackerRes && trackerRes.status === "error") {
            const normalized = normalizeIpcError(
              trackerRes.error,
              "settings.tracker.load",
              "get_task_tracker_settings",
            );
            pushError(normalized.error, {
              isFallback: normalized.isFallback,
              projectId: originProjectId,
            });
          }
        }
        if (rulesRes && rulesRes.status === "ok" && rulesRes.data.projectId === originProjectId) {
          setRepoRules(rulesRes.data);
        } else {
          setRepoRules(null);
        }
      } finally {
        if (repoRulesSeqRef.current === seq && activeProjectIdRef.current === originProjectId) {
          setTrackerLoading(false);
        }
      }
    },
    [hydrateTrackerDrafts, pushError, resetTrackerDrafts],
  );

  useEffect(() => {
    // Immediately clear prior project's tracker state & drafts on any project change so stale data never flashes.
    repoRulesSeqRef.current += 1;
    setRepoRules(null);
    setTrackerSettings(null);
    resetTrackerDrafts();

    if (activeTab !== "task-tracker" || !activeProjectId || !isTauri()) {
      setTrackerLoading(false);
      return;
    }
    void loadRepoTrackerConfig(activeProjectId);
  }, [activeTab, activeProjectId, loadRepoTrackerConfig, resetTrackerDrafts]);

  const applySettingUpdate = async (
    updater: Parameters<typeof updateSettings>[0],
  ): Promise<void> => {
    setSaving(true);
    try {
      const ok = await updateSettings(updater);
      if (ok) {
        flashSavedToast();
      }
    } finally {
      setSaving(false);
    }
  };

  const handleSavePollInterval = async () => {
    const parsed = Number.parseInt(pollIntervalDraft.trim(), 10);
    const clamped = Number.isFinite(parsed) && parsed >= 0 ? Math.min(parsed, 86400) : 60;
    setPollIntervalDraft(String(clamped));
    await applySettingUpdate((curr) => ({
      ...curr,
      remotePollIntervalSecs: clamped,
    }));
  };

  const handleSaveGitAndTools = async (e: React.FormEvent) => {
    e.preventDefault();
    await applySettingUpdate((curr) => ({
      ...curr,
      gitPathOverride: gitPathDraft.trim() || null,
      externalTools: {
        diffTool: diffToolDraft.trim() || null,
        mergeTool: mergeToolDraft.trim() || null,
        textEditor: textEditorDraft.trim() || null,
      },
    }));
  };

  const handleClearGitAndTools = async () => {
    setGitPathDraft("");
    setDiffToolDraft("");
    setMergeToolDraft("");
    setTextEditorDraft("");
    await applySettingUpdate((curr) => ({
      ...curr,
      gitPathOverride: null,
      externalTools: {
        diffTool: null,
        mergeTool: null,
        textEditor: null,
      },
    }));
  };

  const loadProjectPreferences = useCallback(async () => {
    const projectId = activeProjectId;
    if (!projectScope || !projectId) return;
    try {
      const result = await commands.getProjectPreferences(projectId);
      if (result.status === "error") throw result.error;
      if (mountedRef.current && activeProjectIdRef.current === projectId) {
        setProjectPreferences(result.data);
        setBranchHandleDraft(result.data.branchUserHandle ?? "");
        setAutoPrefixDraft(result.data.autoPrefixCommitMessage);
      }
    } catch (error) {
      if (!mountedRef.current || activeProjectIdRef.current !== projectId) return;
      const normalized = normalizeIpcError(error, "settings.project.load", "get_project_preferences");
      pushError(normalized.error, {
        projectId,
        isFallback: normalized.isFallback,
        retryHandler: loadProjectPreferences,
      });
    }
  }, [activeProjectId, projectScope, pushError]);

  useEffect(() => {
    if (projectScope && activeProjectId && isTauri()) void loadProjectPreferences();
  }, [activeProjectId, loadProjectPreferences, projectScope]);

  const handleSaveProjectPreferences = async (e: React.FormEvent) => {
    e.preventDefault();
    const projectId = activeProjectId;
    if (!projectId || !projectPreferences || saving) return;
    setSaving(true);
    try {
      const result = await commands.saveProjectPreferences(projectId, {
        branchUserHandle: branchHandleDraft.trim() || null,
        autoPrefixCommitMessage: autoPrefixDraft,
      });
      if (result.status === "error") throw result.error;
      if (!mountedRef.current || activeProjectIdRef.current !== projectId) return;
      setProjectPreferences(result.data);
      setBranchHandleDraft(result.data.branchUserHandle ?? "");
      setAutoPrefixDraft(result.data.autoPrefixCommitMessage);
      flashSavedToast();
      void commands.getBranchNamingRules(projectId).then((rules) => {
        if (rules.status === "ok" && mountedRef.current && activeProjectIdRef.current === projectId) {
          setRepoRules(rules.data);
        }
      }).catch(() => {
        // The save succeeded; this optional preview will reload next time settings opens.
      });
    } catch (error) {
      const normalized = normalizeIpcError(error, "settings.project.save", "save_project_preferences");
      pushError(normalized.error, { projectId, isFallback: normalized.isFallback });
    } finally {
      if (mountedRef.current && activeProjectIdRef.current === projectId) setSaving(false);
    }
  };

  const handleSaveRepoTrackerSettings = async (e: React.FormEvent) => {
    e.preventDefault();
    const originProjectId = activeProjectId;
    if (!originProjectId || !isTauri() || trackerSettings?.projectId !== originProjectId) {
      return;
    }
    const saveSeq = ++trackerSaveSeqRef.current;
    setTrackerSavingProjectId(originProjectId);
    try {
      const secretUpdates: Record<string, string | null> = {};
      for (const field of trackerSettings.fields) {
        if (!field.secret) continue;
        const draftVal = trackerSecretsDraft[field.key] ?? "";
        if (draftVal.length > 0) {
          secretUpdates[field.key] = draftVal;
        } else if (trackerSecretsCleared[field.key]) {
          secretUpdates[field.key] = "";
        }
      }

      const trimmedProxyUrl = proxyUrlDraft.trim();
      const proxy = trimmedProxyUrl
        ? {
            url: trimmedProxyUrl,
            username: proxyUserDraft.trim() || null,
          }
        : null;

      let proxyPassword: string | null = null;
      if (proxyPasswordDraft.length > 0) {
        proxyPassword = proxyPasswordDraft;
      } else if (proxyPasswordCleared) {
        proxyPassword = "";
      }

      // Keep ordinary tracker settings saves strictly separate from explicit trust approval.
      // When a first credential is saved, the backend returns `trustRequiresApproval: true,
      // trustApproved: false` so the user reviews the full fingerprint and origins before approving.
      const res = await commands.saveTaskTrackerSettings({
        projectId: originProjectId,
        values: { ...trackerValuesDraft },
        secretUpdates,
        proxy,
        proxyPassword,
      });

      const stillSameProject = activeProjectIdRef.current === originProjectId;

      if (res.status === "ok") {
        // Strictly ignore stale save responses if the user switched to another project while saving.
        if (
          stillSameProject &&
          trackerSaveSeqRef.current === saveSeq &&
          res.data.projectId === originProjectId
        ) {
          setTrackerSettings(res.data);
          hydrateTrackerDrafts(res.data);
          flashSavedToast();
          if (!res.data.trustRequiresApproval || res.data.trustApproved) {
            void refreshTasks(originProjectId, { force: true });
          }
        }
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "settings.tracker.save",
          "save_task_tracker_settings",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
        // Refresh the active project's form from reconciled backend state after a failed save.
        if (stillSameProject) {
          void loadRepoTrackerConfig(originProjectId);
        }
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(
        err,
        "settings.tracker.save",
        "save_task_tracker_settings",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
      if (activeProjectIdRef.current === originProjectId) {
        void loadRepoTrackerConfig(originProjectId);
      }
    } finally {
      setTrackerSavingProjectId((curr) => (curr === originProjectId ? null : curr));
    }
  };

  const handleApproveTrackerTrust = async () => {
    const originProjectId = activeProjectId;
    if (!originProjectId || !isTauri() || trackerSettings?.projectId !== originProjectId) {
      return;
    }
    const expected = buildExpectedTrackerTrust(trackerSettings);
    if (!expected) {
      void loadRepoTrackerConfig(originProjectId);
      return;
    }
    setTrackerApprovingProjectId(originProjectId);
    try {
      const res = await commands.approveTaskTrackerTrust({
        projectId: originProjectId,
        expected,
      });
      if (activeProjectIdRef.current !== originProjectId) return;
      if (res.status === "ok") {
        setTrackerSettings(res.data);
        flashSavedToast();
        void refreshTasks(originProjectId, { force: true });
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "settings.tracker.approve",
          "approve_task_tracker_trust",
        );
        pushError(normalized.error, {
          isFallback: normalized.isFallback,
          projectId: originProjectId,
        });
        // Reload current on-disk fingerprint & origins if approval was rejected (e.g. stale).
        void loadRepoTrackerConfig(originProjectId);
      }
    } catch (err: unknown) {
      if (activeProjectIdRef.current !== originProjectId) return;
      const normalized = normalizeIpcError(
        err,
        "settings.tracker.approve",
        "approve_task_tracker_trust",
      );
      pushError(normalized.error, {
        isFallback: normalized.isFallback,
        projectId: originProjectId,
      });
      void loadRepoTrackerConfig(originProjectId);
    } finally {
      setTrackerApprovingProjectId((curr) => (curr === originProjectId ? null : curr));
    }
  };

  const updateOperationActive = updateChecking || updateInstalling || updateRestarting;

  const handleSelectUpdateChannel = async (channel: UpdateChannel) => {
    if (updateOperationActive) return;
    updaterReqSeqRef.current += 1;
    setUpdateCheckResult(null);
    setUpdateCheck(null);
    setUpdateProgress(null);
    setUpdateInstallResult(null);
    await applySettingUpdate((curr) => ({
      ...curr,
      updateChannel: channel,
    }));
  };

  const handleCheckForUpdates = async () => {
    if (!isTauri() || updateChecking || updateInstalling || updateRestarting) return;
    const targetChannel = settings.updateChannel ?? "stable";
    const seq = ++updaterReqSeqRef.current;
    const storeGen = beginUpdateCheck();
    setUpdateChecking(true);
    setUpdateCheckResult(null);
    setUpdateInstallResult(null);
    setUpdateProgress(null);
    try {
      const res = await commands.checkForUpdates(targetChannel);
      if (!isUpdateCheckCurrent(storeGen)) return;
      if (res.status === "ok") {
        const accepted = commitUpdateCheck(storeGen, res.data);
        if (accepted && mountedRef.current && updaterReqSeqRef.current === seq) {
          setUpdateCheckResult(res.data);
        }
      } else if (mountedRef.current && updaterReqSeqRef.current === seq) {
        const normalized = normalizeIpcError(res.error, "updater.check", "check_for_updates");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      if (!isUpdateCheckCurrent(storeGen)) return;
      if (mountedRef.current && updaterReqSeqRef.current === seq) {
        const normalized = normalizeIpcError(err, "updater.check", "check_for_updates");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } finally {
      if (mountedRef.current && updaterReqSeqRef.current === seq) {
        setUpdateChecking(false);
      }
    }
  };

  const handleInstallUpdate = async () => {
    if (!isTauri() || updateChecking || updateInstalling || updateRestarting) return;
    const targetChannel = updateCheckResult?.channel ?? settings.updateChannel ?? "stable";
    const seq = ++updaterReqSeqRef.current;
    setUpdateInstalling(true);
    setUpdateInstallResult(null);
    try {
      const res = await commands.installUpdate(targetChannel);
      if (updaterReqSeqRef.current !== seq) return;
      if (res.status === "ok") {
        setUpdateInstallResult(res.data);
        setUpdateCheck(null);
      } else {
        const normalized = normalizeIpcError(res.error, "updater.install", "install_update");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      if (updaterReqSeqRef.current !== seq) return;
      const normalized = normalizeIpcError(err, "updater.install", "install_update");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      if (updaterReqSeqRef.current === seq) {
        setUpdateInstalling(false);
      }
    }
  };

  const handleRestartAfterUpdate = async () => {
    if (!isTauri() || updateRestarting) return;
    setUpdateRestarting(true);
    try {
      const res = await commands.restartAfterUpdate();
      if (res.status === "error") {
        const normalized = normalizeIpcError(
          res.error,
          "updater.restart",
          "restart_after_update",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
        setUpdateRestarting(false);
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "updater.restart", "restart_after_update");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      setUpdateRestarting(false);
    }
  };

  const handleGenerateKey = async () => {
    if (!isTauri()) return;
    setSshGenerating(true);
    try {
      const res = await commands.generateSshKey({
        keyName: sshKeyName.trim() || "id_ed25519",
        comment: sshComment.trim() || null,
        overwrite: false,
      });
      if (res.status === "ok") {
        await loadSshKeys();
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "settings.ssh.generate",
          "generate_ssh_key",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.ssh.generate", "generate_ssh_key");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshGenerating(false);
    }
  };

  const handleConfigureSshHost = async (key: SshKeyInfo) => {
    const host = sshHostDraft.trim();
    if (!isTauri() || !host) return;
    setSshHostBusyPath(key.privateKeyPath);
    setSshHostFeedback(null);
    try {
      const res = await commands.setupSshConfigHost({
        host,
        identityFile: key.privateKeyPath,
        user: "git",
        identitiesOnly: true,
      });
      if (res.status === "ok") {
        setSshHostFeedback(formatSshHostStatus(res.data.status, res.data.configPath, t));
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "settings.ssh.config",
          "setup_ssh_config_host",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.ssh.config", "setup_ssh_config_host");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshHostBusyPath(null);
    }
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

  const tabs: Array<{ id: SettingsTabId; label: string }> = [
    { id: "general", label: t.settingsTabGeneral },
    { id: "git-tools", label: t.settingsTabGitTools },
    { id: "updates", label: t.settingsTabUpdates },
  ];

  const layouts: Array<{ id: UiLayout; label: string }> = [
    { id: "classic", label: t.layoutClassic },
    { id: "modern", label: t.layoutModern },
  ];

  const themes: Array<{ id: ThemeMode; label: string }> = [
    { id: "dark", label: t.themeDark },
    { id: "light", label: t.themeLight },
    { id: "system", label: t.themeSystem },
  ];

  const locales: Array<{ id: Locale; label: string }> = [
    { id: "en", label: "English (EN)" },
    { id: "ru", label: "Русский (RU)" },
  ];

  const currentTray = settings.tray ?? {
    minimizeToTray: false,
    startMinimized: false,
    autostart: false,
  };
  const currentChannel: UpdateChannel = settings.updateChannel ?? "stable";
  const scopedTrackerSettings =
    activeProjectId && trackerSettings?.projectId === activeProjectId ? trackerSettings : null;
  const scopedRepoRules =
    activeProjectId && repoRules?.projectId === activeProjectId ? repoRules : null;
  const trackerSaving = Boolean(activeProjectId && trackerSavingProjectId === activeProjectId);
  const trackerApproving = Boolean(activeProjectId && trackerApprovingProjectId === activeProjectId);

  return (
    <div data-testid={projectScope ? "project-settings-view" : "settings-view"} className="max-w-3xl space-y-5">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">
            {projectScope ? t.navProjectSettings : t.settingsTitle}
          </h2>
          {(projectScope ? activeProject?.name : t.settingsDescription) && (
            <p className="text-sm text-[var(--gq-text-muted)] mt-0.5">
              {projectScope ? activeProject?.name : t.settingsDescription}
            </p>
          )}
        </div>
        {savedToastVisible && (
          <span
            role="status"
            data-testid="settings-saved-toast"
            className="rounded-full bg-[var(--gq-success-soft)] px-3 py-1 text-xs font-semibold text-[var(--gq-success)]"
          >
            {t.settingsSavedToast}
          </span>
        )}
      </div>

      {!projectScope && (
        <div
          role="tablist"
          aria-label={t.settingsTitle}
          className="flex flex-wrap items-center gap-1.5 border-b border-[var(--gq-border)] pb-2"
        >
          {tabs.map((tab) => {
            const selected = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                id={`settings-tab-${tab.id}`}
                aria-selected={selected}
                aria-controls={`settings-panel-${tab.id}`}
                data-testid={`settings-tab-${tab.id}`}
                onClick={() => {
                  setActiveTab(tab.id);
                  if (settingsSection) {
                    setSettingsSection(null);
                  }
                }}
                className={
                  selected
                    ? "rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                    : "rounded-lg border border-transparent hover:bg-[var(--gq-surface-elevated)] px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] cursor-pointer"
                }
              >
                {tab.label}
              </button>
            );
          })}
        </div>
      )}

      {/* TAB 1: GENERAL */}
      {activeTab === "general" && (
        <div
          role="tabpanel"
          id="settings-panel-general"
          aria-labelledby="settings-tab-general"
          data-testid="settings-panel-general"
          className="space-y-5"
        >
          {/* Workspace Layout Switcher */}
          <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4">
            <div>
              <h3 className="text-sm font-semibold">{t.settingsWorkspaceSection}</h3>
              <p className="text-xs text-[var(--gq-text-muted)] mt-1">
                {t.settingsLayoutDescription}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-3">
              <div role="group" aria-label={t.layoutLabel} className="inline-flex gap-2">
                {layouts.map((item) => {
                  const active = layout === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => void setLayout(item.id)}
                      className={
                        active
                          ? "rounded-lg bg-[var(--gq-accent)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                          : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                      }
                    >
                      {item.label}
                    </button>
                  );
                })}
              </div>
              <button
                type="button"
                onClick={() => void setLayout(null)}
                className="rounded-lg border border-[var(--gq-border)] px-3 py-2 text-xs text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-subtle)] cursor-pointer"
              >
                {t.settingsOpenPickerAgain}
              </button>
            </div>
          </section>

          {/* Theme & Language */}
          <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5">
            <h3 className="text-sm font-semibold">{t.settingsAppearanceSection}</h3>

            <div className="space-y-2">
              <p className="text-xs font-medium">{t.themeLabel}</p>
              <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsThemeDescription}</p>
              <div role="group" aria-label={t.themeLabel} className="inline-flex gap-2">
                {themes.map((item) => {
                  const active = themeMode === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => void setThemeMode(item.id)}
                      className={
                        active
                          ? "rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                          : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                      }
                    >
                      {item.label}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="space-y-2">
              <p className="text-xs font-medium">{t.languageLabel}</p>
              <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsLanguageDescription}</p>
              <div role="group" aria-label={t.languageLabel} className="inline-flex gap-2">
                {locales.map((item) => {
                  const active = locale === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => void setLocale(item.id)}
                      className={
                        active
                          ? "rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                          : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                      }
                    >
                      {item.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </section>

          {/* Polling & Automation */}
          <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4">
            <h3 className="text-sm font-semibold">{t.settingsAutomationSection}</h3>

            {/* Poll interval */}
            <div className="space-y-1.5">
              <div className="flex items-center gap-2">
                <label htmlFor="settings-poll-interval" className="text-xs font-medium">
                  {t.settingsPollIntervalLabel}
                </label>
                {(settings.remotePollIntervalSecs ?? 60) === 0 && (
                  <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]">
                    {t.settingsPollDisabledBadge}
                  </span>
                )}
              </div>
              <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsPollIntervalHint}</p>
              <div className="flex flex-wrap items-center gap-2">
                <input
                  id="settings-poll-interval"
                  data-testid="settings-poll-interval-input"
                  type="number"
                  min={0}
                  max={86400}
                  value={pollIntervalDraft}
                  onChange={(e) => setPollIntervalDraft(e.target.value)}
                  className="w-32 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs font-mono"
                />
                <button
                  type="button"
                  data-testid="settings-poll-interval-save"
                  disabled={saving}
                  onClick={() => void handleSavePollInterval()}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {t.settingsSaveButton}
                </button>
              </div>
            </div>

            {/* Auto-regen .sln & Auto-prefix */}
            <div className="space-y-3 pt-2 border-t border-[var(--gq-border)]">
              <label className="flex items-start gap-2.5 text-xs cursor-pointer">
                <input
                  type="checkbox"
                  data-testid="settings-auto-regen-sln"
                  checked={settings.autoRegenSln ?? true}
                  onChange={(e) => {
                    const checked = e.target.checked;
                    void applySettingUpdate((curr) => ({
                      ...curr,
                      autoRegenSln: checked,
                    }));
                  }}
                  className="mt-0.5"
                />
                <span>
                  <span className="block font-medium">{t.settingsAutoRegenSlnLabel}</span>
                  <span className="block text-[var(--gq-text-muted)]">
                    {t.settingsAutoRegenSlnHint}
                  </span>
                </span>
              </label>

            </div>

            {/* Git LFS Locks Automation */}
            <div className="space-y-3 pt-3 border-t border-[var(--gq-border)]">
              <h4 className="text-xs font-semibold text-[var(--gq-text-muted)]">
                {t.settingsLfsSection}
              </h4>
              <label className="flex items-start gap-2.5 text-xs cursor-pointer">
                <input
                  type="checkbox"
                  data-testid="settings-lfs-unlock-commit"
                  checked={settings.lfsAutoUnlockOnCommit ?? false}
                  onChange={(e) => {
                    const checked = e.target.checked;
                    void applySettingUpdate((curr) => ({
                      ...curr,
                      lfsAutoUnlockOnCommit: checked,
                    }));
                  }}
                  className="mt-0.5"
                />
                <span>
                  <span className="block font-medium">{t.settingsLfsUnlockCommitLabel}</span>
                  <span className="block text-[var(--gq-text-muted)]">
                    {t.settingsLfsUnlockCommitHint}
                  </span>
                </span>
              </label>

              <label className="flex items-start gap-2.5 text-xs cursor-pointer">
                <input
                  type="checkbox"
                  data-testid="settings-lfs-unlock-revert"
                  checked={settings.lfsAutoUnlockOnRevert ?? false}
                  onChange={(e) => {
                    const checked = e.target.checked;
                    void applySettingUpdate((curr) => ({
                      ...curr,
                      lfsAutoUnlockOnRevert: checked,
                    }));
                  }}
                  className="mt-0.5"
                />
                <span>
                  <span className="block font-medium">{t.settingsLfsUnlockRevertLabel}</span>
                  <span className="block text-[var(--gq-text-muted)]">
                    {t.settingsLfsUnlockRevertHint}
                  </span>
                </span>
              </label>
            </div>
          </section>

          {/* System Tray & Autostart */}
          <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-3">
            <h3 className="text-sm font-semibold">{t.settingsTraySection}</h3>

            <label className="flex items-start gap-2.5 text-xs cursor-pointer">
              <input
                type="checkbox"
                data-testid="settings-tray-minimize"
                checked={currentTray.minimizeToTray}
                onChange={(e) => {
                  const checked = e.target.checked;
                  void applySettingUpdate((curr) => ({
                    ...curr,
                    tray: {
                      minimizeToTray: checked,
                      startMinimized: curr.tray?.startMinimized ?? false,
                      autostart: curr.tray?.autostart ?? false,
                    },
                  }));
                }}
                className="mt-0.5"
              />
              <span>
                <span className="block font-medium">{t.settingsMinimizeToTrayLabel}</span>
                <span className="block text-[var(--gq-text-muted)]">
                  {t.settingsMinimizeToTrayHint}
                </span>
              </span>
            </label>

            <label className="flex items-start gap-2.5 text-xs cursor-pointer">
              <input
                type="checkbox"
                data-testid="settings-tray-start-minimized"
                checked={currentTray.startMinimized}
                onChange={(e) => {
                  const checked = e.target.checked;
                  void applySettingUpdate((curr) => ({
                    ...curr,
                    tray: {
                      minimizeToTray: curr.tray?.minimizeToTray ?? false,
                      startMinimized: checked,
                      autostart: curr.tray?.autostart ?? false,
                    },
                  }));
                }}
                className="mt-0.5"
              />
              <span>
                <span className="block font-medium">{t.settingsStartMinimizedLabel}</span>
                <span className="block text-[var(--gq-text-muted)]">
                  {t.settingsStartMinimizedHint}
                </span>
              </span>
            </label>

            <label className="flex items-start gap-2.5 text-xs cursor-pointer">
              <input
                type="checkbox"
                data-testid="settings-tray-autostart"
                checked={osAutostartEnabled ?? currentTray.autostart}
                onChange={(e) => {
                  const checked = e.target.checked;
                  void (async () => {
                    setSaving(true);
                    try {
                      const ok = await updateSettings((curr) => ({
                        ...curr,
                        tray: {
                          minimizeToTray: curr.tray?.minimizeToTray ?? false,
                          startMinimized: curr.tray?.startMinimized ?? false,
                          autostart: checked,
                        },
                      }));
                      if (ok) {
                        if (osAutostartEnabled !== null) {
                          setOsAutostartEnabled(checked);
                        }
                        flashSavedToast();
                      }
                    } finally {
                      setSaving(false);
                    }
                  })();
                }}
                className="mt-0.5"
              />
              <span>
                <span className="flex flex-wrap items-center gap-2 font-medium">
                  <span>{t.settingsAutostartLabel}</span>
                  {autostartSyncing ? (
                    <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]">
                      {t.settingsAutostartSyncing}
                    </span>
                  ) : (
                    osAutostartEnabled !== null && (
                      <span
                        data-testid="settings-autostart-os-badge"
                        className={
                          osAutostartEnabled
                            ? "rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]"
                            : "rounded-full bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--gq-text-muted)]"
                        }
                      >
                        {osAutostartEnabled
                          ? t.settingsAutostartEnabledBadge
                          : t.settingsAutostartDisabledBadge}
                      </span>
                    )
                  )}
                </span>
                <span className="block text-[var(--gq-text-muted)]">
                  {t.settingsAutostartHint}
                </span>
              </span>
            </label>
          </section>

          {/* Registered Projects */}
          <section
            data-testid="settings-projects-section"
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-4 space-y-3"
          >
            <div>
              <h3 className="text-sm font-semibold">{t.settingsProjectsSection}</h3>
              <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">
                {t.settingsProjectsDescription}
              </p>
            </div>
            {projects.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-subtle)]">{t.settingsProjectsEmpty}</p>
            ) : (
              <ul className="divide-y divide-[var(--gq-border)] rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)]">
                {projects.map((proj) => (
                  <li
                    key={proj.id}
                    className="flex items-center justify-between gap-3 px-3 py-2 text-xs"
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="font-semibold text-[var(--gq-text)] truncate">
                          {proj.name}
                        </span>
                        <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--gq-text-subtle)]">
                          {proj.adapterId}
                        </span>
                      </div>
                      <p className="font-mono text-[11px] text-[var(--gq-text-subtle)] truncate">
                        {proj.path}
                      </p>
                    </div>
                    <button
                      type="button"
                      data-testid={`settings-remove-project-${proj.id}`}
                      disabled={removingProjectId === proj.id}
                      onClick={() => setProjectToRemove(proj)}
                      className="shrink-0 rounded-md border border-rose-500/40 bg-[var(--gq-danger-soft)] hover:bg-rose-500/20 disabled:opacity-50 px-2.5 py-1 text-[11px] font-medium text-[var(--gq-danger)] cursor-pointer"
                    >
                      {t.settingsProjectsRemoveBtn}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* AI / MCP Server Integration Confirmation Policy */}
          <section
            data-testid="settings-mcp-section"
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4"
          >
            <div>
              <h2 className="text-sm font-semibold">{t.settingsMcpTitle}</h2>
              <p className="text-xs text-[var(--gq-text-muted)] mt-0.5">
                {t.settingsMcpDescription}
              </p>
            </div>

            <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
              <label className="block space-y-1">
                <span className="font-medium text-[var(--gq-text)]">
                  {t.settingsMcpTransitionPolicyLabel}
                </span>
                <select
                  data-testid="settings-mcp-transition-policy"
                  value={settings.mcp?.taskTransitionPolicy ?? "always_confirm"}
                  onChange={(e) => {
                    const nextPolicy = e.target.value as McpTaskActionPolicy;
                    void applySettingUpdate((curr) => ({
                      ...curr,
                      mcp: {
                        taskTransitionPolicy: nextPolicy,
                        taskCommentPolicy: curr.mcp?.taskCommentPolicy ?? "always_confirm",
                      },
                    }));
                  }}
                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
                >
                  <option value="always_confirm">{t.settingsMcpPolicyConfirm}</option>
                  <option value="auto_approve">{t.settingsMcpPolicyAuto}</option>
                </select>
              </label>

              <label className="block space-y-1">
                <span className="font-medium text-[var(--gq-text)]">
                  {t.settingsMcpCommentPolicyLabel}
                </span>
                <select
                  data-testid="settings-mcp-comment-policy"
                  value={settings.mcp?.taskCommentPolicy ?? "always_confirm"}
                  onChange={(e) => {
                    const nextPolicy = e.target.value as McpTaskActionPolicy;
                    void applySettingUpdate((curr) => ({
                      ...curr,
                      mcp: {
                        taskTransitionPolicy: curr.mcp?.taskTransitionPolicy ?? "always_confirm",
                        taskCommentPolicy: nextPolicy,
                      },
                    }));
                  }}
                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs text-[var(--gq-text)]"
                >
                  <option value="always_confirm">{t.settingsMcpPolicyConfirm}</option>
                  <option value="auto_approve">{t.settingsMcpPolicyAuto}</option>
                </select>
              </label>
            </div>
          </section>
        </div>
      )}

      {/* TAB 2: GIT & DIFF TOOLS */}
      {activeTab === "git-tools" && (
        <div
          role="tabpanel"
          id="settings-panel-git-tools"
          aria-labelledby="settings-tab-git-tools"
          data-testid="settings-panel-git-tools"
          className="space-y-5"
        >
          <form
            onSubmit={(e) => void handleSaveGitAndTools(e)}
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5"
          >
            {/* Git Path Override */}
            <div className="space-y-2">
              <h3 className="text-sm font-semibold">{t.settingsGitSection}</h3>
              <label htmlFor="settings-git-path" className="block text-xs font-medium">
                {t.settingsGitPathLabel}
              </label>
              <input
                id="settings-git-path"
                data-testid="settings-git-path-input"
                type="text"
                value={gitPathDraft}
                onChange={(e) => setGitPathDraft(e.target.value)}
                placeholder={t.settingsGitPathPlaceholder}
                className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
              />
              <p className="text-[11px] text-[var(--gq-text-subtle)]">{t.settingsGitPathHint}</p>
            </div>

            {/* External Diff / Merge / Text Tools */}
            <div className="space-y-3 pt-4 border-t border-[var(--gq-border)]">
              <h3 className="text-sm font-semibold">{t.settingsExternalToolsSection}</h3>

              <div className="space-y-1.5">
                <label htmlFor="settings-diff-tool" className="block text-xs font-medium">
                  {t.settingsDiffToolLabel}
                </label>
                <input
                  id="settings-diff-tool"
                  data-testid="settings-diff-tool-input"
                  type="text"
                  value={diffToolDraft}
                  onChange={(e) => setDiffToolDraft(e.target.value)}
                  placeholder={t.settingsDiffToolPlaceholder}
                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                />
              </div>

              <div className="space-y-1.5">
                <label htmlFor="settings-merge-tool" className="block text-xs font-medium">
                  {t.settingsMergeToolLabel}
                </label>
                <input
                  id="settings-merge-tool"
                  data-testid="settings-merge-tool-input"
                  type="text"
                  value={mergeToolDraft}
                  onChange={(e) => setMergeToolDraft(e.target.value)}
                  placeholder={t.settingsMergeToolPlaceholder}
                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                />
              </div>

              <div className="space-y-1.5">
                <label htmlFor="settings-text-editor" className="block text-xs font-medium">
                  {t.settingsTextEditorLabel}
                </label>
                <input
                  id="settings-text-editor"
                  data-testid="settings-text-editor-input"
                  type="text"
                  value={textEditorDraft}
                  onChange={(e) => setTextEditorDraft(e.target.value)}
                  placeholder={t.settingsTextEditorPlaceholder}
                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                />
              </div>

              <p className="text-[11px] text-[var(--gq-text-subtle)]">
                {t.settingsExternalToolsHint}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2 pt-2 border-t border-[var(--gq-border)]">
              <button
                type="submit"
                data-testid="settings-git-tools-save"
                disabled={saving}
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
              >
                {saving ? t.settingsSavingButton : t.settingsSaveButton}
              </button>
              <button
                type="button"
                data-testid="settings-git-tools-clear"
                disabled={saving}
                onClick={() => void handleClearGitAndTools()}
                className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-3.5 py-1.5 text-xs cursor-pointer"
              >
                {t.settingsClearButton}
              </button>
            </div>
          </form>

          {/* SSH Key Manager */}
          <section
            data-testid="settings-ssh-key-manager"
            data-focused={settingsSection === "ssh" ? "true" : "false"}
            className={`rounded-xl border bg-[var(--gq-surface)] p-5 space-y-4 ${
              settingsSection === "ssh"
                ? "border-[var(--gq-accent)] ring-1 ring-[var(--gq-accent)]/40"
                : "border-[var(--gq-border)]"
            }`}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 className="text-sm font-semibold">{t.settingsSshSection}</h3>
                <p className="text-xs text-[var(--gq-text-muted)] mt-1">
                  {t.settingsSshDescription}
                </p>
              </div>
              <button
                type="button"
                disabled={sshLoading}
                onClick={() => void loadSshKeys()}
                className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
              >
                {t.sshRefreshKeys}
              </button>
            </div>

            {/* Optional host input for quick ~/.ssh/config entry */}
            <div className="flex flex-wrap items-end gap-2 text-xs">
              <label className="space-y-1 flex-1 min-w-48">
                <span className="block text-[var(--gq-text-subtle)]">
                  {t.settingsSshConfigureHostLabel}
                </span>
                <input
                  type="text"
                  data-testid="settings-ssh-host-input"
                  value={sshHostDraft}
                  onChange={(e) => setSshHostDraft(e.target.value)}
                  placeholder={t.settingsSshConfigureHostPlaceholder}
                  className="w-full rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
                />
              </label>
            </div>

            {sshHostFeedback && (
              <p role="status" className="text-xs text-[var(--gq-success)]">
                {sshHostFeedback}
              </p>
            )}

            {sshLoading ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.sshKeysLoading}</p>
            ) : sshKeys.length === 0 ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.sshKeysEmpty}</p>
            ) : (
              <ul className="space-y-2 text-xs">
                {sshKeys.map((key) => (
                  <li
                    key={key.privateKeyPath}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2"
                  >
                    <div className="min-w-0">
                      <p className="font-mono font-medium">
                        {key.name}{" "}
                        <span className="text-[var(--gq-text-subtle)]">({key.keyType})</span>
                      </p>
                      <p className="text-[11px] font-mono text-[var(--gq-text-subtle)] truncate">
                        {key.privateKeyPath}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {sshHostDraft.trim() && (
                        <button
                          type="button"
                          disabled={sshHostBusyPath === key.privateKeyPath}
                          onClick={() => void handleConfigureSshHost(key)}
                          className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] disabled:opacity-50 px-2.5 py-1 text-xs cursor-pointer"
                        >
                          {t.settingsSshConfigureHostAction}
                        </button>
                      )}
                      {key.publicKeyText && (
                        <button
                          type="button"
                          onClick={() => void handleCopyPublicKey(key)}
                          className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                        >
                          {copiedKeyName === key.name ? t.copied : t.sshCopyPublicKey}
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
            )}

            <div className="flex flex-wrap items-end gap-2 pt-2 border-t border-[var(--gq-border)]">
              <label className="space-y-1 text-xs">
                <span className="block text-[var(--gq-text-subtle)]">{t.sshKeyNameLabel}</span>
                <input
                  type="text"
                  value={sshKeyName}
                  onChange={(e) => setSshKeyName(e.target.value)}
                  className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
                />
              </label>
              <label className="space-y-1 text-xs flex-1 min-w-40">
                <span className="block text-[var(--gq-text-subtle)]">{t.sshCommentLabel}</span>
                <input
                  type="text"
                  value={sshComment}
                  onChange={(e) => setSshComment(e.target.value)}
                  placeholder={t.dashboardEmailPlaceholder}
                  className="w-full rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
                />
              </label>
              <button
                type="button"
                disabled={sshGenerating}
                onClick={() => void handleGenerateKey()}
                className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-white dark:text-slate-950 cursor-pointer"
              >
                {sshGenerating ? t.sshGeneratingKey : t.sshGenerateKey}
              </button>
            </div>
          </section>
        </div>
      )}

      {projectScope && (
        <div data-testid="settings-panel-task-tracker" className="space-y-5">
          <form
            onSubmit={(e) => void handleSaveProjectPreferences(e)}
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4"
          >
            <h3 className="text-sm font-semibold">{t.settingsTrackerSection}</h3>

            <div className="space-y-1.5">
              <label htmlFor="settings-branch-handle" className="block text-xs font-medium">
                {t.settingsBranchHandleLabel}
              </label>
              <div className="flex flex-wrap items-center gap-2">
                <input
                  id="settings-branch-handle"
                  data-testid="settings-branch-handle-input"
                  type="text"
                  value={branchHandleDraft}
                  disabled={!projectPreferences || saving}
                  onChange={(e) => setBranchHandleDraft(e.target.value)}
                  placeholder={t.settingsBranchHandlePlaceholder}
                  className="flex-1 min-w-56 rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                />
              </div>
              <p className="text-[11px] text-[var(--gq-text-subtle)]">
                {t.settingsBranchHandleHint}
              </p>
            </div>

            <label className="flex items-start gap-2.5 text-xs pt-2 border-t border-[var(--gq-border)] cursor-pointer">
              <input
                type="checkbox"
                data-testid="settings-tracker-auto-prefix"
                checked={autoPrefixDraft}
                disabled={!projectPreferences || saving}
                onChange={(e) => setAutoPrefixDraft(e.target.checked)}
                className="mt-0.5"
              />
              <span>
                <span className="block font-medium">{t.settingsAutoPrefixLabel}</span>
                <span className="block text-[var(--gq-text-muted)]">
                  {t.settingsAutoPrefixHint}
                </span>
              </span>
            </label>
            <button
              type="submit"
              data-testid="settings-tracker-save"
              disabled={!projectPreferences || saving}
              className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
            >
              {saving ? t.settingsSavingButton : t.settingsSaveButton}
            </button>
          </form>

          {/* Active Repository Task Tracker Provider & User Settings */}
          <section
            data-testid="settings-tracker-repo-card"
            className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-semibold">{t.settingsTrackerRepoSection}</h3>
              <div className="flex flex-wrap items-center gap-2">
                {scopedTrackerSettings?.provider.helpUrl &&
                  /^https?:\/\//i.test(scopedTrackerSettings.provider.helpUrl) && (
                    <button
                      type="button"
                      data-testid="settings-tracker-help-btn"
                      onClick={() =>
                        window.open(
                          scopedTrackerSettings.provider.helpUrl!,
                          "_blank",
                          "noopener,noreferrer",
                        )
                      }
                      className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-0.5 text-[11px] text-[var(--gq-accent-text)] cursor-pointer"
                    >
                      {t.settingsTrackerHelpLink}
                    </button>
                  )}
                {activeProject && (
                  <span className="rounded bg-[var(--gq-surface-elevated)] px-2 py-0.5 text-[11px] font-mono text-[var(--gq-text-muted)]">
                    {activeProject.name}
                  </span>
                )}
              </div>
            </div>

            {!activeProjectId ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsTrackerNoProject}</p>
            ) : trackerLoading ? (
              <p className="text-xs text-[var(--gq-text-muted)]">{t.loadingMetadata}</p>
            ) : (
              <div className="space-y-4">
                {/* Summary Metadata */}
                <dl className="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs">
                  {scopedTrackerSettings && (
                    <div>
                      <dt className="text-[var(--gq-text-subtle)]">
                        {t.settingsTrackerProviderTypeLabel}
                      </dt>
                      <dd
                        data-testid="settings-tracker-provider-type"
                        className="mt-0.5 font-mono font-semibold"
                      >
                        {scopedTrackerSettings.provider.providerType ?? t.dashboardNotConfigured}
                      </dd>
                    </div>
                  )}
                  {(scopedTrackerSettings || scopedRepoRules) && (
                    <div>
                      <dt className="text-[var(--gq-text-subtle)]">
                        {t.settingsTrackerConfigSourceLabel}
                      </dt>
                      <dd className="mt-0.5 font-mono">
                        {formatRepoConfigSource(
                          scopedTrackerSettings?.configSource ?? scopedRepoRules!.configSource,
                          t,
                        )}
                      </dd>
                    </div>
                  )}
                  {scopedRepoRules && (
                    <div>
                      <dt className="text-[var(--gq-text-subtle)]">
                        {t.settingsTrackerResolvedHandleLabel}
                      </dt>
                      <dd className="mt-0.5 font-mono">
                        {scopedRepoRules.resolvedUserHandle} ({scopedRepoRules.availableTemplates.length}{" "}
                        {t.settingsTrackerTemplatesCountLabel.toLowerCase()})
                      </dd>
                    </div>
                  )}
                </dl>

                {/* Read-only provider config entries from gitquay.json / dgs.json */}
                {scopedTrackerSettings &&
                  Object.keys(scopedTrackerSettings.provider.configSummary ?? {}).length > 0 && (
                    <dl
                      data-testid="settings-tracker-provider-config"
                      className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-3 grid grid-cols-1 sm:grid-cols-2 gap-2 text-xs"
                    >
                      {Object.entries(scopedTrackerSettings.provider.configSummary ?? {}).map(([k, v]) => (
                        <div key={k} className="min-w-0">
                          <dt className="text-[11px] font-mono text-[var(--gq-text-subtle)]">
                            {k}
                          </dt>
                          <dd className="font-mono break-all">{v}</dd>
                        </div>
                      ))}
                    </dl>
                  )}

                {/* Provider & Destination Trust Approval Banner */}
                {scopedTrackerSettings &&
                  scopedTrackerSettings.isConfigured &&
                  scopedTrackerSettings.trustRequiresApproval &&
                  !scopedTrackerSettings.trustApproved && (() => {
                    const displayOrigins = getDisplayedApprovedOrigins(scopedTrackerSettings);
                    const hasReviewedFingerprint = Boolean(
                      buildExpectedTrackerTrust(scopedTrackerSettings),
                    );
                    return (
                      <div
                        data-testid="settings-tracker-trust-banner"
                        className="rounded-lg border border-amber-500/40 bg-[var(--gq-warning-soft)] p-3.5 space-y-2.5 text-xs"
                      >
                        <p className="font-semibold text-[var(--gq-warning)]">
                          {t.settingsTrackerTrustRequiredTitle}
                        </p>
                        {scopedTrackerSettings.trustReason && (
                          <p className="text-[var(--gq-text)]">
                            {scopedTrackerSettings.trustReason}
                          </p>
                        )}
                        <dl className="space-y-1.5 text-[11px] font-mono text-[var(--gq-text-muted)]">
                          {scopedTrackerSettings.resolvedScriptSource && (
                            <div className="flex flex-wrap gap-1.5">
                              <dt className="font-semibold text-[var(--gq-text-subtle)]">
                                {t.settingsTrackerTrustSourceLabel}:
                              </dt>
                              <dd data-testid="settings-tracker-trust-source">
                                {scopedTrackerSettings.resolvedScriptSource}
                              </dd>
                            </div>
                          )}
                          {scopedTrackerSettings.resolvedScriptSha256 && (
                            <div className="flex flex-wrap gap-1.5">
                              <dt className="font-semibold text-[var(--gq-text-subtle)]">
                                {t.settingsTrackerTrustShaLabel}:
                              </dt>
                              <dd
                                data-testid="settings-tracker-trust-sha"
                                className="break-all"
                              >
                                {scopedTrackerSettings.resolvedScriptSha256}
                              </dd>
                            </div>
                          )}
                          <div>
                            <dt className="font-semibold text-[var(--gq-text-subtle)]">
                              {t.settingsTrackerTrustOriginsLabel}:
                            </dt>
                            {displayOrigins.length > 0 ? (
                              <dd>
                                <ul
                                  data-testid="settings-tracker-trust-origins"
                                  className="mt-1 list-disc list-inside space-y-0.5"
                                >
                                  {displayOrigins.map((origin) => (
                                    <li key={origin} className="break-all">
                                      {origin}
                                    </li>
                                  ))}
                                </ul>
                              </dd>
                            ) : (
                              <dd
                                data-testid="settings-tracker-trust-no-origins"
                                className="mt-0.5 font-sans text-rose-600 dark:text-rose-300"
                              >
                                {t.settingsTrackerTrustNoOrigins}
                              </dd>
                            )}
                          </div>
                        </dl>
                        <button
                          type="button"
                          data-testid="settings-tracker-approve-btn"
                          disabled={trackerApproving || !hasReviewedFingerprint}
                          onClick={() => void handleApproveTrackerTrust()}
                          className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3.5 py-1.5 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                        >
                          {trackerApproving
                            ? t.settingsTrackerTrustApproving
                            : t.settingsTrackerTrustApproveBtn}
                        </button>
                      </div>
                    );
                  })()}

                {/* Already-approved Trust Audit Summary */}
                {scopedTrackerSettings &&
                  scopedTrackerSettings.isConfigured &&
                  scopedTrackerSettings.trustRequiresApproval &&
                  scopedTrackerSettings.trustApproved && (() => {
                    const displayOrigins = getDisplayedApprovedOrigins(scopedTrackerSettings);
                    return (
                      <div
                        data-testid="settings-tracker-trust-approved"
                        className="rounded-lg border border-emerald-500/30 bg-[var(--gq-success-soft)] px-3 py-2 text-[11px] space-y-1"
                      >
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-semibold text-[var(--gq-success)]">
                            {t.settingsTrackerTrustApprovedBadge}
                          </span>
                          {scopedTrackerSettings.resolvedScriptSource && (
                            <span className="font-mono text-[var(--gq-text-muted)]">
                              {scopedTrackerSettings.resolvedScriptSource}
                            </span>
                          )}
                          {scopedTrackerSettings.resolvedScriptSha256 && (
                            <span
                              data-testid="settings-tracker-approved-sha"
                              className="font-mono text-[var(--gq-text-subtle)] break-all"
                            >
                              {scopedTrackerSettings.resolvedScriptSha256.slice(0, 16)}…
                            </span>
                          )}
                        </div>
                        {displayOrigins.length > 0 && (
                          <div
                            data-testid="settings-tracker-approved-origins"
                            className="font-mono text-[var(--gq-text-muted)] break-all"
                          >
                            {t.settingsTrackerTrustOriginsLabel}: {displayOrigins.join(", ")}
                          </div>
                        )}
                      </div>
                    );
                  })()}

                {/* Editable per-repo user settings & OS Keyring secrets */}
                {scopedTrackerSettings && scopedTrackerSettings.isConfigured ? (
                  <form
                    onSubmit={(e) => void handleSaveRepoTrackerSettings(e)}
                    data-testid="settings-tracker-repo-form"
                    className="space-y-4 pt-3 border-t border-[var(--gq-border)]"
                  >
                    {scopedTrackerSettings.fields.length > 0 && (
                      <div className="space-y-3">
                        <h4 className="text-xs font-semibold">
                          {t.settingsTrackerUserFieldsTitle}
                        </h4>
                        {scopedTrackerSettings.fields.map((field) => {
                          if (field.secret) {
                            const hasStored =
                              field.hasSecret && !trackerSecretsCleared[field.key];
                            return (
                              <div key={field.key} className="space-y-1.5 text-xs">
                                <div className="flex flex-wrap items-center justify-between gap-2">
                                  <label
                                    htmlFor={`tracker-field-${field.key}`}
                                    className="font-medium flex items-center gap-1.5"
                                  >
                                    <span>
                                      {field.label}
                                      {field.required ? " *" : ""}
                                    </span>
                                    <span className="rounded bg-[var(--gq-surface-subtle)] px-1.5 py-0.5 text-[10px] font-mono text-[var(--gq-text-muted)]">
                                      {t.settingsTrackerSecretBadge}
                                    </span>
                                    {hasStored && (
                                      <span
                                        data-testid={`tracker-secret-stored-${field.key}`}
                                        className="rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]"
                                      >
                                        {t.settingsTrackerSecretStoredBadge}
                                      </span>
                                    )}
                                  </label>
                                  {hasStored && (
                                    <button
                                      type="button"
                                      data-testid={`tracker-clear-secret-${field.key}`}
                                      onClick={() => {
                                        setTrackerSecretsCleared((prev) => ({
                                          ...prev,
                                          [field.key]: true,
                                        }));
                                        setTrackerSecretsDraft((prev) => ({
                                          ...prev,
                                          [field.key]: "",
                                        }));
                                      }}
                                      className="text-[11px] text-rose-600 dark:text-rose-300 underline cursor-pointer"
                                    >
                                      {t.settingsTrackerClearSecretButton}
                                    </button>
                                  )}
                                </div>
                                <input
                                  id={`tracker-field-${field.key}`}
                                  data-testid={`tracker-field-${field.key}`}
                                  type="password"
                                  autoComplete="off"
                                  value={trackerSecretsDraft[field.key] ?? ""}
                                  onChange={(e) => {
                                    const val = e.target.value;
                                    setTrackerSecretsDraft((prev) => ({
                                      ...prev,
                                      [field.key]: val,
                                    }));
                                    if (val.length > 0 && trackerSecretsCleared[field.key]) {
                                      setTrackerSecretsCleared((prev) => ({
                                        ...prev,
                                        [field.key]: false,
                                      }));
                                    }
                                  }}
                                  placeholder={
                                    hasStored
                                      ? t.settingsTrackerSecretKeepPlaceholder
                                      : t.settingsTrackerSecretPlaceholder
                                  }
                                  className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                                />
                              </div>
                            );
                          }

                          return (
                            <div key={field.key} className="space-y-1.5 text-xs">
                              <label
                                htmlFor={`tracker-field-${field.key}`}
                                className="block font-medium"
                              >
                                {field.label}
                                {field.required ? " *" : ""}
                              </label>
                              <input
                                id={`tracker-field-${field.key}`}
                                data-testid={`tracker-field-${field.key}`}
                                type="text"
                                value={trackerValuesDraft[field.key] ?? ""}
                                onChange={(e) =>
                                  setTrackerValuesDraft((prev) => ({
                                    ...prev,
                                    [field.key]: e.target.value,
                                  }))
                                }
                                placeholder={field.defaultValue ?? ""}
                                className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-xs font-mono"
                              />
                            </div>
                          );
                        })}
                      </div>
                    )}

                    {/* Per-repo Proxy Settings */}
                    <div className="space-y-3 pt-3 border-t border-[var(--gq-border)]">
                      <h4 className="text-xs font-semibold">{t.settingsTrackerProxySection}</h4>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
                        <label className="space-y-1">
                          <span className="block text-[var(--gq-text-subtle)]">
                            {t.settingsTrackerProxyUrlLabel}
                          </span>
                          <input
                            type="text"
                            data-testid="tracker-proxy-url-input"
                            value={proxyUrlDraft}
                            onChange={(e) => setProxyUrlDraft(e.target.value)}
                            placeholder={t.settingsTrackerProxyUrlPlaceholder}
                            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs font-mono"
                          />
                        </label>
                        <label className="space-y-1">
                          <span className="block text-[var(--gq-text-subtle)]">
                            {t.settingsTrackerProxyUserLabel}
                          </span>
                          <input
                            type="text"
                            data-testid="tracker-proxy-user-input"
                            value={proxyUserDraft}
                            onChange={(e) => setProxyUserDraft(e.target.value)}
                            className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs font-mono"
                          />
                        </label>
                      </div>
                      <div className="space-y-1 text-xs">
                        <div className="flex items-center justify-between gap-2">
                          <label
                            htmlFor="tracker-proxy-password-input"
                            className="text-[var(--gq-text-subtle)] flex items-center gap-1.5"
                          >
                            <span>{t.settingsTrackerProxyPasswordLabel}</span>
                            {scopedTrackerSettings.hasProxyPassword && !proxyPasswordCleared && (
                              <span className="rounded-full bg-[var(--gq-success-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]">
                                {t.settingsTrackerSecretStoredBadge}
                              </span>
                            )}
                          </label>
                          {scopedTrackerSettings.hasProxyPassword && !proxyPasswordCleared && (
                            <button
                              type="button"
                              onClick={() => {
                                setProxyPasswordCleared(true);
                                setProxyPasswordDraft("");
                              }}
                              className="text-[11px] text-rose-600 dark:text-rose-300 underline cursor-pointer"
                            >
                              {t.settingsTrackerClearSecretButton}
                            </button>
                          )}
                        </div>
                        <input
                          id="tracker-proxy-password-input"
                          data-testid="tracker-proxy-password-input"
                          type="password"
                          autoComplete="off"
                          value={proxyPasswordDraft}
                          onChange={(e) => {
                            setProxyPasswordDraft(e.target.value);
                            if (e.target.value.length > 0 && proxyPasswordCleared) {
                              setProxyPasswordCleared(false);
                            }
                          }}
                          placeholder={
                            scopedTrackerSettings.hasProxyPassword && !proxyPasswordCleared
                              ? t.settingsTrackerSecretKeepPlaceholder
                              : t.settingsTrackerSecretPlaceholder
                          }
                          className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-3 py-1.5 text-xs font-mono"
                        />
                      </div>
                    </div>

                    <div className="pt-1">
                      <button
                        type="submit"
                        data-testid="settings-tracker-repo-save"
                        disabled={trackerSaving}
                        className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                      >
                        {trackerSaving ? t.settingsSavingButton : t.settingsTrackerSaveRepoButton}
                      </button>
                    </div>
                  </form>
                ) : (
                  <p
                    data-testid="settings-tracker-unconfigured"
                    className="text-xs text-[var(--gq-text-muted)]"
                  >
                    {t.settingsTrackerProviderNotConfigured}
                  </p>
                )}
              </div>
            )}

            <p className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3.5 py-2.5 text-xs text-[var(--gq-text-muted)]">
              {t.settingsTrackerKeyringNote}
            </p>
          </section>
        </div>
      )}

      {/* TAB 4: UPDATES */}
      {activeTab === "updates" && (
        <div
          role="tabpanel"
          id="settings-panel-updates"
          aria-labelledby="settings-tab-updates"
          data-testid="settings-panel-updates"
          className="space-y-5"
        >
          <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4">
            <div>
              <h3 className="text-sm font-semibold">{t.settingsUpdatesSection}</h3>
              <p className="text-xs text-[var(--gq-text-muted)] mt-1">
                {t.settingsUpdatesDescription}
              </p>
            </div>

            <div
              role="radiogroup"
              aria-label={t.settingsUpdatesSection}
              className="grid grid-cols-1 sm:grid-cols-2 gap-3"
            >
              {(
                [
                  {
                    id: "stable",
                    title: t.settingsChannelStableTitle,
                    description: t.settingsChannelStableDescription,
                  },
                  {
                    id: "qa",
                    title: t.settingsChannelQaTitle,
                    description: t.settingsChannelQaDescription,
                  },
                ] as Array<{ id: UpdateChannel; title: string; description: string }>
              ).map((ch) => {
                const selected = currentChannel === ch.id;
                return (
                  <label
                    key={ch.id}
                    data-testid={`settings-channel-${ch.id}`}
                    className={`flex items-start gap-2.5 rounded-xl border p-4 text-xs ${
                      updateOperationActive ? "opacity-60 cursor-not-allowed" : "cursor-pointer"
                    } ${
                      selected
                        ? "border-[var(--gq-accent)] bg-[var(--gq-accent-soft)]/50"
                        : "border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)]"
                    }`}
                  >
                    <input
                      type="radio"
                      name="update-channel"
                      checked={selected}
                      disabled={updateOperationActive}
                      onChange={() => void handleSelectUpdateChannel(ch.id)}
                      className="mt-0.5"
                    />
                    <span>
                      <span className="block font-semibold text-[var(--gq-text)]">{ch.title}</span>
                      <span className="block text-[var(--gq-text-muted)] mt-1">
                        {ch.description}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>

            <div className="rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2 text-[11px] flex flex-wrap items-center justify-between gap-2">
              <span className="text-[var(--gq-text-subtle)]">{t.settingsUpdaterEndpointLabel}</span>
              <code
                data-testid="settings-updater-endpoint"
                className="font-mono text-[var(--gq-text-muted)] break-all"
              >
                {UPDATER_ENDPOINTS[currentChannel]}
              </code>
            </div>

            <div className="flex flex-wrap items-center gap-3 pt-1">
              <button
                type="button"
                data-testid="settings-updater-check-btn"
                disabled={!isDesktopRuntime || updateChecking || updateInstalling}
                onClick={() => void handleCheckForUpdates()}
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
              >
                {updateChecking ? t.settingsUpdaterChecking : t.settingsUpdaterCheckBtn}
              </button>
              {!isDesktopRuntime && (
                <span className="text-xs text-[var(--gq-text-muted)]">
                  {t.settingsUpdaterDesktopOnlyHint}
                </span>
              )}
            </div>

            {updateCheckResult && !updateCheckResult.updateAvailable && !updateInstallResult && (
              <div
                role="status"
                data-testid="settings-updater-up-to-date"
                className="rounded-lg border border-emerald-500/30 bg-[var(--gq-success-soft)] px-3.5 py-2.5 text-xs text-[var(--gq-success)]"
              >
                {t.settingsUpdaterUpToDate
                  .replace("{version}", updateCheckResult.currentVersion)
                  .replace(
                    "{channel}",
                    updateCheckResult.channel === "qa"
                      ? t.settingsChannelQaTitle
                      : t.settingsChannelStableTitle,
                  )}
              </div>
            )}

            {updateCheckResult && updateCheckResult.updateAvailable && !updateInstallResult && (
              <div
                data-testid="settings-updater-available"
                className="rounded-xl border border-[var(--gq-accent)]/50 bg-[var(--gq-accent-soft)]/30 p-4 space-y-3 text-xs"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h4 className="font-semibold text-[var(--gq-text)]">
                    {t.settingsUpdaterAvailableTitle.replace(
                      "{version}",
                      updateCheckResult.version ?? "",
                    )}
                  </h4>
                  <span
                    data-testid="settings-updater-signature-policy-badge"
                    className="rounded-full bg-[var(--gq-surface-subtle)] px-2.5 py-0.5 text-[10px] font-semibold text-[var(--gq-text-muted)]"
                  >
                    {t.settingsUpdaterSignaturePolicyBadge.replace(
                      "{algorithm}",
                      updateCheckResult.signaturePolicy,
                    )}
                  </span>
                </div>

                {updateCheckResult.pubDate && (
                  <p className="text-[11px] text-[var(--gq-text-muted)]">
                    {t.settingsUpdaterPublishedLabel}:{" "}
                    <span className="font-mono">{updateCheckResult.pubDate}</span>
                  </p>
                )}

                {updateCheckResult.releaseNotes && (
                  <div className="space-y-1">
                    <p className="text-[11px] font-semibold text-[var(--gq-text-subtle)]">
                      {t.settingsUpdaterReleaseNotesTitle}
                    </p>
                    <pre
                      data-testid="settings-updater-release-notes"
                      className="max-h-40 overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface)] p-3 font-sans text-xs text-[var(--gq-text)]"
                    >
                      {updateCheckResult.releaseNotes}
                    </pre>
                  </div>
                )}

                {updateInstalling && updateProgress && (
                  <div
                    data-testid="settings-updater-progress"
                    className="space-y-1.5 pt-1"
                  >
                    <div className="flex items-center justify-between text-[11px] text-[var(--gq-text-muted)]">
                      <span>
                        {updateProgress.stage === "VERIFYING"
                          ? t.settingsUpdaterStageVerifying
                          : updateProgress.stage === "INSTALLING"
                            ? t.settingsUpdaterStageInstalling
                            : updateProgress.percent != null
                              ? t.settingsUpdaterStageDownloading.replace(
                                  "{percent}",
                                  String(updateProgress.percent),
                                )
                              : t.settingsUpdaterStageDownloadingBytes}
                      </span>
                      {updateProgress.percent != null && (
                        <span className="font-mono">{updateProgress.percent}%</span>
                      )}
                    </div>
                    <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--gq-surface-subtle)]">
                      <div
                        className="h-full bg-[var(--gq-accent)] transition-all"
                        style={{ width: `${updateProgress.percent ?? 15}%` }}
                      />
                    </div>
                  </div>
                )}

                <button
                  type="button"
                  data-testid="settings-updater-install-btn"
                  disabled={updateOperationActive}
                  onClick={() => void handleInstallUpdate()}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {updateInstalling ? t.settingsUpdaterInstalling : t.settingsUpdaterInstallBtn}
                </button>
              </div>
            )}

            {updateInstallResult && (
              <div
                role="status"
                data-testid="settings-updater-ready"
                className="rounded-xl border border-emerald-500/40 bg-[var(--gq-success-soft)] p-4 space-y-2.5 text-xs"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <p className="font-semibold text-[var(--gq-success)]">
                    {t.settingsUpdaterReadyTitle.replace(
                      "{version}",
                      updateInstallResult.installedVersion,
                    )}
                  </p>
                  <span
                    data-testid="settings-updater-signature-verified-badge"
                    className="rounded-full bg-[var(--gq-surface)] px-2.5 py-0.5 text-[10px] font-semibold text-[var(--gq-success)]"
                  >
                    {t.settingsUpdaterSignatureVerifiedBadge.replace(
                      "{algorithm}",
                      updateInstallResult.signatureVerifiedBy,
                    )}
                  </span>
                </div>
                <p className="text-[var(--gq-text)]">{t.settingsUpdaterReadyDescription}</p>
                <button
                  type="button"
                  data-testid="settings-updater-restart-btn"
                  disabled={updateRestarting}
                  onClick={() => void handleRestartAfterUpdate()}
                  className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                >
                  {updateRestarting ? t.settingsUpdaterRestarting : t.settingsUpdaterRestartBtn}
                </button>
              </div>
            )}

            <p className="text-[11px] text-[var(--gq-text-subtle)]">
              {t.settingsUpdatesSignatureNote}
            </p>
          </section>

          {/* About / Runtime */}
          {appInfo && (
            <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-3">
              <h3 className="text-sm font-semibold">{t.settingsAboutSection}</h3>
              <dl className="grid grid-cols-2 sm:grid-cols-3 gap-3 text-xs">
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.appName}</dt>
                  <dd className="mt-0.5 font-mono">v{appInfo.version}</dd>
                </div>
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.runtimeLabel}</dt>
                  <dd className="mt-0.5 font-mono">
                    {isDesktopRuntime ? t.runtimeDesktop : t.runtimeBrowser}
                  </dd>
                </div>
                <div>
                  <dt className="text-[var(--gq-text-subtle)]">{t.platformLabel}</dt>
                  <dd className="mt-0.5 font-mono">
                    {appInfo.os} / {appInfo.arch}
                  </dd>
                </div>
              </dl>
            </section>
          )}
        </div>
      )}
      <RemoveProjectConfirmDialog
        project={projectToRemove}
        busy={Boolean(projectToRemove && removingProjectId === projectToRemove.id)}
        onCancel={() => setProjectToRemove(null)}
        onConfirm={(proj) => {
          void removeProject(proj.id).finally(() => {
            setProjectToRemove(null);
          });
        }}
      />
    </div>
  );
}
