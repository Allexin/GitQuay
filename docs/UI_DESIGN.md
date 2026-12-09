# GitQuay — UI/UX Redesign Specification

## 1. Core Principles

1. **Daily Speed & High Density:** Every daily action and critical status signal — including **User Email** (so personal vs corporate email mistakes are caught immediately), **Remote URL**, current branch, incoming/unpushed/modified counts, and branch tree — must be visible in 1 glance and reachable in 1 click.
2. **Zero Chrome Clutter:**
   - No `Theme` or `Language` toggles in the main window chrome (configured in `First-Launch Picker` and `Settings -> General`).
   - No duplicate buttons (`Settings`, `Console`, `Branches`).
   - No technical artifacts (`· Desktop`, `· Browser`, `Classic` badge).
   - No prominent `+ Clone Project` button on the main screen — adding/cloning lives behind a compact **`+`** dropdown next to project tabs/list (and on the empty Welcome screen).
   - No prominent `Remove Project` trash icon on the main toolbar — removing a project from GitQuay lives in the **right-click context menu** of the project tab/item (and in `Settings`), with confirmation clearly stating disk files are untouched.
3. **Zero Leaked Engine UI:**
   - When 0 projects exist or the active project is a plain `generic` Git repo: hide `World Partition` / `External Assets Viewer`, hide `UE Plugin` status badge, and hide Unreal toolbar actions.
   - Hide `Conflicts` navigation when there is no active transaction or conflict.
   - Hide `Git LFS Locks` block when LFS locks are disabled.
4. **AIDE-Style Bottom Status Bar (Shared Across Both Layouts):**
   - Always visible at the bottom (`OperationDrawer`).
   - Left: `▲/▼ Console` toggle + active/last operation status + progress bar + `Stop`.
   - Right: muted `v<current>` when up to date, or red `v<current>` `→` teal `v<latest>` when a newer release exists on the active channel (silent non-blocking check on startup; clicking opens `Settings -> Updates`).

---

## 2. Backend Project Management (`tauri-specta`)

- `pick_directory(title: Option<String>) -> Result<Option<String>, AppError>`: native OS folder picker (`rfd` / `tauri-plugin-dialog`, cross-platform).
- `add_existing_project(path: String) -> Result<ProjectEntry, AppError>`: validates Git repository (resolves repo root), detects `EngineAdapter` (`UnrealAdapter` `.uproject` vs `GenericGitAdapter`), deduplicates cleanly, persists atomically to `projects.json`.
- `remove_project(project_id: String) -> Result<ProjectsRegistry, AppError>`: shuts down open project actor and removes from `projects.json` **without touching files on disk**.

---

## 3. Empty Workspace State (0 Projects Registered)

- No empty branch tree, no empty toolbars, no UE items.
- Clean centered Welcome card:
  1. **Add Existing Project…** *(primary)* — native folder picker + auto-detect Git root & adapter.
  2. **Clone Repository…** *(secondary)* — opens Clone Wizard.
- Minimal top bar (`GitQuay`, `⚙ Settings`) and bottom status bar (with version/update indicator).

---

## 4. Classic Layout (DGS-Inspired Compact Split + Obvious Problems Fixed)

Preserves the proven compact density and muscle memory of DGS (`DGS_PxVJSWojWV.png`), fixing its pain points (adding `+` directly in tabs, live count badges & accent highlights on main actions, hiding UE UI on Generic repos, modern status bar instead of `...`, moving remove-project to tab context menu):

```text
+-----------------------------------------------------------------------------+
| [AS] [dgs_project] [are] [+]                                     [Settings] |
+-----------------------------------------------------------------------------+
| Project: E:/Radar/Projects/uechameleon/are.uproject                         |
|   [▶][UE][VS][🔨][📂][Scripts▾]                          UE Plugin: offline* |
+-----------------------------------------------------------------------------+
| [Filter branches...]             | ● Online                                 |
| +------------------------------+ | URL:    https://.../repo.git [Edit][Copy]|
| | ★ Favorites                  | | User:   alexander@basov.link [Edit][Copy]|
| | ☑ My Tasks*                  | | Branch: main [Switch] [Create] [Copy]    |
| | ▾ Local                      | | Last Update:     23 hours ago            |
| |   ● main                     | | Workspace State: Up to date / ↓2 / ✎5   |
| |   feature/ui                 | | Local commits:   0                       |
| | ▾ Remotes                    | |                                          |
| |   origin/main                | | [ Update Project from Server      ↓ 2 ]  |
| |   origin/dev                 | | [ Switch to Commit...                 ]  |
| |   ...                        | | [ Review...                           ]  |
| |                              | |                                          |
| |                              | | -- Local Changes ----------------------  |
| |                              | | [ Show Local Changes...           ✎ 5 ]  |
| |                              | | [ Send Local Changes to Server... ↑ 1 ]  |
| |                              | | [ External Assets Viewer...*          ]  |
| |                              | |                                          |
| |                              | | -- Integration ------------------------  |
| |                              | | [ Integrate another branch to current ]  |
| |                              | | [ Integrate current branch to another ]  |
| |                              | | [ Diff with another branch...         ]  |
| +------------------------------+ | (Resolve Conflicts*! / LFS Locks* only)  |
+----------------------------------+------------------------------------------+
| ▲ Console · Idle                                   v0.1.0-qa.3 → v0.1.0-qa.4|
+-----------------------------------------------------------------------------+
```

- **Top Tab Strip (1 row):** project tabs (right-click context menu → *Remove from GitQuay*) + compact **`+`** dropdown (*Add Existing Project…* / *Clone Repository…*) + single **`Settings`** button on the right.
- **Project Toolbar (1 row, when a project is active):** project path + crisp icon buttons with tooltips (Unreal: Standalone, UE Editor, `.sln`, Build, Folder, Scripts; Generic: Folder, Terminal, Scripts) + `UE Plugin` status *(Unreal only)*. No trash icon on the toolbar.
- **Left Pane (~40%):** filter input + categorized Branch Tree with context menu.
- **Right Pane (~60%):** `● Online` + compact 6-row metadata (`URL`, **`User` email**, `Branch`, `Last Update`, `Workspace State`, `Local commits`) + grouped action buttons with accent styling and live count badges (`↓ N`, `✎ N`, `↑ M`).
- **Overlay Dialogs:** Changes & Commit, Conflicts, History & Reset, Review, World Partition, Scripts, Clone Wizard, Settings.

---

## 5. Modern Layout (Daily Cockpit — How a Modern Git Client Should Work)

Instead of a passive metadata page that forces extra clicks to see modified files, Modern Layout makes the daily workspace immediately actionable while keeping **User Email** and **Remote URL** visible at a glance:

```text
+-------------------+----------------------------------------------------------+
| GQ  GitQuay       | ⎇ feature/PROJ-42 [Copy] [Switch]   [⬇ Update (2)]       |
|                   |   [▶ UE*] [🔨 Build*]        ● Online [UE Plugin*]       |
+-------------------+----------------------------------------------------------+
| PROJECTS      [+] | URL: https://.../repo.git [Edit][Copy] · User: alex@...  |
| ▸ ProjectA        | -------------------------------------------------------- |
|   ProjectB        |                                                          |
|                   |          Default View = Daily Changes & Commit           |
| ----------------- |   (Live changed files + inline diff + Commit/Push bar;   |
| Workspace     [5] |    when working tree is clean: compact status card with  |
| Conflicts*    [!] |    last commit, Push (N), and active LFS locks*)         |
| Branches          |                                                          |
| History & Review  |   Other views: Branches, History & Review,               |
| World Partition*  |   World Partition*, Scripts*, Conflicts*, Settings       |
| Scripts*          |                                                          |
|                   |                                                          |
| ----------------- |                                                          |
| ★ Favorites*      |                                                          |
| ☑ My Tasks*       |                                                          |
| ----------------- |                                                          |
| ⚙ Settings        |                                                          |
+-------------------+----------------------------------------------------------+
| ▲ Operations · Idle                                 v0.1.0-qa.3 → v0.1.0-qa.4|
+------------------------------------------------------------------------------+
```

- **Compact Identity Strip** right below the header (1 slim row): shows masked **Remote URL** and **User Email** with quick inline `[Edit]` / `[Copy]` so wrong email or remote is always visible without eating half the screen.
- **Default Landing View = Workspace (Changes & Commit):** immediate access to changed files, inline diff, commit message with auto-prefix, and Commit & Push / Commit Only / Push Unpushed. When 0 local changes exist, renders a crisp clean-tree summary (last commit, Push unpushed button if `ahead > 0`, and active LFS locks if enabled).
- **Left Sidebar:** Brand (`GitQuay` — no `· Desktop`), Projects (`+` menu; right-click → *Remove from GitQuay*), clean Navigation (`Workspace [N]`, `Conflicts* [!]`, `Branches`, `History & Review`, `World Partition*`, `Scripts*`), `Favorites*` & `My Tasks*`, and single `⚙ Settings` pinned at bottom.
- **Zero `ThemeAndLocaleControls`** in header; **zero leaked UE UI** on Generic repos or empty state.

---

## 6. Visual Critique Loop

After implementation passes the code pipeline (`Neon -> Tests -> Sol 6.2`):
1. Capture real rendered screenshots of Classic (Unreal, Generic, Empty) and Modern (Unreal, Generic).
2. Send screenshots to **two independent visual critics in parallel**:
   - `antigravity` (`gemini-4-neon`)
   - `codex` (`gpt-6.2-sol`)
3. Review findings with the user and apply polish via the `code-feature` pipeline.
