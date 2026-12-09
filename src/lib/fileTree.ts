import type { LocalChangeItem } from "../bindings";

export interface FileTreeFolderNode {
  kind: "folder";
  id: string;
  name: string;
  path: string;
  children: FileTreeNode[];
  filePaths: string[];
}

export interface FileTreeFileNode {
  kind: "file";
  id: string;
  name: string;
  path: string;
  item: LocalChangeItem;
}

export type FileTreeNode = FileTreeFolderNode | FileTreeFileNode;

interface MutableFolder {
  name: string;
  path: string;
  folders: Map<string, MutableFolder>;
  files: FileTreeFileNode[];
}

function finalizeFolder(folder: MutableFolder): FileTreeFolderNode {
  const childFolders = Array.from(folder.folders.values())
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(finalizeFolder);

  const childFiles = [...folder.files].sort((a, b) => a.name.localeCompare(b.name));

  const filePaths: string[] = [];
  for (const child of childFolders) {
    filePaths.push(...child.filePaths);
  }
  for (const file of childFiles) {
    filePaths.push(file.path);
  }

  return {
    kind: "folder",
    id: `dir:${folder.path}`,
    name: folder.name,
    path: folder.path,
    children: [...childFolders, ...childFiles],
    filePaths,
  };
}

/**
 * Builds a deterministic hierarchical directory/file tree from repository-relative
 * `LocalChangeItem` entries. Directories are sorted before files alphabetically.
 */
export function buildChangeFileTree(items: LocalChangeItem[]): FileTreeNode[] {
  const root: MutableFolder = {
    name: "",
    path: "",
    folders: new Map(),
    files: [],
  };

  for (const item of items) {
    const normalized = item.path.replace(/\\/g, "/");
    const parts = normalized.split("/").filter(Boolean);
    if (parts.length === 0) continue;

    let current = root;
    for (let i = 0; i < parts.length - 1; i += 1) {
      const seg = parts[i];
      const nextPath = current.path ? `${current.path}/${seg}` : seg;
      let existing = current.folders.get(seg);
      if (!existing) {
        existing = { name: seg, path: nextPath, folders: new Map(), files: [] };
        current.folders.set(seg, existing);
      }
      current = existing;
    }

    const fileName = parts[parts.length - 1];
    current.files.push({
      kind: "file",
      id: `file:${item.path}`,
      name: fileName,
      path: item.path,
      item,
    });
  }

  const finalized = finalizeFolder(root);
  return finalized.children;
}

/**
 * Returns true if the repository-relative path belongs to Unreal Engine World Partition
 * external folders (`__ExternalActors__` or `__ExternalObjects__`).
 */
export function isWorldPartitionPath(relPath: string): boolean {
  const normalized = relPath.replace(/\\/g, "/").toLowerCase();
  return normalized
    .split("/")
    .some((seg) => seg === "__externalactors__" || seg === "__externalobjects__");
}

/**
 * Derives a `/Game/...` Unreal package path from a repository-relative path under `Content/`.
 */
export function deriveUePackagePath(relPath: string): string | null {
  const normalized = relPath.replace(/\\/g, "/");
  const lower = normalized.toLowerCase();
  const idx = lower.startsWith("content/")
    ? 0
    : (() => {
        const found = lower.indexOf("/content/");
        return found >= 0 ? found + 1 : -1;
      })();
  if (idx < 0) return null;

  const afterContent = normalized.slice(idx + "content/".length);
  const lastDot = afterContent.lastIndexOf(".");
  const withoutExt = lastDot > 0 ? afterContent.slice(0, lastDot) : afterContent;
  return withoutExt ? `/Game/${withoutExt}` : null;
}

export interface ParsedDiffLine {
  kind: "meta" | "hunk" | "add" | "del" | "context";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

const HUNK_HEADER_RE = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/;

/**
 * Parses a unified diff patch string into line-numbered rows for inline rendering.
 */
export function parseUnifiedDiff(patch: string): ParsedDiffLine[] {
  if (!patch) return [];
  const rawLines = patch.replace(/\r\n/g, "\n").split("\n");
  // Drop a single trailing empty line produced by trailing newline.
  if (rawLines.length > 0 && rawLines[rawLines.length - 1] === "") {
    rawLines.pop();
  }

  const rows: ParsedDiffLine[] = [];
  let oldNum = 0;
  let newNum = 0;
  let inHunk = false;

  for (const line of rawLines) {
    if (line.startsWith("diff --git ")) {
      inHunk = false;
      rows.push({ kind: "meta", oldLine: null, newLine: null, text: line });
      continue;
    }

    if (line.startsWith("@@")) {
      const match = HUNK_HEADER_RE.exec(line);
      if (match) {
        oldNum = Number.parseInt(match[1], 10);
        newNum = Number.parseInt(match[2], 10);
      }
      inHunk = true;
      rows.push({ kind: "hunk", oldLine: null, newLine: null, text: line });
      continue;
    }

    if (!inHunk) {
      if (
        line.startsWith("index ") ||
        line.startsWith("--- ") ||
        line.startsWith("+++ ") ||
        line.startsWith("new file") ||
        line.startsWith("deleted file") ||
        line.startsWith("rename ") ||
        line.startsWith("similarity ") ||
        line.startsWith("old mode") ||
        line.startsWith("new mode")
      ) {
        rows.push({ kind: "meta", oldLine: null, newLine: null, text: line });
      } else {
        rows.push({ kind: "context", oldLine: null, newLine: null, text: line });
      }
      continue;
    }

    // Inside a hunk: classify strictly by leading diff prefix so lines like `+++counter;`
    // (addition of `++counter;`) or `---counter;` (deletion of `--counter;`) are never
    // confused with unified file headers.
    if (line.startsWith("+")) {
      rows.push({ kind: "add", oldLine: null, newLine: newNum, text: line });
      newNum += 1;
    } else if (line.startsWith("-")) {
      rows.push({ kind: "del", oldLine: oldNum, newLine: null, text: line });
      oldNum += 1;
    } else if (line.startsWith("\\")) {
      rows.push({ kind: "meta", oldLine: null, newLine: null, text: line });
    } else {
      rows.push({
        kind: "context",
        oldLine: oldNum,
        newLine: newNum,
        text: line,
      });
      oldNum += 1;
      newNum += 1;
    }
  }

  return rows;
}
