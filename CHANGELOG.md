# Changelog

All notable changes to GitQuay are documented in this file.

## [v0.1.0-qa.7] - 2026-12-10 (QA)

- Keep branch trees stable and separate project settings (9c56141)
- Switch the AIDE pipeline implementation runner (f1771d0)

## [v0.1.0-qa.6] - 2026-12-09 (QA)

- Release v0.1.0-qa.6

## [v0.1.0-qa.5] - 2026-12-09 (QA)

- Fix Windows CI hover reveal for branch Switch button (9359048)

## [v0.1.0-qa.4] - 2026-12-09 (QA)

- Implement manifest-filtered Custom Scripts, default DGS scripts seeding, ScriptsView UI, and Classic polish (45e1bc9)
- Polish Classic Layout toolbar, metadata rows, branch tree, and status bar (b0f3476)
- Redesign Classic layout, project management, empty workspace, and status bar updater (d1ce509)
- docs: add UI/UX redesign specification for Classic and Modern layouts (00b02df)
- fix(ci): exclude linuxdeploy helper AppImages from release signing and collection (5dc5c2f)

## [v0.1.0-qa.3] - 2026-12-09 (QA)

- chore: sync Cargo.lock package version to 0.1.0-qa.2 (b794240)
- fix(ci): resolve cross-platform release CI failures and upgrade to Node 24 actions (d3fa42d)
- Stream GitHub Actions release progress in deploy toolbar script (4248d05)

## [v0.1.0-qa.2] - 2026-12-09 (QA)

- Release v0.1.0-qa.2

## [v0.1.0-qa.1] - 2026-12-09 (QA)

- Add AIDE toolbar buttons for QA and Stable channel deploys (08dbe2b)
- Use checked_div in updater download progress calculation (1a52e3d)
- Add single-instance, system tray, autostart, Stable/QA updater, and release CI (75bb3da)
- Implement built-in MCP server (gitquay mcp) and Human-in-the-Loop GUI IPC flows (df0d629)
- Add QuickJS task tracker host, Jira provider, and transition UI (9c492ba)
- Add World Partition view, Clone Project Wizard, and Tabbed Settings (8f77c71)
- Add Branches and History & Review views across Classic and Modern layouts (f4db4b4)
- Implement Changes & Commit and Conflict & Update Review views (dbd4a66)
- Implement app shell, dual layouts, themes, i18n, drawer, banners, and dashboard (b9bd007)
- Implement History & Code Review, Clone Wizard, and Git LFS Locks workflows (978ab28)
- Add branch management workflows and branchNaming rules engine (cf371e2)
- Implement backend Commit & Push, Local Changes, and Safe Revert workflows (069b59c)
- Collapse nested if in Linux inotify watcher callback (cd2bab9)
- Add UE plugin TCP JSON-RPC server, legacy UDP fallback, and installer (ed9ddd8)
- Implement gitquay merge-proxy CLI subcommand and Custom Script Runner (8386949)
- Implement EngineAdapter trait, GenericGitAdapter, and UnrealAdapter core (aee5996)
- Raise implementer reasoning effort to high and refine code-reviewer blocking criteria (5b062aa)
- Implement config storage, legacy import, per-project dual-lane actor, FS watcher, and remote poller (ab6daaf)
- Fix Rust 1.100 clippy lint and unify preflight Git state marker list (d4e535d)
- Implement zero-stash Pull/Integrate/Switch transaction engine, conflict resolution, and rollback recovery (7c8106f)
