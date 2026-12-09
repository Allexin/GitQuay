#!/usr/bin/env bash
set -euo pipefail

# GitQuay cross-platform release helper (macOS / Linux).
#
# Usage:
#   scripts/release.sh --channel <stable|qa> --version <ver> [--notes-file <changelog.md>] [--dry-run] [--skip-push]
#
# Bumps src-tauri/tauri.conf.json, src-tauri/Cargo.toml, and package.json, updates CHANGELOG.md,
# commits with the AIDE co-author trailer, tags v<ver>, pushes, and creates a draft GitHub Release
# via `gh release` so GitHub Actions can build, sign, verify, upload latest.json, and publish atomically.

CHANNEL=""
VERSION=""
NOTES_FILE=""
DRY_RUN=0
SKIP_PUSH=0

usage() {
  cat <<'EOF'
Usage: scripts/release.sh --channel <stable|qa> --version <ver> [--notes-file <changelog.md>] [--dry-run] [--skip-push]

Options:
  --channel <stable|qa>       Target GitHub Releases channel (required)
  --version <ver>             Semantic version (e.g. 1.0.0 for stable, 1.0.0-qa.1 for qa; leading 'v' optional)
  --notes-file <path>         Path to Markdown release notes file (optional; defaults to git log draft)
  --dry-run                   Validate and print planned actions without modifying files, git, or GitHub
  --skip-push                 Create local commit and tag only; skip git push and gh release
  -h, --help                  Show this help message
EOF
}

run_git() {
  LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_EDITOR=true \
    git -c core.quotePath=false -c color.ui=never "$@"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --channel)
      [[ $# -ge 2 ]] || { echo "Error: missing value for --channel" >&2; exit 1; }
      CHANNEL="$2"
      shift 2
      ;;
    --channel=*)
      CHANNEL="${1#*=}"
      shift
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "Error: missing value for --version" >&2; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${1#*=}"
      shift
      ;;
    --notes-file)
      [[ $# -ge 2 ]] || { echo "Error: missing value for --notes-file" >&2; exit 1; }
      NOTES_FILE="$2"
      shift 2
      ;;
    --notes-file=*)
      NOTES_FILE="${1#*=}"
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --skip-push)
      SKIP_PUSH=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: unknown argument '$1'. Use --help for usage." >&2
      exit 1
      ;;
  esac
done

CHANNEL="$(printf '%s' "$CHANNEL" | tr '[:upper:]' '[:lower:]')"
if [[ "$CHANNEL" != "stable" && "$CHANNEL" != "qa" ]]; then
  echo "Error: --channel must be 'stable' or 'qa' (got '${CHANNEL}')." >&2
  exit 1
fi

if [[ -z "$VERSION" ]]; then
  echo "Error: --version is required." >&2
  exit 1
fi

CLEAN_VERSION="${VERSION#v}"

if [[ "$CHANNEL" == "stable" ]]; then
  if [[ ! "$CLEAN_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Error: stable channel version '$VERSION' must match MAJOR.MINOR.PATCH (e.g. 1.0.0)." >&2
    exit 1
  fi
else
  if [[ ! "$CLEAN_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+-[A-Za-z0-9.-]+$ ]]; then
    echo "Error: qa channel version '$VERSION' must include a prerelease suffix (e.g. 1.0.0-qa.1)." >&2
    exit 1
  fi
fi

TAG_NAME="v${CLEAN_VERSION}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "$ROOT_DIR"

TAURI_CONF="${ROOT_DIR}/src-tauri/tauri.conf.json"
CARGO_TOML="${ROOT_DIR}/src-tauri/Cargo.toml"
PACKAGE_JSON="${ROOT_DIR}/package.json"
CHANGELOG="${ROOT_DIR}/CHANGELOG.md"

for req in "$TAURI_CONF" "$CARGO_TOML" "$PACKAGE_JSON"; do
  if [[ ! -f "$req" ]]; then
    echo "Error: required manifest not found: $req" >&2
    exit 1
  fi
done

RELEASE_NOTES=""
TEMP_NOTES_FILE=""
cleanup() {
  if [[ -n "$TEMP_NOTES_FILE" && -f "$TEMP_NOTES_FILE" ]]; then
    rm -f "$TEMP_NOTES_FILE"
  fi
}
trap cleanup EXIT

if [[ -n "$NOTES_FILE" ]]; then
  if [[ ! -f "$NOTES_FILE" ]]; then
    echo "Error: notes file not found: $NOTES_FILE" >&2
    exit 1
  fi
  RELEASE_NOTES="$(cat "$NOTES_FILE")"
  if [[ -z "${RELEASE_NOTES//[[:space:]]/}" ]]; then
    echo "Error: notes file '$NOTES_FILE' is empty." >&2
    exit 1
  fi
else
  LAST_TAG="$(run_git describe --tags --abbrev=0 2>/dev/null || true)"
  if [[ -n "$LAST_TAG" ]]; then
    RELEASE_NOTES="$(run_git log "${LAST_TAG}..HEAD" --pretty=format:'- %s (%h)')"
  else
    RELEASE_NOTES="$(run_git log -n 20 --pretty=format:'- %s (%h)')"
  fi
  if [[ -z "${RELEASE_NOTES//[[:space:]]/}" ]]; then
    RELEASE_NOTES="- Release ${TAG_NAME}"
  fi
fi

# Machine-readable status check using porcelain v2 with NUL termination
STATUS_BYTES="$(run_git status --porcelain=v2 -z | wc -c | tr -d '[:space:]')"
if [[ "$STATUS_BYTES" -gt 0 ]]; then
  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "Warning: working tree has uncommitted changes (allowed during --dry-run)." >&2
  else
    echo "Error: working tree is not clean. Commit or clean changes before releasing." >&2
    exit 1
  fi
fi

if [[ -n "$(run_git tag -l "$TAG_NAME")" ]]; then
  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "Warning: git tag '${TAG_NAME}' already exists locally." >&2
  else
    echo "Error: git tag '${TAG_NAME}' already exists." >&2
    exit 1
  fi
fi

RELEASE_DATE="$(date -u +%Y-%m-%d)"
if [[ "$CHANNEL" == "qa" ]]; then
  CHANNEL_LABEL="QA"
  RELEASE_TITLE="GitQuay ${TAG_NAME} (QA)"
  UPDATER_ENDPOINT="https://github.com/Allexin/GitQuay/releases/download/qa/latest.json"
  GH_CHANNEL_FLAGS=(--draft --prerelease)
else
  CHANNEL_LABEL="Stable"
  RELEASE_TITLE="GitQuay ${TAG_NAME}"
  UPDATER_ENDPOINT="https://github.com/Allexin/GitQuay/releases/latest/download/latest.json"
  GH_CHANNEL_FLAGS=(--draft)
fi

CHANGELOG_SECTION="## [${TAG_NAME}] - ${RELEASE_DATE} (${CHANNEL_LABEL})

${RELEASE_NOTES}"

if [[ "$DRY_RUN" -eq 1 ]]; then
  echo "=== GitQuay Release Dry Run ==="
  echo "Channel:          ${CHANNEL}"
  echo "Version:          ${CLEAN_VERSION}"
  echo "Tag:              ${TAG_NAME}"
  echo "Updater Endpoint: ${UPDATER_ENDPOINT}"
  echo ""
  echo "Manifests to bump:"
  echo "  - src-tauri/tauri.conf.json -> version = \"${CLEAN_VERSION}\""
  echo "  - src-tauri/Cargo.toml      -> [package] version = \"${CLEAN_VERSION}\""
  echo "  - package.json              -> version = \"${CLEAN_VERSION}\""
  echo "  - CHANGELOG.md              -> prepend section:"
  echo "${CHANGELOG_SECTION}"
  echo ""
  echo "Planned commit message:"
  echo "release: ${TAG_NAME} (${CHANNEL})"
  echo ""
  echo "Co-Authored-By: AIDE <aide@basov.link>"
  echo ""
  echo "Planned tag command:"
  echo "  git tag -a ${TAG_NAME} -m \"${RELEASE_TITLE}\""
  echo ""
  echo "Planned publish commands (draft until CI uploads signed assets + latest.json):"
  echo "  git push origin HEAD"
  echo "  git push origin ${TAG_NAME}"
  echo "  gh release create ${TAG_NAME} --title \"${RELEASE_TITLE}\" ${GH_CHANNEL_FLAGS[*]} --notes-file <notes-file>"
  echo ""
  echo "Dry run complete. Zero files modified."
  exit 0
fi

if ! command -v node >/dev/null 2>&1; then
  echo "Error: 'node' is required to update release manifests safely." >&2
  exit 1
fi

echo "Bumping manifests to ${CLEAN_VERSION} (${CHANNEL})..."

CLEAN_VERSION="$CLEAN_VERSION" \
TAURI_CONF="$TAURI_CONF" \
CARGO_TOML="$CARGO_TOML" \
PACKAGE_JSON="$PACKAGE_JSON" \
CHANGELOG="$CHANGELOG" \
CHANGELOG_SECTION="$CHANGELOG_SECTION" \
node - <<'NODE'
const fs = require("fs");

const ver = process.env.CLEAN_VERSION;
const tauriConfPath = process.env.TAURI_CONF;
const cargoTomlPath = process.env.CARGO_TOML;
const packageJsonPath = process.env.PACKAGE_JSON;
const changelogPath = process.env.CHANGELOG;
const changelogSection = process.env.CHANGELOG_SECTION;

function updateJsonVersion(filePath) {
  const raw = fs.readFileSync(filePath, "utf8");
  const re = /^(\s*"version"\s*:\s*")([^"]+)(")/m;
  if (!re.test(raw)) {
    throw new Error(`Could not locate top-level version field in ${filePath}`);
  }
  const updated = raw.replace(re, `$1${ver}$3`);
  fs.writeFileSync(filePath, updated, "utf8");
}

function updateCargoVersion(filePath) {
  const lines = fs.readFileSync(filePath, "utf8").replace(/\r\n/g, "\n").split("\n");
  let inPackage = false;
  let replaced = false;
  for (let i = 0; i < lines.length; i++) {
    const sectionMatch = lines[i].match(/^\s*\[(.+)\]\s*$/);
    if (sectionMatch) {
      inPackage = sectionMatch[1].trim() === "package";
    } else if (inPackage && !replaced && /^\s*version\s*=\s*"[^"]+"/.test(lines[i])) {
      lines[i] = lines[i].replace(/^(\s*version\s*=\s*")([^"]+)(".*)$/, `$1${ver}$3`);
      replaced = true;
    }
  }
  if (!replaced) {
    throw new Error(`Could not locate [package] version in ${filePath}`);
  }
  fs.writeFileSync(filePath, lines.join("\n"), "utf8");
}

function updateChangelog(filePath) {
  const header = "# Changelog\n\nAll notable changes to GitQuay are documented in this file.\n";
  let content;
  if (!fs.existsSync(filePath)) {
    content = `${header}\n${changelogSection}\n`;
  } else {
    const existing = fs.readFileSync(filePath, "utf8").replace(/\r\n/g, "\n");
    const idx = existing.search(/^## \[/m);
    if (idx >= 0) {
      const prefix = existing.slice(0, idx).trimEnd();
      const rest = existing.slice(idx);
      content = `${prefix}\n\n${changelogSection}\n\n${rest}`;
    } else {
      content = `${existing.trimEnd()}\n\n${changelogSection}\n`;
    }
  }
  fs.writeFileSync(filePath, content, "utf8");
}

updateJsonVersion(tauriConfPath);
updateCargoVersion(cargoTomlPath);
updateJsonVersion(packageJsonPath);
updateChangelog(changelogPath);
NODE

# Stage manifests using NUL-delimited stdin pathspecs
printf '%s\0' \
  "src-tauri/tauri.conf.json" \
  "src-tauri/Cargo.toml" \
  "package.json" \
  "CHANGELOG.md" \
  | run_git add --pathspec-from-file=- --pathspec-file-nul

run_git commit -m "release: ${TAG_NAME} (${CHANNEL})" -m "Co-Authored-By: AIDE <aide@basov.link>"
run_git tag -a "$TAG_NAME" -m "$RELEASE_TITLE"

if [[ "$SKIP_PUSH" -eq 1 ]]; then
  echo "Created local release commit and tag ${TAG_NAME} (--skip-push set)."
  exit 0
fi

if ! command -v gh >/dev/null 2>&1; then
  echo "Error: GitHub CLI 'gh' is required to publish the GitHub Release. Install gh or rerun with --skip-push." >&2
  exit 1
fi

run_git push origin HEAD
run_git push origin "$TAG_NAME"

EFFECTIVE_NOTES="$NOTES_FILE"
if [[ -z "$EFFECTIVE_NOTES" ]]; then
  TEMP_NOTES_FILE="$(mktemp)"
  printf '%s\n' "$RELEASE_NOTES" > "$TEMP_NOTES_FILE"
  EFFECTIVE_NOTES="$TEMP_NOTES_FILE"
fi

gh release create "$TAG_NAME" \
  --title "$RELEASE_TITLE" \
  "${GH_CHANNEL_FLAGS[@]}" \
  --notes-file "$EFFECTIVE_NOTES"

echo "Created draft GitHub Release for GitQuay ${TAG_NAME} (${CHANNEL}). GitHub Actions will build, sign, verify, attach latest.json, and publish automatically."
