import type { EngineAction } from "../bindings";
import type { Messages } from "./messages";

function interpolate(template: string, params?: Partial<Record<string, string>>): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, key: string) => {
    const replacement = params[key];
    return replacement !== undefined ? replacement : match;
  });
}

export function localizeAdapterName(
  adapterId: string,
  fallbackDisplayName: string,
  t: Messages,
): string {
  switch (adapterId) {
    case "generic":
      return t.adapterGenericName;
    case "unreal":
      return t.adapterUnrealName;
    default:
      return fallbackDisplayName;
  }
}

export function localizeAdapterActionByKey(
  i18nKey: string | null | undefined,
  fallbackLabel: string,
  t: Messages,
): string {
  switch (i18nKey) {
    case "adapter.generic.openFolder":
      return t.adapterGenericOpenFolder;
    case "adapter.generic.openTerminal":
      return t.adapterGenericOpenTerminal;
    case "adapter.generic.openIde":
      return t.adapterGenericOpenIde;
    case "adapter.unreal.openEditor":
    case "adapter.unreal.open_editor":
      return t.adapterUnrealOpenEditor;
    case "adapter.unreal.startStandalone":
    case "adapter.unreal.start_standalone":
      return t.adapterUnrealStartStandalone;
    case "adapter.unreal.openSln":
    case "adapter.unreal.open_sln":
      return t.adapterUnrealOpenSln;
    case "adapter.unreal.generateProjectFiles":
    case "adapter.unreal.generate_project_files":
      return t.adapterUnrealGenerateProjectFiles;
    case "adapter.unreal.buildProject":
    case "adapter.unreal.build":
      return t.adapterUnrealBuildProject;
    case "adapter.unreal.installPlugin":
      return t.adapterUnrealInstallPlugin;
    case "adapter.unreal.updatePlugin":
      return t.adapterUnrealUpdatePlugin;
    case "adapter.unreal.migratePlugin":
      return t.adapterUnrealMigratePlugin;
    case "adapter.unreal.pluginUpToDate":
      return t.adapterUnrealPluginUpToDate;
    case "adapter.unreal.pluginNewer":
      return t.adapterUnrealPluginNewer;
    case "adapter.unreal.pluginLocallyModified":
      return t.adapterUnrealPluginLocallyModified;
    default:
      return fallbackLabel;
  }
}

export function localizeAdapterActionLabel(action: EngineAction, t: Messages): string {
  return localizeAdapterActionByKey(action.i18NKey, action.label, t);
}

export function localizeAdapterDisabledReason(
  action: EngineAction,
  t: Messages,
): string | undefined {
  const raw = action.disabledReason;
  if (!raw) return undefined;
  const lower = raw.toLowerCase();

  if (lower.includes("does not exist") && lower.includes("project directory")) {
    return t.adapterReasonProjectDirMissing;
  }
  if (lower.includes("no .uproject file")) {
    return t.adapterReasonNoUproject;
  }
  if (lower.includes("no c++ source directory")) {
    return t.adapterReasonNoCppSource;
  }
  if (lower.includes("solution file") && lower.includes("not")) {
    return t.adapterReasonNoSln;
  }
  if (lower.includes("close unreal editor before installing or updating")) {
    return t.adapterReasonEditorGuardPlugin;
  }
  if (lower.includes("already installed and up to date")) {
    return t.adapterReasonPluginUpToDate;
  }
  if (lower.includes("newer than the version bundled")) {
    return t.adapterReasonPluginNewer;
  }
  if (lower.includes("local modifications or unmanaged files")) {
    return t.adapterReasonPluginModified;
  }
  return raw;
}

export interface LocalizableOperation {
  title: string;
  titleKey?: string | null;
  phase: string | null;
  phaseKey?: string | null;
  message: string | null;
  messageKey?: string | null;
  messageParams?: Partial<Record<string, string>>;
}

export function localizeOperationTitle(op: LocalizableOperation, t: Messages): string {
  if (!op.titleKey) return op.title;
  switch (op.titleKey) {
    case "op.pull":
      return t.opPull;
    case "op.push":
      return t.opPush;
    case "op.clone":
      return t.opClone;
    default:
      if (op.titleKey.startsWith("adapter.")) {
        return localizeAdapterActionByKey(op.titleKey, op.title, t);
      }
      return op.title;
  }
}

export function localizeOperationPhase(op: LocalizableOperation, t: Messages): string | null {
  if (!op.phaseKey) return op.phase;
  switch (op.phaseKey) {
    case "phase.preparing":
      return t.phasePreparing;
    case "phase.fetching":
      return t.phaseFetching;
    case "phase.merging":
      return t.phaseMerging;
    case "phase.finalizing":
      return t.phaseFinalizing;
    case "phase.pushing":
      return t.phasePushing;
    case "phase.cloning":
      return t.phaseCloning;
    case "phase.configuring":
      return t.phaseConfiguring;
    case "phase.detecting_project":
      return t.phaseDetectingProject;
    case "phase.running":
      return t.phaseRunning;
    case "phase.up_to_date":
      return t.phaseUpToDate;
    case "phase.completed":
      return t.phaseCompleted;
    case "phase.cancelled":
      return t.phaseCancelled;
    case "phase.failed":
      return t.phaseFailed;
    default:
      return op.phase;
  }
}

export function localizeOperationMessage(op: LocalizableOperation, t: Messages): string | null {
  if (!op.messageKey) return op.message;
  const params: Partial<Record<string, string>> = { ...op.messageParams };
  if (params.actionKey) {
    params.action = localizeAdapterActionByKey(params.actionKey, params.action ?? "", t);
  }
  switch (op.messageKey) {
    case "msg.pull.preparing":
      return t.msgPullPreparing;
    case "msg.pull.fetching":
      return interpolate(t.msgPullFetching, params);
    case "msg.pull.merging":
      return interpolate(t.msgPullMerging, params);
    case "msg.pull.finalizing":
      return t.msgPullFinalizing;
    case "msg.pull.up_to_date":
      return t.msgPullUpToDate;
    case "msg.pull.applied":
      return t.msgPullApplied;
    case "msg.pull.ready_to_review":
      return t.msgPullReadyToReview;
    case "msg.pull.conflicts":
      return interpolate(t.msgPullConflicts, params);
    case "msg.pull.cancelled":
      return t.msgPullCancelled;
    case "msg.push.pushing":
      return t.msgPushPushing;
    case "msg.push.pushed":
      return t.msgPushPushed;
    case "msg.adapter.running":
      return interpolate(t.msgAdapterRunning, params);
    case "msg.adapter.completed":
      return interpolate(t.msgAdapterCompleted, params);
    default:
      return op.message;
  }
}
