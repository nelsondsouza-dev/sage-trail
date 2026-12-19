use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Result, TrailError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Span,
    SessionEvent,
    GateStep,
    WorkerRun,
    Wake,
    LedgerRow,
}

impl EventSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Span => "span",
            Self::SessionEvent => "session_event",
            Self::GateStep => "gate_step",
            Self::WorkerRun => "worker_run",
            Self::Wake => "wake",
            Self::LedgerRow => "ledger_row",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim() {
            "span" => Ok(Self::Span),
            "session_event" => Ok(Self::SessionEvent),
            "gate_step" => Ok(Self::GateStep),
            "worker_run" => Ok(Self::WorkerRun),
            "wake" => Ok(Self::Wake),
            "ledger_row" => Ok(Self::LedgerRow),
            other => Err(TrailError::Validation(format!(
                "unknown event source: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HarnessKind {
    ClaudeCode,
    Codex,
    Opencode,
    Antigravity,
    Gateway,
    Commons,
    Bob,
    Other,
}

impl HarnessKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Antigravity => "antigravity",
            Self::Gateway => "gateway",
            Self::Commons => "commons",
            Self::Bob => "bob",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim() {
            "claude-code" | "claude_code" | "claude" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "opencode" => Ok(Self::Opencode),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "gateway" | "sage-gateway" => Ok(Self::Gateway),
            "commons" => Ok(Self::Commons),
            "bob" | "autonomous-dev" | "adev" => Ok(Self::Bob),
            "other" => Ok(Self::Other),
            other => Err(TrailError::Validation(format!(
                "unknown harness kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
    Refused,
    Degraded,
    Unknown,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::Degraded => "degraded",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim() {
            "succeeded" | "ok" | "pass" | "passed" | "replied" => Ok(Self::Succeeded),
            "failed" | "error" | "fail" => Ok(Self::Failed),
            "cancelled" | "canceled" => Ok(Self::Cancelled),
            "refused" | "denied" => Ok(Self::Refused),
            "degraded" | "skipped" => Ok(Self::Degraded),
            "unknown" => Ok(Self::Unknown),
            other => Err(TrailError::Validation(format!("unknown outcome: {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cached: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRef {
    pub store: String,
    pub locator: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub source: EventSource,
    pub at_ms: i64,
    pub end_ms: Option<i64>,
    pub name: String,
    pub trace_id: Option<String>,
    pub parent_id: Option<String>,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub tree: Option<String>,
    pub thread: Option<String>,
    pub agent_id: Option<String>,
    pub harness: HarnessKind,
    pub outcome: Outcome,
    pub cost_nano_usd: Option<i64>,
    pub tokens: Option<TokenUsage>,
    pub attrs: BTreeMap<String, String>,
    pub ref_locator: EventRef,
}

impl Event {
    pub fn duration_ms(&self) -> Option<i64> {
        self.end_ms.and_then(|end| end.checked_sub(self.at_ms))
    }
}

#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    pub source: Option<EventSource>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub outcome: Option<Outcome>,
    pub agent_id: Option<String>,
    pub name_contains: Option<String>,
    pub limit: Option<usize>,
}

/// Attribute keys that may be persisted in `Event.attrs`.
///
/// These identify a trace/session/run without carrying user payloads. Any
/// free-text or credential-ish key is rejected before the allow-list is
/// consulted so a permissive prefix can never smuggle a prompt body through.
const ALLOWED_EXACT_ATTRS: &[&str] = &[
    "trace_id",
    "span_id",
    "parent_id",
    "session_id",
    "run_id",
    "tree",
    "thread",
    "agent_id",
    "http.route",
    "vcs.ref.head.revision",
    "deployment.environment.name",
    "resource_attr:service.name",
    "resource_attr:service.namespace",
    "resource_attr:deployment.environment.name",
];

const ALLOWED_ATTR_PREFIXES: &[&str] = &["gen_ai.", "sage.", "commons."];

/// Keys (or final key segments) that describe free text or credentials and
/// must never be persisted, even underneath an otherwise allowed prefix.
const REJECTED_ATTR_SEGMENTS: &[&str] = &[
    "authorization",
    "auth",
    "api_key",
    "apikey",
    "body",
    "completion",
    "completions",
    "content",
    "credential",
    "credentials",
    "input",
    "message",
    "messages",
    "output",
    "password",
    "passwd",
    "payload",
    "prompt",
    "secret",
    "text",
    "token",
];

pub fn is_allowed_attr(key: &str) -> bool {
    let key = key.trim();
    if key.is_empty() {
        return false;
    }

    let lowered = key.to_ascii_lowercase();
    let final_segment = lowered.rsplit('.').next().unwrap_or(lowered.as_str());
    if REJECTED_ATTR_SEGMENTS.contains(&lowered.as_str())
        || REJECTED_ATTR_SEGMENTS.contains(&final_segment)
    {
        return false;
    }

    if ALLOWED_EXACT_ATTRS.contains(&key) {
        return true;
    }

    ALLOWED_ATTR_PREFIXES
        .iter()
        .any(|prefix| key.starts_with(prefix) && key.len() > prefix.len())
}

pub fn parse_since_duration_ms(spec: &str) -> Result<i64> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(TrailError::Validation("duration is empty".into()));
    }

    let (number, multiplier_ms) = if let Some(rest) = spec.strip_suffix("ms") {
        (rest, 1_i64)
    } else if let Some(rest) = spec.strip_suffix('s') {
        (rest, 1_000_i64)
    } else if let Some(rest) = spec.strip_suffix('m') {
        (rest, 60_000_i64)
    } else if let Some(rest) = spec.strip_suffix('h') {
        (rest, 3_600_000_i64)
    } else if let Some(rest) = spec.strip_suffix('d') {
        (rest, 86_400_000_i64)
    } else {
        return Err(TrailError::Validation(format!(
            "unsupported duration unit: {spec}"
        )));
    };

    let value: i64 = number
        .trim()
        .parse()
        .map_err(|_| TrailError::Validation(format!("invalid duration value: {spec}")))?;
    if value <= 0 {
        return Err(TrailError::Validation(format!(
            "duration must be positive: {spec}"
        )));
    }

    value
        .checked_mul(multiplier_ms)
        .ok_or_else(|| TrailError::Validation(format!("duration overflows milliseconds: {spec}")))
}

pub fn parse_timestamp_ms(raw: &str) -> Result<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(TrailError::Validation("timestamp is empty".into()));
    }

    if let Ok(value) = raw.parse::<i64>() {
        // Values at or below 10^11 are unix seconds; larger values are
        // assumed to already be unix milliseconds.
        if value.unsigned_abs() <= 100_000_000_000 {
            return value.checked_mul(1_000).ok_or_else(|| {
                TrailError::Validation(format!("timestamp overflows milliseconds: {raw}"))
            });
        }
        return Ok(value);
    }

    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Ok(parsed.timestamp_millis());
    }

    Err(TrailError::Validation(format!(
        "invalid timestamp (expected RFC3339 or unix seconds/milliseconds): {raw}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list_accepts_identifying_keys() {
        for key in [
            "trace_id",
            "span_id",
            "parent_id",
            "session_id",
            "run_id",
            "tree",
            "thread",
            "agent_id",
            "http.route",
            "vcs.ref.head.revision",
            "deployment.environment.name",
            "resource_attr:service.name",
            "resource_attr:service.namespace",
            "resource_attr:deployment.environment.name",
            "gen_ai.request.model",
            "gen_ai.usage.input_tokens",
            "sage.run_id",
            "commons.wake_id",
        ] {
            assert!(is_allowed_attr(key), "expected allowed: {key}");
        }
    }

    #[test]
    fn allow_list_rejects_free_text_and_unknown_keys() {
        for key in [
            "",
            "body",
            "prompt",
            "text",
            "content",
            "authorization",
            "token",
            "secret",
            "api_key",
            "password",
            "gen_ai.prompt",
            "sage.message",
            "commons.content",
            "unknown.attr",
            "trace",
            "gen_ai.",
            "sage.",
            "commons.",
        ] {
            assert!(!is_allowed_attr(key), "expected rejected: {key}");
        }
    }

    #[test]
    fn duration_units_are_supported() {
        assert_eq!(parse_since_duration_ms("250ms").ok(), Some(250));
        assert_eq!(parse_since_duration_ms("2s").ok(), Some(2_000));
        assert_eq!(parse_since_duration_ms("3m").ok(), Some(180_000));
        assert_eq!(parse_since_duration_ms("4h").ok(), Some(14_400_000));
        assert_eq!(parse_since_duration_ms("5d").ok(), Some(432_000_000));
        assert_eq!(parse_since_duration_ms(" 10s ").ok(), Some(10_000));
    }

    #[test]
    fn duration_rejects_invalid_values() {
        for spec in [
            "",
            " ",
            "0ms",
            "0s",
            "-1s",
            "1.5s",
            "10w",
            "10",
            "s",
            "ms",
            "9223372036854776s",
        ] {
            assert!(
                parse_since_duration_ms(spec).is_err(),
                "expected error for {spec}"
            );
        }
    }

    #[test]
    fn timestamps_support_rfc3339_seconds_and_milliseconds() {
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:00Z").ok(), Some(0));
        assert_eq!(
            parse_timestamp_ms("2024-01-01T00:00:00Z").ok(),
            Some(1_704_067_200_000)
        );
        assert_eq!(
            parse_timestamp_ms("2024-01-01T12:34:56+02:00").ok(),
            Some(1_704_105_296_000)
        );
        assert_eq!(
            parse_timestamp_ms("1704067200").ok(),
            Some(1_704_067_200_000)
        );
        assert_eq!(
            parse_timestamp_ms("1704067200000").ok(),
            Some(1_704_067_200_000)
        );
        assert_eq!(
            parse_timestamp_ms(" 1704067200 ").ok(),
            Some(1_704_067_200_000)
        );
    }

    #[test]
    fn timestamps_reject_invalid_values() {
        for raw in ["", " ", "not-a-time", "2024-01-01", "1.5", "NaN"] {
            assert!(parse_timestamp_ms(raw).is_err(), "expected error for {raw}");
        }
    }
}
