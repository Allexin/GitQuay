# GitQuay — Agent & Developer Conventions

Read `docs/SPECIFICATION.md` for full architecture and requirements.

## Stack
- **Backend:** Tauri v2, Rust (`src-tauri/`), async `tokio`, `tauri-specta` typed IPC.
- **Frontend:** React 19, TypeScript (strict), Tailwind CSS, `pnpm`.
- **Target OS:** Windows 10/11 x64 (primary), macOS, Linux x64. Isolate OS-specific code in `src-tauri/src/platform/`.

## Hard Rules
1. **NEVER use `git stash`** anywhere in production code or tests. All transactional pull/integrate/switch operations use `refs/gitquay/tx/*` + atomic `.git/gitquay/transaction.json`.
2. **Zero host pollution:** Never mutate global `~/.gitconfig`. Pass per-invocation overrides via `-c key=value`.
3. **Structured errors everywhere:** Every Tauri command returns `Result<T, AppError>` with category, stage, user-facing title/message, sanitized technical details, and recovery actions. Never swallow errors or return raw stderr dumps.
4. **Machine-readable Git output:** Always run Git with `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`, `-c core.quotePath=false`, `-c color.ui=never`, and `-z` / `--porcelain=v2` where applicable. Pass path lists via `--pathspec-from-file=- --pathspec-file-nul` over stdin.
5. **Cross-platform discipline:** Keep core backend, Git engine, transaction engine, and UI cross-platform. Wrap Windows-only APIs (Win32 Restart Manager, Registry, Job Objects) in `#[cfg(target_os = "windows")]` inside `src-tauri/src/platform/` with clean Unix implementations or stubs.
6. **Documentation in English:** Write all specs, comments, and docs in English. UI supports `en` and `ru` via i18n keys.
7. **Legacy code isolation:** Any legacy migration or UDP `50505` compatibility code must be isolated and tagged with `// TODO(remove-2027-12)`.

## Verification
- Automated checks are run by `scripts/check.ps1` (Rust `cargo test` + `cargo clippy`, Frontend `pnpm typecheck` + `pnpm test` + `pnpm build` when present).
- Write thorough unit and integration tests for every backend module and critical frontend logic. For Git / transaction tests, use real temporary Git repositories (`tempfile::TempDir`).

## Commits
Every commit message MUST end with the trailer:
`Co-Authored-By: AIDE <aide@basov.link>`
Never mention specific AI model names in commit messages or trailers.
