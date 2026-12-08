//! Structured parser for Git `--progress` output emitted on `stderr`.
//!
//! Git writes progress updates separated by `\r` (carriage return) and `\n` (newline)
//! on `stderr`, often prefixed with `remote: `. These lines must be converted into
//! structured [`GitProgress`] events and must never be treated as errors.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Structured progress event parsed from Git's `stderr --progress` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GitProgress {
    /// Human-readable phase name (e.g., `"Receiving objects"`, `"Resolving deltas"`).
    pub phase: String,
    /// Percentage completion (`0..=100`) when reported by Git.
    pub percent: Option<u8>,
    /// Current item count (e.g. `42` in `(42/100)`), if present.
    pub current: Option<u64>,
    /// Total item count (e.g. `100` in `(42/100)`), if present.
    pub total: Option<u64>,
    /// Optional transfer size/rate suffix (e.g. `"1.25 MiB | 512.00 KiB/s"`).
    pub throughput: Option<String>,
    /// Whether this line marks completion of the phase (`, done.`).
    pub done: bool,
    /// Trimmed raw line from stderr.
    pub raw: String,
}

/// Attempts to parse a single `stderr` line (split on `\r` or `\n`) as a Git progress update.
///
/// Returns `None` for non-progress messages (such as fatal errors, warnings, or hints).
pub fn parse_progress_line(line: &str) -> Option<GitProgress> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip optional `remote: ` prefix emitted by server-side hooks/pack-objects.
    let stripped = trimmed
        .strip_prefix("remote:")
        .map(str::trim_start)
        .unwrap_or(trimmed);

    // Pattern 1: "<Phase>: <percent>% (<current>/<total>)[, <throughput>][, done.]"
    // Also matches without "(current/total)" if Git only prints percentage.
    static PERCENT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?P<phase>[A-Za-z][A-Za-z0-9 /\-]{1,64}):\s+(?P<percent>\d{1,3})%(?:\s*\((?P<current>\d+)/(?P<total>\d+)\))?(?:,\s*(?P<rest>.*))?$",
        )
        .expect("progress percent regex must compile")
    });

    if let Some(caps) = PERCENT_RE.captures(stripped) {
        let phase = caps["phase"].trim().to_string();
        let percent_val: u16 = caps["percent"].parse().ok()?;
        if percent_val > 100 {
            return None;
        }
        let current = caps.name("current").and_then(|m| m.as_str().parse().ok());
        let total = caps.name("total").and_then(|m| m.as_str().parse().ok());
        let (throughput, done) = parse_rest(caps.name("rest").map(|m| m.as_str()));

        return Some(GitProgress {
            phase,
            percent: Some(percent_val as u8),
            current,
            total,
            throughput,
            done,
            raw: trimmed.to_string(),
        });
    }

    // Pattern 2: Indeterminate counting/enumerating lines without a percentage:
    // e.g. "Enumerating objects: 42, done." or "Counting objects: 15"
    static COUNT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?P<phase>(?:Enumerating|Counting|Finding|Checking|Filtering|Downloading|Uploading|Compressing|Writing|Receiving|Resolving|Updating)[A-Za-z0-9 /\-]{0,48}):\s+(?P<current>\d+)(?:,\s*(?P<rest>.*))?$",
        )
        .expect("progress count regex must compile")
    });

    if let Some(caps) = COUNT_RE.captures(stripped) {
        let phase = caps["phase"].trim().to_string();
        let current: u64 = caps["current"].parse().ok()?;
        let (throughput, done) = parse_rest(caps.name("rest").map(|m| m.as_str()));

        return Some(GitProgress {
            phase,
            percent: if done { Some(100) } else { None },
            current: Some(current),
            total: if done { Some(current) } else { None },
            throughput,
            done,
            raw: trimmed.to_string(),
        });
    }

    None
}

fn parse_rest(rest: Option<&str>) -> (Option<String>, bool) {
    let Some(rest) = rest.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, false);
    };

    if rest == "done." || rest == "done" {
        return (None, true);
    }

    if let Some(before_done) = rest
        .strip_suffix(", done.")
        .or_else(|| rest.strip_suffix(", done"))
    {
        let cleaned = before_done.trim();
        let throughput = (!cleaned.is_empty()).then(|| cleaned.to_string());
        return (throughput, true);
    }

    (Some(rest.to_string()), false)
}

/// Incremental line splitter for `stderr` streams that handles both `\r` and `\n`
/// progress delimiters as bytes arrive.
#[derive(Debug, Default)]
pub struct ProgressStreamSplitter {
    buffer: Vec<u8>,
}

impl ProgressStreamSplitter {
    /// Creates an empty splitter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a chunk of raw bytes and yields every complete line delimited by `\r` or `\n`.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in chunk {
            if byte == b'\r' || byte == b'\n' {
                if !self.buffer.is_empty() {
                    let line = String::from_utf8_lossy(&self.buffer).into_owned();
                    self.buffer.clear();
                    lines.push(line);
                }
            } else {
                self.buffer.push(byte);
            }
        }
        lines
    }

    /// Flushes any remaining trailing bytes without a terminator.
    pub fn finish(&mut self) -> Option<String> {
        if self.buffer.is_empty() {
            return None;
        }
        let line = String::from_utf8_lossy(&self.buffer).into_owned();
        self.buffer.clear();
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_receiving_objects_with_throughput() {
        let event = parse_progress_line(
            "Receiving objects:  42% (420/1000), 1.25 MiB | 512.00 KiB/s",
        )
        .expect("should parse progress");

        assert_eq!(event.phase, "Receiving objects");
        assert_eq!(event.percent, Some(42));
        assert_eq!(event.current, Some(420));
        assert_eq!(event.total, Some(1000));
        assert_eq!(
            event.throughput.as_deref(),
            Some("1.25 MiB | 512.00 KiB/s")
        );
        assert!(!event.done);
    }

    #[test]
    fn parses_remote_prefixed_done_line() {
        let event = parse_progress_line("remote: Compressing objects: 100% (12/12), done.")
            .expect("should parse remote progress");

        assert_eq!(event.phase, "Compressing objects");
        assert_eq!(event.percent, Some(100));
        assert_eq!(event.current, Some(12));
        assert_eq!(event.total, Some(12));
        assert_eq!(event.throughput, None);
        assert!(event.done);
    }

    #[test]
    fn parses_enumerating_objects_without_percent() {
        let in_progress =
            parse_progress_line("remote: Enumerating objects: 27").expect("should parse");
        assert_eq!(in_progress.phase, "Enumerating objects");
        assert_eq!(in_progress.percent, None);
        assert_eq!(in_progress.current, Some(27));
        assert_eq!(in_progress.total, None);
        assert!(!in_progress.done);

        let done =
            parse_progress_line("remote: Enumerating objects: 27, done.").expect("should parse");
        assert_eq!(done.percent, Some(100));
        assert_eq!(done.current, Some(27));
        assert_eq!(done.total, Some(27));
        assert!(done.done);
    }

    #[test]
    fn ignores_fatal_errors_and_normal_messages() {
        assert_eq!(
            parse_progress_line("fatal: repository 'https://example.com/a.git' not found"),
            None
        );
        assert_eq!(parse_progress_line("error: failed to push some refs"), None);
        assert_eq!(parse_progress_line(""), None);
    }

    #[test]
    fn splitter_handles_cr_and_lf_across_chunks() {
        let mut splitter = ProgressStreamSplitter::new();
        let l1 = splitter.push_chunk(b"Receiving objects:  10% (1/10)\rReceiving ");
        assert_eq!(l1, vec!["Receiving objects:  10% (1/10)"]);

        let l2 = splitter.push_chunk(b"objects: 100% (10/10), done.\nTrailing");
        assert_eq!(l2, vec!["Receiving objects: 100% (10/10), done."]);

        let last = splitter.finish();
        assert_eq!(last.as_deref(), Some("Trailing"));
    }
}
