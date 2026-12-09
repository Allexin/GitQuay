// @vitest-environment node
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  deriveWixInstallerVersion,
  generateVerifiedUpdateManifest,
  parseMinisignPublicKey,
  PLACEHOLDER_MINISIGN_PUBKEY_LINE,
  verifyMinisignSignature,
} from "./generate-update-manifest.mjs";

const tempDirs = [];

function makeTempDir(prefix) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

function generateTestMinisignKeypair() {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const spkiDer = publicKey.export({ format: "der", type: "spki" });
  const rawPubKey = spkiDer.subarray(spkiDer.length - 32);
  const keyId = crypto.randomBytes(8);
  const pubPayload = Buffer.concat([Buffer.from("Ed", "ascii"), keyId, rawPubKey]);
  const pubText = `untrusted comment: GitQuay test production key\n${pubPayload.toString("base64")}\n`;
  const pubKeyB64 = Buffer.from(pubText, "utf8").toString("base64");
  return { privateKey, keyId, pubKeyB64 };
}

function signMinisignPrehashed(data, keypair, filename) {
  const hash = crypto.createHash("blake2b512").update(data).digest();
  const sig = crypto.sign(null, hash, keypair.privateKey);
  const sigBlock = Buffer.concat([Buffer.from("ED", "ascii"), keypair.keyId, sig]);
  const trustedComment = `timestamp:1765270000\tfile:${filename}\tprehashed`;
  const globalPayload = Buffer.concat([sig, Buffer.from(trustedComment, "utf8")]);
  const globalSig = crypto.sign(null, globalPayload, keypair.privateKey);

  const rawSig = [
    "untrusted comment: signature from GitQuay test key",
    sigBlock.toString("base64"),
    `trusted comment: ${trustedComment}`,
    globalSig.toString("base64"),
  ].join("\n");

  return Buffer.from(`${rawSig}\n`, "utf8").toString("base64");
}

function writeSignedArtifact(dir, filename, contents, keypair) {
  fs.mkdirSync(dir, { recursive: true });
  const bytes = Buffer.from(contents, "utf8");
  fs.writeFileSync(path.join(dir, filename), bytes);
  const sig = signMinisignPrehashed(bytes, keypair, filename);
  fs.writeFileSync(path.join(dir, `${filename}.sig`), sig, "utf8");
  return sig;
}

describe("generate-update-manifest.mjs (Signed Release Manifest, WiX QA MSI & Ed25519 Verification)", () => {
  afterEach(() => {
    while (tempDirs.length > 0) {
      fs.rmSync(tempDirs.pop(), { recursive: true, force: true });
    }
  });

  it("derives valid WiX MSI ProductVersion values for Stable and QA semver versions and rejects out-of-range inputs", () => {
    expect(deriveWixInstallerVersion("1.2.3")).toBe("1.2.3.0");
    expect(deriveWixInstallerVersion("v1.2.3-qa.1")).toBe("1.2.3.1");
    expect(deriveWixInstallerVersion("1.2.3-qa.42")).toBe("1.2.3.42");
    expect(deriveWixInstallerVersion("0.1.0-rc.7")).toBe("0.1.0.7");

    expect(() => deriveWixInstallerVersion("256.0.0")).toThrow(/WiX ProductVersion limits/i);
    expect(() => deriveWixInstallerVersion("1.2.3-qa.70000")).toThrow(/WiX build limit/i);
    expect(() => deriveWixInstallerVersion("not-a-version")).toThrow(/Invalid semantic version/i);
  });

  it("generates verified Stable latest.json with distinct macOS arch URLs and installer-specific Windows/Linux entries", () => {
    const root = makeTempDir("gitquay-manifest-stable-");
    const artifactsDir = path.join(root, "artifacts");
    const uploadDir = path.join(root, "upload");
    const changelogPath = path.join(root, "CHANGELOG.md");
    const keypair = generateTestMinisignKeypair();

    fs.writeFileSync(
      changelogPath,
      [
        "# Changelog",
        "",
        "## [v1.2.0] - 2026-12-09 (Stable)",
        "",
        "### Features",
        "- Signed Stable release",
        "",
        "## [v1.1.0] - 2026-12-01 (Stable)",
        "- Older release",
      ].join("\n"),
      "utf8",
    );

    const winNsisSig = writeSignedArtifact(
      path.join(artifactsDir, "release-windows-x86_64"),
      "GitQuay_1.2.0_x64-setup.exe",
      "win-nsis-binary",
      keypair,
    );
    const winMsiSig = writeSignedArtifact(
      path.join(artifactsDir, "release-windows-x86_64"),
      "GitQuay_1.2.0_x64_en-US.msi",
      "win-msi-binary",
      keypair,
    );
    const macArmSig = writeSignedArtifact(
      path.join(artifactsDir, "release-darwin-aarch64"),
      "GitQuay_1.2.0_darwin-aarch64.app.tar.gz",
      "mac-arm64-binary",
      keypair,
    );
    const macX64Sig = writeSignedArtifact(
      path.join(artifactsDir, "release-darwin-x86_64"),
      "GitQuay_1.2.0_darwin-x86_64.app.tar.gz",
      "mac-x64-binary",
      keypair,
    );
    const linuxAppImageSig = writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay_1.2.0_amd64.AppImage",
      "linux-appimage-binary",
      keypair,
    );
    const linuxDebSig = writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay_1.2.0_amd64.deb",
      "linux-deb-binary",
      keypair,
    );
    const linuxRpmSig = writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay-1.2.0-1.x86_64.rpm",
      "linux-rpm-binary",
      keypair,
    );

    const { manifest } = generateVerifiedUpdateManifest({
      artifactsDir,
      uploadDir,
      tag: "v1.2.0",
      version: "1.2.0",
      channel: "stable",
      repo: "Allexin/GitQuay",
      pubkey: keypair.pubKeyB64,
      changelogPath,
      pubDate: "2026-12-09T12:00:00Z",
    });

    expect(manifest.version).toBe("1.2.0");
    expect(manifest.notes).toContain("Signed Stable release");
    expect(manifest.notes).not.toContain("Older release");

    expect(manifest.platforms["darwin-aarch64"].url).toMatch(
      /GitQuay_1\.2\.0_darwin-aarch64\.app\.tar\.gz$/,
    );
    expect(manifest.platforms["darwin-x86_64"].url).toMatch(
      /GitQuay_1\.2\.0_darwin-x86_64\.app\.tar\.gz$/,
    );
    expect(manifest.platforms["darwin-aarch64"].url).not.toBe(
      manifest.platforms["darwin-x86_64"].url,
    );
    expect(manifest.platforms["darwin-aarch64-app"].signature).toBe(macArmSig);
    expect(manifest.platforms["darwin-x86_64-app"].signature).toBe(macX64Sig);

    expect(manifest.platforms["windows-x86_64-nsis"].signature).toBe(winNsisSig);
    expect(manifest.platforms["windows-x86_64-msi"].signature).toBe(winMsiSig);
    expect(manifest.platforms["windows-x86_64"]).toBeUndefined();

    expect(manifest.platforms["linux-x86_64-appimage"].signature).toBe(linuxAppImageSig);
    expect(manifest.platforms["linux-x86_64-deb"].signature).toBe(linuxDebSig);
    expect(manifest.platforms["linux-x86_64-rpm"].signature).toBe(linuxRpmSig);
    expect(manifest.platforms["linux-x86_64"]).toBeUndefined();
  });

  it("generates verified QA latest.json supporting Windows MSI-to-QA switching alongside NSIS, macOS, and Linux bundles", () => {
    const root = makeTempDir("gitquay-manifest-qa-");
    const artifactsDir = path.join(root, "artifacts");
    const uploadDir = path.join(root, "upload");
    const keypair = generateTestMinisignKeypair();

    // WiX-compatible MSI filename built with derived version 1.2.0.1 while app semver stays 1.2.0-qa.1
    const wixVersion = deriveWixInstallerVersion("1.2.0-qa.1");
    expect(wixVersion).toBe("1.2.0.1");

    const qaNsisSig = writeSignedArtifact(
      path.join(artifactsDir, "release-windows-x86_64"),
      "GitQuay_1.2.0-qa.1_x64-setup.exe",
      "win-qa-nsis",
      keypair,
    );
    const qaMsiSig = writeSignedArtifact(
      path.join(artifactsDir, "release-windows-x86_64"),
      `GitQuay_${wixVersion}_x64_en-US.msi`,
      "win-qa-msi",
      keypair,
    );
    writeSignedArtifact(
      path.join(artifactsDir, "release-darwin-aarch64"),
      "GitQuay_1.2.0-qa.1_darwin-aarch64.app.tar.gz",
      "mac-qa-arm",
      keypair,
    );
    writeSignedArtifact(
      path.join(artifactsDir, "release-darwin-x86_64"),
      "GitQuay_1.2.0-qa.1_darwin-x86_64.app.tar.gz",
      "mac-qa-x64",
      keypair,
    );
    writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay_1.2.0-qa.1_amd64.AppImage",
      "linux-qa-appimage",
      keypair,
    );
    writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay_1.2.0-qa.1_amd64.deb",
      "linux-qa-deb",
      keypair,
    );
    writeSignedArtifact(
      path.join(artifactsDir, "release-linux-x86_64"),
      "GitQuay-1.2.0-qa.1-1.x86_64.rpm",
      "linux-qa-rpm",
      keypair,
    );

    const { manifest } = generateVerifiedUpdateManifest({
      artifactsDir,
      uploadDir,
      tag: "v1.2.0-qa.1",
      version: "1.2.0-qa.1",
      channel: "qa",
      repo: "Allexin/GitQuay",
      pubkey: keypair.pubKeyB64,
    });

    // App semver preserved in manifest while MSI installer uses WiX-compatible version
    expect(manifest.version).toBe("1.2.0-qa.1");
    expect(manifest.platforms["windows-x86_64-nsis"].signature).toBe(qaNsisSig);
    expect(manifest.platforms["windows-x86_64-msi"].signature).toBe(qaMsiSig);
    expect(manifest.platforms["windows-x86_64-msi"].url).toMatch(/GitQuay_1\.2\.0\.1_x64_en-US\.msi$/);
    expect(manifest.platforms["windows-x86_64"]).toBeUndefined();
    expect(manifest.platforms["linux-x86_64-deb"]).toBeDefined();
    expect(manifest.platforms["linux-x86_64-rpm"]).toBeDefined();
    expect(manifest.platforms["linux-x86_64-appimage"]).toBeDefined();
  });

  it("rejects placeholder public key, tampered artifacts, wrong signing key, colliding macOS filenames, and missing QA MSI or Linux bundles", () => {
    const placeholderB64 = Buffer.from(
      `untrusted comment: placeholder\n${PLACEHOLDER_MINISIGN_PUBKEY_LINE}\n`,
      "utf8",
    ).toString("base64");
    expect(() => parseMinisignPublicKey(placeholderB64)).toThrow(/placeholder/i);

    const keyA = generateTestMinisignKeypair();
    const keyB = generateTestMinisignKeypair();
    const parsedA = parseMinisignPublicKey(keyA.pubKeyB64);
    const parsedB = parseMinisignPublicKey(keyB.pubKeyB64);

    const validSig = signMinisignPrehashed(Buffer.from("authentic"), keyA, "app.exe");
    expect(verifyMinisignSignature(Buffer.from("authentic"), validSig, parsedA).algorithm).toBe(
      "ED",
    );
    expect(() => verifyMinisignSignature(Buffer.from("tampered!"), validSig, parsedA)).toThrow(
      /verification failed/i,
    );
    expect(() => verifyMinisignSignature(Buffer.from("authentic"), validSig, parsedB)).toThrow(
      /key ID/i,
    );

    const collisionRoot = makeTempDir("gitquay-manifest-collide-");
    const colArtifacts = path.join(collisionRoot, "artifacts");
    writeSignedArtifact(
      path.join(colArtifacts, "release-windows-x86_64"),
      "GitQuay_1.0.0-qa.1_x64-setup.exe",
      "win-nsis",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-windows-x86_64"),
      "GitQuay_1.0.0.1_x64_en-US.msi",
      "win-msi",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-darwin-aarch64"),
      "GitQuay.app.tar.gz",
      "mac-arm",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-darwin-x86_64"),
      "GitQuay.app.tar.gz",
      "mac-x64",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-linux-x86_64"),
      "GitQuay_1.0.0-qa.1_amd64.AppImage",
      "appimage",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-linux-x86_64"),
      "GitQuay_1.0.0-qa.1_amd64.deb",
      "deb",
      keyA,
    );
    writeSignedArtifact(
      path.join(colArtifacts, "release-linux-x86_64"),
      "GitQuay-1.0.0-qa.1-1.x86_64.rpm",
      "rpm",
      keyA,
    );

    expect(() =>
      generateVerifiedUpdateManifest({
        artifactsDir: colArtifacts,
        uploadDir: path.join(collisionRoot, "upload"),
        tag: "v1.0.0-qa.1",
        version: "1.0.0-qa.1",
        channel: "qa",
        repo: "Allexin/GitQuay",
        pubkey: keyA.pubKeyB64,
      }),
    ).toThrow(/collision/i);

    // Missing QA Windows MSI fails loudly so MSI users can never lose QA channel updates
    const missingMsiRoot = makeTempDir("gitquay-manifest-missing-msi-");
    const missMsiArtifacts = path.join(missingMsiRoot, "artifacts");
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-windows-x86_64"),
      "GitQuay_1.0.0-qa.1_x64-setup.exe",
      "win-nsis",
      keyA,
    );
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-darwin-aarch64"),
      "GitQuay_1.0.0-qa.1_darwin-aarch64.app.tar.gz",
      "mac-arm",
      keyA,
    );
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-darwin-x86_64"),
      "GitQuay_1.0.0-qa.1_darwin-x86_64.app.tar.gz",
      "mac-x64",
      keyA,
    );
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-linux-x86_64"),
      "GitQuay_1.0.0-qa.1_amd64.AppImage",
      "appimage",
      keyA,
    );
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-linux-x86_64"),
      "GitQuay_1.0.0-qa.1_amd64.deb",
      "deb",
      keyA,
    );
    writeSignedArtifact(
      path.join(missMsiArtifacts, "release-linux-x86_64"),
      "GitQuay-1.0.0-qa.1-1.x86_64.rpm",
      "rpm",
      keyA,
    );

    expect(() =>
      generateVerifiedUpdateManifest({
        artifactsDir: missMsiArtifacts,
        uploadDir: path.join(missingMsiRoot, "upload"),
        tag: "v1.0.0-qa.1",
        version: "1.0.0-qa.1",
        channel: "qa",
        repo: "Allexin/GitQuay",
        pubkey: keyA.pubKeyB64,
      }),
    ).toThrow(/Missing required signed artifact.*MSI/i);

    // Missing Linux .deb bundle fails loudly
    const missingDebRoot = makeTempDir("gitquay-manifest-missing-deb-");
    const missDebArtifacts = path.join(missingDebRoot, "artifacts");
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-windows-x86_64"),
      "GitQuay_1.0.0-qa.1_x64-setup.exe",
      "win-nsis",
      keyA,
    );
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-windows-x86_64"),
      "GitQuay_1.0.0.1_x64_en-US.msi",
      "win-msi",
      keyA,
    );
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-darwin-aarch64"),
      "GitQuay_1.0.0-qa.1_darwin-aarch64.app.tar.gz",
      "mac-arm",
      keyA,
    );
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-darwin-x86_64"),
      "GitQuay_1.0.0-qa.1_darwin-x86_64.app.tar.gz",
      "mac-x64",
      keyA,
    );
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-linux-x86_64"),
      "GitQuay_1.0.0-qa.1_amd64.AppImage",
      "appimage",
      keyA,
    );
    writeSignedArtifact(
      path.join(missDebArtifacts, "release-linux-x86_64"),
      "GitQuay-1.0.0-qa.1-1.x86_64.rpm",
      "rpm",
      keyA,
    );

    expect(() =>
      generateVerifiedUpdateManifest({
        artifactsDir: missDebArtifacts,
        uploadDir: path.join(missingDebRoot, "upload"),
        tag: "v1.0.0-qa.1",
        version: "1.0.0-qa.1",
        channel: "qa",
        repo: "Allexin/GitQuay",
        pubkey: keyA.pubKeyB64,
      }),
    ).toThrow(/Missing required signed artifact.*deb/i);
  });

  it("ensures .github/workflows/release.yml restricts $BUNDLE_DIR find commands to -maxdepth 2 and excludes linuxdeploy* helpers", () => {
    const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const workflowPath = path.join(repoRoot, ".github", "workflows", "release.yml");
    const workflow = fs.readFileSync(workflowPath, "utf8");

    const findCommands = workflow.match(/find "\$BUNDLE_DIR"[\s\S]*?-print0/g) ?? [];
    expect(findCommands).toHaveLength(2);

    for (const cmd of findCommands) {
      expect(cmd).toContain("-maxdepth 2");
      expect(cmd).not.toContain("-maxdepth 3");
      expect(cmd).toContain('! -name "linuxdeploy*"');
    }

    expect(findCommands[0]).toContain('-name "*.AppImage"');
    expect(findCommands[1]).toContain('-name "*.sig"');
  });
});
