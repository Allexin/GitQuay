//! Configurable background remote polling (`git ls-remote` -> `git fetch`).
//!
//! Runs exclusively on the project's Background Read-Only Lane:
//! - Pauses automatically while the Exclusive Mutation Lane is active.
//! - Cancels cleanly when a mutation starts or when the project closes.
//! - Validates remote names and terminates Git option parsing (`--`) to prevent option injection.
//! - Honors Git's configured `remote.<name>.fetch` refspec semantics (including mid-refspec
//!   wildcards, negative `^` exclusions, and non-heads/tags ref namespaces) and reconciles
//!   against actual local tracking refs on every cycle so stale tracking refs always converge.
//! - Preserves structured [`AppError`] values in [`ProjectEvent::RemotePollError`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::config::AppSettings;
use crate::error::{AppError, ErrorCategory};
use crate::git::{GitCommand, GitRunner};
use crate::project::actor::ProjectActorCore;
use crate::project::events::{BackgroundOperation, ProjectEvent};

/// Default remote name checked by background polling.
pub const DEFAULT_REMOTE_NAME: &str = "origin";

/// Configuration for a project's background remote polling loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePollConfig {
    /// Whether periodic remote polling is enabled.
    pub enabled: bool,
    /// Interval between lightweight `git ls-remote` checks. `Duration::ZERO` disables polling.
    pub interval: Duration,
    /// Remote name to poll (defaults to `"origin"`).
    pub remote: String,
    /// If `true`, performs an immediate poll on startup before waiting `interval`.
    pub poll_immediately: bool,
}

impl Default for RemotePollConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: Duration::from_secs(60),
            remote: DEFAULT_REMOTE_NAME.to_string(),
            poll_immediately: false,
        }
    }
}

impl RemotePollConfig {
    /// Constructs a [`RemotePollConfig`] from persisted [`AppSettings`].
    ///
    /// Honors `remote_poll_interval_secs == 0` as disabled polling.
    pub fn from_app_settings(settings: &AppSettings, remote: impl Into<String>) -> Self {
        let secs = settings.remote_poll_interval_secs;
        Self {
            enabled: secs > 0,
            interval: Duration::from_secs(secs),
            remote: remote.into(),
            poll_immediately: false,
        }
    }

    /// Returns `true` if polling is effectively active (`enabled && !interval.is_zero()`).
    pub fn is_active(&self) -> bool {
        self.enabled && !self.interval.is_zero()
    }
}

/// Outcome of a single `ls-remote` -> optional `fetch` poll cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePollOutcome {
    /// Whether remote refs differed from actual local tracking refs.
    pub changed: bool,
    /// Whether `git fetch` was executed during this cycle.
    pub fetched: bool,
    /// Sorted list of local/remote refnames that differed.
    pub changed_refs: Vec<String>,
}

/// Validates a Git remote name before passing it to Git plumbing commands or events.
///
/// Prevents option injection (leading `-`) and malformed remote names.
pub fn validate_remote_name(remote: &str, stage: &str) -> Result<(), AppError> {
    if remote.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Remote name must not be empty.",
        ));
    }
    if remote.starts_with('-') {
        return Err(AppError::invalid_input(
            stage,
            format!("Invalid remote name '{remote}': remote names must not start with '-'."),
        ));
    }
    if remote.chars().any(|c| c.is_whitespace() || c.is_control())
        || remote.contains("..")
        || remote.contains("@{")
    {
        return Err(AppError::invalid_input(
            stage,
            format!("Invalid remote name '{remote}'."),
        ));
    }
    Ok(())
}

/// Single Git ref pattern supporting either an exact refname or one `*` wildcard anywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefPattern {
    Exact(String),
    Wildcard { prefix: String, suffix: String },
}

impl RefPattern {
    /// Parses a ref pattern containing at most one `*` wildcard.
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }
        match raw.split_once('*') {
            None => Some(Self::Exact(raw.to_string())),
            Some((prefix, suffix)) => {
                // Git refspecs allow at most one `*` per side.
                if suffix.contains('*') {
                    return None;
                }
                Some(Self::Wildcard {
                    prefix: prefix.to_string(),
                    suffix: suffix.to_string(),
                })
            }
        }
    }

    /// Matches `refname`, returning the wildcard capture (`Some("")` for exact matches).
    pub fn capture<'a>(&self, refname: &'a str) -> Option<&'a str> {
        match self {
            Self::Exact(expected) => (refname == expected).then_some(""),
            Self::Wildcard { prefix, suffix } => {
                let after_prefix = refname.strip_prefix(prefix.as_str())?;
                after_prefix.strip_suffix(suffix.as_str())
            }
        }
    }

    /// Returns `true` if `refname` matches this pattern.
    pub fn matches(&self, refname: &str) -> bool {
        self.capture(refname).is_some()
    }

    /// Substitutes a captured wildcard slice into this destination pattern.
    pub fn substitute(&self, captured: &str) -> String {
        match self {
            Self::Exact(exact) => exact.clone(),
            Self::Wildcard { prefix, suffix } => format!("{prefix}{captured}{suffix}"),
        }
    }

    /// Returns a `git for-each-ref` prefix pattern covering all refs matched by this pattern.
    pub fn for_each_ref_prefix(&self) -> String {
        match self {
            Self::Exact(exact) => exact.clone(),
            Self::Wildcard { prefix, .. } => {
                // Trim back to the last complete path component boundary for `git for-each-ref`.
                let trimmed = prefix.trim_end_matches('/');
                if prefix.ends_with('/') {
                    trimmed.to_string()
                } else {
                    match trimmed.rfind('/') {
                        Some(idx) => trimmed[..idx].to_string(),
                        None => String::new(),
                    }
                }
            }
        }
    }
}

/// Parsed positive Git fetch refspec (`[+]src:dst`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRefspec {
    pub force: bool,
    pub src: RefPattern,
    pub dst: RefPattern,
}

impl FetchRefspec {
    /// Maps a remote refname to its destination local tracking ref if matched by this refspec.
    ///
    /// Supports full refs (`refs/heads/main`), `HEAD`, wildcards anywhere in `src`/`dst`,
    /// and Git abbreviated exact sources/destinations.
    pub fn map_remote_ref(&self, remote_ref: &str) -> Option<String> {
        match &self.src {
            RefPattern::Wildcard { .. } => {
                let captured = self.src.capture(remote_ref)?;
                Some(self.dst.substitute(captured))
            }
            RefPattern::Exact(expected) => {
                if exact_source_matches_remote_ref(expected, remote_ref) {
                    Some(normalize_exact_dst_ref(&self.dst))
                } else {
                    None
                }
            }
        }
    }

    /// Reverse-maps a local destination tracking ref back to its remote source refname.
    pub fn reverse_map_local_ref(&self, local_ref: &str) -> Option<String> {
        match &self.dst {
            RefPattern::Wildcard { .. } => {
                let captured = self.dst.capture(local_ref)?;
                Some(self.src.substitute(captured))
            }
            RefPattern::Exact(_) => {
                let norm_dst = normalize_exact_dst_ref(&self.dst);
                if local_ref == norm_dst {
                    Some(match &self.src {
                        RefPattern::Exact(s) => s.clone(),
                        RefPattern::Wildcard { prefix, suffix } => format!("{prefix}{suffix}"),
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Returns the `git for-each-ref` pattern covering this refspec's destination refs.
    pub fn dst_for_each_ref_pattern(&self) -> String {
        match &self.dst {
            RefPattern::Exact(_) => normalize_exact_dst_ref(&self.dst),
            RefPattern::Wildcard { .. } => self.dst.for_each_ref_prefix(),
        }
    }

    /// Returns `true` if this refspec's source is an abbreviated exact name (neither `HEAD`
    /// nor starting with `refs/`).
    fn is_abbreviated_exact_src(&self) -> bool {
        match &self.src {
            RefPattern::Exact(s) => s != "HEAD" && !s.starts_with("refs/"),
            RefPattern::Wildcard { .. } => false,
        }
    }

    /// Formats this refspec in Git CLI syntax (`[+]src:dst`) without rewriting the source.
    fn format_cli_refspec(&self) -> String {
        let plus = if self.force { "+" } else { "" };
        match (&self.src, &self.dst) {
            (RefPattern::Exact(s), RefPattern::Exact(_)) => {
                let dst_out = normalize_exact_dst_ref(&self.dst);
                format!("{plus}{s}:{dst_out}")
            }
            (
                RefPattern::Wildcard {
                    prefix: sp,
                    suffix: ss,
                },
                RefPattern::Wildcard {
                    prefix: dp,
                    suffix: ds,
                },
            ) => format!("{plus}{sp}*{ss}:{dp}*{ds}"),
            _ => String::new(),
        }
    }
}

/// Checks whether a Git fetch refspec exact source `spec_src` matches an advertised `remote_ref`,
/// following Git's `dwim_ref` / `match_explicit` abbreviated source rules (`HEAD`, exact,
/// `refs/<src>`, `refs/tags/<src>`, `refs/heads/<src>`, `refs/remotes/<src>`).
fn exact_source_matches_remote_ref(spec_src: &str, remote_ref: &str) -> bool {
    if spec_src == remote_ref {
        return true;
    }
    if spec_src == "HEAD" || spec_src.starts_with("refs/") {
        return false;
    }
    remote_ref == format!("refs/{spec_src}")
        || remote_ref == format!("refs/tags/{spec_src}")
        || remote_ref == format!("refs/heads/{spec_src}")
        || remote_ref == format!("refs/remotes/{spec_src}")
}

/// Normalizes an exact destination pattern to a full `refs/...` name matching Git's `remote.c`
/// fetch destination expansion rules:
/// - `refs/...` or `HEAD` -> unchanged
/// - `heads/...`, `tags/...`, `remotes/...` -> `refs/<dst>`
/// - any other bare name -> `refs/heads/<dst>` (regardless of whether the source is a tag).
fn normalize_exact_dst_ref(dst: &RefPattern) -> String {
    match dst {
        RefPattern::Exact(s) => {
            if s.starts_with("refs/") || s == "HEAD" {
                s.clone()
            } else if s.starts_with("heads/")
                || s.starts_with("tags/")
                || s.starts_with("remotes/")
            {
                format!("refs/{s}")
            } else {
                format!("refs/heads/{s}")
            }
        }
        RefPattern::Wildcard { prefix, suffix } => format!("{prefix}{suffix}"),
    }
}

/// Complete set of configured `remote.<name>.fetch` rules (positive mappings + `^` exclusions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchRefspecRules {
    pub positive: Vec<FetchRefspec>,
    pub negative: Vec<RefPattern>,
}

impl FetchRefspecRules {
    /// Parses all `remote.<name>.fetch` lines into positive mappings and negative `^` exclusions.
    pub fn parse_lines<'a, I>(lines: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut rules = Self::default();
        for raw in lines {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(neg) = trimmed.strip_prefix('^') {
                // Negative refspecs exclude matching source refs (strip optional empty `:`).
                let neg_src = neg.split_once(':').map_or(neg, |(s, _)| s);
                if let Some(pat) = RefPattern::parse(neg_src) {
                    rules.negative.push(pat);
                }
            } else if let Some(spec) = parse_fetch_refspec(trimmed) {
                rules.positive.push(spec);
            }
        }
        rules
    }

    /// Returns `true` if `remote_ref` is excluded by any negative `^` refspec.
    pub fn is_excluded(&self, remote_ref: &str) -> bool {
        self.negative.iter().any(|pat| match pat {
            RefPattern::Wildcard { .. } => pat.matches(remote_ref),
            RefPattern::Exact(exact) => exact_source_matches_remote_ref(exact, remote_ref),
        })
    }

    /// Maps `remote_ref` to all effective destination local tracking refs, respecting `^` exclusions.
    pub fn map_remote_ref(&self, remote_ref: &str) -> Vec<String> {
        if self.is_excluded(remote_ref) {
            return Vec::new();
        }
        let mut mapped = Vec::new();
        for spec in &self.positive {
            if let Some(dst) = spec.map_remote_ref(remote_ref) {
                mapped.push(dst);
            }
        }
        mapped
    }

    /// Resolves all effective `(local_dst, remote_ref, oid)` mappings from a remote advertisement,
    /// applying Git's abbreviated-source precedence (`exact` -> `refs/heads/` -> `refs/tags/` ->
    /// `refs/` -> `refs/remotes/`) and negative `^` exclusions.
    pub fn resolve_expected_local_refs(
        &self,
        remote_advertised: &BTreeMap<String, String>,
    ) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        let mut expected_local = BTreeMap::new();
        let mut remote_by_local = BTreeMap::new();

        for spec in &self.positive {
            match &spec.src {
                RefPattern::Wildcard { .. } => {
                    for (remote_ref, oid) in remote_advertised {
                        if self.is_excluded(remote_ref) {
                            continue;
                        }
                        if let Some(local_dst) = spec.map_remote_ref(remote_ref) {
                            expected_local.insert(local_dst.clone(), oid.clone());
                            remote_by_local.insert(local_dst, remote_ref.clone());
                        }
                    }
                }
                RefPattern::Exact(src_str) => {
                    if let Some((matched_remote, oid)) =
                        resolve_exact_remote_source(src_str, remote_advertised)
                    {
                        if !self.is_excluded(matched_remote) {
                            let local_dst = normalize_exact_dst_ref(&spec.dst);
                            expected_local.insert(local_dst.clone(), oid.to_string());
                            remote_by_local.insert(local_dst, matched_remote.to_string());
                        }
                    }
                }
            }
        }

        (expected_local, remote_by_local)
    }

    /// Returns `true` if any positive refspec uses an abbreviated exact source (neither `HEAD`
    /// nor starting with `refs/`).
    pub fn has_abbreviated_exact_src(&self) -> bool {
        self.positive
            .iter()
            .any(FetchRefspec::is_abbreviated_exact_src)
    }

    /// Returns CLI refspecs for all non-abbreviated positive refspecs (wildcards, `HEAD`, and
    /// full `refs/...` mappings) together with any `^` negative exclusions, suitable for a
    /// live `git fetch --prune` pass without triggering Git's abbreviated-source prune quirk.
    pub fn prunable_cli_refspecs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for spec in &self.positive {
            if !spec.is_abbreviated_exact_src() {
                let formatted = spec.format_cli_refspec();
                if !formatted.is_empty() {
                    out.push(formatted);
                }
            }
        }
        if out.is_empty() {
            return out;
        }
        for neg in &self.negative {
            match neg {
                RefPattern::Exact(s) => out.push(format!("^{s}")),
                RefPattern::Wildcard { prefix, suffix } => out.push(format!("^{prefix}*{suffix}")),
            }
        }
        out
    }

    /// Returns `true` if `local_ref` is actively managed by a non-excluded positive refspec.
    ///
    /// Applies negative `^` exclusions in reverse as well: if a tracking ref already existed
    /// locally before a negative refspec was added, Git preserves it without pruning, so the
    /// poller excludes it from reconciliation too.
    pub fn is_local_dst_managed(&self, local_ref: &str) -> bool {
        for spec in &self.positive {
            if let Some(src_ref) = spec.reverse_map_local_ref(local_ref) {
                if !self.is_excluded(&src_ref) {
                    return true;
                }
            }
        }
        false
    }
}

fn resolve_exact_remote_source<'a>(
    spec_src: &str,
    advertised: &'a BTreeMap<String, String>,
) -> Option<(&'a str, &'a str)> {
    if let Some((k, v)) = advertised.get_key_value(spec_src) {
        return Some((k.as_str(), v.as_str()));
    }
    if spec_src == "HEAD" || spec_src.starts_with("refs/") {
        return None;
    }
    // Match Git's `ref_rev_parse_rules` precedence (`refs.c`):
    // `refs/<name>` -> `refs/tags/<name>` -> `refs/heads/<name>` -> `refs/remotes/<name>`.
    for candidate in [
        format!("refs/{spec_src}"),
        format!("refs/tags/{spec_src}"),
        format!("refs/heads/{spec_src}"),
        format!("refs/remotes/{spec_src}"),
    ] {
        if let Some((k, v)) = advertised.get_key_value(&candidate) {
            return Some((k.as_str(), v.as_str()));
        }
    }
    None
}

/// Parses a single positive `remote.<name>.fetch` refspec line (`[+]src:dst`).
///
/// Negative refspecs (`^...`) and malformed entries without `:` return `None`.
pub fn parse_fetch_refspec(raw: &str) -> Option<FetchRefspec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('^') {
        return None;
    }
    let (force, without_force) = match trimmed.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    let (src_str, dst_str) = without_force.split_once(':')?;
    let src = RefPattern::parse(src_str)?;
    let dst = RefPattern::parse(dst_str)?;
    // Git requires both sides to either both have a wildcard or neither have one.
    match (&src, &dst) {
        (RefPattern::Wildcard { .. }, RefPattern::Wildcard { .. })
        | (RefPattern::Exact(_), RefPattern::Exact(_)) => Some(FetchRefspec { force, src, dst }),
        _ => None,
    }
}

/// Parses stdout from `git ls-remote --refs -- <remote>` into `refname -> oid`.
///
/// Peeled tag entries (`^{}`) are ignored defensively.
pub fn parse_ls_remote_output(stdout: &str) -> BTreeMap<String, String> {
    let mut refs = BTreeMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(oid), Some(refname)) = (parts.next(), parts.next()) else {
            continue;
        };
        if refname.ends_with("^{}") {
            continue;
        }
        refs.insert(refname.to_string(), oid.to_string());
    }
    refs
}

/// Computes the sorted list of refnames that were added, updated, or removed between two snapshots.
pub fn diff_remote_refs(
    previous: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut changed = Vec::new();

    for (refname, oid) in current {
        if previous.get(refname) != Some(oid) {
            changed.push(refname.clone());
        }
    }
    for refname in previous.keys() {
        if !current.contains_key(refname) {
            changed.push(refname.clone());
        }
    }

    changed.sort();
    changed
}

/// Executes a single remote poll cycle on `core`'s Background Read-Only Lane:
/// 1. Validates `remote` and loads configured `remote.<remote>.fetch` refspecs (including
///    `^` exclusions and mid-refspec wildcards; does not synthesize nonexistent mappings).
/// 2. Runs `git ls-remote --refs -- <remote>` and maps advertised refs through the effective
///    refspecs to expected local tracking refs.
/// 3. Reads actual local tracking refs via `git for-each-ref` and compares against expected.
/// 4. If any tracking ref differs, runs `git fetch --prune -- <remote>` and emits
///    [`ProjectEvent::RemoteUpdated`]; otherwise emits [`ProjectEvent::RemotePolled`].
///
/// Because every cycle reconciles directly against actual local tracking refs (never a stale
/// pre-fetch advertisement cache), remote rollbacks or concurrent pushes between `ls-remote`
/// and `fetch` always converge cleanly on the next poll.
pub async fn poll_remote_once(
    core: &Arc<ProjectActorCore>,
    git: &GitRunner,
    remote: &str,
) -> Result<RemotePollOutcome, AppError> {
    poll_remote_once_inner(core, git, remote, None).await
}

#[cfg(test)]
pub(crate) async fn poll_remote_once_with_before_fetch<F, Fut>(
    core: &Arc<ProjectActorCore>,
    git: &GitRunner,
    remote: &str,
    before_fetch: F,
) -> Result<RemotePollOutcome, AppError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    poll_remote_once_inner(
        core,
        git,
        remote,
        Some(Box::new(move || Box::pin(before_fetch()))),
    )
    .await
}

type BeforeFetchHook =
    Box<dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send>;

async fn poll_remote_once_inner(
    core: &Arc<ProjectActorCore>,
    git: &GitRunner,
    remote: &str,
    before_fetch: Option<BeforeFetchHook>,
) -> Result<RemotePollOutcome, AppError> {
    validate_remote_name(remote, "project.poll.remote")?;

    let repo_path = core.repo_path().to_path_buf();

    // Verify the remote is actually configured and read its fetch refspecs.
    let rules = load_remote_fetch_refspecs(core, git, remote).await?;

    // Step 1: Lightweight `git ls-remote -- <remote>` on the Background Lane.
    // Running without `--refs` includes remote `HEAD` (so `+HEAD:refs/remotes/origin/default`
    // works) as well as all non-heads/tags namespaces, while `parse_ls_remote_output` filters `^{}`.
    let remote_advertised = core
        .run_background(BackgroundOperation::LsRemote, |cancel| {
            let git = git.clone();
            let repo_path = repo_path.clone();
            let remote = remote.to_string();
            async move {
                let output = git
                    .run(
                        GitCommand::new("ls-remote")
                            .cwd(&repo_path)
                            .args(["--", &remote])
                            .stage("project.poll.ls_remote")
                            .cancel_token(cancel),
                    )
                    .await?;
                Ok(parse_ls_remote_output(&output.stdout_str()))
            }
        })
        .await?;

    // If the remote has no positive fetch refspecs configured, a plain `git fetch` will not
    // create or update local tracking refs; report online connectivity without spurious fetches.
    if rules.positive.is_empty() {
        core.emit(ProjectEvent::RemotePolled {
            project_id: core.project_id().to_string(),
            remote: remote.to_string(),
            online: true,
            changed: false,
        });
        return Ok(RemotePollOutcome {
            changed: false,
            fetched: false,
            changed_refs: Vec::new(),
        });
    }

    // Map remote advertisements through the effective fetch refspecs -> expected local tracking refs.
    let (expected_local, remote_by_local) = rules.resolve_expected_local_refs(&remote_advertised);

    // Step 2: Reconcile against actual local tracking refs matched by non-excluded refspecs.
    let actual_local = load_actual_local_tracking_refs(core, git, &rules).await?;
    let changed_local = diff_remote_refs(&actual_local, &expected_local);

    if changed_local.is_empty() {
        core.emit(ProjectEvent::RemotePolled {
            project_id: core.project_id().to_string(),
            remote: remote.to_string(),
            online: true,
            changed: false,
        });
        return Ok(RemotePollOutcome {
            changed: false,
            fetched: false,
            changed_refs: Vec::new(),
        });
    }

    // Report canonical remote refnames where known, falling back to the pruned local tracking ref.
    let mut changed_refs: Vec<String> = changed_local
        .iter()
        .map(|local_ref| {
            remote_by_local
                .get(local_ref)
                .cloned()
                .unwrap_or_else(|| local_ref.clone())
        })
        .collect();
    changed_refs.sort();
    changed_refs.dedup();

    if let Some(hook) = before_fetch {
        hook().await;
    }

    // Step 3: Local tracking refs differ -> run `git fetch` on the Background Lane.
    // - When no abbreviated exact sources are configured, a single `git fetch --prune -- <remote>`
    //   resolves and prunes everything atomically against the fetch's live ref view.
    // - When abbreviated exact sources ARE configured, preserve Git's live fetch-time source
    //   resolution by running `git fetch -- <remote>` (never pre-resolving from the earlier
    //   `ls-remote` snapshot), and then if non-abbreviated refspecs (e.g. `refs/heads/*`) are
    //   also present, run `git fetch --prune -- <remote> <non_abbreviated_refspecs...>` so
    //   Git's own live `--prune` prunes deleted tracking refs cleanly.
    let has_abbreviated = rules.has_abbreviated_exact_src();
    let prunable_refspecs = if has_abbreviated {
        rules.prunable_cli_refspecs()
    } else {
        Vec::new()
    };

    core.run_background(BackgroundOperation::Fetch, |cancel| {
        let git = git.clone();
        let repo_path = repo_path.clone();
        let remote = remote.to_string();
        async move {
            if !has_abbreviated {
                git.run(
                    GitCommand::new("fetch")
                        .cwd(&repo_path)
                        .args(["--prune", "--", &remote])
                        .stage("project.poll.fetch")
                        .cancel_token(cancel),
                )
                .await?;
            } else {
                // Step 3a: Live fetch-time pruning for all non-abbreviated refspecs (e.g., `refs/heads/*`).
                // Runs BEFORE the full fetch so abbreviated destinations under `refs/remotes/<remote>/*`
                // (like `origin/abbr-main`) are restored/updated in Step 3b rather than left pruned.
                if !prunable_refspecs.is_empty() {
                    let mut prune_cmd = GitCommand::new("fetch")
                        .cwd(&repo_path)
                        .args(["--prune", "--", &remote]);
                    for spec in &prunable_refspecs {
                        prune_cmd = prune_cmd.arg(spec);
                    }
                    git.run(
                        prune_cmd
                            .stage("project.poll.prune")
                            .cancel_token(cancel.clone()),
                    )
                    .await?;
                }

                // Step 3b: Live fetch-time resolution for all configured refspecs (including
                // abbreviated exact sources like `+shared:refs/remotes/origin/shared-ref`).
                git.run(
                    GitCommand::new("fetch")
                        .cwd(&repo_path)
                        .args(["--", &remote])
                        .stage("project.poll.fetch")
                        .cancel_token(cancel),
                )
                .await?;
            }
            Ok(())
        }
    })
    .await?;

    core.emit(ProjectEvent::RemoteUpdated {
        project_id: core.project_id().to_string(),
        remote: remote.to_string(),
        changed_refs: changed_refs.clone(),
    });

    Ok(RemotePollOutcome {
        changed: true,
        fetched: true,
        changed_refs,
    })
}

async fn load_remote_fetch_refspecs(
    core: &Arc<ProjectActorCore>,
    git: &GitRunner,
    remote: &str,
) -> Result<FetchRefspecRules, AppError> {
    let repo_path = core.repo_path().to_path_buf();
    let remote_owned = remote.to_string();

    core.run_background(BackgroundOperation::Status, |cancel| {
        let git = git.clone();
        async move {
            // Confirm `remote` is a configured remote name (not a URL or option).
            let remotes_out = git
                .run(
                    GitCommand::new("remote")
                        .cwd(&repo_path)
                        .stage("project.poll.remote")
                        .cancel_token(cancel.clone()),
                )
                .await?;
            let configured = remotes_out
                .stdout_str()
                .lines()
                .any(|line| line.trim() == remote_owned);
            if !configured {
                return Err(AppError::invalid_input(
                    "project.poll.remote",
                    format!("Remote '{remote_owned}' is not configured in this repository."),
                ));
            }

            let key = format!("remote.{remote_owned}.fetch");
            match git
                .run(
                    GitCommand::new("config")
                        .cwd(&repo_path)
                        .args(["--get-all", "--", &key])
                        .stage("project.poll.refspec")
                        .cancel_token(cancel),
                )
                .await
            {
                Ok(out) => {
                    let stdout = out.stdout_str();
                    Ok(FetchRefspecRules::parse_lines(stdout.lines()))
                }
                // Git exits with code 1 and empty stderr ONLY when the config key is absent.
                // Propagate cancellation, corrupt config (exit 128), and all other errors.
                Err(err)
                    if err.category == ErrorCategory::GitCommandFailed
                        && err.technical.exit_code == Some(1)
                        && err.technical.stderr_tail.is_none() =>
                {
                    Ok(FetchRefspecRules::default())
                }
                Err(err) => Err(err),
            }
        }
    })
    .await
}

async fn load_actual_local_tracking_refs(
    core: &Arc<ProjectActorCore>,
    git: &GitRunner,
    rules: &FetchRefspecRules,
) -> Result<BTreeMap<String, String>, AppError> {
    let repo_path = core.repo_path().to_path_buf();
    let patterns: Vec<String> = rules
        .positive
        .iter()
        .map(FetchRefspec::dst_for_each_ref_pattern)
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let rules_cloned = rules.clone();

    core.run_background(BackgroundOperation::Status, |cancel| {
        let git = git.clone();
        async move {
            // Query `%(symref)` explicitly so only true symbolic refs (like `refs/remotes/origin/HEAD`)
            // are skipped, while direct fetch destinations ending in `/HEAD` (like
            // `refs/remotes/origin/snapshots/HEAD`) are tracked and converge cleanly.
            let mut cmd = GitCommand::new("for-each-ref")
                .cwd(&repo_path)
                .arg("--format=%(refname)%00%(objectname)%00%(symref)")
                .stage("project.poll.local_refs")
                .cancel_token(cancel);
            for pat in &patterns {
                cmd = cmd.arg(pat);
            }
            let output = git.run(cmd).await?;
            let mut map = BTreeMap::new();
            for line in output.stdout_str().lines() {
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.split('\0');
                let (Some(refname), Some(oid), symref) = (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                // Skip only actual symbolic refs.
                if symref.is_some_and(|s| !s.is_empty()) {
                    continue;
                }
                // Only include local refs actively managed by a non-excluded fetch refspec.
                if rules_cloned.is_local_dst_managed(refname) {
                    map.insert(refname.to_string(), oid.to_string());
                }
            }
            Ok(map)
        }
    })
    .await
}

/// Active background remote polling task handle.
pub struct ProjectRemotePoller {
    task: JoinHandle<()>,
}

impl ProjectRemotePoller {
    /// Spawns the configurable periodic remote polling loop attached to `core`.
    ///
    /// Returns a structured [`AppError`] instead of panicking if called without an entered
    /// Tokio runtime, or if `config.remote` is invalid.
    pub fn spawn(
        core: Arc<ProjectActorCore>,
        git: GitRunner,
        config: RemotePollConfig,
    ) -> Result<Self, AppError> {
        let rt = tokio::runtime::Handle::try_current().map_err(|_| {
            AppError::platform(
                "project.runtime.missing",
                "Cannot start project remote poller without an active Tokio runtime.",
            )
        })?;

        let remote = if config.remote.trim().is_empty() {
            DEFAULT_REMOTE_NAME.to_string()
        } else {
            config.remote.clone()
        };
        validate_remote_name(&remote, "project.poll.remote")?;

        let shutdown = core.shutdown_token();
        let interval = config.interval.max(Duration::from_millis(25));
        let poll_immediately = config.poll_immediately;

        let task = rt.spawn(async move {
            let mut first_iteration = true;

            loop {
                if shutdown.is_cancelled() {
                    break;
                }

                if !(first_iteration && poll_immediately) {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        _ = tokio::time::sleep(interval) => {}
                    }
                }
                first_iteration = false;

                if shutdown.is_cancelled() {
                    break;
                }

                // Pause cleanly while an exclusive mutation is active.
                if core.is_mutation_active() {
                    core.wait_for_mutation_idle().await;
                    if shutdown.is_cancelled() {
                        break;
                    }
                }

                match poll_remote_once(&core, &git, &remote).await {
                    Ok(_) => {}
                    Err(err) if err.category == ErrorCategory::Cancelled => {
                        // Interrupted by a mutation starting or project shutdown; pause and retry
                        // on the next cycle without emitting a false network error.
                        if shutdown.is_cancelled() {
                            break;
                        }
                        core.wait_for_mutation_idle().await;
                    }
                    Err(error) => {
                        core.emit(ProjectEvent::RemotePollError {
                            project_id: core.project_id().to_string(),
                            remote: remote.clone(),
                            error,
                        });
                    }
                }
            }
        });

        Ok(Self { task })
    }

    /// Waits for the polling task to exit after shutdown has been signaled.
    pub async fn join(self) {
        let _ = self.task.await;
    }
}
