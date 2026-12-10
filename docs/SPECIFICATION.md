# GitQuay — Technical Specification

> **Version:** 1.0  
> **Repository:** `git@github.com:Allexin/GitQuay.git`  
> **Target Stack:** Tauri v2 (Rust backend + React 19 / TypeScript / Tailwind CSS frontend)  
> **Target Platforms:** Cross-platform — Windows 10/11 x64 (primary), macOS (Apple Silicon / Intel), Linux x64

---

## 1. Product Vision & Design Principles

**GitQuay** is a modern, universal desktop Git client designed for **effortless day-to-day version control**, **transactional merges with guaranteed rollback**, and **pluggable game-engine integration** (starting with Unreal Engine and generic Git repositories, with clean extensibility for Unity and other engines).

### Core Pillars
1. **Simplicity First:** Users operate in clear, goal-oriented workflows (*Update from Server*, *Send to Server*, *Switch Branch*, *Integrate*, *Review*, *Rollback*) instead of wrestling with raw Git plumbing.
2. **Zero-Stash Transactional Safety:** Pulling, integrating, or switching branches with local modifications is strictly transactional, inspectable, and **100% reversible** (on user cancel or after a crash) — **without ever touching `git stash`**.
3. **Structured Error Handling Everywhere:** Every stage (Git, filesystem, OS file locks, network/SSH, engine tools, external providers) produces typed, actionable errors with concrete recovery actions — never swallowed, never cryptic raw stderr dumps.
4. **Universal Core + Pluggable `EngineAdapter` Layer:** Core Git workflows are completely engine-agnostic. Engine-specific capabilities (editor guards, launchers, build tools, binary asset diff/merge, live editor plugin) live behind a clean internal `EngineAdapter` trait.
5. **Zero Host Pollution:** GitQuay never mutates global `~/.gitconfig` for diff/merge tools or modifies bundled Git system configs destructively; all tool overrides are passed per invocation via `-c key=value`.

### Explicitly Out of Scope
- `git stash` as an internal mechanism (strictly forbidden).
- Cloud folder binary synchronization.
- AI / LLM code review.
- Custom forks of `git-lfs` or binary asset deprecation scanners.
- Widget-hiding UI role presets.

---

## 2. Feature Scope

### 2.1. Core & Extended Git Workflows
- **Multi-Project Workspace:** Manage multiple repositories/projects in one window (sidebar switcher), persisted in `%AppData%/GitQuay/projects.json`.
- **Live Status & Background Polling:**
  - Debounced Git metadata filesystem watcher (`.git/` refs, index, HEAD, and GitQuay state) for lightweight external Git change detection without watching large working trees.
  - Configurable periodic lightweight remote check (`git ls-remote`) -> automatic `git fetch` when remote HEAD advances.
  - Online/offline connectivity badge and accurate ahead/behind counts.
- **Transactional Pull / Update from Server:**
  - Zero-stash snapshot (`refs/gitquay/tx/*` + atomic journal).
  - Visual conflict resolution (*Keep Local*, *Use Server*, *3-Way Merge Tool*) with categorized update summary (*Conflicts*, *Auto-Merged*, *Updated*, *Added*, *Deleted*, *Renamed*).
  - **Apply** or **Cancel & Rollback** to byte-for-byte pre-operation state.
  - Automatic crash recovery on startup if a transaction was interrupted.
- **Commit & Push (*Send to Server*):**
  - Searchable file tree or grouped flat list (`Content`, `Source`, `Other`, `Local Ignore`).
  - Per-repo **Local Ignore** list (`.git/gitquay/ignore`) to keep local-only scratch files unchecked/separated without modifying `.gitignore`.
  - Inline text/code diff preview and external diff launcher.
  - Optional automatic commit message prefix from current branch / task key (e.g., `PROJ-123 #comment `).
  - Commit & Push, Commit Only, and Push Existing Unpushed Commits.
  - Explicit detection of non-fast-forward push rejections with one-click *"Update from Server First"*.
- **Local Changes & Safe Revert:**
  - View working tree changes, open in Explorer, view diff, batch revert tracked files and delete untracked files (guarded by confirmation and engine-running check).
- **Branch Management & Naming Conventions:**
  - Categorized branch tree: **Favorites**, **My Tasks** (from Task Tracker), **Local**, **Remotes**, with instant text filtering.
  - Create & push branch, delete local branch, switch branch (with pre-flight conflict check), **Diff with Branch**.
  - **Configurable Branch Naming Rules (`branchNaming` in `gitquay.json`):**
    - Declarative templates with placeholders: `{taskKey}`, `{user}` (user handle, overridable in settings), `{name}` with case transforms (`{name:PascalCase}`, `{name:kebab}`, `{name:snake}`), and `{date}` (`YYYYMMDD`).
    - Example Project A: `feature/{taskKey}`, `bugfix/{taskKey}` (auto-selecting template by task type when creating from a tracker task).
    - Example Project B: `{user}/{name:PascalCase}` (e.g., `Allex/FixVehicleCrash`).
    - Optional `validationRegex`, `validationHint`, and `strict` mode (soft warning vs hard block), with live preview in the Create Branch dialog. Falls back to free-text Git-ref-validated input when not configured.
  - **Integrate:**
    - *Integrate Branch into Current* (uses the same Zero-Stash Transaction Engine, with optional "older file" warning).
    - *Integrate Current into Branch* (push current branch to target remote branch with explicit confirmation).
- **Commit History & Reset to Commit:**
  - Browse `--first-parent` commit history with commit details and changed files list.
  - Safe **Reset to Commit** (`git reset --mixed`) with confirmation.
- **Code Review (Branch / Commit Range):**
  - Select branch -> select contiguous commit range -> inspect aggregated changed files with inline text diff and external/engine asset diff.
- **Clone Project Wizard:**
  - Clipboard URL auto-detection (SSH / HTTPS).
  - SSH key discovery & generation (`ed25519` via `ssh-keygen`), automatic `~/.ssh/config` setup, copy public key & link to provider SSH settings.
  - Remote branch listing (`git ls-remote --heads`) with filterable selection.
  - Smart project root detection via `git ls-tree` and registered `EngineAdapter`s (select `.uproject`, Unity project root, or repo root).
  - Cancellable clone/pull with real-time progress bar.
- **Standard Git LFS Locks (Optional):**
  - View active locks (`git lfs locks --json`), display lock owner in Changes/Commit view, lock/unlock selected files, optional auto-unlock on commit/revert. Uses standard Git LFS only.

### 2.2. Pluggable Engine Integration (`EngineAdapter`)
- **Generic Git Adapter (`generic`):** Default fallback for any Git repository (Open Folder, Open Terminal, Open in IDE).
- **Unreal Engine Adapter (`unreal`):**
  - `.uproject` JSON parsing & `EngineAssociation` resolution (per-project override -> Windows Registry -> non-blocking picker).
  - Process-based **UE Editor Running Guard** before Pull, Integrate, Switch Branch, Revert, or Plugin Install.
  - Quick Actions: *Open in Unreal Editor* (focuses existing window if running), *Start Standalone* (`/game`), *Open `.sln`*, *Generate Project Files*, *Build Project* (`UnrealBuildTool`).
  - **Hybrid `.uasset` / `.umap` Diff & 3-Way Merge:**
    - When UE Editor is running & connected: instant live diff via `GitQuayEditorPlugin` (`IAssetTools::DiffAssets`).
    - When UE Editor is closed (or 3-way merge during Pull): built-in CLI subcommand `gitquay merge-proxy` wrapping `UnrealEditor.exe <uproject> -diff <Remote> <Local> [<Base> <Merged>]` with isolated per-invocation temp directories and accurate save verification.
  - **`GitQuayEditorPlugin` (UE Editor Plugin) & Dual-Protocol Support:**
    - Single plugin in the Unreal project supports **both** protocols over one shared AssetRegistry/AssetTools core:
      - Primary: Localhost TCP newline-delimited JSON-RPC (`127.0.0.1`, port `50515`) for GitQuay — instant online/offline heartbeat, batched World Partition metadata lookup (`__ExternalActors__` / `__ExternalObjects__` -> `ActorLabel`, `AssetClass`, `OuterMap`) preferring `FAssetData` Asset Registry tags without blocking `UObject` loads, open asset/diff in Editor, Slate `OnWindowClosed` temp asset cleanup, one-click plugin installer/updater.
      - Legacy compatibility transport (`// TODO(remove-2027-12)`): UDP port `50505` (`0xFD`/`0xFE`/`0x00` framing) so the legacy client also works with the same single plugin in the engine, AND GitQuay's `UnrealAdapter` likewise listens on UDP `50505` as a fallback for projects still running the old plugin. Zero duplicate plugins in the engine.
  - Post-update hook: optional `.sln` regeneration when `.cpp`/`.h`/`.cs` files are added or deleted.
- **Unity Adapter (`unity`, Planned Extension):**
  - Clean extension point requiring no core/UI changes: `ProjectSettings/ProjectVersion.txt` detection, `Unity.exe` process guard, *Open in Unity*, `UnityYAMLMerge.exe` for `.unity`/`.prefab`/`.asset`, and `.meta` file pairing.

### 2.3. Custom Scripts
- Dynamic views populated recursively (preserving subfolder hierarchy) from:
  - Global scripts: `<AppDir>/scripts/` (`.bat`, `.cmd`, `.ps1` on Windows; `.sh` on macOS/Linux), auto-seeded non-destructively on first launch with default DGS-compatible Unreal & cross-platform terminal scripts without overwriting user edits.
  - Project scripts: `<ProjectDir>/.gitquay/scripts/`
- **Manifest & Sidecar Filtering (`scripts.json` & `<script>.json`):**
  - Optional root `scripts.json` manifest supporting exact paths, `*`, and `**` glob rules plus per-script `<script-filename>.json` sidecar overrides (`adapters`, `platforms`, `label`, `description`, `confirm`, `requiresEditorClosed`).
  - Scripts without a matching manifest entry default to `adapters: ["*"]`, `platforms: ["*"]`, `confirm: false`, `requiresEditorClosed: false`.
  - Scripts with `requiresEditorClosed: true` are guarded on the backend via `EngineAdapter::is_editor_running`.
- Standardized environment variables (`GITQUAY_REPO_PATH`, `GITQUAY_PROJECT_PATH`, `GITQUAY_PROJECT_FILE`, `GITQUAY_PROJECT_NAME`, `GITQUAY_GIT_EXE`, plus adapter-provided vars like `GITQUAY_ADAPTER_ID`, `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`, `GITQUAY_UBT_EXE`).
  - **Managed UBT Invocation Contract (`UnrealAdapter`):** `GITQUAY_UBT_EXE` always points to a directly executable binary or wrapper (native `UnrealBuildTool`, `RunUBT.*`, `Build.*`, or a managed runtime fallback such as `dotnet` for UE5 `UnrealBuildTool.dll` or `mono` for Unix UE4 `UnrealBuildTool.exe`). Whenever `GITQUAY_UBT_EXE` resolves to a managed runtime (`dotnet` or `mono`), GitQuay also exports `GITQUAY_UBT_ASSEMBLY` with the assembly path to pass as the first argument (alongside `GITQUAY_UBT_DLL` / `GITQUAY_DOTNET_EXE` or `GITQUAY_MONO_EXE` when applicable), so scripts can invoke UBT uniformly across all layouts by prepending `$GITQUAY_UBT_ASSEMBLY` if non-empty.
- Live streaming output in the Operation Drawer with full process-tree termination on Stop (Windows Job Objects on Windows; process group `SIGTERM`/`SIGKILL` on Unix).

### 2.4. Extensible Task Tracker Providers
- Configured in repository `gitquay.json` (with automatic fallback to `dgs.json` for seamless compatibility with existing repositories) + per-user settings declared by the repo config (secrets such as API tokens stored securely in Windows Credential Manager; optional per-user HTTP/HTTPS/SOCKS5 proxy).
- **External Provider Scripts (Zero-Dependency JS via embedded QuickJS in Rust):**
  - Providers live externally in `<AppDir>/providers/<type>.js` (or repo-local `.gitquay/providers/<type>.js`), allowing teams to add or customize Jira, YouTrack, Linear, GitHub Issues, Redmine, or internal trackers without recompiling GitQuay.
  - **Capability-Driven Provider Contract (`v2`):**
    - *Required (minimal provider):*
      - `fetchTasks(ctx)` -> returns array of `{ key, title?, taskType?, branchHint, statusLabel, statusCategory, priority?, url }` (where `statusCategory` is `todo | in_progress | review | testing | ready | blocked | custom`, removing hardcoded Jira column names from core code).
      - `getTaskUrlForBranch(branchName, ctx)` -> returns task URL or `null`.
    - *Optional capabilities (declared by provider; UI exposes controls automatically when supported):*
      - `getTaskDetails(key, ctx)` -> full task card (description, assignee, priority, checklist, links) rendered inline without leaving GitQuay.
      - `getTransitions(key, ctx)` & `transitionTask(key, transitionId, fields?, ctx)` -> workflow status transitions from context menu or smart prompts (e.g., move to *In Progress* on branch creation, *Review*/*Testing* after push/integrate). `getTransitions` includes transition screen field descriptors (`{ id, label, type, required, options?, defaultValue? }`, e.g., via Jira `expand=transitions.fields`). If a transition has required fields or fails server-side validation, GitQuay opens a **Task Transition Dialog** exposing all transition fields for the user to fill manually (with optional pre-filled values from an MCP agent) plus an *"Open in Browser"* fallback link for exotic custom tracker widgets.
      - `addComment(key, text, ctx)` -> post quick comment or attach commit/branch reference.
      - `getBranchNameForTask(task, ctx)` -> custom branch name suggestion (complements/integrates with `branchNaming` rules).
      - `getCommitPrefix(branchName, task, ctx)` -> default commit message prefix (e.g., `PROJ-123 #comment ` or `Fixes #42 `).
      - `getActions(task, ctx)` & `runAction(actionId, task, ctx)` -> custom team actions (e.g., *Create Pull Request*, *Log Time*).
  - **Host Context (`ctx`):** Exposes `ctx.config`, `ctx.userSettings` (secrets resolved from Windows Credential Manager), `ctx.userEmail`, and `ctx.http.request(...)` (executed by Rust `reqwest` with full HTTP/HTTPS/SOCKS5 proxy support, timeouts, and structured error reporting — supporting GET/POST, Basic/Bearer/Custom headers, pagination).
  - **Legacy Compatibility Shim:** Optional lightweight adapter for `v1` `ScriptHelper` providers (`RequestData` / `ResponseReceived`) so existing `jira.js` scripts work seamlessly during migration.
  - **Optional External Command Providers:** Same JSON stdin/stdout contract can optionally invoke external executables/scripts (`.exe`, `.ps1`, `.py`) if a team prefers another language.
- Maps assigned tasks onto the Branch Tree (**My Tasks** group + status badges), one-click *Open in Browser*, and commit message auto-prefixing.

### 2.5. Application Shell, Cross-Platform Support & GitHub Releases Updater
- **Cross-Platform Design:**
  - Core Rust backend, Git engine, Transaction engine, QuickJS Task Trackers, FS watcher, and React UI are 100% cross-platform.
  - OS-specific behavior is isolated in a small `platform` module (`#[cfg(target_os = "...")]`):
    - **Secrets:** OS native keyring via `keyring` (Windows Credential Manager, macOS Keychain, Linux Secret Service).
    - **Autostart:** `tauri-plugin-autostart` (Windows Registry, macOS LaunchAgents, Linux XDG `.desktop`).
    - **Process & Window Focus:** `sysinfo` + Win32 API on Windows, AppleScript/AppKit on macOS, X11/Wayland fallback on Linux.
    - **File-Lock Diagnostics:** Windows Restart Manager API (`RmGetList`) on Windows; `lsof` / procfs on Unix.
    - **Engine Discovery:** Registry on Windows; `Install.ini` & standard install paths on macOS/Linux.
- **Single Instance:** Second launch focuses the running window via `tauri-plugin-single-instance`.
- **System Tray:** Minimize to tray, start minimized, exit guard when exclusive operations are running.
- **GitHub Releases Auto-Updater (Stable & QA Channels):**
  - Powered by `tauri-plugin-updater` with **Ed25519 cryptographic signature verification** (`minisign`).
  - **Stable Channel:** Fetches `latest.json` from the latest non-prerelease GitHub Release (`https://github.com/Allexin/GitQuay/releases/latest/download/latest.json`).
  - **QA Channel:** Fetches `latest.json` from the rolling QA/prerelease tag (`https://github.com/Allexin/GitQuay/releases/download/qa/latest.json`), allowing testers to switch channels in Settings and test prerelease builds safely.
- **Agent-Assisted Release & Deploy Workflow:**
  - Release orchestration is designed to be driven by an AI agent (e.g., via an AIDE toolbar action / release skill):
    1. Queries the latest published GitHub Release for the target channel (`stable` or `qa`) via `gh release`.
    2. Inspects all commits since that release tag (`git log <last-tag>..HEAD`) and drafts a structured, user-facing changelog (Features, Fixes, Improvements) plus recommends the next version (`vX.Y.Z` for Stable, `vX.Y.Z-qa.N` for QA).
    3. Invokes the deploy script (`scripts/release.ps1` / `scripts/release.sh`) with `--channel <stable|qa> --version <ver> --notes-file <changelog.md>`, which bumps version manifests (`tauri.conf.json`, `Cargo.toml`, `package.json`), updates `CHANGELOG.md`, commits, tags, and publishes to GitHub Releases.
  - GitHub Actions workflow (`.github/workflows/release.yml`) triggered by release tags: builds & signs artifacts for Windows / macOS / Linux, generates channel `latest.json`, and attaches binaries + generated release notes to the GitHub Release automatically.
- **Themes & Localization:** Dark & Light themes; English (`en`) and Russian (`ru`) localization.

### 2.6. MCP Server (`gitquay mcp` — Human-in-the-Loop AI Integration)
GitQuay exposes a built-in **Model Context Protocol (MCP)** server (`gitquay.exe mcp`, stdio transport; connects to the running GitQuay GUI instance via localhost IPC so interactive UI prompts open directly in the user's window):

- **Read-Only Inspection Tools:**
  - `list_projects` — registered projects, active branch, ahead/behind, online & editor plugin state.
  - `list_tasks` & `get_task_details` — query tasks and full task cards from the project's configured external Task Tracker provider.
  - `get_status` & `get_branch_naming_rules` — working tree changes, LFS locks, and `branchNaming` templates.
  - `get_world_partition_info` — query UE `__ExternalActors__` / `__ExternalObjects__` metadata via `GitQuayEditorPlugin`.
- **Human-in-the-Loop Interactive UI Tools (Agent prepares, Human reviews & confirms):**
  - `prepare_create_branch({ project, branchName, taskKey?, transitionToInProgress? })` — focuses GitQuay and opens the **Create Branch** UI pre-filled with the suggested branch name (validated against `branchNaming`) and optional task status transition; returns `{ status: "created" | "cancelled", branchName }` once the user clicks **Create** or **Cancel**.
  - `prepare_commit({ project, files[], message, push? })` — focuses GitQuay and opens the **Changes & Commit** view with the exact `files` pre-checked and `message` pre-filled (with tracker prefix); the user inspects inline diffs, adjusts if needed, and clicks **Commit / Send**. Returns `{ status: "committed" | "pushed" | "cancelled", commitHash? }`.
  - `show_diff({ project, filePath })` — opens the file's diff in GitQuay (or live UE Editor diff for `.uasset`).
  - `transition_task({ project, taskKey, transitionId })` & `add_task_comment({ project, taskKey, text })` — optional task lifecycle actions (configurable confirmation policy).
- **End-to-End Flow Example:** *"Take the next task"* -> Agent calls `list_tasks` & `get_task_details` -> calls `prepare_create_branch` (user clicks **Create**) -> implements changes -> calls `prepare_commit` with exact files & commit message (user reviews diffs & clicks **Commit**).

---

## 3. System Architecture

### 3.1. High-Level Layers

```mermaid
flowchart TB
    subgraph Frontend["Frontend (React 19 + TypeScript + Tailwind CSS)"]
        Shell["App Shell & Project Sidebar"]
        Views["Dedicated Views:\nDashboard | Changes | Conflicts | Branches | History & Review | World Partition | Clone | Settings"]
        Drawer["Non-Blocking Operation Progress & Diagnostics Drawer"]
    end

    subgraph Backend["Backend (Rust / Tauri v2 Core)"]
        IPC["Typed IPC Commands & Event Bus (tauri-specta)"]
        MCP["MCP Server Bridge (gitquay mcp -> GUI IPC)"]
        PM["Project Manager (Per-Project Actor & Dual-Lane Lock)"]
        TX["Zero-Stash Transaction Engine"]
        WF["Workflow Services (Commit, Push, Branch, Clone, Review, Locks, Scripts)"]
        ERR["Structured Error & Win32 Lock Diagnostics"]
        CFG["Config & OS Credential Store"]
    end

    subgraph Adapters["Infrastructure & Engine Adapters"]
        GIT["Git Plumbing Runner (async tokio, porcelain v2 -z, -c overrides)"]
        ENG["EngineAdapter Trait\n(Generic | Unreal | Unity*)"]
        UEP["GitQuayEditorPlugin IPC Server (Localhost TCP JSON-RPC)"]
        JIRA["Task Tracker Host\n(QuickJS external providers + reqwest HTTP/proxy)"]
        FSW["Debounced FS Watcher (notify)"]
    end

    Frontend <-->|"Typed Commands + Streams"| IPC
    MCP <-->|"Localhost IPC (UI-assisted prompts)"| PM
    IPC --> PM
    PM --> TX & WF & CFG
    TX & WF --> GIT & ENG & ERR
    ENG --> UEP
    WF --> JIRA
    PM --> FSW
```

### 3.2. Concurrency & Per-Project Isolation
Each opened project runs an isolated state actor with **two execution lanes**:
1. **Exclusive Mutation Lane (max 1 active):** Pull, Integrate, Commit, Push, Switch Branch, Reset, Revert, Build, Script.
2. **Background / Read-Only Lane (cancellable; paused automatically while Mutation Lane is active):** `ls-remote`, `fetch`, `status`, `log`, diff preview, LFS lock listing, editor plugin queries.

No global mutable state. Cancelling a background operation drops its Tokio cancellation token and terminates the child process tree cleanly.

### 3.3. Single-Binary CLI Subcommands
The main executable `gitquay.exe` serves both the GUI app and helper CLI subcommands:
- `gitquay.exe` -> Launches/focuses desktop GUI.
- `gitquay.exe merge-proxy --editor <path> --project <path> --mode <diff|merge> --remote <f> --local <f> [--base <f> --merged <f>]` -> Headless UE asset diff/merge trampoline (no separate external proxy binary required).
- `gitquay.exe mcp` -> Stdio MCP server bridging AI agents to the running GitQuay GUI instance for read-only inspection and Human-in-the-Loop UI workflows (`prepare_create_branch`, `prepare_commit`, `show_diff`).

---

## 4. Zero-Stash Transactional Merge & Rollback Engine

**Rule:** GitQuay MUST NEVER execute `git stash`.

### 4.1. Snapshot Mechanism (Private Git Refs + Atomic Journal)
Before any Pull, Integrate, or Switch Branch operation:
1. **Pre-Flight Validation:**
   - Verify `EngineAdapter::is_editor_running()` is false (if the adapter requires an editor guard).
   - Check for `.git/index.lock` (if present, inspect running processes; fail cleanly with actionable diagnostics if held).
   - Check for external in-progress Git state (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`).
2. **Immutable Snapshot (Zero Working-Tree Mutation):**
   - Read `originalBranch` (`git symbolic-ref --short HEAD`) and `originalHead` (`git rev-parse HEAD`).
   - Capture exact staging area: `indexTree = git write-tree`.
   - Inspect dirty state via `git status --porcelain=v2 -z --untracked-files=all`.
   - Identify untracked files colliding with incoming diff `git diff --name-status -z HEAD..<targetCommit>`.
   - If any tracked modifications or colliding untracked files exist:
     - Copy `.git/index` to `.git/gitquay/tmp_index`.
     - Run `GIT_INDEX_FILE=.git/gitquay/tmp_index git add -u` and stage colliding untracked paths via `--pathspec-from-file=- --pathspec-file-nul`.
     - `WT_TREE = GIT_INDEX_FILE=.git/gitquay/tmp_index git write-tree`.
     - `WT_COMMIT = git commit-tree <WT_TREE> -p <originalHead> -m "gitquay:tx-snapshot"`.
     - Pin private ref: `git update-ref refs/gitquay/tx/<tx-id>/worktree <WT_COMMIT>`.
     - Delete `.git/gitquay/tmp_index`.
3. **Persist Atomic Journal (`.git/gitquay/transaction.json` via write-tmp -> fsync -> rename):**
   ```json
   {
     "version": 1,
     "id": "20261208-120000-8f3a1c",
     "operation": "pull | integrate | switch_branch",
     "state": "SNAPSHOT_CREATED",
     "startedAt": "2026-12-08T12:00:00Z",
     "originalBranch": "feature/PROJ-42",
     "originalHead": "95cc36763c49bd05229c0f0db0451fbbddacf167",
     "targetRef": "origin/feature/PROJ-42",
     "targetCommit": "49484ca4a141e8d4ba778ea6c86c3caab78eac67",
     "hasLocalChanges": true,
     "snapshots": {
       "indexTree": "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
       "worktreeRef": "refs/gitquay/tx/20261208-120000-8f3a1c/worktree",
       "worktreeCommit": "a1b2c3d4e5f6...",
       "untrackedColliding": ["Content/NewAsset.uasset"]
     }
   }
   ```

### 4.2. Execution State Machine

```mermaid
stateDiagram-v2
    [*] --> PREFLIGHT
    PREFLIGHT --> SNAPSHOT_CREATED: Snapshot indexTree + worktreeCommit\ninto refs/gitquay/tx/*
    SNAPSHOT_CREATED --> MERGING_REMOTE: Clean worktree to originalHead\ngit merge targetCommit
    MERGING_REMOTE --> MERGE_CONFLICTS: Unmerged paths exist\n(local commits vs remote)
    MERGING_REMOTE --> APPLYING_LOCAL: Clean merge or fast-forward
    MERGE_CONFLICTS --> APPLYING_LOCAL: All Phase 1 conflicts resolved\n& merge committed
    APPLYING_LOCAL --> LOCAL_CONFLICTS: cherry-pick --no-commit worktreeCommit\nhas conflicts
    APPLYING_LOCAL --> READY_TO_REVIEW: Clean apply or no local changes
    LOCAL_CONFLICTS --> READY_TO_REVIEW: All Phase 2 conflicts resolved
    READY_TO_REVIEW --> FINALIZING: User clicks Apply
    FINALIZING --> [*]: Delete refs/gitquay/tx/* & tx.json\nRun EngineAdapter::on_after_update

    MERGE_CONFLICTS --> ROLLING_BACK: Cancel
    LOCAL_CONFLICTS --> ROLLING_BACK: Cancel
    READY_TO_REVIEW --> ROLLING_BACK: Cancel
    MERGING_REMOTE --> ROLLING_BACK: Fatal error
    APPLYING_LOCAL --> ROLLING_BACK: Fatal error
    ROLLING_BACK --> [*]: Abort merge/cherry-pick\nReset HEAD + restore worktreeCommit\n+ restore indexTree + cleanup refs
```

### 4.3. Explicit Conflict Direction Mapping (No UI Confusion)
- **Phase 1 (`MERGE_CONFLICTS` — only when unpushed local commits diverge from remote):**
  - `Keep Local` -> `git checkout --ours -- <file>` + `git add` (or `git rm -f` if deleted locally).
  - `Use Server` -> `git checkout --theirs -- <file>` + `git add` (or `git rm -f` if deleted on server).
- **Phase 2 (`LOCAL_CONFLICTS` — re-applying dirty working tree via `git cherry-pick --no-commit <worktreeCommit>`):**
  - `Keep Local` -> `git checkout --theirs -- <file>` (or `git checkout <worktreeCommit> -- <file>`) + `git add`.
  - `Use Server` -> `git checkout --ours -- <file>` + `git add`.
- **3-Way Merge Tool:** The backend always passes `$LOCAL = user's version`, `$REMOTE = server version`, `$BASE = common ancestor`, `$MERGED = output` consistently in both phases.
- **Verification:** After any external merge tool exits, GitQuay verifies both exit code AND file modification/conflict-marker state before marking a file resolved.

### 4.4. Guaranteed Atomic Rollback & Crash Recovery
Identical code path for **Cancel** and **Crash Recovery**:
1. If `.git/MERGE_HEAD` exists -> `git merge --abort`.
2. If `.git/CHERRY_PICK_HEAD` exists -> `git cherry-pick --abort`.
3. `git reset --hard <originalHead>`.
4. If `hasLocalChanges`:
   - `git read-tree --reset -u <worktreeCommit>`
   - `git reset --mixed <originalHead>` (restores modified, deleted, and colliding untracked files).
   - `git read-tree <indexTree>` (restores exact pre-operation staged vs unstaged split).
5. `git update-ref -d <worktreeRef>` and delete `.git/gitquay/transaction.json`.

On startup, if `.git/gitquay/transaction.json` exists, the project opens in `RECOVERY_REQUIRED` state offering **Rollback to Pre-Operation State** ("restore exactly as it was"), **Resume Conflict Resolution**, or **Mark as Manually Resolved**. Additionally, if an *external* interrupted Git state is detected (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD` without a GitQuay journal), GitQuay surfaces a clear external-recovery banner offering **Abort External Merge/Rebase/Cherry-Pick**.

---

## 5. Git Plumbing & Command Standards

All Git commands run via a dedicated async `GitRunner` in Rust:
- **Forced environment & per-call flags:**
  - `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`
  - `-c core.quotePath=false`, `-c color.ui=never`, `-c difftool.prompt=false`, `-c mergetool.keepBackup=false`
- **Machine-readable output only:**
  - Status: `git status --porcelain=v2 -z --branch --untracked-files=all`
  - Diff: `git diff --name-status -z <A> <B>`
  - Unmerged: `git diff --name-only --diff-filter=U -z`
  - Branches: `git for-each-ref --format="%(refname)%00%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)" refs/heads refs/remotes/origin`
  - Commits: `git log --first-parent -n <N> --format="%H%x1f%h%x1f%an%x1f%ae%x1f%aI%x1f%s%x1f%b%x1e"`
  - Ahead/Behind: `git rev-list --left-right --count HEAD...@{upstream}`
  - Push: `git push --porcelain --progress origin <refspec>`
  - LFS Locks: `git lfs locks --json`
- **Large File Lists:** Always pass paths via `--pathspec-from-file=- --pathspec-file-nul` over `stdin` (zero Windows command-line length limits).
- **Progress Parsing:** Parse `--progress` percentages from `stderr` into structured progress events without treating them as errors.
- **Git Resolution & Platform Provisioning:**
  - GitQuay releases stay lightweight (~15–20 MB) by **not** bundling `MinimalGit` inside release installers.
  - **Windows:** Resolution order: (1) user-configured Git path, (2) managed portable Git cached in `%AppData%/GitQuay/tools/git/`, (3) system `git` on `PATH` (verifying version >= 2.30 and `git-lfs`). If no suitable Git is found, GitQuay automatically downloads & verifies (SHA-256) official MinGit + `git-lfs` into `%AppData%/GitQuay/tools/git/` once with a progress bar, shared across all future GitQuay updates.
  - **Linux:** Uses system `git` (>= 2.30) and `git-lfs` — never downloads a portable MinGit binary. `.deb` and `.rpm` packages declare `git` (and `git-lfs`) as package dependencies so distro package managers install them automatically. For `.AppImage` or manual installs where `git`/`git-lfs` is missing or too old, GitQuay shows a structured setup screen with the exact distro command detected from `/etc/os-release` (`apt`, `dnf`, `pacman`, `zypper`), a *Copy Command* button, *Recheck*, and a manual path override.
  - **macOS:** Uses user-configured Git path or system/Homebrew `git` (>= 2.30), offering `xcode-select --install` / `brew install git git-lfs` guidance if missing.
  - Never deletes `etc/gitconfig` and never silently disables `http.sslVerify`.

---

## 6. Structured Error Handling

Every backend command returns `Result<T, AppError>`:

```rust
pub struct AppError {
    pub category: ErrorCategory,
    pub stage: String,                      // e.g. "pull.merge", "push.send", "clone.ssh"
    pub title: String,
    pub message: String,                    // Clear user-facing explanation
    pub technical: TechnicalDetails,        // Sanitized cmd, exitCode, stdout/stderr tail, filePath, lockingProcess
    pub recovery_actions: Vec<RecoveryAction>,
    pub recoverable: bool,
}
```

### Key Error Categories & Built-in Recovery
- **`GIT_REPO_OWNERSHIP`:** One-click *Trust Repository* (`safe.directory`).
- **`GIT_AUTH_SSH` / `GIT_AUTH_HTTPS`:** Open SSH key manager, copy public key, open provider SSH URL (`sshPublicUrl` in `gitquay.json`).
- **`GIT_PUSH_REJECTED`:** One-click *Update from Server (Pull)*; if commit succeeded before push failed, clearly report that the commit is safely stored locally.
- **`FS_FILE_LOCKED`:** Query Windows Restart Manager API (`RmStartSession` / `RmGetList`) to display the exact locking process (e.g., `UnrealEditor.exe (PID 14220)`) + *Retry*.
- **`EDITOR_RUNNING`:** Show detected editor process + *Focus Editor* / *Retry*.
- **`TRANSACTION_FAILED`:** One-click *Rollback Safely* + *Copy Diagnostic Bundle* (secrets redacted).

---

## 7. Engine Adapter Interface (`EngineAdapter`)

```rust
#[async_trait]
pub trait EngineAdapter: Send + Sync {
    fn id(&self) -> &'static str;                   // "generic" | "unreal" | "unity"
    fn display_name(&self) -> &'static str;
    fn detect(&self, repo_path: &Path) -> Option<DetectedProject>;
    async fn is_editor_running(&self, project: &ProjectContext) -> Result<Option<EditorProcess>>;
    fn toolbar_actions(&self, project: &ProjectContext) -> Vec<EngineAction>;
    async fn execute_action(&self, project: &ProjectContext, action_id: &str) -> Result<()>;
    fn resolve_diff_merge_tool(&self, project: &ProjectContext, file_path: &Path) -> DiffMergeTool;
    async fn on_after_update(&self, project: &ProjectContext, changed_files: &[ChangedFile]) -> Result<()>;
    fn script_env(&self, project: &ProjectContext) -> HashMap<String, String>;
}
```

### `GitQuayEditorPlugin` (Unreal Engine Plugin) Protocol
- Transport: Localhost TCP (`127.0.0.1`), port written to `%AppData%/GitQuay/ipc.json` (default `50515`), newline-delimited JSON-RPC 2.0.
- Methods:
  - `hello` (plugin -> GitQuay): `{ protocolVersion, projectName, projectPath, ueVersion, pid }`
  - `ping` / `pong`: 5s keepalive; immediate offline detection on socket close.
  - `getExternalAssetInfo` (GitQuay -> plugin, batched): `paths: string[]` -> `[{ packagePath, actorLabel, assetClass, outerMap, error? }]`. Reads `FAssetData::TagsAndValues` first to avoid synchronous `UObject` loads on the Game Thread.
  - `openAsset` (GitQuay -> plugin): opens asset in Editor.
  - `diffAssets` (GitQuay -> plugin): opens `IAssetTools::DiffAssets`, cleans temp assets via Slate `OnWindowClosed`.

---

## 8. Configuration & Storage Layout

| Scope | Location | Contents |
|---|---|---|
| **App Settings** | `%AppData%/GitQuay/settings.json` | Theme, language (`en`/`ru`), external diff/merge/text tools, poll interval, auto-regen `.sln`, tray/autostart, update channel |
| **Projects Registry** | `%AppData%/GitQuay/projects.json` | Registered projects, adapter ID, custom engine path overrides |
| **Secrets** | Windows Credential Manager (`keyring`) | Jira API tokens, proxy passwords (never plaintext on disk) |
| **Repo Config** | `<Repo>/gitquay.json` (fallback: `<Repo>/dgs.json`) + cached `.git/gitquay/config.cached.json` | `version`/`Version`, `taskTracker`/`TaskTracker` (provider type/config/userSettings/helpUrl), `branchNaming` (templates, validationRegex, strict), `sshPublicUrl`/`SSHPublicURL`, `commitFilters`, `lfsLocks`/`Locks` (`enabled`, `unlockOnCommit`). Unknown/legacy fields are safely ignored. |
| **Per-Repo Local State** | `.git/gitquay/state.json` & `.git/gitquay/ignore` | Favorite branches, local ignore list, automatic commit prefix, branch user handle override, per-repo Jira proxy |
| **Transaction Journal** | `.git/gitquay/transaction.json` | Active Zero-Stash transaction state |
| **Logs** | `%AppData%/GitQuay/logs/` | Rotating per-project & global diagnostic logs |

### 8.1. Isolated Legacy Settings Migration (Scheduled for Removal: December 2027)
- All legacy import logic MUST live in a single isolated module (`src-tauri/src/migration/legacy_import.rs`), clearly marked with `// TODO(remove-2027-12): Remove legacy migration module`.
- One-time, **non-destructive** (read-only on source files) import so users can migrate seamlessly without breaking an existing installation:
  - Global project list (`projects.lst`) -> `%AppData%/GitQuay/projects.json`.
  - Per-repo local ignore (`.git/dgs.ignore`) -> `.git/gitquay/ignore`.
  - Per-repo favorite branches (`.git/dgs.branchfacorites`) -> `.git/gitquay/state.json`.
  - Per-repo task tracker user settings (`.git/dgs.usersettings`) -> API tokens imported into OS Keyring, proxy into `.git/gitquay/state.json`.
- Source files are never deleted or modified.

---

## 9. Modern UI / UX Design

### 9.1. Dual Layout Strategy (Classic + Modern)
To respect team muscle memory and avoid disruptive UX shock while still offering an upgraded workflow, GitQuay provides **two switchable layouts** sharing the exact same underlying components and state stores:

- **First-Launch Visual Layout Picker:** On first startup, GitQuay displays visual side-by-side preview cards of **Classic** and **Modern** layouts so the user picks their preferred workspace immediately, with a clear note that it can be switched anytime in Settings (requiring an app restart is acceptable).

1. **Classic Layout:**
   - Preserves the familiar spatial muscle memory: top project tabs, split view with project status & grouped action buttons on one side and the filterable categorized branch tree (`Favorites`, `My Tasks`, `Local`, `Remotes`) on the other, toggleable console log, and focused overlay dialogs for Changes/Commit and Conflict Resolution.
   - Upgraded with clean modern styling, Dark/Light themes, inline text diff preview inside Changes/Review, non-blocking progress bar, and structured error/recovery banners.
2. **Modern Layout (Opt-in in Settings / Layout Switcher):**
   - Left workspace sidebar (Project switcher, dedicated navigation: *Dashboard*, *Changes*, *Branches*, *History & Review*, *World Partition*, *Scripts*, plus quick-access *Favorites* & *My Tasks*).
   - Top header bar (Branch + copy/switch, incoming/unpushed/modified pills, online & plugin status badges, adapter quick actions).
   - Dedicated full-pane views (no modal dialogs for everyday workflows) + collapsible bottom Operation Drawer with live step progress, Stop button, and *Copy Diagnostic Bundle*.

### 9.2. Core Views (Shared Across Both Layouts)
1. **Dashboard:** Repo summary (branch, last commit age, incoming/unpushed counts, user email & remote URL with inline edit/copy), primary actions (*Update from Server*, *Send to Server*, *Integrate*, *Switch Branch*), LFS locks summary, adapter actions.
2. **Changes & Commit:** Split pane — left: searchable tree / grouped flat list (`Content`, `Source`, `Other`, `Local Ignore`) with checkboxes, status badges, LFS lock owner, and async World Partition actor labels; right: inline text/code diff viewer (or `.uasset` metadata + *Open Diff* button), commit message editor with auto-prefix, *Commit & Push* / *Commit Only* / *Push Unpushed*.
3. **Conflict & Update Review:** Phase indicator (when 2-phase), categorized change tree, explicit *Keep Local* / *Use Server* / *3-Way Merge* controls, bulk resolve with confirmation, *Apply Update* and *Cancel & Rollback*.
4. **Branches:** Filterable tree (*Favorites*, *My Tasks* with Jira status badges, *Local*, *Remotes*), full context menu (*Switch*, *Create*, *Integrate into Current*, *Integrate Current into...*, *Diff with Current*, *Review*, *Favorite*, *Delete Local*, *Open Task*).
5. **History & Review:** `--first-parent` commit log, single-commit inspection or contiguous range selection for Review, changed files + inline diff / asset diff, safe *Reset to Commit*.
6. **World Partition Assets** *(UnrealAdapter only)*: Async searchable table of `__ExternalActors__` / `__ExternalObjects__` (`File`, `Actor Label`, `Class`, `Level`).
7. **Clone Project Wizard:** 4-step async wizard: (1) URL, Folder & Email -> (2) SSH Key Setup -> (3) Branch & Project Root Selection -> (4) Download with progress & Cancel.
8. **Settings:** Clean tabbed settings (*General*, *Git & Diff Tools*, *Task Tracker*, *Updates*).

---

## 10. Implementation Roadmap

| Phase | Milestone | Deliverables |
|---|---|---|
| **Phase 1** | **Project Scaffold & Git Engine** | Tauri v2 + Rust + React/TS/Tailwind scaffold, `GitRunner` (`--porcelain=v2 -z`, `-c` overrides, progress parser, cancellation), `AppError` taxonomy, Win32 Restart Manager file-lock detector |
| **Phase 2** | **Zero-Stash Transaction Engine** | `refs/gitquay/tx/*` snapshot manager, atomic `transaction.json` journal, Pull/Integrate/Switch state machine, Rollback & Crash Recovery, **comprehensive automated Git integration test suite** (dirty trees, untracked collisions, local commits, simulated crashes, asserting `git stash list` is always empty) |
| **Phase 3** | **Engine Adapter Layer & Unreal Integration** | `EngineAdapter` trait, `GenericGitAdapter`, `UnrealAdapter` (`.uproject`, Registry/picker, process guard, launchers, UBT, `gitquay merge-proxy` subcommand), `GitQuayEditorPlugin` (TCP JSON-RPC), Script runner with Windows Job Objects |
| **Phase 4** | **Modern UI & Core Workflows** | App shell, Dashboard, Changes & Commit (inline diff), Conflict Resolver, Branch Manager, History & Review, World Partition view, Clone Wizard, Operation Drawer, Dark/Light themes, EN/RU i18n |
| **Phase 5** | **Integrations & Release** | External Task Tracker Host (QuickJS + `providers/jira.js` + `v1` shim) & OS Keyring, MCP Server (`gitquay mcp` + Human-in-the-Loop UI flows), Standard Git LFS Locks UI, Single-Instance IPC, System Tray & Autostart, GitHub Releases Stable/QA Updater (`tauri-plugin-updater` + Ed25519), Agent-Assisted Release Workflow (changelog from commits + `scripts/release.ps1`/`.sh` + GitHub Actions) |
