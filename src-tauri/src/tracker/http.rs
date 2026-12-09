//! Rust `reqwest` HTTP/HTTPS/SOCKS5 bridge for QuickJS Task Tracker providers.
//!
//! Enforces URL scheme validation, per-repository proxy + OS Keyring proxy credentials,
//! timeouts, structured [`AppError`] reporting, and strict secret redaction.

use std::collections::BTreeMap;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, Proxy, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::validate_proxy_url;
use crate::error::{
    redact_secrets, AppError, ErrorCategory, RecoveryAction, TechnicalDetails, REDACTED_MARKER,
};
use crate::git::CancellationToken;
use crate::tracker::trust::normalize_http_origin;

/// Default per-request HTTP timeout (30 seconds).
pub const DEFAULT_HTTP_TIMEOUT_MS: u64 = 30_000;
/// Minimum allowed per-request HTTP timeout (100 ms).
pub const MIN_HTTP_TIMEOUT_MS: u64 = 100;
/// Maximum allowed per-request HTTP timeout (120 seconds).
pub const MAX_HTTP_TIMEOUT_MS: u64 = 120_000;
/// Maximum HTTP response body size read into JS (8 MiB) to protect memory.
pub const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Resolved per-repository proxy configuration (password fetched from OS Keyring, never stored on disk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerProxySettings {
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// Optional auth helper supported on `ctx.http.request({ auth })`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum TrackerHttpAuth {
    Typed {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        token: Option<String>,
    },
    BasicTuple {
        basic: (String, String),
    },
    BearerShortcut {
        bearer: String,
    },
}

/// Normalized HTTP request options deserialized from QuickJS `ctx.http.request(options)`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerHttpRequest {
    pub url: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub query: BTreeMap<String, Value>,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub json: Option<Value>,
    #[serde(default)]
    pub auth: Option<TrackerHttpAuth>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub follow_redirects: Option<bool>,
}

/// HTTP response returned back to QuickJS `ctx.http.request(...)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerHttpResponse {
    pub ok: bool,
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Redacts both pattern-detected secrets and every explicit known secret value (including Base64
/// and URL-encoded variants) from diagnostic text.
pub fn redact_with_known_secrets(input: &str, known_secrets: &[String]) -> String {
    let mut out = redact_secrets(input);
    for secret in known_secrets {
        let trimmed = secret.trim();
        if trimmed.len() < 3 {
            continue;
        }
        if out.contains(trimmed) {
            out = out.replace(trimmed, REDACTED_MARKER);
        }
        let b64 = BASE64_STANDARD.encode(trimmed.as_bytes());
        if b64.len() >= 4 && out.contains(&b64) {
            out = out.replace(&b64, REDACTED_MARKER);
        }
    }
    out
}

/// Sanitizes an [`AppError`] against both generic patterns and explicit runtime secrets.
pub fn sanitize_tracker_error(mut err: AppError, known_secrets: &[String]) -> AppError {
    err.title = redact_with_known_secrets(&err.title, known_secrets);
    err.message = redact_with_known_secrets(&err.message, known_secrets);
    err.technical.command = err
        .technical
        .command
        .as_deref()
        .map(|s| redact_with_known_secrets(s, known_secrets));
    err.technical.stdout_tail = err
        .technical
        .stdout_tail
        .as_deref()
        .map(|s| redact_with_known_secrets(s, known_secrets));
    err.technical.stderr_tail = err
        .technical
        .stderr_tail
        .as_deref()
        .map(|s| redact_with_known_secrets(s, known_secrets));
    err.technical.file_path = err
        .technical
        .file_path
        .as_deref()
        .map(|s| redact_with_known_secrets(s, known_secrets));
    err.sanitize()
}

/// Executes a single tracker HTTP request via Rust `reqwest` with full HTTP/HTTPS/SOCKS5 proxy
/// support, cooperative cancellation, remaining-deadline clamping, origin enforcement, and
/// structured error reporting.
pub async fn execute_http_request(
    req: &TrackerHttpRequest,
    proxy: Option<&TrackerProxySettings>,
    known_secrets: &[String],
    cancel: &CancellationToken,
    remaining_deadline: Option<Duration>,
    allowed_origins: Option<&[String]>,
) -> Result<TrackerHttpResponse, AppError> {
    if cancel.is_cancelled() {
        return Err(make_cancelled_error("tracker.http.cancelled"));
    }

    let raw_url = req.url.trim();
    let parsed_url = reqwest::Url::parse(raw_url).map_err(|err| {
        sanitize_tracker_error(
            AppError::invalid_input(
                "tracker.http.url",
                format!("Invalid HTTP request URL: {err}"),
            ),
            known_secrets,
        )
    })?;

    match parsed_url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(AppError::invalid_input(
                "tracker.http.scheme",
                format!(
                    "Unsupported HTTP scheme '{other}'. Task tracker providers may only make http:// or https:// requests."
                ),
            ));
        }
    }

    // Enforce approved destination origin allowlist whenever supplied.
    // An explicit empty allowlist (`Some(&[])`) blocks ALL outbound HTTP requests.
    let enforced_origins: Option<Vec<String>> = allowed_origins.map(|list| list.to_vec());
    if let Some(ref origins) = enforced_origins {
        let req_origin = normalize_http_origin(parsed_url.as_str()).unwrap_or_default();
        if !origins.iter().any(|allowed| allowed == &req_origin) {
            let detail = if origins.is_empty() {
                format!(
                    "Blocked outbound request to '{req_origin}': no approved HTTP/HTTPS destination origin is configured for this task tracker provider."
                )
            } else {
                format!(
                    "Blocked outbound request to unapproved origin '{req_origin}'. Approved origin(s): {}.",
                    origins.join(", ")
                )
            };
            return Err(sanitize_tracker_error(
                AppError::new(
                    ErrorCategory::InvalidInput,
                    "tracker.http.origin_blocked",
                    "Task Tracker Request Blocked",
                    detail,
                    TechnicalDetails::default(),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("task-tracker".to_string()),
                    }],
                    true,
                ),
                known_secrets,
            ));
        }
    }

    let method_str = req
        .method
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let method = Method::from_bytes(method_str.as_bytes()).map_err(|err| {
        AppError::invalid_input(
            "tracker.http.method",
            format!("Invalid HTTP method '{method_str}': {err}"),
        )
    })?;

    let requested_timeout = Duration::from_millis(
        req.timeout_ms
            .unwrap_or(DEFAULT_HTTP_TIMEOUT_MS)
            .clamp(MIN_HTTP_TIMEOUT_MS, MAX_HTTP_TIMEOUT_MS),
    );
    let effective_timeout = match remaining_deadline {
        Some(rem) if rem.is_zero() => {
            return Err(make_timeout_error(
                "tracker.http.timeout",
                &redact_with_known_secrets(parsed_url.as_str(), known_secrets),
                &method_str,
                0,
                known_secrets,
            ));
        }
        Some(rem) => requested_timeout.min(rem),
        None => requested_timeout,
    };
    let effective_timeout_ms = effective_timeout.as_millis() as u64;

    let mut client_builder = reqwest::Client::builder()
        .timeout(effective_timeout)
        .user_agent(format!("GitQuay/{}", env!("CARGO_PKG_VERSION")));

    if req.follow_redirects == Some(false) {
        client_builder = client_builder.redirect(Policy::none());
    } else if let Some(origins_for_redirect) = enforced_origins.clone() {
        client_builder = client_builder.redirect(Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            let next_origin = normalize_http_origin(attempt.url().as_str()).unwrap_or_default();
            if origins_for_redirect.iter().any(|allowed| allowed == &next_origin) {
                attempt.follow()
            } else {
                attempt.error(format!(
                    "redirect to unapproved origin '{next_origin}' blocked"
                ))
            }
        }));
    } else {
        client_builder = client_builder.redirect(Policy::limited(10));
    }

    if let Some(proxy_cfg) = proxy {
        validate_proxy_url(&proxy_cfg.url, "tracker.http.proxy")?;
        let mut reqwest_proxy = Proxy::all(&proxy_cfg.url).map_err(|err| {
            sanitize_tracker_error(
                AppError::new(
                    ErrorCategory::Network,
                    "tracker.http.proxy",
                    "Invalid Task Tracker Proxy",
                    format!("Failed to configure task tracker proxy: {err}"),
                    TechnicalDetails::default(),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("task-tracker".to_string()),
                    }],
                    true,
                ),
                known_secrets,
            )
        })?;

        if let Some(user) = proxy_cfg
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pass = proxy_cfg.password.as_deref().unwrap_or("");
            reqwest_proxy = reqwest_proxy.basic_auth(user, pass);
        }

        client_builder = client_builder.proxy(reqwest_proxy);
    } else if is_loopback_host(&parsed_url) {
        // Ensure direct local mock servers or localhost tracker instances bypass system HTTP_PROXY.
        client_builder = client_builder.no_proxy();
    }

    let client = client_builder.build().map_err(|err| {
        sanitize_tracker_error(
            AppError::new(
                ErrorCategory::Network,
                "tracker.http.client",
                "Failed to Initialize HTTP Client",
                format!("Could not construct HTTP client for task tracker: {err}"),
                TechnicalDetails::default(),
                vec![RecoveryAction::Retry],
                true,
            ),
            known_secrets,
        )
    })?;

    let mut header_map = HeaderMap::new();
    for (k, v) in &req.headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes()).map_err(|err| {
            AppError::invalid_input(
                "tracker.http.header",
                format!("Invalid HTTP header name '{k}': {err}"),
            )
        })?;
        let val = HeaderValue::from_str(v).map_err(|err| {
            sanitize_tracker_error(
                AppError::invalid_input(
                    "tracker.http.header",
                    format!("Invalid HTTP header value for '{k}': {err}"),
                ),
                known_secrets,
            )
        })?;
        header_map.insert(name, val);
    }

    if let Some(auth) = &req.auth {
        if !header_map.contains_key(AUTHORIZATION) {
            if let Some(auth_header) = build_auth_header(auth)? {
                header_map.insert(AUTHORIZATION, auth_header);
            }
        }
    }

    let mut builder = client.request(method.clone(), parsed_url.clone());
    if !req.query.is_empty() {
        let pairs: Vec<(String, String)> = req
            .query
            .iter()
            .filter_map(|(k, v)| match v {
                Value::Null => None,
                Value::String(s) => Some((k.clone(), s.clone())),
                Value::Bool(b) => Some((k.clone(), b.to_string())),
                Value::Number(n) => Some((k.clone(), n.to_string())),
                other => Some((k.clone(), other.to_string())),
            })
            .collect();
        builder = builder.query(&pairs);
    }

    if let Some(json_val) = &req.json {
        if !header_map.contains_key(CONTENT_TYPE) {
            header_map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        builder = builder.json(json_val);
    } else if let Some(body_val) = &req.body {
        match body_val {
            Value::Null => {}
            Value::String(s) => {
                builder = builder.body(s.clone());
            }
            other => {
                if !header_map.contains_key(CONTENT_TYPE) {
                    header_map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                }
                builder = builder.json(other);
            }
        }
    }

    builder = builder.headers(header_map);

    let safe_url_summary = redact_with_known_secrets(parsed_url.as_str(), known_secrets);
    let send_started = std::time::Instant::now();
    let send_outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Err(make_cancelled_error("tracker.http.cancelled"));
        }
        res = tokio::time::timeout(effective_timeout, builder.send()) => res,
    };

    let response = match send_outcome {
        Err(_elapsed) => {
            return Err(make_timeout_error(
                "tracker.http.timeout",
                &safe_url_summary,
                &method_str,
                effective_timeout_ms,
                known_secrets,
            ));
        }
        Ok(Err(err)) => {
            let reason = if err.is_timeout() {
                format!("Request to {safe_url_summary} timed out after {effective_timeout_ms}ms.")
            } else if err.is_connect() {
                format!("Could not connect to {safe_url_summary}: {err}")
            } else {
                format!("HTTP request to {safe_url_summary} failed: {err}")
            };
            return Err(sanitize_tracker_error(
                AppError::new(
                    ErrorCategory::Network,
                    "tracker.http.send",
                    "Task Tracker Network Error",
                    reason,
                    TechnicalDetails::new().with_command(format!("{method} {safe_url_summary}")),
                    vec![
                        RecoveryAction::Retry,
                        RecoveryAction::OpenSettings {
                            section: Some("task-tracker".to_string()),
                        },
                    ],
                    true,
                ),
                known_secrets,
            ));
        }
        Ok(Ok(resp)) => resp,
    };

    let status = response.status();
    let final_url = redact_with_known_secrets(response.url().as_str(), known_secrets);

    let mut resp_headers = BTreeMap::new();
    for (k, v) in response.headers() {
        if let Ok(val_str) = v.to_str() {
            resp_headers.insert(k.as_str().to_ascii_lowercase(), val_str.to_string());
        }
    }

    let body_remaining = effective_timeout.saturating_sub(send_started.elapsed());
    if body_remaining.is_zero() {
        return Err(make_timeout_error(
            "tracker.http.timeout",
            &safe_url_summary,
            &method_str,
            effective_timeout_ms,
            known_secrets,
        ));
    }

    let body_outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Err(make_cancelled_error("tracker.http.cancelled"));
        }
        res = tokio::time::timeout(body_remaining, response.bytes()) => res,
    };

    let body_bytes = match body_outcome {
        Err(_elapsed) => {
            return Err(make_timeout_error(
                "tracker.http.timeout",
                &safe_url_summary,
                &method_str,
                effective_timeout_ms,
                known_secrets,
            ));
        }
        Ok(Err(err)) => {
            return Err(sanitize_tracker_error(
                AppError::new(
                    ErrorCategory::Network,
                    "tracker.http.read_body",
                    "Task Tracker Response Read Error",
                    format!("Failed to read HTTP response body from {safe_url_summary}: {err}"),
                    TechnicalDetails::new().with_command(format!("{method} {safe_url_summary}")),
                    vec![RecoveryAction::Retry],
                    true,
                ),
                known_secrets,
            ));
        }
        Ok(Ok(bytes)) => bytes,
    };

    if body_bytes.len() > MAX_RESPONSE_BODY_BYTES {
        return Err(AppError::new(
            ErrorCategory::Network,
            "tracker.http.body_too_large",
            "Task Tracker Response Too Large",
            format!(
                "Response from {safe_url_summary} exceeded the {} byte safety limit.",
                MAX_RESPONSE_BODY_BYTES
            ),
            TechnicalDetails::new().with_command(format!("{method} {safe_url_summary}")),
            vec![RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    let body = String::from_utf8_lossy(&body_bytes).into_owned();

    Ok(TrackerHttpResponse {
        ok: status.is_success(),
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        url: final_url,
        headers: resp_headers,
        body,
    })
}

fn make_cancelled_error(stage: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        stage,
        "Task Tracker Operation Cancelled",
        "The task tracker request was cancelled.",
        TechnicalDetails::default(),
        vec![RecoveryAction::Retry],
        true,
    )
}

fn make_timeout_error(
    stage: &str,
    safe_url_summary: &str,
    method: &str,
    timeout_ms: u64,
    known_secrets: &[String],
) -> AppError {
    sanitize_tracker_error(
        AppError::new(
            ErrorCategory::Network,
            stage,
            "Task Tracker Request Timed Out",
            format!("Request to {safe_url_summary} timed out after {timeout_ms}ms."),
            TechnicalDetails::new().with_command(format!("{method} {safe_url_summary}")),
            vec![
                RecoveryAction::Retry,
                RecoveryAction::OpenSettings {
                    section: Some("task-tracker".to_string()),
                },
            ],
            true,
        ),
        known_secrets,
    )
}

fn is_loopback_host(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]") => true,
        Some(host) => host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false),
        None => false,
    }
}

fn build_auth_header(auth: &TrackerHttpAuth) -> Result<Option<HeaderValue>, AppError> {
    let raw = match auth {
        TrackerHttpAuth::Typed {
            kind,
            username,
            password,
            token,
        } => match kind.trim().to_ascii_lowercase().as_str() {
            "basic" => {
                let u = username.as_deref().unwrap_or("");
                let p = password.as_deref().unwrap_or("");
                format!("Basic {}", BASE64_STANDARD.encode(format!("{u}:{p}")))
            }
            "bearer" => {
                let t = token.as_deref().unwrap_or("");
                if t.is_empty() {
                    return Ok(None);
                }
                format!("Bearer {t}")
            }
            other => {
                return Err(AppError::invalid_input(
                    "tracker.http.auth",
                    format!("Unsupported auth type '{other}'."),
                ));
            }
        },
        TrackerHttpAuth::BasicTuple { basic: (u, p) } => {
            format!("Basic {}", BASE64_STANDARD.encode(format!("{u}:{p}")))
        }
        TrackerHttpAuth::BearerShortcut { bearer } => {
            if bearer.is_empty() {
                return Ok(None);
            }
            format!("Bearer {bearer}")
        }
    };

    HeaderValue::from_str(&raw)
        .map(Some)
        .map_err(|_| AppError::invalid_input("tracker.http.auth", "Invalid authorization header."))
}
