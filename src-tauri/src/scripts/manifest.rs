//! Manifest (`scripts.json`), per-script sidecar (`<script>.json`), and glob pattern matching
//! for Custom Scripts (`docs/SPECIFICATION.md` §2.3).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCategory, TechnicalDetails};
use crate::git::TargetPlatform;

/// Manifest filename recognized in the root of any scripts directory
/// (`<AppDir>/scripts/scripts.json` and `<ProjectDir>/.gitquay/scripts/scripts.json`).
pub const SCRIPTS_MANIFEST_FILENAME: &str = "scripts.json";

/// Current manifest schema version.
pub const SCRIPTS_MANIFEST_VERSION: u32 = 1;

fn default_manifest_version() -> u32 {
    SCRIPTS_MANIFEST_VERSION
}

/// Root `scripts.json` manifest structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptManifest {
    #[serde(default = "default_manifest_version")]
    pub version: u32,
    #[serde(default)]
    pub rules: Vec<ScriptManifestRule>,
}

impl Default for ScriptManifest {
    fn default() -> Self {
        Self {
            version: SCRIPTS_MANIFEST_VERSION,
            rules: Vec::new(),
        }
    }
}

/// Single path/glob rule inside `scripts.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptManifestRule {
    /// Exact relative path or glob pattern (`*` single segment, `**` recursive segments) using `/`.
    #[serde(rename = "match")]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapters: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_editor_closed: Option<bool>,
}

/// Optional per-script sidecar metadata stored at `<script-filename>.json`.
///
/// Any specified field overrides the resolved `scripts.json` metadata for that script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSidecarMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapters: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_editor_closed: Option<bool>,
}

/// Effective resolved metadata for a discovered script after merging matching `scripts.json` rules
/// and any per-script `<script>.json` sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScriptMeta {
    pub adapters: Vec<String>,
    pub platforms: Vec<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub confirm: bool,
    pub requires_editor_closed: bool,
}

impl Default for ResolvedScriptMeta {
    fn default() -> Self {
        Self {
            adapters: vec!["*".to_string()],
            platforms: vec!["*".to_string()],
            label: None,
            description: None,
            confirm: false,
            requires_editor_closed: false,
        }
    }
}

impl ResolvedScriptMeta {
    /// Applies a matching [`ScriptManifestRule`] on top of this metadata (specified fields override).
    pub fn apply_rule(&mut self, rule: &ScriptManifestRule) {
        if let Some(ref adapters) = rule.adapters {
            self.adapters = normalize_filter_list(adapters);
        }
        if let Some(ref platforms) = rule.platforms {
            self.platforms = normalize_filter_list(platforms);
        }
        if let Some(ref label) = rule.label {
            let trimmed = label.trim();
            self.label = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(ref description) = rule.description {
            let trimmed = description.trim();
            self.description = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(confirm) = rule.confirm {
            self.confirm = confirm;
        }
        if let Some(requires_editor_closed) = rule.requires_editor_closed {
            self.requires_editor_closed = requires_editor_closed;
        }
    }

    /// Applies an optional per-script [`ScriptSidecarMeta`] on top of this metadata.
    pub fn apply_sidecar(&mut self, sidecar: &ScriptSidecarMeta) {
        if let Some(ref adapters) = sidecar.adapters {
            self.adapters = normalize_filter_list(adapters);
        }
        if let Some(ref platforms) = sidecar.platforms {
            self.platforms = normalize_filter_list(platforms);
        }
        if let Some(ref label) = sidecar.label {
            let trimmed = label.trim();
            self.label = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(ref description) = sidecar.description {
            let trimmed = description.trim();
            self.description = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(confirm) = sidecar.confirm {
            self.confirm = confirm;
        }
        if let Some(requires_editor_closed) = sidecar.requires_editor_closed {
            self.requires_editor_closed = requires_editor_closed;
        }
    }

    /// Returns `true` if `adapter_id` is permitted by [`Self::adapters`] (or `adapter_id` is `None`).
    pub fn matches_adapter(&self, adapter_id: Option<&str>) -> bool {
        let Some(target) = adapter_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        self.adapters
            .iter()
            .any(|entry| entry == "*" || entry.eq_ignore_ascii_case(target))
    }

    /// Returns `true` if `platform` is permitted by [`Self::platforms`].
    pub fn matches_platform(&self, platform: TargetPlatform) -> bool {
        let target = platform.as_str();
        self.platforms
            .iter()
            .any(|entry| entry == "*" || entry.eq_ignore_ascii_case(target))
    }
}

fn normalize_filter_list(items: &[String]) -> Vec<String> {
    items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s == "*" {
                "*".to_string()
            } else {
                s.to_ascii_lowercase()
            }
        })
        .collect()
}

/// Normalizes a relative script path or glob pattern to use forward slashes `/` without leading `./` or `/`.
pub fn normalize_script_relative_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let mut s = replaced.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s.trim_end_matches('/').to_string()
}

/// Parses a `scripts.json` manifest from JSON text.
pub fn parse_scripts_manifest(raw: &str, path: Option<&Path>) -> Result<ScriptManifest, AppError> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<ScriptManifest>(trimmed).map_err(|err| {
        let mut tech = TechnicalDetails::new();
        if let Some(p) = path {
            tech = tech.with_file_path(p.display().to_string());
        }
        AppError::new(
            ErrorCategory::InvalidInput,
            "scripts.manifest.parse",
            "Invalid Scripts Manifest",
            format!("Failed to parse scripts manifest JSON: {err}"),
            tech,
            Vec::new(),
            true,
        )
    })
}

/// Parses a per-script sidecar `<script>.json` from JSON text.
pub fn parse_script_sidecar(raw: &str, path: Option<&Path>) -> Result<ScriptSidecarMeta, AppError> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<ScriptSidecarMeta>(trimmed).map_err(|err| {
        let mut tech = TechnicalDetails::new();
        if let Some(p) = path {
            tech = tech.with_file_path(p.display().to_string());
        }
        AppError::new(
            ErrorCategory::InvalidInput,
            "scripts.sidecar.parse",
            "Invalid Script Sidecar",
            format!("Failed to parse script sidecar JSON: {err}"),
            tech,
            Vec::new(),
            true,
        )
    })
}

/// Loads `<dir>/scripts.json` if present, returning `Ok(None)` strictly when the file does not
/// exist. Unreadable files, escaping symlinks, or malformed JSON return a structured [`AppError`]
/// so safeguards (`confirm`, `requiresEditorClosed`, `adapters`) are never silently stripped.
pub fn load_manifest_in_dir(dir: &Path) -> Result<Option<ScriptManifest>, AppError> {
    let path = dir.join(SCRIPTS_MANIFEST_FILENAME);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(AppError::io(
                "scripts.manifest.read",
                format!("Failed to inspect scripts manifest '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(AppError::invalid_input(
            "scripts.manifest.path_escape",
            format!(
                "Scripts manifest '{}' must not be a symbolic link.",
                path.display()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(path.display().to_string())));
    }

    if let (Ok(canon_root), Ok(canon_file)) = (fs::canonicalize(dir), fs::canonicalize(&path)) {
        if !canon_file.starts_with(&canon_root) {
            return Err(AppError::invalid_input(
                "scripts.manifest.path_escape",
                format!(
                    "Scripts manifest '{}' resolves outside the scripts directory and cannot be loaded.",
                    path.display()
                ),
            )
            .with_technical(TechnicalDetails::new().with_file_path(path.display().to_string())));
        }
    }

    let raw = fs::read_to_string(&path).map_err(|err| {
        AppError::io(
            "scripts.manifest.read",
            format!("Failed to read scripts manifest '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )
    })?;
    parse_scripts_manifest(&raw, Some(&path)).map(Some)
}

/// Returns the sidecar path `<script-path>.json` (e.g. `Misc/Clean.bat.json`).
pub fn sidecar_path_for_script(script_path: &Path) -> PathBuf {
    let mut os = script_path.as_os_str().to_os_string();
    os.push(".json");
    PathBuf::from(os)
}

/// Loads the optional per-script sidecar `<script-path>.json` if present, returning `Ok(None)`
/// strictly when the sidecar does not exist. Unreadable, linked, escaping, or malformed sidecars
/// return a structured [`AppError`] so per-script safeguards are never silently stripped.
pub fn load_sidecar_for_script(
    script_path: &Path,
    canonical_root: Option<&Path>,
) -> Result<Option<ScriptSidecarMeta>, AppError> {
    let path = sidecar_path_for_script(script_path);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(AppError::io(
                "scripts.sidecar.read",
                format!("Failed to inspect script sidecar '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(AppError::invalid_input(
            "scripts.sidecar.path_escape",
            format!(
                "Script sidecar '{}' must not be a symbolic link.",
                path.display()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(path.display().to_string())));
    }

    if let Some(root) = canonical_root {
        let canon_file = fs::canonicalize(&path).map_err(|err| {
            AppError::io(
                "scripts.sidecar.read",
                format!("Failed to resolve script sidecar '{}': {err}", path.display()),
                Some(path.display().to_string()),
            )
        })?;
        if !canon_file.starts_with(root) {
            return Err(AppError::invalid_input(
                "scripts.sidecar.path_escape",
                format!(
                    "Script sidecar '{}' resolves outside the scripts directory and cannot be loaded.",
                    path.display()
                ),
            )
            .with_technical(TechnicalDetails::new().with_file_path(path.display().to_string())));
        }
    }

    let raw = fs::read_to_string(&path).map_err(|err| {
        AppError::io(
            "scripts.sidecar.read",
            format!("Failed to read script sidecar '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )
    })?;
    parse_script_sidecar(&raw, Some(&path)).map(Some)
}

/// Resolves effective script metadata for `relative_path` given an optional fallback baseline
/// manifest (used for bundled default global scripts when a pre-existing custom `scripts.json`
/// does not define rules for them), an optional directory manifest, and an optional per-script
/// sidecar.
///
/// Matching rules are applied in order: `baseline_manifest` (if any) -> `manifest` (if any) ->
/// `sidecar` (if any), with later specified fields overriding earlier ones.
pub fn resolve_script_meta_with_baseline(
    relative_path: &str,
    baseline_manifest: Option<&ScriptManifest>,
    manifest: Option<&ScriptManifest>,
    sidecar: Option<&ScriptSidecarMeta>,
    case_insensitive: bool,
) -> ResolvedScriptMeta {
    let mut resolved = ResolvedScriptMeta::default();
    let norm_path = normalize_script_relative_path(relative_path);

    if let Some(base) = baseline_manifest {
        for rule in &base.rules {
            if glob_match_path(&rule.pattern, &norm_path, case_insensitive) {
                resolved.apply_rule(rule);
            }
        }
    }

    if let Some(manifest) = manifest {
        for rule in &manifest.rules {
            if glob_match_path(&rule.pattern, &norm_path, case_insensitive) {
                resolved.apply_rule(rule);
            }
        }
    }

    if let Some(sidecar) = sidecar {
        resolved.apply_sidecar(sidecar);
    }

    resolved
}

/// Resolves effective script metadata for `relative_path` given an optional directory manifest
/// and optional per-script sidecar.
pub fn resolve_script_meta(
    relative_path: &str,
    manifest: Option<&ScriptManifest>,
    sidecar: Option<&ScriptSidecarMeta>,
    case_insensitive: bool,
) -> ResolvedScriptMeta {
    resolve_script_meta_with_baseline(relative_path, None, manifest, sidecar, case_insensitive)
}

/// Matches a normalized relative script path against an exact path or glob pattern supporting:
/// - Exact path match (`CompileProjectSource/Build.bat`)
/// - `*` wildcard within a single path segment (`Misc/*.bat`, `Misc/*`)
/// - `**` recursive wildcard matching zero or more path segments (`CompileProjectSource/**`, `Package/**`, `**/Clean*.bat`)
pub fn glob_match_path(pattern: &str, relative_path: &str, case_insensitive: bool) -> bool {
    let norm_pat = normalize_script_relative_path(pattern);
    let norm_path = normalize_script_relative_path(relative_path);

    if norm_pat.is_empty() || norm_path.is_empty() {
        return false;
    }

    let pat_str = if case_insensitive {
        norm_pat.to_ascii_lowercase()
    } else {
        norm_pat
    };
    let path_str = if case_insensitive {
        norm_path.to_ascii_lowercase()
    } else {
        norm_path
    };

    let pat_segs: Vec<&str> = pat_str.split('/').collect();
    let path_segs: Vec<&str> = path_str.split('/').collect();

    // If any pattern segment contains `**` combined with other characters (e.g. `foo**bar`),
    // fall back to character-level glob matching where `**` crosses `/` and `*` does not.
    if pat_segs
        .iter()
        .any(|seg| *seg != "**" && seg.contains("**"))
    {
        return char_glob_match(&pat_str, &path_str);
    }

    let m = pat_segs.len();
    let n = path_segs.len();
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[0][0] = true;

    for i in 1..=m {
        if pat_segs[i - 1] == "**" {
            dp[i][0] = dp[i - 1][0];
        }
    }

    for i in 1..=m {
        let p = pat_segs[i - 1];
        for j in 1..=n {
            if p == "**" {
                // `**` matches 0 segments (dp[i-1][j]) or 1+ segments (dp[i][j-1]).
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if dp[i - 1][j - 1] && segment_glob_match(p, path_segs[j - 1]) {
                dp[i][j] = true;
            }
        }
    }

    dp[m][n]
}

/// Matches a single path segment (no `/`) against a pattern supporting `*` wildcards.
fn segment_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let n = t.len();

    let mut prev = vec![false; n + 1];
    let mut curr = vec![false; n + 1];
    prev[0] = true;

    for &pc in &p {
        curr.fill(false);
        if pc == '*' {
            curr[0] = prev[0];
            for j in 1..=n {
                curr[j] = prev[j] || curr[j - 1];
            }
        } else {
            for j in 1..=n {
                if prev[j - 1] && pc == t[j - 1] {
                    curr[j] = true;
                }
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[n]
}

/// Character-level glob fallback when `**` appears embedded inside a path segment.
fn char_glob_match(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy)]
    enum Token {
        DoubleStar,
        SingleStar,
        Literal(char),
    }

    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut idx = 0;
    while idx < chars.len() {
        if chars[idx] == '*' && idx + 1 < chars.len() && chars[idx + 1] == '*' {
            tokens.push(Token::DoubleStar);
            while idx < chars.len() && chars[idx] == '*' {
                idx += 1;
            }
        } else if chars[idx] == '*' {
            tokens.push(Token::SingleStar);
            idx += 1;
        } else {
            tokens.push(Token::Literal(chars[idx]));
            idx += 1;
        }
    }

    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut prev = vec![false; n + 1];
    let mut curr = vec![false; n + 1];
    prev[0] = true;

    for tok in tokens {
        curr.fill(false);
        match tok {
            Token::DoubleStar => {
                curr[0] = prev[0];
                for j in 1..=n {
                    curr[j] = prev[j] || curr[j - 1];
                }
            }
            Token::SingleStar => {
                curr[0] = prev[0];
                for j in 1..=n {
                    curr[j] = prev[j] || (t[j - 1] != '/' && curr[j - 1]);
                }
            }
            Token::Literal(ch) => {
                for j in 1..=n {
                    if prev[j - 1] && t[j - 1] == ch {
                        curr[j] = true;
                    }
                }
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[n]
}
