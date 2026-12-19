use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

use super::text::{parse_timestamp_ms_safe, searchable_text};
use super::SessionIndexReport;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::ingest::bounds;
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome, TokenUsage};

pub(super) use crate::ingest::bounds::collect_jsonl_files;

pub(crate) struct ParsedLine {
    pub(crate) event: Event,
    pub(crate) fts_text: String,
    pub(crate) payload: String,
    pub(crate) session_id: String,
    pub(crate) file_path: String,
    pub(crate) byte_offset: i64,
}

pub(crate) struct LineContext<'a> {
    pub(crate) harness: HarnessKind,
    pub(crate) raw_line: &'a str,
    pub(crate) path: &'a Path,
    pub(crate) byte_offset: i64,
    pub(crate) now_ms: i64,
}

pub(super) fn index_jsonl_root(
    harness: HarnessKind,
    root: &Path,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    if !root.exists() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_jsonl_files(root, 0, &mut files);
    files.sort();
    for path in files {
        index_jsonl_file(harness, &path, archive, scrubber, now_ms, report)?;
    }
    Ok(())
}

struct JsonlCursor {
    key: String,
    start_offset: i64,
}

fn prepare_jsonl(
    path: &Path,
    archive: &TrailArchive,
    report: &mut SessionIndexReport,
) -> Result<Option<(BufReader<File>, JsonlCursor)>> {
    let Some(file_size) = bounds::regular_file_len(path) else {
        return Ok(None);
    };
    if file_size > bounds::MAX_INGEST_FILE_BYTES {
        return Err(crate::error::TrailError::Validation(format!(
            "refusing to index {}: {file_size} bytes exceeds the ingest file bound",
            path.display()
        )));
    }
    let file_size = i64::try_from(file_size).unwrap_or(i64::MAX);
    let cursor_key = format!("file:{}", path.display());
    let saved_offset = archive
        .cursor_get(&cursor_key)?
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);

    let (mut start_offset, shrunk) = resolve_cursor_offset(saved_offset, file_size);
    if shrunk {
        report.shrunk_files.push(path.display().to_string());
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return Ok(None),
    };
    let mut reader = BufReader::new(file);
    if start_offset > 0 && reader.seek(SeekFrom::Start(start_offset as u64)).is_err() {
        report.shrunk_files.push(path.display().to_string());
        if reader.seek(SeekFrom::Start(0)).is_err() {
            return Ok(None);
        }
        start_offset = 0;
    }
    Ok(Some((
        reader,
        JsonlCursor {
            key: cursor_key,
            start_offset,
        },
    )))
}

pub(super) fn index_jsonl_file(
    harness: HarnessKind,
    path: &Path,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    const SESSION_BATCH_SIZE: usize = 256;

    let Some((mut reader, cursor)) = prepare_jsonl(path, archive, report)? else {
        return Ok(());
    };
    let mut offset = cursor.start_offset;
    let (mut session_id_hint, mut cwd_hint) = if cursor.start_offset > 0 {
        archive.last_session_hints(&path.display().to_string())?
    } else {
        (None, None)
    };
    let mut last_offset = cursor.start_offset;
    let mut line = String::new();
    let mut lines_read = 0usize;
    let mut batch: Vec<ParsedLine> = Vec::with_capacity(SESSION_BATCH_SIZE);
    while let Some(line_start) = bounds::next_bounded_jsonl_line(
        &mut reader,
        &mut line,
        &mut lines_read,
        &mut offset,
        &mut last_offset,
    )? {
        let has_newline = line.ends_with('\n');
        let text = line.trim();
        match serde_json::from_str::<Value>(text) {
            Ok(value) => {
                let context = LineContext {
                    harness,
                    raw_line: text,
                    path,
                    byte_offset: line_start,
                    now_ms,
                };
                if let Some(parsed) = parse_session_line(
                    &value,
                    &context,
                    &mut session_id_hint,
                    &mut cwd_hint,
                    scrubber,
                ) {
                    batch.push(parsed);
                    if batch.len() >= SESSION_BATCH_SIZE {
                        report.events_added += flush_session_batch(archive, &batch, None)?;
                        batch.clear();
                    }
                }
                last_offset = offset;
            }
            Err(_) if !has_newline => break,
            Err(_) => {
                last_offset = offset;
            }
        }
    }
    let offset_str = last_offset.to_string();
    report.events_added +=
        flush_session_batch(archive, &batch, Some((&cursor.key, &offset_str, now_ms)))?;
    Ok(())
}

/// Decide where reading should start and whether a shrinkage was detected.
pub(crate) fn resolve_cursor_offset(saved_offset: i64, file_size: i64) -> (i64, bool) {
    if saved_offset <= 0 {
        (0, false)
    } else if file_size < saved_offset {
        (0, true)
    } else {
        (saved_offset, false)
    }
}

fn flush_session_batch(
    archive: &TrailArchive,
    batch: &[ParsedLine],
    cursor: Option<(&str, &str, i64)>,
) -> Result<usize> {
    if batch.is_empty() {
        return archive.insert_events_with_cursor(&[], cursor);
    }
    let blobs: Vec<crate::archive::SessionBlob<'_>> = batch
        .iter()
        .map(|parsed| crate::archive::SessionBlob {
            event_id: &parsed.event.id,
            harness: parsed.event.harness.as_str(),
            session_id: &parsed.session_id,
            file_path: &parsed.file_path,
            byte_offset: parsed.byte_offset,
            // Both `payload` and `fts_text` are already scrubbed inside `parse_session_line`.
            redacted_payload: &parsed.payload,
            fts_text: &parsed.fts_text,
        })
        .collect();
    let pairs: Vec<(&crate::archive::SessionBlob<'_>, &Event)> = blobs
        .iter()
        .zip(batch.iter())
        .map(|(blob, parsed)| (blob, &parsed.event))
        .collect();
    archive.insert_session_batch(&pairs, cursor)
}

struct SessionIdentity {
    session_id: String,
    cwd: Option<String>,
    raw_type: String,
    line_type: String,
}

fn session_identity(
    object: &serde_json::Map<String, Value>,
    context: &LineContext<'_>,
    session_id_hint: &mut Option<String>,
    cwd_hint: &mut Option<String>,
    scrubber: &Scrubber,
) -> Option<SessionIdentity> {
    let explicit_session_id = extract_session_id(object);
    let session_id = explicit_session_id
        .clone()
        .map(|v| scrubber.scrub_str(&v))
        .or_else(|| session_id_hint.clone())
        .unwrap_or_else(|| fallback_session_id(context.path));
    if explicit_session_id.is_some() {
        *session_id_hint = Some(session_id.clone());
    }
    // Codex session_meta carries cwd; remember it for subsequent lines.
    let cwd = extract_nested_string(object, &["cwd", "current_working_directory"]);
    if let Some(value) = &cwd {
        *cwd_hint = Some(value.clone());
    }
    let cwd = cwd.or_else(|| cwd_hint.clone());

    let raw_type = extract_string(object, &["type", "kind"]).unwrap_or_default();
    if !is_indexable_session_type(&raw_type) {
        return None;
    }
    let line_type = scrubber.scrub_str(&raw_type);
    Some(SessionIdentity {
        session_id,
        cwd,
        raw_type,
        line_type,
    })
}

pub(super) fn parse_session_line(
    value: &Value,
    context: &LineContext<'_>,
    session_id_hint: &mut Option<String>,
    cwd_hint: &mut Option<String>,
    scrubber: &Scrubber,
) -> Option<ParsedLine> {
    let object = value.as_object()?;
    let identity = session_identity(object, context, session_id_hint, cwd_hint, scrubber)?;
    let session_id = identity.session_id.clone();
    let event = build_session_event(object, context, identity, scrubber);
    let payload_value = scrubber.scrub_json(value);
    let payload =
        serde_json::to_string(&payload_value).unwrap_or_else(|_| context.raw_line.to_owned());
    let fts_text = searchable_text(value, scrubber);

    Some(ParsedLine {
        event,
        fts_text,
        payload,
        session_id,
        file_path: context.path.display().to_string(),
        byte_offset: context.byte_offset,
    })
}

fn build_session_event(
    object: &serde_json::Map<String, Value>,
    context: &LineContext<'_>,
    identity: SessionIdentity,
    scrubber: &Scrubber,
) -> Event {
    let session_id = identity.session_id;
    let at_ms = extract_string(object, &["timestamp", "_time", "time", "created_at"])
        .and_then(|text| parse_timestamp_ms_safe(&text))
        .unwrap_or(context.now_ms);
    let (cost_nano_usd, tokens) = session_cost_and_tokens(object, &identity.raw_type);
    let locator = format!("{}:{}", context.path.display(), context.byte_offset);
    Event {
        id: format!(
            "session:{}:{}:{}",
            context.harness.as_str(),
            session_id,
            context.byte_offset
        ),
        source: EventSource::SessionEvent,
        at_ms,
        end_ms: None,
        name: session_event_name(&identity.line_type),
        trace_id: None,
        parent_id: None,
        session_id: Some(session_id.clone()),
        run_id: extract_string(object, &["run_id", "runId"]).map(|v| scrubber.scrub_str(&v)),
        tree: identity
            .cwd
            .or_else(|| extract_string(object, &["tree", "workspace"]))
            .map(|v| scrubber.scrub_str(&v)),
        thread: extract_string(object, &["thread", "thread_id"]).map(|v| scrubber.scrub_str(&v)),
        agent_id: extract_string(object, &["agent_id", "agentId", "agent"])
            .map(|v| scrubber.scrub_str(&v)),
        harness: context.harness,
        outcome: session_outcome(object),
        cost_nano_usd,
        tokens,
        attrs: session_attrs(object, &session_id, scrubber),
        ref_locator: EventRef {
            store: "session_file".to_owned(),
            locator,
        },
    }
}

fn is_indexable_session_type(kind: &str) -> bool {
    // Claude lines use user/assistant/cost-state/attachment/queue-operation;
    // codex lines use many event/item types.  Index everything except a few
    // pure-noise kinds so new upstream types are not silently dropped.
    !matches!(
        kind,
        "system-reminder" | "debug" | "keepalive" | "heartbeat"
    )
}

fn session_event_name(kind: &str) -> String {
    let trimmed = kind.trim();
    if trimmed.is_empty() {
        "session-event".to_owned()
    } else {
        format!("session:{trimmed}")
    }
}

fn session_outcome(object: &serde_json::Map<String, Value>) -> Outcome {
    for key in ["outcome", "status", "result"] {
        if let Some(Value::String(text)) = object.get(key) {
            if let Ok(outcome) = Outcome::parse(text) {
                return outcome;
            }
        }
    }
    if let Some(Value::Bool(true)) = object.get("error") {
        return Outcome::Failed;
    }
    if let Some(Value::String(text)) = object.get("error") {
        if !text.trim().is_empty() {
            return Outcome::Failed;
        }
    }
    Outcome::Unknown
}

fn session_cost_and_tokens(
    object: &serde_json::Map<String, Value>,
    kind: &str,
) -> (Option<i64>, Option<TokenUsage>) {
    let tokens = extract_token_usage(object);
    if kind == "cost-state" {
        if let Some(Value::Number(number)) = object.get("totalCostUSD") {
            if let Some(usd) = number.as_f64().filter(|n| n.is_finite()) {
                let nano = usd_to_nano(usd);
                return (nano, tokens);
            }
        }
        // Absent cost means unknown, never zero.
        return (None, tokens);
    }
    (None, tokens)
}

pub(super) fn usd_to_nano(usd: f64) -> Option<i64> {
    let nano = usd * 1_000_000_000.0;
    if nano.is_finite() && nano >= i64::MIN as f64 && nano <= i64::MAX as f64 {
        Some(nano.round() as i64)
    } else {
        None
    }
}

fn extract_token_usage(object: &serde_json::Map<String, Value>) -> Option<TokenUsage> {
    let usage = object.get("usage")?.as_object()?;
    let input = number_as_u64(usage.get("input_tokens"))?;
    let output = number_as_u64(usage.get("output_tokens"))?;
    let cached = number_as_u64(usage.get("cache_read_input_tokens"))
        .or_else(|| number_as_u64(usage.get("cached_input_tokens")));
    Some(TokenUsage {
        input,
        output,
        cached,
    })
}

fn number_as_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_i64().and_then(|n| u64::try_from(n).ok()))
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .map(|n| n as u64)
            }),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn session_attrs(
    object: &serde_json::Map<String, Value>,
    session_id: &str,
    scrubber: &Scrubber,
) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    if !session_id.is_empty() {
        attrs.insert("session_id".to_owned(), scrubber.scrub_str(session_id));
    }
    for key in [
        "session_id",
        "sessionId",
        "run_id",
        "tree",
        "thread",
        "agent_id",
    ] {
        if let Some(Value::String(text)) = object.get(key) {
            if !text.is_empty() {
                attrs.insert(key.to_owned(), scrubber.scrub_str(text));
            }
        }
    }
    attrs.retain(|key, _| crate::types::is_allowed_attr(key));
    attrs
}

pub(super) fn fallback_session_id(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    format!("file-{stem}")
}

fn extract_string(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match object.get(*key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn extract_nested_string(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    extract_string(object, keys).or_else(|| {
        object
            .get("payload")
            .and_then(Value::as_object)
            .and_then(|payload| extract_string(payload, keys))
    })
}

fn extract_session_id(object: &serde_json::Map<String, Value>) -> Option<String> {
    extract_string(object, &["sessionId", "session_id", "sessionID"]).or_else(|| {
        object
            .get("payload")
            .and_then(Value::as_object)
            .and_then(|payload| extract_string(payload, &["session_id", "sessionId", "id"]))
    })
}
