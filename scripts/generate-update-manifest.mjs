#!/usr/bin/env node
/**
 * Generates and cryptographically verifies GitQuay's Tauri v2 `latest.json` updater manifest.
 *
 * Responsibilities:
 * - Rejects the placeholder public key so production/QA CI never ships an unverified key.
 * - Cryptographically verifies every `.sig` file against its artifact bytes and the embedded
 *   Ed25519 minisign public key (including BLAKE2b-512 prehash + trusted-comment global signature).
 * - Prevents cross-platform filename collisions (e.g. dual-arch macOS `.app.tar.gz` bundles).
 * - Emits installer-specific Tauri v2 platform keys (`windows-x86_64-nsis`, `windows-x86_64-msi`,
 *   `darwin-aarch64-app`/`darwin-aarch64`, `darwin-x86_64-app`/`darwin-x86_64`,
 *   `linux-x86_64-appimage`, `linux-x86_64-deb`, `linux-x86_64-rpm`) without ambiguous Linux/Windows
 *   bare fallbacks so `.deb`/`.rpm`/`.msi` clients never download an incompatible bundle format.
 * - Fails loudly if any expected platform or signed installer bundle is missing.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const PLACEHOLDER_MINISIGN_PUBKEY_LINE =
  "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";

const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/**
 * Decodes a base64-encoded (or raw two-line) Tauri minisign Ed25519 public key.
 */
export function parseMinisignPublicKey(encoded, { allowPlaceholder = false } = {}) {
  if (!encoded || typeof encoded !== "string" || !encoded.trim()) {
    throw new Error("Updater Ed25519 public key is empty.");
  }

  let text = encoded.trim();
  if (!text.startsWith("untrusted comment:")) {
    text = Buffer.from(text, "base64").toString("utf8");
  }

  const lines = text
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

  if (lines.length < 2 || !lines[0].startsWith("untrusted comment:")) {
    throw new Error("Minisign public key must contain an 'untrusted comment:' line and key payload.");
  }

  const keyLine = lines[1];
  if (!allowPlaceholder && keyLine === PLACEHOLDER_MINISIGN_PUBKEY_LINE) {
    throw new Error(
      "Refusing to publish release with placeholder updater public key. Configure TAURI_UPDATER_PUBKEY or replace plugins.updater.pubkey in src-tauri/tauri.conf.json.",
    );
  }

  const raw = Buffer.from(keyLine, "base64");
  if (raw.length !== 42) {
    throw new Error(`Invalid minisign public key length: expected 42 bytes, got ${raw.length}.`);
  }
  if (raw[0] !== 0x45 || raw[1] !== 0x64) {
    throw new Error("Minisign public key must use Ed25519 algorithm identifier ('Ed').");
  }

  const keyId = raw.subarray(2, 10);
  const rawPubKey = raw.subarray(10, 42);
  const keyObject = crypto.createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, rawPubKey]),
    format: "der",
    type: "spki",
  });

  return {
    comment: lines[0],
    keyLine,
    keyId,
    rawPubKey,
    keyObject,
  };
}

/**
 * Cryptographically verifies a Tauri minisign `.sig` string (base64-encoded or raw 4-line text)
 * against `artifactBytes` and a parsed minisign Ed25519 public key.
 */
export function verifyMinisignSignature(artifactBytes, signatureText, parsedPubKey) {
  if (!signatureText || typeof signatureText !== "string" || !signatureText.trim()) {
    throw new Error("Signature content is empty.");
  }

  let decoded = signatureText.trim();
  if (!decoded.startsWith("untrusted comment:")) {
    decoded = Buffer.from(decoded, "base64").toString("utf8");
  }

  const lines = decoded
    .replace(/\r\n/g, "\n")
    .split("\n")
    .filter((l) => l.length > 0);

  if (lines.length < 4) {
    throw new Error(`Invalid minisign signature: expected 4 lines, got ${lines.length}.`);
  }
  if (!lines[0].startsWith("untrusted comment:")) {
    throw new Error("Invalid minisign signature: missing untrusted comment header.");
  }
  if (!lines[2].startsWith("trusted comment: ")) {
    throw new Error("Invalid minisign signature: missing 'trusted comment: ' line.");
  }

  const sigBlock = Buffer.from(lines[1].trim(), "base64");
  if (sigBlock.length !== 74) {
    throw new Error(`Invalid minisign signature block length: expected 74 bytes, got ${sigBlock.length}.`);
  }

  const alg = sigBlock.subarray(0, 2).toString("ascii");
  const sigKeyId = sigBlock.subarray(2, 10);
  const sigBytes = sigBlock.subarray(10, 74);

  if (!sigKeyId.equals(parsedPubKey.keyId)) {
    throw new Error(
      `Signature key ID (${sigKeyId.toString("hex")}) does not match embedded updater public key ID (${parsedPubKey.keyId.toString("hex")}).`,
    );
  }

  let messageToVerify;
  if (alg === "ED") {
    // Minisign prehashed mode: BLAKE2b-512(artifactBytes)
    messageToVerify = crypto.createHash("blake2b512").update(artifactBytes).digest();
  } else if (alg === "Ed") {
    // Minisign legacy mode: raw artifactBytes
    messageToVerify = artifactBytes;
  } else {
    throw new Error(`Unsupported minisign signature algorithm '${alg}'.`);
  }

  const dataOk = crypto.verify(null, messageToVerify, parsedPubKey.keyObject, sigBytes);
  if (!dataOk) {
    throw new Error("Ed25519 signature verification failed for artifact payload.");
  }

  const trustedComment = lines[2].slice("trusted comment: ".length);
  const globalSig = Buffer.from(lines[3].trim(), "base64");
  if (globalSig.length !== 64) {
    throw new Error(`Invalid minisign global signature length: expected 64 bytes, got ${globalSig.length}.`);
  }

  const globalPayload = Buffer.concat([sigBytes, Buffer.from(trustedComment, "utf8")]);
  const globalOk = crypto.verify(null, globalPayload, parsedPubKey.keyObject, globalSig);
  if (!globalOk) {
    throw new Error("Ed25519 global signature verification failed for minisign trusted comment.");
  }

  return {
    algorithm: alg,
    trustedComment,
  };
}

/**
 * Extracts release notes for `tag` from `CHANGELOG.md`, falling back to `GitQuay <tag>`.
 */
export function extractChangelogNotes(changelogPath, tag) {
  if (!changelogPath || !fs.existsSync(changelogPath)) {
    return `GitQuay ${tag}`;
  }
  const raw = fs.readFileSync(changelogPath, "utf8").replace(/\r\n/g, "\n");
  const escapedTag = tag.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const headingRe = new RegExp(
    `^## \\[${escapedTag}\\][^\\n]*\\n([\\s\\S]*?)(?=\\n## \\[|(?![\\s\\S]))`,
    "m",
  );
  const match = raw.match(headingRe);
  if (match && match[1].trim()) {
    return match[1].trim();
  }
  return `GitQuay ${tag}`;
}

/**
 * Derives a WiX-compatible MSI `ProductVersion` (`MAJOR.MINOR.PATCH.BUILD`) from a GitQuay
 * semantic version string while preserving the app's full semver (e.g. `1.2.3-qa.4` -> `1.2.3.4`,
 * `1.2.3` -> `1.2.3.0`).
 *
 * WiX enforces: MAJOR <= 255, MINOR <= 255, PATCH <= 65535, BUILD <= 65535.
 */
export function deriveWixInstallerVersion(semverVersion) {
  if (!semverVersion || typeof semverVersion !== "string") {
    throw new Error("Version must be a non-empty string.");
  }
  const clean = semverVersion.trim().replace(/^v/, "");
  const [core, prerelease] = clean.split("-", 2);
  const parts = core.split(".");
  if (parts.length !== 3 || parts.some((p) => !/^\d+$/.test(p))) {
    throw new Error(`Invalid semantic version '${semverVersion}' for WiX MSI derivation.`);
  }
  const major = Number.parseInt(parts[0], 10);
  const minor = Number.parseInt(parts[1], 10);
  const patch = Number.parseInt(parts[2], 10);
  if (major > 255 || minor > 255 || patch > 65535) {
    throw new Error(
      `Version '${semverVersion}' exceeds WiX ProductVersion limits (major/minor <= 255, patch <= 65535).`,
    );
  }

  let build = 0;
  if (prerelease) {
    const numericTokens = prerelease.match(/\d+/g);
    if (numericTokens && numericTokens.length > 0) {
      build = Number.parseInt(numericTokens[numericTokens.length - 1], 10);
    }
    if (!Number.isInteger(build) || build < 0 || build > 65535) {
      throw new Error(
        `Prerelease numeric identifier in '${semverVersion}' exceeds WiX build limit (0..65535).`,
      );
    }
  }

  return `${major}.${minor}.${patch}.${build}`;
}

/**
 * Returns the expected signed updater bundle specification for each platform and release channel.
 *
 * Both Stable and QA publish signed Windows NSIS and MSI bundles so Windows MSI users can switch
 * cleanly between Stable and QA channels without missing a matching `windows-x86_64-msi` target.
 */
export function getExpectedPlatformBundles(channel) {
  if (channel !== "stable" && channel !== "qa") {
    throw new Error(`Invalid channel '${channel}'. Expected 'stable' or 'qa'.`);
  }
  return {
    "windows-x86_64": [
      {
        label: "Windows NSIS installer",
        manifestKeys: ["windows-x86_64-nsis"],
        matchSig: (file) => file.endsWith(".exe.sig"),
      },
      {
        label: "Windows MSI installer",
        manifestKeys: ["windows-x86_64-msi"],
        matchSig: (file) => file.endsWith(".msi.sig"),
      },
    ],
    "darwin-aarch64": [
      {
        label: "macOS Apple Silicon app bundle",
        manifestKeys: ["darwin-aarch64-app", "darwin-aarch64"],
        matchSig: (file) => file.endsWith(".app.tar.gz.sig"),
      },
    ],
    "darwin-x86_64": [
      {
        label: "macOS Intel app bundle",
        manifestKeys: ["darwin-x86_64-app", "darwin-x86_64"],
        matchSig: (file) => file.endsWith(".app.tar.gz.sig"),
      },
    ],
    "linux-x86_64": [
      {
        label: "Linux AppImage bundle",
        manifestKeys: ["linux-x86_64-appimage"],
        matchSig: (file) => file.endsWith(".AppImage.sig"),
      },
      {
        label: "Linux Debian (.deb) package",
        manifestKeys: ["linux-x86_64-deb"],
        matchSig: (file) => file.endsWith(".deb.sig"),
      },
      {
        label: "Linux RPM (.rpm) package",
        manifestKeys: ["linux-x86_64-rpm"],
        matchSig: (file) => file.endsWith(".rpm.sig"),
      },
    ],
  };
}

/**
 * Builds `latest.json`, verifies every signature against `pubkey`, checks for filename
 * collisions, copies all assets into `uploadDir`, and writes `latest.json` + `release-notes.md`.
 */
export function generateVerifiedUpdateManifest({
  artifactsDir,
  uploadDir,
  tag,
  version,
  channel,
  repo,
  pubkey,
  changelogPath = null,
  pubDate = new Date().toISOString(),
  allowPlaceholderPubkey = false,
}) {
  if (channel !== "stable" && channel !== "qa") {
    throw new Error(`Invalid channel '${channel}'. Expected 'stable' or 'qa'.`);
  }
  const parsedPubKey = parseMinisignPublicKey(pubkey, {
    allowPlaceholder: allowPlaceholderPubkey,
  });

  const expectedByPlatform = getExpectedPlatformBundles(channel);
  fs.mkdirSync(uploadDir, { recursive: true });

  const notes = extractChangelogNotes(changelogPath, tag);
  fs.writeFileSync(path.join(uploadDir, "release-notes.md"), `${notes}\n`, "utf8");

  const copiedFilesOrigin = new Map();
  const platforms = {};

  for (const [platformKey, bundleSpecs] of Object.entries(expectedByPlatform)) {
    const dirName = `release-${platformKey}`;
    const fullDir = path.join(artifactsDir, dirName);
    if (!fs.existsSync(fullDir) || !fs.statSync(fullDir).isDirectory()) {
      throw new Error(`Missing required platform artifact directory: ${dirName}`);
    }

    const files = fs
      .readdirSync(fullDir)
      .filter((f) => fs.statSync(path.join(fullDir, f)).isFile())
      .sort();

    // Copy all files to uploadDir and fail on any cross-platform filename collision
    for (const file of files) {
      if (copiedFilesOrigin.has(file)) {
        throw new Error(
          `Asset filename collision detected: '${file}' exists in both '${copiedFilesOrigin.get(file)}' and '${platformKey}'. Rename platform assets uniquely before publishing.`,
        );
      }
      copiedFilesOrigin.set(file, platformKey);
      fs.copyFileSync(path.join(fullDir, file), path.join(uploadDir, file));
    }

    const sigFiles = files.filter((f) => f.endsWith(".sig"));

    for (const spec of bundleSpecs) {
      const matchingSigs = sigFiles.filter(spec.matchSig);
      if (matchingSigs.length === 0) {
        throw new Error(
          `Missing required signed artifact for ${platformKey} (${spec.label}) in ${dirName}.`,
        );
      }
      if (matchingSigs.length > 1) {
        throw new Error(
          `Ambiguous signed artifacts for ${platformKey} (${spec.label}): ${matchingSigs.join(", ")}.`,
        );
      }

      const sigFile = matchingSigs[0];
      const bundleFile = sigFile.slice(0, -4);
      if (!files.includes(bundleFile)) {
        throw new Error(
          `Found signature '${sigFile}' in ${dirName} without matching bundle file '${bundleFile}'.`,
        );
      }

      const sigContent = fs.readFileSync(path.join(fullDir, sigFile), "utf8").trim();
      const artifactBytes = fs.readFileSync(path.join(fullDir, bundleFile));
      verifyMinisignSignature(artifactBytes, sigContent, parsedPubKey);

      const entry = {
        signature: sigContent,
        url: `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(bundleFile)}`,
      };
      for (const manifestKey of spec.manifestKeys) {
        platforms[manifestKey] = entry;
      }
    }
  }

  const manifest = {
    version,
    notes,
    pub_date: pubDate,
    platforms,
  };

  fs.writeFileSync(
    path.join(uploadDir, "latest.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
    "utf8",
  );

  return {
    manifest,
    notes,
    uploadedFiles: Array.from(copiedFilesOrigin.keys()).sort(),
  };
}

function parseCliArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg.startsWith("--")) {
      const eq = arg.indexOf("=");
      if (eq > 0) {
        opts[arg.slice(2, eq)] = arg.slice(eq + 1);
      } else {
        const key = arg.slice(2);
        const val = argv[i + 1];
        if (!val || val.startsWith("--")) {
          throw new Error(`Missing value for --${key}`);
        }
        opts[key] = val;
        i++;
      }
    }
  }
  return opts;
}

const isMain =
  process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));

if (isMain) {
  const opts = parseCliArgs(process.argv.slice(2));
  const result = generateVerifiedUpdateManifest({
    artifactsDir: opts["artifacts-dir"] || "release-artifacts",
    uploadDir: opts["upload-dir"] || "release-upload",
    tag: opts.tag || process.env.TAG,
    version: opts.version || process.env.VERSION,
    channel: opts.channel || process.env.CHANNEL,
    repo: opts.repo || process.env.REPO,
    pubkey: opts.pubkey || process.env.EFFECTIVE_UPDATER_PUBKEY,
    changelogPath: opts.changelog || "CHANGELOG.md",
  });
  console.log("Verified & generated latest.json:", JSON.stringify(result.manifest, null, 2));
}
