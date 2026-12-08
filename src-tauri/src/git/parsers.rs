//! Machine-readable parsers for Git plumbing commands.
//!
//! Covers all formats mandated in `docs/SPECIFICATION.md` Section 5:
//! - `git status --porcelain=v2 -z --branch --untracked-files=all`
//! - `git diff --name-status -z <A> <B>`
//! - `git diff --name-only --diff-filter=U -z`
//! - `git for-each-ref --format="%(refname)%00%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)" ...`
//! - `git log --first-parent -n <N>` with NUL-delimited fields (`%x00`) so control bytes in commit
//!   bodies (such as `0x1e`/`0x1f`) never corrupt history parsing
//! - `git rev-list --left-right --count HEAD...@{upstream}`
//! - `git push --porcelain --progress origin <refspec>`
//! - `git lfs locks --json`

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};

/// Format string used for `git for-each-ref`.
pub const FOR_EACH_REF_FORMAT: &str =
    "%(refname)%00%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)";

/// Unambiguous NUL-delimited format string used for `git log --first-parent`.
///
/// Git forbids NUL bytes inside commit objects, so `%x00` guarantees unambiguous field and
/// record boundaries even when commit subjects or bodies contain `0x1e` / `0x1f` bytes.
pub const LOG_COMMIT_FORMAT: &str = "%H%x00%h%x00%an%x00%ae%x00%aI%x00%s%x00%b%x00";

/// Strictly decodes a raw path/ref byte slice as UTF-8, returning a structured [`AppError`]
/// instead of silently corrupting non-UTF-8 bytes via lossy replacement.
fn decode_utf8_strict<'a>(raw: &'a [u8], stage: &str, label: &str) -> Result<&'a str, AppError> {
    std::str::from_utf8(raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            stage,
            "Unsupported Non-UTF-8 Path",
            format!(
                "Git reported a {label} containing non-UTF-8 bytes (invalid byte at offset {}), which cannot be losslessly represented.",
                err.valid_up_to()
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::CopyDiagnosticBundle],
            false,
        )
    })
}

// ---------------------------------------------------------------------------
// 1. Status (`git status --porcelain=v2 -z --branch --untracked-files=all`)
// ---------------------------------------------------------------------------

/// Branch metadata parsed from `# branch.*` porcelain v2 headers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchHeader {
    /// Current HEAD commit OID, or `None` on an unborn/initial branch.
    pub oid: Option<String>,
    /// Current branch name, or `None` when HEAD is detached.
    pub head: Option<String>,
    /// Upstream tracking ref (e.g., `origin/main`), if configured.
    pub upstream: Option<String>,
    /// Commits ahead of upstream (`None` when no upstream or `--no-ahead-behind` reported `+?`).
    pub ahead: Option<u32>,
    /// Commits behind upstream (`None` when no upstream or `--no-ahead-behind` reported `-?`).
    pub behind: Option<u32>,
    /// `true` when HEAD is detached (`# branch.head (detached)`).
    pub detached: bool,
    /// `true` when the repository has no commits yet (`# branch.oid (initial)`).
    pub initial: bool,
}

/// High-level classification of a `git status --porcelain=v2` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StatusKind {
    /// Ordinary changed entry (`1`).
    Ordinary,
    /// Renamed or copied entry (`2`).
    RenamedOrCopied,
    /// Unmerged / conflicted entry (`u`).
    Unmerged,
    /// Untracked file (`?`).
    Untracked,
    /// Ignored file (`!`).
    Ignored,
}

/// Single file entry parsed from `git status --porcelain=v2 -z`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    pub kind: StatusKind,
    /// Two-character `XY` status code (e.g. `"M."`, `".M"`, `"UU"`, `"??"`, `"!!"`).
    pub xy: String,
    /// Staged (index) status character (`X`).
    pub index_status: char,
    /// Unstaged (worktree) status character (`Y`).
    pub worktree_status: char,
    /// Submodule state field (e.g. `"N..."`), if present.
    pub submodule_state: Option<String>,
    /// Rename/copy similarity score (`0..=100`) for `RenamedOrCopied` entries.
    pub score: Option<u8>,
    /// Current / destination path relative to repository root.
    pub path: String,
    /// Original path for renamed/copied entries (`origPath`).
    pub orig_path: Option<String>,
}

/// Complete parsed output of `git status --porcelain=v2 -z --branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub branch: BranchHeader,
    pub entries: Vec<StatusEntry>,
}

/// Parses raw stdout bytes from `git status --porcelain=v2 -z --branch --untracked-files=all`.
pub fn parse_status_porcelain_v2_z(bytes: &[u8]) -> Result<GitStatus, AppError> {
    let mut status = GitStatus::default();
    let mut tokens = bytes.split(|&b| b == 0).peekable();

    while let Some(raw_token) = tokens.next() {
        if raw_token.is_empty() {
            continue;
        }
        let token = decode_utf8_strict(raw_token, "git.parse.status", "status path")?;

        if let Some(header) = token.strip_prefix("# ") {
            parse_status_header(&mut status.branch, header)?;
            continue;
        }

        if let Some(rest) = token.strip_prefix("1 ") {
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            let parts: Vec<&str> = rest.splitn(8, ' ').collect();
            if parts.len() < 8 {
                return Err(parse_error(
                    "git.parse.status",
                    format!("Malformed porcelain v2 ordinary entry: '{token}'"),
                ));
            }
            let (index_status, worktree_status) = parse_xy(parts[0])?;
            status.entries.push(StatusEntry {
                kind: StatusKind::Ordinary,
                xy: parts[0].to_string(),
                index_status,
                worktree_status,
                submodule_state: Some(parts[1].to_string()),
                score: None,
                path: parts[7].to_string(),
                orig_path: None,
            });
            continue;
        }

        if let Some(rest) = token.strip_prefix("2 ") {
            // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>
            let parts: Vec<&str> = rest.splitn(9, ' ').collect();
            if parts.len() < 9 {
                return Err(parse_error(
                    "git.parse.status",
                    format!("Malformed porcelain v2 rename/copy entry: '{token}'"),
                ));
            }
            let orig_raw = tokens.next().ok_or_else(|| {
                parse_error(
                    "git.parse.status",
                    format!("Missing origPath NUL token for rename/copy entry: '{token}'"),
                )
            })?;
            let orig_path =
                decode_utf8_strict(orig_raw, "git.parse.status", "original rename path")?;
            let (index_status, worktree_status) = parse_xy(parts[0])?;
            let score = parts[7].get(1..).and_then(|s| s.parse::<u8>().ok());
            status.entries.push(StatusEntry {
                kind: StatusKind::RenamedOrCopied,
                xy: parts[0].to_string(),
                index_status,
                worktree_status,
                submodule_state: Some(parts[1].to_string()),
                score,
                path: parts[8].to_string(),
                orig_path: Some(orig_path.to_string()),
            });
            continue;
        }

        if let Some(rest) = token.strip_prefix("u ") {
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            let parts: Vec<&str> = rest.splitn(10, ' ').collect();
            if parts.len() < 10 {
                return Err(parse_error(
                    "git.parse.status",
                    format!("Malformed porcelain v2 unmerged entry: '{token}'"),
                ));
            }
            let (index_status, worktree_status) = parse_xy(parts[0])?;
            status.entries.push(StatusEntry {
                kind: StatusKind::Unmerged,
                xy: parts[0].to_string(),
                index_status,
                worktree_status,
                submodule_state: Some(parts[1].to_string()),
                score: None,
                path: parts[9].to_string(),
                orig_path: None,
            });
            continue;
        }

        if let Some(path) = token.strip_prefix("? ") {
            status.entries.push(StatusEntry {
                kind: StatusKind::Untracked,
                xy: "??".to_string(),
                index_status: '?',
                worktree_status: '?',
                submodule_state: None,
                score: None,
                path: path.to_string(),
                orig_path: None,
            });
            continue;
        }

        if let Some(path) = token.strip_prefix("! ") {
            status.entries.push(StatusEntry {
                kind: StatusKind::Ignored,
                xy: "!!".to_string(),
                index_status: '!',
                worktree_status: '!',
                submodule_state: None,
                score: None,
                path: path.to_string(),
                orig_path: None,
            });
            continue;
        }

        return Err(parse_error(
            "git.parse.status",
            format!("Unrecognized porcelain v2 record: '{token}'"),
        ));
    }

    Ok(status)
}

fn parse_status_header(branch: &mut BranchHeader, header: &str) -> Result<(), AppError> {
    if let Some(oid) = header.strip_prefix("branch.oid ") {
        if oid == "(initial)" {
            branch.initial = true;
            branch.oid = None;
        } else {
            branch.initial = false;
            branch.oid = Some(oid.to_string());
        }
    } else if let Some(head) = header.strip_prefix("branch.head ") {
        if head == "(detached)" {
            branch.detached = true;
            branch.head = None;
        } else {
            branch.detached = false;
            branch.head = Some(head.to_string());
        }
    } else if let Some(upstream) = header.strip_prefix("branch.upstream ") {
        branch.upstream = Some(upstream.to_string());
    } else if let Some(ab) = header.strip_prefix("branch.ab ") {
        let mut parts = ab.split_whitespace();
        let ahead_raw = parts.next().and_then(|s| s.strip_prefix('+'));
        let behind_raw = parts.next().and_then(|s| s.strip_prefix('-'));
        match (ahead_raw, behind_raw, parts.next()) {
            (Some("?"), Some("?"), None) => {
                branch.ahead = None;
                branch.behind = None;
            }
            (Some(a), Some(b), None) => match (a.parse::<u32>(), b.parse::<u32>()) {
                (Ok(ahead), Ok(behind)) => {
                    branch.ahead = Some(ahead);
                    branch.behind = Some(behind);
                }
                _ => {
                    return Err(parse_error(
                        "git.parse.status",
                        format!("Malformed branch.ab header: '{header}'"),
                    ));
                }
            },
            _ => {
                return Err(parse_error(
                    "git.parse.status",
                    format!("Malformed branch.ab header: '{header}'"),
                ));
            }
        }
    }
    // Other `# ...` headers (e.g. future Git extensions) are ignored safely.
    Ok(())
}

fn parse_xy(xy: &str) -> Result<(char, char), AppError> {
    let mut chars = xy.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(x), Some(y), None) => Ok((x, y)),
        _ => Err(parse_error(
            "git.parse.status",
            format!("Expected 2-char XY status code, got '{xy}'"),
        )),
    }
}

// ---------------------------------------------------------------------------
// 2. Diff (`git diff --name-status -z <A> <B>`)
// ---------------------------------------------------------------------------

/// File change type reported by `git diff --name-status -z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiffStatus {
    Added,
    Copied,
    Deleted,
    Modified,
    Renamed,
    TypeChanged,
    Unmerged,
    Unknown,
}

/// Single file entry parsed from `git diff --name-status -z`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffEntry {
    pub status: DiffStatus,
    /// Similarity score (`0..=100`) for `Renamed` and `Copied` entries.
    pub score: Option<u8>,
    /// Current / destination path.
    pub path: String,
    /// Original path for `Renamed` and `Copied` entries.
    pub old_path: Option<String>,
}

/// Parses raw stdout bytes from `git diff --name-status -z`.
pub fn parse_diff_name_status_z(bytes: &[u8]) -> Result<Vec<DiffEntry>, AppError> {
    let mut entries = Vec::new();
    let mut tokens = bytes.split(|&b| b == 0).peekable();

    while let Some(raw_status) = tokens.next() {
        if raw_status.is_empty() {
            continue;
        }
        let status_str = decode_utf8_strict(raw_status, "git.parse.diff", "diff status token")?;
        let first_char = status_str.chars().next().ok_or_else(|| {
            parse_error(
                "git.parse.diff",
                "Empty status token in diff --name-status -z",
            )
        })?;

        let status = match first_char {
            'A' => DiffStatus::Added,
            'C' => DiffStatus::Copied,
            'D' => DiffStatus::Deleted,
            'M' => DiffStatus::Modified,
            'R' => DiffStatus::Renamed,
            'T' => DiffStatus::TypeChanged,
            'U' => DiffStatus::Unmerged,
            _ => DiffStatus::Unknown,
        };

        let score = if matches!(status, DiffStatus::Renamed | DiffStatus::Copied) {
            status_str.get(1..).and_then(|s| s.parse::<u8>().ok())
        } else {
            None
        };

        if matches!(status, DiffStatus::Renamed | DiffStatus::Copied) {
            let old_raw = tokens.next().ok_or_else(|| {
                parse_error(
                    "git.parse.diff",
                    format!("Missing old path for diff status '{status_str}'"),
                )
            })?;
            let new_raw = tokens.next().ok_or_else(|| {
                parse_error(
                    "git.parse.diff",
                    format!("Missing new path for diff status '{status_str}'"),
                )
            })?;
            let old_path = decode_utf8_strict(old_raw, "git.parse.diff", "diff old path")?;
            let new_path = decode_utf8_strict(new_raw, "git.parse.diff", "diff new path")?;
            entries.push(DiffEntry {
                status,
                score,
                old_path: Some(old_path.to_string()),
                path: new_path.to_string(),
            });
        } else {
            let path_raw = tokens.next().ok_or_else(|| {
                parse_error(
                    "git.parse.diff",
                    format!("Missing path for diff status '{status_str}'"),
                )
            })?;
            let path = decode_utf8_strict(path_raw, "git.parse.diff", "diff path")?;
            entries.push(DiffEntry {
                status,
                score: None,
                old_path: None,
                path: path.to_string(),
            });
        }
    }

    Ok(entries)
}

// ---------------------------------------------------------------------------
// 3. Unmerged (`git diff --name-only --diff-filter=U -z`)
// ---------------------------------------------------------------------------

/// Parses raw stdout bytes from `git diff --name-only --diff-filter=U -z`.
pub fn parse_unmerged_z(bytes: &[u8]) -> Result<Vec<String>, AppError> {
    let mut paths = Vec::new();
    for tok in bytes.split(|&b| b == 0) {
        if tok.is_empty() {
            continue;
        }
        let path = decode_utf8_strict(tok, "git.parse.unmerged", "unmerged file path")?;
        paths.push(path.to_string());
    }
    Ok(paths)
}

// ---------------------------------------------------------------------------
// 4. Branches / Refs (`git for-each-ref`)
// ---------------------------------------------------------------------------

/// Classification of a Git ref returned by `git for-each-ref`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Other,
}

/// Single reference parsed from `git for-each-ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GitRef {
    pub refname: String,
    pub short_name: String,
    pub oid: String,
    pub upstream: Option<String>,
    pub is_head: bool,
    pub kind: RefKind,
}

/// Parses raw stdout bytes from `git for-each-ref` using [`FOR_EACH_REF_FORMAT`].
pub fn parse_for_each_ref(bytes: &[u8]) -> Result<Vec<GitRef>, AppError> {
    let mut refs = Vec::new();

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }

        let mut fields = Vec::with_capacity(5);
        for field in line.split(|&b| b == 0) {
            fields.push(decode_utf8_strict(field, "git.parse.refs", "ref field")?.to_string());
        }

        if fields.len() != 5 {
            return Err(parse_error(
                "git.parse.refs",
                format!(
                    "Expected 5 NUL-delimited fields in for-each-ref line, got {}",
                    fields.len()
                ),
            ));
        }

        let refname = fields[0].clone();
        let kind = if refname.starts_with("refs/heads/") {
            RefKind::LocalBranch
        } else if refname.starts_with("refs/remotes/") {
            RefKind::RemoteBranch
        } else {
            RefKind::Other
        };

        let upstream = if fields[3].is_empty() {
            None
        } else {
            Some(fields[3].clone())
        };

        refs.push(GitRef {
            refname,
            short_name: fields[1].clone(),
            oid: fields[2].clone(),
            upstream,
            is_head: fields[4].trim() == "*",
            kind,
        });
    }

    Ok(refs)
}

// ---------------------------------------------------------------------------
// 5. Commits (`git log --first-parent`)
// ---------------------------------------------------------------------------

/// Single commit parsed from `git log --first-parent` using [`LOG_COMMIT_FORMAT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub hash: String,
    pub short_hash: String,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    pub subject: String,
    pub body: String,
}

/// Parses raw stdout bytes from `git log --first-parent` using [`LOG_COMMIT_FORMAT`]
/// (7 NUL-terminated fields per commit: `%H%x00%h%x00%an%x00%ae%x00%aI%x00%s%x00%b%x00`).
pub fn parse_log_commits(bytes: &[u8]) -> Result<Vec<CommitInfo>, AppError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }

    let mut tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();

    // Git prints a trailing newline after the final `%x00`; drop the trailing whitespace-only tail.
    if let Some(last) = tokens.last() {
        if last.iter().all(|b| b.is_ascii_whitespace()) {
            tokens.pop();
        }
    }

    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    if !tokens.len().is_multiple_of(7) {
        return Err(parse_error(
            "git.parse.log",
            format!(
                "Expected a multiple of 7 NUL-delimited fields in git log output, got {}",
                tokens.len()
            ),
        ));
    }

    let mut commits = Vec::with_capacity(tokens.len() / 7);
    for chunk in tokens.as_chunks::<7>().0 {
        let hash = String::from_utf8_lossy(chunk[0])
            .trim_start_matches(['\r', '\n'])
            .to_string();
        let short_hash = String::from_utf8_lossy(chunk[1]).into_owned();
        let author_name = String::from_utf8_lossy(chunk[2]).into_owned();
        let author_email = String::from_utf8_lossy(chunk[3]).into_owned();
        let authored_at = String::from_utf8_lossy(chunk[4]).into_owned();
        let subject = String::from_utf8_lossy(chunk[5]).into_owned();
        let body = String::from_utf8_lossy(chunk[6])
            .trim_end_matches(['\r', '\n'])
            .to_string();

        commits.push(CommitInfo {
            hash,
            short_hash,
            author_name,
            author_email,
            authored_at,
            subject,
            body,
        });
    }

    Ok(commits)
}

// ---------------------------------------------------------------------------
// 6. Ahead / Behind (`git rev-list --left-right --count HEAD...@{upstream}`)
// ---------------------------------------------------------------------------

/// Ahead/behind commit counts relative to upstream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AheadBehind {
    pub ahead: u32,
    pub behind: u32,
}

/// Parses stdout from `git rev-list --left-right --count HEAD...@{upstream}`.
pub fn parse_ahead_behind(stdout: &str) -> Result<AheadBehind, AppError> {
    let mut parts = stdout.split_whitespace();
    let ahead = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| {
            parse_error(
                "git.parse.ahead_behind",
                format!("Failed to parse ahead count from '{}'", stdout.trim()),
            )
        })?;
    let behind = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| {
            parse_error(
                "git.parse.ahead_behind",
                format!("Failed to parse behind count from '{}'", stdout.trim()),
            )
        })?;
    if parts.next().is_some() {
        return Err(parse_error(
            "git.parse.ahead_behind",
            format!(
                "Unexpected extra tokens in rev-list output: '{}'",
                stdout.trim()
            ),
        ));
    }

    Ok(AheadBehind { ahead, behind })
}

// ---------------------------------------------------------------------------
// 7. Push (`git push --porcelain --progress origin <refspec>`)
// ---------------------------------------------------------------------------

/// Status flag for a single ref update in `git push --porcelain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PushFlag {
    /// `' '` — fast-forward update.
    FastForward,
    /// `'+'` — forced update.
    ForcedUpdate,
    /// `'-'` — deleted ref.
    Deleted,
    /// `'*'` — new ref / branch / tag.
    NewRef,
    /// `'!'` — rejected ref update.
    Rejected,
    /// `'='` — already up to date.
    UpToDate,
    /// Unrecognized flag character.
    Unknown,
}

/// Single ref update line from `git push --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PushRefUpdate {
    pub flag: PushFlag,
    pub local_ref: String,
    pub remote_ref: String,
    pub summary: String,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
}

/// Parsed output of `git push --porcelain`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    pub remote: Option<String>,
    pub updates: Vec<PushRefUpdate>,
    pub done: bool,
}

impl PushResult {
    /// Returns `true` if any ref update was rejected (`'!'`).
    pub fn has_rejected(&self) -> bool {
        self.updates.iter().any(|u| u.flag == PushFlag::Rejected)
    }

    /// Returns `true` if any rejected ref update has a recognized Git porcelain
    /// non-fast-forward / remote-ahead reason (excluding `[remote rejected]` hook rejections).
    pub fn has_non_fast_forward_rejection(&self) -> bool {
        self.updates.iter().any(|u| {
            if u.flag != PushFlag::Rejected {
                return false;
            }
            let summary = u.summary.trim().to_ascii_lowercase();
            matches!(
                summary.as_str(),
                "[rejected] (non-fast-forward)"
                    | "[rejected] (fetch first)"
                    | "[rejected] (stale info)"
            )
        })
    }
}

/// Parses stdout from `git push --porcelain`.
pub fn parse_push_porcelain(stdout: &str) -> Result<PushResult, AppError> {
    let mut result = PushResult::default();

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(remote) = line.strip_prefix("To ") {
            result.remote = Some(remote.trim().to_string());
            continue;
        }
        if line == "Done" {
            result.done = true;
            continue;
        }
        // `git push --porcelain --set-upstream` prints an informational tracking confirmation
        // line (`branch '<name>' set up to track '<upstream>'.`) on stdout after `Done`.
        if is_set_upstream_confirmation_line(line) {
            continue;
        }

        // Porcelain format: <flag>\t<from>:<to>\t<summary>
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() != 3 || parts[0].chars().count() != 1 {
            return Err(parse_error(
                "git.parse.push",
                format!("Malformed git push --porcelain line: '{line}'"),
            ));
        }

        let flag_char = parts[0].chars().next().unwrap_or('?');
        let flag = match flag_char {
            ' ' => PushFlag::FastForward,
            '+' => PushFlag::ForcedUpdate,
            '-' => PushFlag::Deleted,
            '*' => PushFlag::NewRef,
            '!' => PushFlag::Rejected,
            '=' => PushFlag::UpToDate,
            _ => PushFlag::Unknown,
        };

        let (local_ref, remote_ref) = match parts[1].split_once(':') {
            Some((l, r)) => (l.to_string(), r.to_string()),
            None => (parts[1].to_string(), String::new()),
        };

        let summary = parts[2].to_string();
        let (old_oid, new_oid) = parse_push_oid_range(&summary);

        result.updates.push(PushRefUpdate {
            flag,
            local_ref,
            remote_ref,
            summary,
            old_oid,
            new_oid,
        });
    }

    Ok(result)
}

fn is_set_upstream_confirmation_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("branch '") && lower.contains("' set up to track ")
}

fn parse_push_oid_range(summary: &str) -> (Option<String>, Option<String>) {
    let token = summary.split_whitespace().next().unwrap_or("");
    let pair = token
        .split_once("...")
        .or_else(|| token.split_once(".."));

    if let Some((old, new)) = pair {
        if is_hex_oid(old) && is_hex_oid(new) {
            return (Some(old.to_string()), Some(new.to_string()));
        }
    }
    (None, None)
}

fn is_hex_oid(s: &str) -> bool {
    s.len() >= 4 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// 8. LFS Locks (`git lfs locks --json`)
// ---------------------------------------------------------------------------

/// Owner object inside a `git lfs locks --json` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLockOwner {
    pub name: String,
}

/// Single Git LFS lock entry parsed from `git lfs locks --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLock {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub owner: Option<LfsLockOwner>,
    #[serde(alias = "locked_at", default)]
    pub locked_at: String,
}

/// Parses stdout from `git lfs locks --json`.
pub fn parse_lfs_locks_json(stdout: &str) -> Result<Vec<LfsLock>, AppError> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }

    serde_json::from_str::<Vec<LfsLock>>(trimmed).map_err(|err| {
        parse_error(
            "git.parse.lfs_locks",
            format!("Failed to parse 'git lfs locks --json' output: {err}"),
        )
    })
}

fn parse_error(stage: &str, message: impl Into<String>) -> AppError {
    AppError::new(
        ErrorCategory::GitCommandFailed,
        stage,
        "Unexpected Git Output",
        message,
        TechnicalDetails::default(),
        vec![RecoveryAction::CopyDiagnosticBundle],
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_porcelain_v2_z_all_record_types() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"# branch.oid 0123456789abcdef0123456789abcdef01234567\0");
        raw.extend_from_slice(b"# branch.head feature/test\0");
        raw.extend_from_slice(b"# branch.upstream origin/feature/test\0");
        raw.extend_from_slice(b"# branch.ab +3 -1\0");
        raw.extend_from_slice(
            b"1 M. N... 100644 100644 100644 aaaaaaa bbbbbbb dir with spaces/\xD0\xBF\xD1\x80\xD0\xB8\xD0\xB2\xD0\xB5\xD1\x82.txt\0",
        );
        raw.extend_from_slice(
            b"2 R. N... 100644 100644 100644 aaaaaaa bbbbbbb R100 new name.txt\0old name.txt\0",
        );
        raw.extend_from_slice(
            b"u UU N... 100644 100644 100644 100644 1111111 2222222 3333333 conflict file.txt\0",
        );
        raw.extend_from_slice(b"? untracked file.uasset\0");
        raw.extend_from_slice(b"! ignored.log\0");

        let parsed = parse_status_porcelain_v2_z(&raw).expect("status should parse");

        assert_eq!(
            parsed.branch.oid.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(parsed.branch.head.as_deref(), Some("feature/test"));
        assert_eq!(
            parsed.branch.upstream.as_deref(),
            Some("origin/feature/test")
        );
        assert_eq!(parsed.branch.ahead, Some(3));
        assert_eq!(parsed.branch.behind, Some(1));
        assert!(!parsed.branch.detached);
        assert!(!parsed.branch.initial);

        assert_eq!(parsed.entries.len(), 5);
        assert_eq!(parsed.entries[0].path, "dir with spaces/привет.txt");
        assert_eq!(parsed.entries[1].kind, StatusKind::RenamedOrCopied);
        assert_eq!(parsed.entries[1].score, Some(100));
        assert_eq!(parsed.entries[1].path, "new name.txt");
        assert_eq!(parsed.entries[1].orig_path.as_deref(), Some("old name.txt"));
        assert_eq!(parsed.entries[2].kind, StatusKind::Unmerged);
        assert_eq!(parsed.entries[3].kind, StatusKind::Untracked);
        assert_eq!(parsed.entries[4].kind, StatusKind::Ignored);
    }

    #[test]
    fn parses_status_unknown_ahead_behind_header() {
        let raw = b"# branch.oid 0123456789abcdef\0# branch.head main\0# branch.ab +? -?\0";
        let parsed = parse_status_porcelain_v2_z(raw).expect("unknown ab should parse");
        assert_eq!(parsed.branch.ahead, None);
        assert_eq!(parsed.branch.behind, None);
    }

    #[test]
    fn rejects_non_utf8_paths_in_status_diff_and_unmerged() {
        let bad_status = b"? bad_\xFF_file.txt\0";
        let err = parse_status_porcelain_v2_z(bad_status)
            .expect_err("non-UTF-8 status path must return structured error");
        assert_eq!(err.category, ErrorCategory::InvalidInput);

        let bad_diff = b"A\0bad_\xFE_file.txt\0";
        let err = parse_diff_name_status_z(bad_diff)
            .expect_err("non-UTF-8 diff path must return structured error");
        assert_eq!(err.category, ErrorCategory::InvalidInput);

        let bad_unmerged = b"bad_\x80_file.txt\0";
        let err = parse_unmerged_z(bad_unmerged)
            .expect_err("non-UTF-8 unmerged path must return structured error");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
    }

    #[test]
    fn parses_diff_name_status_z_including_renames_and_unicode() {
        let raw = b"A\0added file.txt\0M\0\xD0\xB8\xD0\xB7\xD0\xBC\xD0\xB5\xD0\xBD\xD0\xB5\xD0\xBD.rs\0R095\0old path/a.txt\0new path/b.txt\0D\0removed.txt\0";
        let entries = parse_diff_name_status_z(raw).expect("diff should parse");

        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].status, DiffStatus::Added);
        assert_eq!(entries[0].path, "added file.txt");

        assert_eq!(entries[1].status, DiffStatus::Modified);
        assert_eq!(entries[1].path, "изменен.rs");

        assert_eq!(entries[2].status, DiffStatus::Renamed);
        assert_eq!(entries[2].score, Some(95));
        assert_eq!(entries[2].old_path.as_deref(), Some("old path/a.txt"));
        assert_eq!(entries[2].path, "new path/b.txt");

        assert_eq!(entries[3].status, DiffStatus::Deleted);
        assert_eq!(entries[3].path, "removed.txt");
    }

    #[test]
    fn parses_unmerged_z() {
        let raw =
            b"a b.txt\0\xD0\xBA\xD0\xBE\xD0\xBD\xD1\x84\xD0\xBB\xD0\xB8\xD0\xBA\xD1\x82.uasset\0";
        let paths = parse_unmerged_z(raw).expect("unmerged should parse");
        assert_eq!(paths, vec!["a b.txt", "конфликт.uasset"]);
    }

    #[test]
    fn parses_for_each_ref_local_and_remote() {
        let raw = b"refs/heads/main\0main\0aaaa1111\0origin/main\0*\nrefs/remotes/origin/main\0origin/main\0aaaa1111\0\0 \n";
        let refs = parse_for_each_ref(raw).expect("refs should parse");

        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].kind, RefKind::LocalBranch);
        assert!(refs[0].is_head);
        assert_eq!(refs[0].upstream.as_deref(), Some("origin/main"));

        assert_eq!(refs[1].kind, RefKind::RemoteBranch);
        assert!(!refs[1].is_head);
        assert_eq!(refs[1].upstream, None);
    }

    #[test]
    fn parses_log_commits_with_multiline_bodies_and_control_bytes() {
        let raw = concat!(
            "1111111111111111111111111111111111111111\01111111\0Allex\0allex@example.com\02026-12-08T10:00:00+00:00\0Subject with \x1e and \x1f\0Line 1 \x1f\nLine 2 \x1e\n\0\n",
            "2222222222222222222222222222222222222222\02222222\0Dev\0dev@example.com\02026-12-08T11:00:00+00:00\0Second\0\0\n"
        );
        let commits = parse_log_commits(raw.as_bytes()).expect("log should parse");

        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_hash, "1111111");
        assert_eq!(commits[0].subject, "Subject with \x1e and \x1f");
        assert_eq!(commits[0].body, "Line 1 \x1f\nLine 2 \x1e");
        assert_eq!(commits[1].short_hash, "2222222");
        assert_eq!(commits[1].body, "");
    }

    #[test]
    fn parses_ahead_behind() {
        let ab = parse_ahead_behind("4\t2\n").expect("ahead/behind should parse");
        assert_eq!(ab, AheadBehind { ahead: 4, behind: 2 });
    }

    #[test]
    fn parses_push_porcelain_fast_forward_and_rejected() {
        let stdout = "\
To git@github.com:Allexin/GitQuay.git
 \trefs/heads/main:refs/heads/main\t0123456..89abcdef
!\trefs/heads/feature:refs/heads/feature\t[rejected] (non-fast-forward)
=\trefs/heads/stable:refs/heads/stable\t[up to date]
Done
";
        let res = parse_push_porcelain(stdout).expect("push porcelain should parse");
        assert_eq!(
            res.remote.as_deref(),
            Some("git@github.com:Allexin/GitQuay.git")
        );
        assert!(res.done);
        assert!(res.has_rejected());
        assert!(res.has_non_fast_forward_rejection());
        assert_eq!(res.updates.len(), 3);

        assert_eq!(res.updates[0].flag, PushFlag::FastForward);
        assert_eq!(res.updates[0].old_oid.as_deref(), Some("0123456"));
        assert_eq!(res.updates[0].new_oid.as_deref(), Some("89abcdef"));

        assert_eq!(res.updates[1].flag, PushFlag::Rejected);
        assert_eq!(res.updates[1].summary, "[rejected] (non-fast-forward)");

        assert_eq!(res.updates[2].flag, PushFlag::UpToDate);
    }

    #[test]
    fn parses_push_porcelain_with_set_upstream_tracking_confirmation() {
        let stdout = "\
To /tmp/origin.git
*\trefs/heads/feature/GQ-777:refs/heads/feature/GQ-777\t[new branch]
Done
branch 'feature/GQ-777' set up to track 'origin/feature/GQ-777'.
";
        let res = parse_push_porcelain(stdout).expect("push --set-upstream porcelain should parse");
        assert!(res.done);
        assert_eq!(res.updates.len(), 1);
        assert_eq!(res.updates[0].flag, PushFlag::NewRef);
        assert_eq!(res.updates[0].local_ref, "refs/heads/feature/GQ-777");
        assert_eq!(res.updates[0].remote_ref, "refs/heads/feature/GQ-777");
    }

    #[test]
    fn parses_lfs_locks_json_and_empty() {
        assert_eq!(parse_lfs_locks_json("").unwrap(), Vec::<LfsLock>::new());
        assert_eq!(parse_lfs_locks_json("[]").unwrap(), Vec::<LfsLock>::new());

        let json = r#"[
            {
                "id": "12345",
                "path": "Content/Hero/Mesh.uasset",
                "locked_at": "2026-12-08T09:00:00Z",
                "owner": { "name": "Allex" }
            }
        ]"#;
        let locks = parse_lfs_locks_json(json).expect("lfs locks should parse");
        assert_eq!(locks.len(), 1);
        assert_eq!(locks[0].id, "12345");
        assert_eq!(locks[0].path, "Content/Hero/Mesh.uasset");
        assert_eq!(
            locks[0].owner.as_ref().map(|o| o.name.as_str()),
            Some("Allex")
        );
        assert_eq!(locks[0].locked_at, "2026-12-08T09:00:00Z");
    }
}
