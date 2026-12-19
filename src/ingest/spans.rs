//! VictoriaTraces span ingestion.
//!
//! Span queries must always target a loopback VictoriaTraces instance.  The
//! parser below is deliberately pure and tolerant so it can be unit tested
//! without a live archive.

use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};

mod attrs;

use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

use self::attrs::{build_span_attrs, span_service_name, value_to_attr_string};

const DEFAULT_SINCE: &str = "24h";
const QUERY_PATH: &str = "select/logsql/query";

/// Validate that a traces URL points at a loopback host over HTTP(S).
pub fn validate_loopback_url(url: &str) -> Result<()> {
    let parsed = Url::parse(url.trim())
        .map_err(|err| TrailError::Validation(format!("invalid traces URL: {err}")))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(TrailError::Validation(format!(
                "traces URL must use http or https, got scheme {other}"
            )))
        }
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| TrailError::Validation("traces URL has no host".to_owned()))?;
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "127.0.0.1" | "localhost" | "::1" => Ok(()),
        other => Err(TrailError::Validation(format!(
            "traces URL host must be loopback (127.0.0.1, localhost, [::1]), got {other}"
        ))),
    }
}

fn build_query_url(traces_url: &str, since: &str, limit: usize) -> Result<String> {
    let base = traces_url.trim().trim_end_matches('/');
    let url = Url::parse(&format!("{base}/{QUERY_PATH}"))
        .map_err(|err| TrailError::Validation(format!("invalid traces URL: {err}")))?;
    let mut url = url;
    url.query_pairs_mut()
        .append_pair("query", &format!("_time:{since} name:* | limit {limit}"));
    Ok(url.into())
}

async fn fetch_spans_body(traces_url: &str, since: &str, limit: usize) -> Result<String> {
    let url = build_query_url(traces_url, since, limit)?;
    let client = reqwest::Client::builder()
        .build()
        .map_err(|err| TrailError::SourceUnreachable(format!("cannot build HTTP client: {err}")))?;
    let response = client.get(url).send().await.map_err(|err| {
        TrailError::SourceUnreachable(format!("cannot query traces at {traces_url}: {err}"))
    })?;
    let status = response.status();
    let body = response.text().await.map_err(|err| {
        TrailError::SourceUnreachable(format!(
            "cannot read traces response from {traces_url}: {err}"
        ))
    })?;
    if !status.is_success() {
        return Err(TrailError::Http(format!(
            "traces query returned HTTP {status}: {}",
            truncate(&body, 400)
        )));
    }
    Ok(body)
}

/// Query VictoriaTraces and persist every returned span event.
pub async fn index_spans(
    archive: &TrailArchive,
    traces_url: &str,
    since: Option<&str>,
    scrubber: &Scrubber,
    now_ms: i64,
    limit_max: usize,
) -> Result<usize> {
    validate_loopback_url(traces_url)?;
    let since = since
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_SINCE);
    let limit = limit_max.max(1);
    let body = fetch_spans_body(traces_url, since, limit).await?;

    let mut added = 0_usize;
    for event in parse_spans_body(&body, traces_url, scrubber, now_ms) {
        if archive.insert_event(&event)? {
            added += 1;
        }
    }
    Ok(added)
}

/// Parse a VictoriaTraces JSON-lines (or JSON array) response into events.
pub(crate) fn parse_spans_body(
    body: &str,
    traces_url: &str,
    scrubber: &Scrubber,
    now_ms: i64,
) -> Vec<Event> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('[') {
        return match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Array(values)) => values
                .iter()
                .filter_map(|value| parse_span_value(value, traces_url, scrubber, now_ms))
                .collect(),
            _ => Vec::new(),
        };
    }
    let mut events = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            if let Some(event) = parse_span_value(&value, traces_url, scrubber, now_ms) {
                events.push(event);
            }
        }
    }
    events
}

fn scrubbed_str(
    scrubber: &Scrubber,
    object: &serde_json::Map<String, Value>,
    keys: &[&str],
) -> Option<String> {
    extract_string(object, keys).map(|v| scrubber.scrub_str(&v))
}

fn span_ids(
    object: &serde_json::Map<String, Value>,
    value: &Value,
    scrubber: &Scrubber,
) -> (String, String) {
    let span_id =
        extract_string(object, &["span_id", "spanId", "id"]).filter(|id| !id.trim().is_empty());
    let id = span_id
        .clone()
        .map(|id| format!("span:{id}"))
        .unwrap_or_else(|| format!("span:{}", stable_hash(value)));
    let name = extract_string(object, &["name", "span_name", "operation"])
        .map(|name| scrubber.scrub_str(&name))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "span".to_owned());
    (id, name)
}

struct SpanLinks {
    trace_id: Option<String>,
    parent_id: Option<String>,
    session_id: Option<String>,
    run_id: Option<String>,
    tree: Option<String>,
    thread: Option<String>,
    agent_id: Option<String>,
}

fn span_links(object: &serde_json::Map<String, Value>, scrubber: &Scrubber) -> SpanLinks {
    SpanLinks {
        trace_id: scrubbed_str(scrubber, object, &["trace_id", "traceId"]),
        parent_id: scrubbed_str(
            scrubber,
            object,
            &["parent_id", "parentId", "parent_span_id", "parentSpanId"],
        ),
        session_id: scrubbed_str(
            scrubber,
            object,
            &[
                "session_id",
                "sessionId",
                "span_attr:session_id",
                "resource_attr:session_id",
            ],
        ),
        run_id: scrubbed_str(scrubber, object, &["run_id", "runId"]),
        tree: scrubbed_str(scrubber, object, &["tree", "workspace"]),
        thread: scrubbed_str(scrubber, object, &["thread", "thread_id"]),
        agent_id: scrubbed_str(scrubber, object, &["agent_id", "agentId"]),
    }
}

fn parse_span_value(
    value: &Value,
    traces_url: &str,
    scrubber: &Scrubber,
    now_ms: i64,
) -> Option<Event> {
    let object = value.as_object()?;
    let (id, name) = span_ids(object, value, scrubber);
    let links = span_links(object, scrubber);

    let at_ms = parse_span_time_ms(object, now_ms);
    let duration_ns = ["duration_ns", "duration", "durationNanos"]
        .iter()
        .find_map(|key| object.get(*key).and_then(parse_duration_ns));
    let end_ms = duration_ns.map(|ns| at_ms.saturating_add(ns / 1_000_000));

    let harness = span_service_name(object)
        .as_deref()
        .map(map_service_to_harness)
        .unwrap_or(HarnessKind::Other);

    let attrs = build_span_attrs(object, scrubber);
    let locator = format!("{}/span/{}", traces_url.trim_end_matches('/'), id);

    Some(Event {
        id,
        source: EventSource::Span,
        at_ms,
        end_ms,
        name,
        trace_id: links.trace_id,
        parent_id: links.parent_id,
        session_id: links.session_id,
        run_id: links.run_id,
        tree: links.tree,
        thread: links.thread,
        agent_id: links.agent_id,
        harness,
        outcome: parse_span_outcome(object),
        cost_nano_usd: None,
        tokens: None,
        attrs,
        ref_locator: EventRef {
            store: "victoriatraces".to_owned(),
            locator,
        },
    })
}

fn extract_string(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        object.get(*key).and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    })
}

/// Map a `service.name` value onto a harness kind.
pub(crate) fn map_service_to_harness(service: &str) -> HarnessKind {
    let normalized = service.trim().to_ascii_lowercase();
    if normalized.contains("sage-gateway") || normalized == "gateway" {
        HarnessKind::Gateway
    } else if normalized.contains("commons") {
        HarnessKind::Commons
    } else if normalized.contains("claude") {
        HarnessKind::ClaudeCode
    } else if normalized.contains("bob")
        || normalized.contains("autonomous-dev")
        || normalized == "adev"
    {
        HarnessKind::Bob
    } else if normalized.contains("codex") {
        HarnessKind::Codex
    } else if normalized.contains("opencode") {
        HarnessKind::Opencode
    } else if normalized.contains("antigravity") || normalized == "agy" {
        HarnessKind::Antigravity
    } else {
        HarnessKind::Other
    }
}

fn parse_span_time_ms(object: &serde_json::Map<String, Value>, now_ms: i64) -> i64 {
    for key in ["start_time_unix_nano", "start_unix_nano", "time_unix_nano"] {
        if let Some(nanos) = object.get(key).and_then(parse_i128) {
            return nanos_to_ms(nanos).unwrap_or(now_ms);
        }
    }
    for key in ["_time", "start", "start_time", "timestamp"] {
        if let Some(ms) = object.get(key).and_then(parse_time_value) {
            return ms;
        }
    }
    now_ms
}

fn parse_span_outcome(object: &serde_json::Map<String, Value>) -> Outcome {
    for key in ["status_code", "otel.status_code", "span_attr:status_code"] {
        if let Some(code) = object.get(key).and_then(value_to_attr_string) {
            let code = code.trim().to_ascii_lowercase();
            if code == "error" || code == "2" || code == "failed" {
                return Outcome::Failed;
            }
            if code == "ok" || code == "1" || code == "succeeded" {
                return Outcome::Succeeded;
            }
        }
    }
    if let Some(flag) = object.get("error") {
        match flag {
            Value::Bool(true) => return Outcome::Failed,
            Value::String(text) if !text.trim().is_empty() && text != "false" => {
                return Outcome::Failed
            }
            _ => {}
        }
    }
    Outcome::Unknown
}

fn parse_time_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .or_else(|| number.as_u64().map(i128::from))
            .or_else(|| number.as_f64().filter(|n| n.is_finite()).map(|n| n as i128))
            .and_then(epoch_to_ms),
        Value::String(text) => parse_time_str(text),
        _ => None,
    }
}

fn parse_time_str(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(datetime) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(datetime.timestamp_millis());
    }
    if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(datetime.and_utc().timestamp_millis());
    }
    if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(datetime.and_utc().timestamp_millis());
    }
    let digits = text.strip_suffix('Z').unwrap_or(text);
    let numeric: i128 = digits.replace('_', "").parse().ok()?;
    epoch_to_ms(numeric)
}

fn epoch_to_ms(value: i128) -> Option<i64> {
    let magnitude = value.unsigned_abs();
    let millis = if magnitude >= 100_000_000_000_000_000 {
        value / 1_000_000
    } else if magnitude >= 100_000_000_000_000 {
        value / 1_000
    } else if magnitude >= 100_000_000_000 {
        value
    } else {
        value.saturating_mul(1_000)
    };
    i64::try_from(millis).ok()
}

fn nanos_to_ms(nanos: i128) -> Option<i64> {
    i64::try_from(nanos / 1_000_000).ok()
}

fn parse_i128(value: &Value) -> Option<i128> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .or_else(|| number.as_u64().map(i128::from))
            .or_else(|| number.as_f64().filter(|n| n.is_finite()).map(|n| n as i128)),
        Value::String(text) => text.trim().replace('_', "").parse().ok(),
        _ => None,
    }
}

fn parse_duration_ns(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                return Some(int);
            }
            let float = number.as_f64().filter(|n| n.is_finite())?;
            finite_to_i64(float)
        }
        Value::String(text) => parse_duration_str(text),
        _ => None,
    }
}

fn parse_duration_str(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    for (suffix, multiplier) in [
        ("ns", 1.0_f64),
        ("us", 1_000.0),
        ("µs", 1_000.0),
        ("ms", 1_000_000.0),
        ("s", 1_000_000_000.0),
        ("m", 60_000_000_000.0),
        ("h", 3_600_000_000_000.0),
    ] {
        if let Some(number) = lower.strip_suffix(suffix) {
            let value: f64 = number.trim().parse().ok()?;
            let nanos = value * multiplier;
            return finite_to_i64(nanos);
        }
    }
    let parsed: i128 = text.replace('_', "").parse().ok()?;
    i64::try_from(parsed).ok()
}

fn finite_to_i64(value: f64) -> Option<i64> {
    if value.is_finite() && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Some(value as i64)
    } else {
        None
    }
}

fn stable_hash(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    hex::encode(&digest[..8])
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

#[cfg(test)]
#[path = "spans_tests.rs"]
mod tests;
