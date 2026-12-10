import type {
  BranchFileDiffResponse,
  BranchItem,
  BranchTreeResponse,
  CodeReviewFileDiffResponse,
  DiffStatus,
  FileDiffResponse,
  LaunchDiffMethod,
} from "../bindings";
import type { Messages } from "../i18n";

export type TaskStatusCategory =
  | "todo"
  | "in_progress"
  | "review"
  | "testing"
  | "ready"
  | "blocked"
  | "custom";

/**
 * Task item shape aligned with the Task Tracker v2 contract (`docs/SPECIFICATION.md` §2.4).
 * Consumed by the Branches view's "My Tasks" section and branch context menu ("Open Task").
 */
export interface TaskTrackerBranchItem {
  key: string;
  title?: string | null;
  taskType?: string | null;
  branchHint?: string | null;
  statusLabel: string;
  statusCategory: TaskStatusCategory;
  priority?: string | null;
  url?: string | null;
}

export function filterBranchItems(items: BranchItem[], query: string): BranchItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return items;
  return items.filter(
    (item) =>
      item.name.toLowerCase().includes(q) ||
      item.branchName.toLowerCase().includes(q) ||
      (item.taskKey ? item.taskKey.toLowerCase().includes(q) : false) ||
      (item.upstream ? item.upstream.toLowerCase().includes(q) : false) ||
      item.oid.toLowerCase().startsWith(q),
  );
}

export interface BranchFolder {
  folders: Map<string, BranchFolder>;
  branches: BranchItem[];
  containsCurrent: boolean;
}

export function groupBranchesByPath(branches: BranchItem[]): BranchFolder {
  const root: BranchFolder = { folders: new Map(), branches: [], containsCurrent: false };
  for (const branch of branches) {
    let parent = root;
    const parts = branch.name.split("/");
    for (const part of parts.slice(0, -1)) {
      let folder = parent.folders.get(part);
      if (!folder) {
        folder = { folders: new Map(), branches: [], containsCurrent: false };
        parent.folders.set(part, folder);
      }
      folder.containsCurrent ||= branch.isCurrent;
      parent = folder;
    }
    parent.branches.push(branch);
    root.containsCurrent ||= branch.isCurrent;
  }
  return root;
}

export function filterTaskItems(
  tasks: TaskTrackerBranchItem[],
  query: string,
): TaskTrackerBranchItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return tasks;
  return tasks.filter(
    (task) =>
      task.key.toLowerCase().includes(q) ||
      (task.title ? task.title.toLowerCase().includes(q) : false) ||
      (task.branchHint ? task.branchHint.toLowerCase().includes(q) : false) ||
      task.statusLabel.toLowerCase().includes(q) ||
      (task.taskType ? task.taskType.toLowerCase().includes(q) : false),
  );
}

export function findLinkedTaskForBranch(
  branch: BranchItem,
  tasks: TaskTrackerBranchItem[],
): TaskTrackerBranchItem | null {
  if (tasks.length === 0) return null;
  const branchTaskKey = branch.taskKey?.trim().toLowerCase() ?? null;
  const normalizedBranchName = branch.branchName.trim().toLowerCase();

  for (const task of tasks) {
    if (branchTaskKey && task.key.trim().toLowerCase() === branchTaskKey) {
      return task;
    }
    if (task.branchHint && task.branchHint.trim().toLowerCase() === normalizedBranchName) {
      return task;
    }
  }
  return null;
}

export function findMatchingBranchForTask(
  task: TaskTrackerBranchItem,
  tree: BranchTreeResponse | null,
): BranchItem | null {
  if (!tree) return null;
  const taskKeyLower = task.key.trim().toLowerCase();
  const hintLower = task.branchHint?.trim().toLowerCase() ?? null;

  const matches = (branch: BranchItem): boolean => {
    if (hintLower && branch.branchName.trim().toLowerCase() === hintLower) {
      return true;
    }
    if (branch.taskKey && branch.taskKey.trim().toLowerCase() === taskKeyLower) {
      return true;
    }
    return false;
  };

  return tree.local.find(matches) ?? tree.remotes.find(matches) ?? null;
}

export function isSafeHttpUrl(url: string | null | undefined): url is string {
  return typeof url === "string" && /^https?:\/\//i.test(url.trim());
}

export function openSafeExternalUrl(url: string | null | undefined): boolean {
  if (!isSafeHttpUrl(url) || typeof window === "undefined") {
    return false;
  }
  window.open(url.trim(), "_blank", "noopener,noreferrer");
  return true;
}

export function getTaskStatusBadgeClass(category: TaskStatusCategory): string {
  switch (category) {
    case "in_progress":
      return "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]";
    case "review":
      return "bg-indigo-500/15 text-indigo-700 dark:text-indigo-300";
    case "testing":
      return "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]";
    case "ready":
      return "bg-[var(--gq-success-soft)] text-[var(--gq-success)]";
    case "blocked":
      return "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]";
    case "todo":
    case "custom":
    default:
      return "bg-[var(--gq-surface-subtle)] text-[var(--gq-text-muted)]";
  }
}

export interface TemplatePlaceholderInfo {
  hasTaskKey: boolean;
  hasName: boolean;
  nameTransform: string | null;
  hasUser: boolean;
  hasDate: boolean;
}

export function inspectTemplatePlaceholders(template: string | null | undefined): TemplatePlaceholderInfo {
  const info: TemplatePlaceholderInfo = {
    hasTaskKey: false,
    hasName: false,
    nameTransform: null,
    hasUser: false,
    hasDate: false,
  };
  if (!template) return info;

  const regex = /\{([a-zA-Z0-9_]+)(?::([a-zA-Z0-9_-]+))?\}/g;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(template)) !== null) {
    const token = match[1];
    const transform = match[2] ?? null;
    if (token === "taskKey") info.hasTaskKey = true;
    else if (token === "name") {
      info.hasName = true;
      if (transform) info.nameTransform = transform;
    } else if (token === "user") info.hasUser = true;
    else if (token === "date") info.hasDate = true;
  }
  return info;
}

export function getDiffStatusBadge(
  status: DiffStatus,
  t: Messages,
): { code: string; label: string; className: string } {
  switch (status) {
    case "ADDED":
      return {
        code: "A",
        label: t.changesStatusAdded,
        className: "bg-[var(--gq-success-soft)] text-[var(--gq-success)]",
      };
    case "DELETED":
      return {
        code: "D",
        label: t.changesStatusDeleted,
        className: "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]",
      };
    case "RENAMED":
      return {
        code: "R",
        label: t.changesStatusRenamed,
        className: "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]",
      };
    case "COPIED":
      return {
        code: "C",
        label: t.changesStatusCopied,
        className: "bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)]",
      };
    case "UNMERGED":
      return {
        code: "U",
        label: t.changesStatusUnmerged,
        className: "bg-[var(--gq-danger-soft)] text-[var(--gq-danger)]",
      };
    case "TYPE_CHANGED":
      return {
        code: "T",
        label: t.changesStatusModified,
        className: "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]",
      };
    case "MODIFIED":
    case "UNKNOWN":
    default:
      return {
        code: "M",
        label: t.changesStatusModified,
        className: "bg-[var(--gq-warning-soft)] text-[var(--gq-warning)]",
      };
  }
}

export function adaptRangeDiffToFileDiff(
  diff: BranchFileDiffResponse | CodeReviewFileDiffResponse | null,
): FileDiffResponse | null {
  if (!diff) return null;
  return {
    path: diff.path,
    scope: "HEAD",
    patch: diff.patch,
    isBinary: diff.isBinary,
    isUntracked: false,
    truncated: diff.truncated,
    diffTool: diff.diffTool,
  };
}

export function formatLaunchDiffFeedback(method: LaunchDiffMethod, t: Messages): string {
  switch (method) {
    case "LIVE_UNREAL_EDITOR_PLUGIN":
      return t.changesDiffLaunchedPlugin;
    case "UNREAL_MERGE_PROXY":
      return t.changesDiffLaunchedProxy;
    case "EXTERNAL_DIFF_TOOL":
      return t.changesDiffLaunchedExternal;
  }
}

export function formatAgeDelta(seconds: number, t: Messages): string {
  if (seconds < 60) {
    return t.branchesAgeSeconds.replace("{n}", String(seconds));
  }
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) {
    return t.branchesAgeMinutes.replace("{n}", String(minutes));
  }
  const hours = Math.round(minutes / 60);
  if (hours < 24) {
    return t.branchesAgeHours.replace("{n}", String(hours));
  }
  const days = Math.round(hours / 24);
  return t.branchesAgeDays.replace("{n}", String(days));
}
