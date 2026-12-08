//! Declarative `branchNaming` rules engine (`docs/SPECIFICATION.md` §2.1).
//!
//! Configured in repository `gitquay.json` (with `dgs.json` and cached fallback via
//! [`crate::config::load_repo_config`]). Supports:
//! - Template placeholders: `{taskKey}`, `{user}`, `{name}`, `{name:PascalCase}`,
//!   `{name:kebab}`, `{name:snake}`, and `{date}` (`YYYYMMDD` UTC).
//! - Automatic template selection by tracker task type (e.g., `feature/{taskKey}`,
//!   `bugfix/{taskKey}`).
//! - Optional `validationRegex`, `validationHint`, and `strict` mode (soft warning vs hard block).
//! - Fallback to free-text Git-ref-validated input when `branchNaming` is not configured.

use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::config::BranchNamingConfig;
use crate::tx::journal::utc_rfc3339_now;

/// Named template option exposed to the Create Branch dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchNamingTemplateEntry {
    pub key: String,
    pub template: String,
    pub is_default: bool,
}

/// Pure input payload evaluated by the `branchNaming` rules engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchNamingInput {
    /// Optional literal free-text branch name entered by the user.
    /// When `Some` and non-empty, bypasses template rendering and validates directly against
    /// Git ref rules and any configured `validationRegex` / `strict` policy.
    pub custom_branch_name: Option<String>,
    /// Explicit template key selected from `BranchNamingConfig::templates`.
    pub template_key: Option<String>,
    /// Tracker task type (e.g. `"Bug"`, `"Story"`, `"feature"`, `"bugfix"`) used to auto-select
    /// a template when `template_key` is not specified.
    pub task_type: Option<String>,
    /// Value for `{taskKey}` (e.g. `"PROJ-123"`).
    pub task_key: Option<String>,
    /// Value for `{name}` / `{name:PascalCase}` / `{name:kebab}` / `{name:snake}`.
    pub name: Option<String>,
    /// Resolved user handle for `{user}` (e.g. from settings override or Git `user.name`).
    pub user: Option<String>,
    /// Optional `YYYYMMDD` date override for `{date}` (defaults to current UTC date).
    pub date: Option<String>,
}

/// Pure evaluation outcome returned by [`evaluate_branch_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchNameEvaluation {
    pub candidate: String,
    pub selected_template_key: Option<String>,
    pub selected_template: Option<String>,
    pub used_free_text: bool,
    pub is_configured: bool,
    pub strict: bool,
    pub is_valid_git_ref: bool,
    pub matches_regex: bool,
    pub blocked_by_strict_rule: bool,
    pub can_create: bool,
    pub missing_placeholders: Vec<String>,
    pub unknown_placeholders: Vec<String>,
    pub validation_hint: Option<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Returns `true` when `config` defines at least one branch naming template or validation regex.
pub fn is_branch_naming_configured(config: Option<&BranchNamingConfig>) -> bool {
    let Some(cfg) = config else {
        return false;
    };
    cfg.default_template
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || !cfg.templates.is_empty()
        || cfg
            .validation_regex
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

/// Returns the ordered list of available templates from `BranchNamingConfig` for UI pickers.
pub fn list_available_templates(
    config: Option<&BranchNamingConfig>,
) -> Vec<BranchNamingTemplateEntry> {
    let Some(cfg) = config else {
        return Vec::new();
    };

    let default_tpl = cfg
        .default_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut entries = Vec::new();
    let mut default_matched = false;

    for (key, tpl) in &cfg.templates {
        let trimmed = tpl.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_default = default_tpl.is_some_and(|d| d == trimmed)
            || (default_tpl.is_none() && key.eq_ignore_ascii_case("default"));
        if is_default {
            default_matched = true;
        }
        entries.push(BranchNamingTemplateEntry {
            key: key.clone(),
            template: trimmed.to_string(),
            is_default,
        });
    }

    if let Some(d) = default_tpl {
        if !default_matched {
            entries.insert(
                0,
                BranchNamingTemplateEntry {
                    key: "default".to_string(),
                    template: d.to_string(),
                    is_default: true,
                },
            );
        }
    }

    entries
}

/// Returns the current UTC calendar date formatted as `YYYYMMDD`.
pub fn utc_yyyymmdd_now() -> String {
    let ts = utc_rfc3339_now();
    // `utc_rfc3339_now` always produces `YYYY-MM-DDTHH:MM:SSZ` (ASCII).
    if ts.len() >= 10 {
        format!("{}{}{}", &ts[0..4], &ts[5..7], &ts[8..10])
    } else {
        ts
    }
}

/// Splits an arbitrary human-entered label or identifier into normalized words, respecting
/// punctuation/whitespace boundaries as well as camelCase, PascalCase, and acronym transitions.
///
/// Examples:
/// - `"fix vehicle crash"` -> `["fix", "vehicle", "crash"]`
/// - `"FixVehicleCrash"` -> `["Fix", "Vehicle", "Crash"]`
/// - `"HTTPServerError"` -> `["HTTP", "Server", "Error"]`
/// - `"UE5_asset-loader 2"` -> `["UE5", "asset", "loader", "2"]`
pub fn split_identifier_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();

    for chunk in input.split(|c: char| !c.is_alphanumeric()) {
        if chunk.is_empty() {
            continue;
        }
        let chars: Vec<char> = chunk.chars().collect();
        let mut current = String::new();

        for (i, &curr) in chars.iter().enumerate() {
            if i > 0 {
                let prev = chars[i - 1];
                let next = chars.get(i + 1).copied();
                let split_before = (curr.is_uppercase()
                    && (prev.is_lowercase() || prev.is_numeric()))
                    || (prev.is_uppercase()
                        && curr.is_uppercase()
                        && next.is_some_and(char::is_lowercase));
                if split_before && !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            current.push(curr);
        }

        if !current.is_empty() {
            words.push(current);
        }
    }

    words
}

/// Converts `input` into `PascalCase` (e.g., `"fix vehicle crash"` -> `"FixVehicleCrash"`).
pub fn to_pascal_case(input: &str) -> String {
    let mut out = String::new();
    for word in split_identifier_words(input) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            for up in first.to_uppercase() {
                out.push(up);
            }
            for ch in chars {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
        }
    }
    out
}

/// Converts `input` into `kebab-case` (e.g., `"Fix Vehicle Crash"` -> `"fix-vehicle-crash"`).
pub fn to_kebab_case(input: &str) -> String {
    split_identifier_words(input)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

/// Converts `input` into `snake_case` (e.g., `"Fix Vehicle Crash"` -> `"fix_vehicle_crash"`).
pub fn to_snake_case(input: &str) -> String {
    split_identifier_words(input)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

/// Trims surrounding whitespace and collapses internal whitespace runs into `-` so free-text
/// `{name}` and `{user}` tokens remain safe Git branch segments without mangling intentional case.
pub fn sanitize_ref_token(input: &str) -> String {
    input
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

/// Validates a Git branch short name against `git-check-ref-format(1)` rules plus GitQuay
/// safety invariants (forbids leading `-`, reserved `"HEAD"`, and `"@"`).
pub fn validate_git_branch_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Branch name must not be empty.".to_string());
    }
    if name.starts_with('-') {
        return Err("Branch name must not start with '-'.".to_string());
    }
    if name == "@" {
        return Err("Branch name must not be '@'.".to_string());
    }
    if name == "HEAD" {
        return Err("Branch name must not be reserved name 'HEAD'.".to_string());
    }
    if name.starts_with('/') || name.ends_with('/') {
        return Err("Branch name must not start or end with '/'.".to_string());
    }
    if name.contains("//") {
        return Err("Branch name must not contain consecutive '/' characters ('//').".to_string());
    }
    if name.ends_with('.') {
        return Err("Branch name must not end with '.'.".to_string());
    }
    if name.contains("..") {
        return Err("Branch name must not contain '..'.".to_string());
    }
    if name.contains("@{") {
        return Err("Branch name must not contain '@{'.".to_string());
    }

    for ch in name.chars() {
        if ch.is_control()
            || ch == ' '
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        {
            return Err(format!(
                "Branch name contains invalid Git reference character '{ch}'."
            ));
        }
    }

    for component in name.split('/') {
        if component.is_empty() {
            return Err("Branch name contains an empty path component.".to_string());
        }
        if component.starts_with('.') {
            return Err(format!(
                "Branch name component '{component}' must not start with '.'."
            ));
        }
        if component.ends_with(".lock") {
            return Err(format!(
                "Branch name component '{component}' must not end with '.lock'."
            ));
        }
    }

    Ok(())
}

/// Selects the active template from `config` using:
/// 1. Explicit `template_key` (exact or case-insensitive match in `config.templates`).
/// 2. Tracker `task_type` (exact -> case-insensitive -> normalized task-type synonyms in `config.templates`).
/// 3. `config.default_template` (or `"default"` key in `config.templates`).
/// 4. Single configured entry in `config.templates` (when no `default_template` is set).
pub fn select_template(
    config: &BranchNamingConfig,
    template_key: Option<&str>,
    task_type: Option<&str>,
) -> Result<Option<(Option<String>, String)>, String> {
    if let Some(raw_key) = template_key.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, tpl)) = find_template_key(config, raw_key) {
            return Ok(Some((Some(k), tpl)));
        }
        if raw_key.eq_ignore_ascii_case("default") {
            if let Some(default_tpl) = config
                .default_template
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some((Some("default".to_string()), default_tpl.to_string())));
            }
        }
        return Err(format!(
            "Unknown branch naming template '{raw_key}'. Check branchNaming.templates in gitquay.json."
        ));
    }

    if let Some(raw_type) = task_type.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, tpl)) = find_template_for_task_type(config, raw_type) {
            return Ok(Some((Some(k), tpl)));
        }
    }

    if let Some(default_tpl) = config
        .default_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let matched_key = config
            .templates
            .iter()
            .find(|(_, v)| v.trim() == default_tpl)
            .map(|(k, _)| k.clone());
        return Ok(Some((matched_key, default_tpl.to_string())));
    }

    if let Some((k, tpl)) = find_template_key(config, "default") {
        return Ok(Some((Some(k), tpl)));
    }

    let non_empty_templates: Vec<(&String, &String)> = config
        .templates
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    if non_empty_templates.len() == 1 {
        let (k, tpl) = non_empty_templates[0];
        return Ok(Some((Some(k.clone()), tpl.trim().to_string())));
    }

    Ok(None)
}

fn find_template_key(config: &BranchNamingConfig, key: &str) -> Option<(String, String)> {
    if let Some(tpl) = config.templates.get(key) {
        let trimmed = tpl.trim();
        if !trimmed.is_empty() {
            return Some((key.to_string(), trimmed.to_string()));
        }
    }
    config.templates.iter().find_map(|(k, v)| {
        let trimmed = v.trim();
        if !trimmed.is_empty() && k.eq_ignore_ascii_case(key) {
            Some((k.clone(), trimmed.to_string()))
        } else {
            None
        }
    })
}

fn find_template_for_task_type(
    config: &BranchNamingConfig,
    task_type: &str,
) -> Option<(String, String)> {
    if let Some(found) = find_template_key(config, task_type) {
        return Some(found);
    }

    // Normalize common tracker task-type labels (e.g. Jira "Bug", "Story", "New Feature").
    let normalized = to_kebab_case(task_type);
    if let Some(found) = find_template_key(config, &normalized) {
        return Some(found);
    }

    let synonyms: &[&str] = match normalized.as_str() {
        "bug" | "defect" | "error" | "incident" | "fix" | "bugfix" | "bug-fix" => {
            &["bugfix", "bug", "fix"]
        }
        "hotfix" | "hot-fix" | "critical" | "blocker" => &["hotfix", "bugfix", "fix"],
        "story" | "user-story" | "feature" | "new-feature" | "enhancement" | "improvement"
        | "epic" => &["feature", "feat", "story"],
        "task" | "sub-task" | "subtask" | "chore" | "maintenance" => &["task", "chore", "feature"],
        "refactor" | "refactoring" | "tech-debt" | "technical-debt" => {
            &["refactor", "chore", "feature"]
        }
        "docs" | "doc" | "documentation" => &["docs", "doc", "chore"],
        _ => &[],
    };

    for alias in synonyms {
        if let Some(found) = find_template_key(config, alias) {
            return Some(found);
        }
    }

    None
}

struct RenderedTemplate {
    rendered: String,
    missing_placeholders: Vec<String>,
    unknown_placeholders: Vec<String>,
    syntax_errors: Vec<String>,
}

fn render_template(template: &str, input: &BranchNamingInput, effective_date: &str) -> RenderedTemplate {
    let mut rendered = String::with_capacity(template.len() + 32);
    let mut missing_placeholders = Vec::new();
    let mut unknown_placeholders = Vec::new();
    let mut syntax_errors = Vec::new();

    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            let mut token = String::new();
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == '}' {
                    closed = true;
                    break;
                }
                if inner == '{' {
                    syntax_errors.push(format!(
                        "Malformed template '{template}': nested '{{' inside placeholder."
                    ));
                    break;
                }
                token.push(inner);
            }
            if !closed {
                syntax_errors.push(format!(
                    "Malformed template '{template}': unclosed placeholder '{{{token}'."
                ));
                break;
            }

            let trimmed_token = token.trim();
            match evaluate_placeholder(trimmed_token, input, effective_date) {
                PlaceholderOutcome::Value(val) => rendered.push_str(&val),
                PlaceholderOutcome::Missing(name) => {
                    if !missing_placeholders.contains(&name) {
                        missing_placeholders.push(name);
                    }
                }
                PlaceholderOutcome::Unknown(raw) => {
                    if !unknown_placeholders.contains(&raw) {
                        unknown_placeholders.push(raw);
                    }
                }
            }
        } else if ch == '}' {
            syntax_errors.push(format!(
                "Malformed template '{template}': unexpected stray '}}'."
            ));
        } else {
            rendered.push(ch);
        }
    }

    RenderedTemplate {
        rendered,
        missing_placeholders,
        unknown_placeholders,
        syntax_errors,
    }
}

enum PlaceholderOutcome {
    Value(String),
    Missing(String),
    Unknown(String),
}

fn evaluate_placeholder(
    token: &str,
    input: &BranchNamingInput,
    effective_date: &str,
) -> PlaceholderOutcome {
    let (key, transform) = match token.split_once(':') {
        Some((k, t)) => (k.trim(), Some(t.trim())),
        None => (token, None),
    };

    match (key, transform) {
        ("taskKey", None) => {
            let val = input
                .task_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match val {
                Some(v) => PlaceholderOutcome::Value(v.to_string()),
                None => PlaceholderOutcome::Missing("taskKey".to_string()),
            }
        }
        ("user", None) => {
            let val = input
                .user
                .as_deref()
                .map(sanitize_ref_token)
                .filter(|s| !s.is_empty());
            match val {
                Some(v) => PlaceholderOutcome::Value(v),
                None => PlaceholderOutcome::Missing("user".to_string()),
            }
        }
        ("date", None) => {
            let trimmed = effective_date.trim();
            if trimmed.is_empty() {
                PlaceholderOutcome::Missing("date".to_string())
            } else {
                PlaceholderOutcome::Value(trimmed.to_string())
            }
        }
        ("name", None) => {
            let val = input
                .name
                .as_deref()
                .map(sanitize_ref_token)
                .filter(|s| !s.is_empty());
            match val {
                Some(v) => PlaceholderOutcome::Value(v),
                None => PlaceholderOutcome::Missing("name".to_string()),
            }
        }
        ("name", Some(fmt)) => {
            let raw = input
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let transformed = match fmt {
                "PascalCase" => raw.map(to_pascal_case),
                "kebab" | "kebab-case" => raw.map(to_kebab_case),
                "snake" | "snake_case" => raw.map(to_snake_case),
                _ => return PlaceholderOutcome::Unknown(token.to_string()),
            };
            match transformed.filter(|s| !s.is_empty()) {
                Some(v) => PlaceholderOutcome::Value(v),
                None => PlaceholderOutcome::Missing("name".to_string()),
            }
        }
        _ => PlaceholderOutcome::Unknown(token.to_string()),
    }
}

/// Evaluates branch naming rules, rendering a template (or accepting free-text input), validating
/// Git ref format, and enforcing `validationRegex` / `validationHint` / `strict` mode.
pub fn evaluate_branch_name(
    config: Option<&BranchNamingConfig>,
    input: &BranchNamingInput,
) -> BranchNameEvaluation {
    let is_configured = is_branch_naming_configured(config);
    let strict = config.is_some_and(|c| c.strict);
    let validation_hint = config
        .and_then(|c| c.validation_hint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let effective_date = input
        .date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(utc_yyyymmdd_now);

    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut missing_placeholders = Vec::new();
    let mut unknown_placeholders = Vec::new();
    let mut selected_template_key = None;
    let mut selected_template = None;
    let used_free_text;
    let candidate;

    let custom = input
        .custom_branch_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(literal) = custom {
        used_free_text = true;
        candidate = literal.to_string();
    } else if let Some(cfg) = config {
        match select_template(
            cfg,
            input.template_key.as_deref(),
            input.task_type.as_deref(),
        ) {
            Ok(Some((tpl_key, tpl))) => {
                used_free_text = false;
                selected_template_key = tpl_key;
                selected_template = Some(tpl.clone());

                let rendered = render_template(&tpl, input, &effective_date);
                missing_placeholders = rendered.missing_placeholders;
                unknown_placeholders = rendered.unknown_placeholders;
                errors.extend(rendered.syntax_errors);

                for missing in &missing_placeholders {
                    errors.push(format!("Missing required placeholder '{{{missing}}}'."));
                }
                for unknown in &unknown_placeholders {
                    errors.push(format!(
                        "Unsupported branch naming placeholder '{{{unknown}}}'."
                    ));
                }

                candidate = rendered.rendered;
            }
            Ok(None) => {
                used_free_text = true;
                candidate = input
                    .name
                    .as_deref()
                    .map(sanitize_ref_token)
                    .unwrap_or_default();
            }
            Err(err_msg) => {
                used_free_text = false;
                errors.push(err_msg);
                candidate = String::new();
            }
        }
    } else {
        used_free_text = true;
        candidate = input
            .name
            .as_deref()
            .map(sanitize_ref_token)
            .unwrap_or_default();
    }

    let is_valid_git_ref = if missing_placeholders.is_empty() && unknown_placeholders.is_empty() {
        match validate_git_branch_name(&candidate) {
            Ok(()) => true,
            Err(err) => {
                errors.push(err);
                false
            }
        }
    } else {
        false
    };

    let mut matches_regex = true;
    let mut blocked_by_strict_rule = false;

    if let Some(pattern) = config
        .and_then(|c| c.validation_regex.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match Regex::new(pattern) {
            Ok(re) => {
                if !candidate.is_empty() && missing_placeholders.is_empty() {
                    if !re.is_match(&candidate) {
                        matches_regex = false;
                        let msg = match &validation_hint {
                            Some(hint) => format!(
                                "Branch name '{candidate}' does not match repository naming rules ({hint})."
                            ),
                            None => format!(
                                "Branch name '{candidate}' does not match required pattern '{pattern}'."
                            ),
                        };
                        if strict {
                            blocked_by_strict_rule = true;
                            errors.push(msg);
                        } else {
                            warnings.push(msg);
                        }
                    }
                } else {
                    matches_regex = false;
                }
            }
            Err(err) => {
                matches_regex = false;
                errors.push(format!(
                    "Invalid branchNaming.validationRegex '{pattern}' in repository config: {err}"
                ));
            }
        }
    }

    let can_create = is_valid_git_ref
        && missing_placeholders.is_empty()
        && unknown_placeholders.is_empty()
        && !blocked_by_strict_rule
        && errors.is_empty();

    BranchNameEvaluation {
        candidate,
        selected_template_key,
        selected_template,
        used_free_text,
        is_configured,
        strict,
        is_valid_git_ref,
        matches_regex,
        blocked_by_strict_rule,
        can_create,
        missing_placeholders,
        unknown_placeholders,
        validation_hint,
        errors,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn project_a_config(strict: bool) -> BranchNamingConfig {
        let mut templates = BTreeMap::new();
        templates.insert("feature".to_string(), "feature/{taskKey}".to_string());
        templates.insert("bugfix".to_string(), "bugfix/{taskKey}".to_string());
        templates.insert("hotfix".to_string(), "hotfix/{taskKey}".to_string());
        BranchNamingConfig {
            default_template: Some("feature/{taskKey}".to_string()),
            templates,
            validation_regex: Some(r"^(feature|bugfix|hotfix)/[A-Z][A-Z0-9]+-[0-9]+$".to_string()),
            validation_hint: Some("Use feature/PROJ-123 or bugfix/PROJ-123".to_string()),
            strict,
        }
    }

    fn project_b_config(strict: bool) -> BranchNamingConfig {
        BranchNamingConfig {
            default_template: Some("{user}/{name:PascalCase}".to_string()),
            templates: BTreeMap::new(),
            validation_regex: Some(r"^[A-Za-z0-9._-]+/[A-Z][A-Za-z0-9]+$".to_string()),
            validation_hint: Some("Use User/PascalCaseName (e.g. Allex/FixVehicleCrash)".to_string()),
            strict,
        }
    }

    #[test]
    fn case_transforms_handle_spaces_punctuation_camel_pascal_and_acronyms() {
        assert_eq!(to_pascal_case("fix vehicle crash"), "FixVehicleCrash");
        assert_eq!(to_pascal_case("FixVehicleCrash"), "FixVehicleCrash");
        assert_eq!(to_pascal_case("fix_vehicle-crash 2"), "FixVehicleCrash2");
        assert_eq!(to_pascal_case("HTTPServerError"), "HttpServerError");
        assert_eq!(to_pascal_case("UE5AssetLoader"), "Ue5AssetLoader");

        assert_eq!(to_kebab_case("Fix Vehicle Crash"), "fix-vehicle-crash");
        assert_eq!(to_kebab_case("FixVehicleCrash"), "fix-vehicle-crash");
        assert_eq!(to_kebab_case("HTTPServer_v2"), "http-server-v2");

        assert_eq!(to_snake_case("Fix Vehicle Crash"), "fix_vehicle_crash");
        assert_eq!(to_snake_case("FixVehicleCrash"), "fix_vehicle_crash");
        assert_eq!(to_snake_case("HTTPServer-v2"), "http_server_v2");

        assert_eq!(to_pascal_case("   ---___   "), "");
        assert_eq!(to_kebab_case("   ---___   "), "");
        assert_eq!(to_snake_case("   ---___   "), "");
    }

    #[test]
    fn renders_project_b_user_pascal_case_template() {
        let cfg = project_b_config(true);
        let eval = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                user: Some("Allex".to_string()),
                name: Some("fix vehicle crash".to_string()),
                ..BranchNamingInput::default()
            },
        );

        assert_eq!(eval.candidate, "Allex/FixVehicleCrash");
        assert!(!eval.used_free_text);
        assert!(eval.is_configured);
        assert!(eval.is_valid_git_ref);
        assert!(eval.matches_regex);
        assert!(!eval.blocked_by_strict_rule);
        assert!(eval.can_create);
        assert!(eval.errors.is_empty());
        assert!(eval.warnings.is_empty());
    }

    #[test]
    fn renders_all_placeholders_task_key_user_name_transforms_and_date() {
        let mut templates = BTreeMap::new();
        templates.insert(
            "kebab".to_string(),
            "{user}/{date}-{taskKey}-{name:kebab}".to_string(),
        );
        templates.insert(
            "snake".to_string(),
            "{user}/{date}_{taskKey}_{name:snake}".to_string(),
        );
        templates.insert(
            "raw".to_string(),
            "{user}/{name}".to_string(),
        );
        let cfg = BranchNamingConfig {
            default_template: None,
            templates,
            validation_regex: None,
            validation_hint: None,
            strict: false,
        };

        let kebab = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                template_key: Some("kebab".to_string()),
                user: Some("Allex".to_string()),
                task_key: Some("GQ-42".to_string()),
                name: Some("Fix Vehicle Crash".to_string()),
                date: Some("20261209".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(kebab.candidate, "Allex/20261209-GQ-42-fix-vehicle-crash");
        assert!(kebab.can_create);

        let snake = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                template_key: Some("snake".to_string()),
                user: Some("Allex".to_string()),
                task_key: Some("GQ-42".to_string()),
                name: Some("FixVehicleCrash".to_string()),
                date: Some("20261209".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(snake.candidate, "Allex/20261209_GQ-42_fix_vehicle_crash");
        assert!(snake.can_create);

        let raw = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                template_key: Some("raw".to_string()),
                user: Some("Alex Basov".to_string()),
                name: Some("custom patch 1".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(raw.candidate, "Alex-Basov/custom-patch-1");
        assert!(raw.can_create);
    }

    #[test]
    fn default_date_uses_yyyymmdd_format() {
        let cfg = BranchNamingConfig {
            default_template: Some("release/{date}".to_string()),
            ..BranchNamingConfig::default()
        };
        let eval = evaluate_branch_name(Some(&cfg), &BranchNamingInput::default());
        assert!(eval.can_create);
        let date_part = eval
            .candidate
            .strip_prefix("release/")
            .expect("should have release/ prefix");
        assert_eq!(date_part.len(), 8);
        assert!(date_part.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn auto_selects_template_by_tracker_task_type() {
        let cfg = project_a_config(true);

        let bug = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                task_type: Some("Bug".to_string()),
                task_key: Some("PROJ-77".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(bug.selected_template_key.as_deref(), Some("bugfix"));
        assert_eq!(bug.candidate, "bugfix/PROJ-77");
        assert!(bug.can_create);

        let story = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                task_type: Some("Story".to_string()),
                task_key: Some("PROJ-101".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(story.selected_template_key.as_deref(), Some("feature"));
        assert_eq!(story.candidate, "feature/PROJ-101");
        assert!(story.can_create);

        let hotfix = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                task_type: Some("Critical".to_string()),
                task_key: Some("PROJ-999".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(hotfix.selected_template_key.as_deref(), Some("hotfix"));
        assert_eq!(hotfix.candidate, "hotfix/PROJ-999");
        assert!(hotfix.can_create);

        // Unmapped task type falls back to defaultTemplate.
        let unknown_type = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                task_type: Some("Spike".to_string()),
                task_key: Some("PROJ-12".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(unknown_type.selected_template_key.as_deref(), Some("feature"));
        assert_eq!(unknown_type.candidate, "feature/PROJ-12");
        assert!(unknown_type.can_create);
    }

    #[test]
    fn strict_mode_blocks_and_soft_mode_warns_with_validation_hint() {
        let strict_cfg = project_a_config(true);
        let strict_eval = evaluate_branch_name(
            Some(&strict_cfg),
            &BranchNamingInput {
                custom_branch_name: Some("experiment/quick-test".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert_eq!(strict_eval.candidate, "experiment/quick-test");
        assert!(strict_eval.used_free_text);
        assert!(strict_eval.is_valid_git_ref);
        assert!(!strict_eval.matches_regex);
        assert!(strict_eval.blocked_by_strict_rule);
        assert!(!strict_eval.can_create);
        assert!(strict_eval.warnings.is_empty());
        assert!(strict_eval
            .errors
            .iter()
            .any(|e| e.contains("Use feature/PROJ-123 or bugfix/PROJ-123")));

        let soft_cfg = project_a_config(false);
        let soft_eval = evaluate_branch_name(
            Some(&soft_cfg),
            &BranchNamingInput {
                custom_branch_name: Some("experiment/quick-test".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert!(soft_eval.is_valid_git_ref);
        assert!(!soft_eval.matches_regex);
        assert!(!soft_eval.blocked_by_strict_rule);
        assert!(soft_eval.can_create);
        assert!(soft_eval.errors.is_empty());
        assert!(soft_eval
            .warnings
            .iter()
            .any(|w| w.contains("Use feature/PROJ-123 or bugfix/PROJ-123")));
    }

    #[test]
    fn fallback_free_text_mode_when_unconfigured_validates_git_ref_format() {
        let valid = evaluate_branch_name(
            None,
            &BranchNamingInput {
                custom_branch_name: Some("my-topic/sub_branch.1".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert!(!valid.is_configured);
        assert!(valid.used_free_text);
        assert!(valid.is_valid_git_ref);
        assert!(valid.matches_regex);
        assert!(valid.can_create);

        for invalid_name in [
            "",
            "-leading-dash",
            "HEAD",
            "@",
            "/leading-slash",
            "trailing-slash/",
            "double//slash",
            "has..dots",
            "trailing-dot.",
            "foo/.hidden",
            "foo/bar.lock",
            "bad space",
            "bad~tilde",
            "bad^caret",
            "bad:colon",
            "bad?qmark",
            "bad*star",
            "bad[bracket",
            "bad@{reflog}",
            "bad\\backslash",
        ] {
            let res = validate_git_branch_name(invalid_name);
            assert!(
                res.is_err(),
                "expected '{invalid_name}' to be rejected by validate_git_branch_name"
            );
        }
    }

    #[test]
    fn reports_missing_unknown_and_malformed_placeholders_and_invalid_regex() {
        let cfg = project_b_config(true);
        let missing = evaluate_branch_name(
            Some(&cfg),
            &BranchNamingInput {
                user: Some("Allex".to_string()),
                name: None,
                ..BranchNamingInput::default()
            },
        );
        assert!(!missing.can_create);
        assert_eq!(missing.missing_placeholders, vec!["name".to_string()]);

        let bad_tpl = BranchNamingConfig {
            default_template: Some("feature/{unknownKey}/{name:bogus}".to_string()),
            ..BranchNamingConfig::default()
        };
        let unknown = evaluate_branch_name(
            Some(&bad_tpl),
            &BranchNamingInput {
                name: Some("hello".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert!(!unknown.can_create);
        assert_eq!(
            unknown.unknown_placeholders,
            vec!["unknownKey".to_string(), "name:bogus".to_string()]
        );

        let bad_regex = BranchNamingConfig {
            default_template: None,
            templates: BTreeMap::new(),
            validation_regex: Some("[unclosed(".to_string()),
            validation_hint: None,
            strict: false,
        };
        let regex_err = evaluate_branch_name(
            Some(&bad_regex),
            &BranchNamingInput {
                custom_branch_name: Some("valid-branch".to_string()),
                ..BranchNamingInput::default()
            },
        );
        assert!(!regex_err.can_create);
        assert!(!regex_err.matches_regex);
        assert!(regex_err
            .errors
            .iter()
            .any(|e| e.contains("Invalid branchNaming.validationRegex")));
    }

    #[test]
    fn list_available_templates_marks_default_cleanly() {
        let cfg = project_a_config(false);
        let list = list_available_templates(Some(&cfg));
        assert_eq!(list.len(), 3);
        let feature = list.iter().find(|t| t.key == "feature").expect("feature");
        assert!(feature.is_default);
        let bugfix = list.iter().find(|t| t.key == "bugfix").expect("bugfix");
        assert!(!bugfix.is_default);

        // When defaultTemplate is distinct from templates map, it is included first as "default".
        let cfg_b = project_b_config(false);
        let list_b = list_available_templates(Some(&cfg_b));
        assert_eq!(list_b.len(), 1);
        assert_eq!(list_b[0].key, "default");
        assert_eq!(list_b[0].template, "{user}/{name:PascalCase}");
        assert!(list_b[0].is_default);
    }
}
