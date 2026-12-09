import { describe, expect, it } from "vitest";
import { makeLocalChanges } from "../test/fixtures";
import {
  buildChangeFileTree,
  deriveUePackagePath,
  isWorldPartitionPath,
  parseUnifiedDiff,
} from "./fileTree";

describe("fileTree and unified diff helpers", () => {
  it("builds a sorted directory/file hierarchy with aggregated filePaths", () => {
    const changes = makeLocalChanges();
    const tree = buildChangeFileTree(changes.items);

    const topNames = tree.map((n) => n.name);
    expect(topNames).toEqual(["Config", "Content", "docs", "Source"]);

    const contentFolder = tree.find((n) => n.kind === "folder" && n.name === "Content");
    expect(contentFolder?.kind).toBe("folder");
    if (contentFolder?.kind === "folder") {
      expect(contentFolder.filePaths).toEqual([
        "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset",
        "Content/Vehicles/Buggy.uasset",
      ]);
    }
  });

  it("detects World Partition external folders and derives UE /Game package paths", () => {
    expect(
      isWorldPartitionPath("Content/__ExternalActors__/Maps/Main/A/BC/Actor01.uasset"),
    ).toBe(true);
    expect(
      isWorldPartitionPath("Game/Content/__ExternalObjects__/Maps/Main/Obj01.uasset"),
    ).toBe(true);
    expect(isWorldPartitionPath("Content/Vehicles/Buggy.uasset")).toBe(false);

    expect(deriveUePackagePath("Content/Vehicles/Buggy.uasset")).toBe("/Game/Vehicles/Buggy");
    expect(deriveUePackagePath("Game/Content/Maps/Arena.umap")).toBe("/Game/Maps/Arena");
    expect(deriveUePackagePath("Source/Vehicles/Suspension.cpp")).toBeNull();
  });

  it("parses unified diffs into accurate old/new line numbers and row kinds", () => {
    const patch = [
      "diff --git a/foo.ts b/foo.ts",
      "--- a/foo.ts",
      "+++ b/foo.ts",
      "@@ -5,3 +5,4 @@ export function foo()",
      " const a = 1;",
      "-const b = 2;",
      "+const b = 3;",
      "+const c = 4;",
    ].join("\n");

    const rows = parseUnifiedDiff(patch);
    expect(rows.map((r) => r.kind)).toEqual([
      "meta",
      "meta",
      "meta",
      "hunk",
      "context",
      "del",
      "add",
      "add",
    ]);
    expect(rows[4]).toMatchObject({ oldLine: 5, newLine: 5, text: " const a = 1;" });
    expect(rows[5]).toMatchObject({ oldLine: 6, newLine: null, text: "-const b = 2;" });
    expect(rows[6]).toMatchObject({ oldLine: null, newLine: 6, text: "+const b = 3;" });
    expect(rows[7]).toMatchObject({ oldLine: null, newLine: 7, text: "+const c = 4;" });
  });

  it("classifies +++counter; and ---counter; inside hunks as add/del without shifting line numbers", () => {
    const patch = [
      "diff --git a/Source/Counter.cpp b/Source/Counter.cpp",
      "--- a/Source/Counter.cpp",
      "+++ b/Source/Counter.cpp",
      "@@ -20,3 +20,3 @@ void Tick()",
      " int counter = 0;",
      "---counter;",
      "+++counter;",
      " return;",
    ].join("\n");

    const rows = parseUnifiedDiff(patch);
    expect(rows.map((r) => r.kind)).toEqual([
      "meta",
      "meta",
      "meta",
      "hunk",
      "context",
      "del",
      "add",
      "context",
    ]);
    expect(rows[4]).toMatchObject({ oldLine: 20, newLine: 20, text: " int counter = 0;" });
    expect(rows[5]).toMatchObject({ oldLine: 21, newLine: null, text: "---counter;" });
    expect(rows[6]).toMatchObject({ oldLine: null, newLine: 21, text: "+++counter;" });
    expect(rows[7]).toMatchObject({ oldLine: 22, newLine: 22, text: " return;" });
  });
});
