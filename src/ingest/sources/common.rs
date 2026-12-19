use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::error::Result;
use crate::ingest::gates::{normalize_epoch, parse_time_ms};
use crate::scrub::Scrubber;
use crate::types::TokenUsage;

pub(super) fn insert_attr(attrs: &mut BTreeMap<String, String>, key: &str, value: &str) {
    if crate::types::is_allowed_attr(key) && !value.is_empty() {
        attrs.insert(key.to_owned(), value.to_owned());
    }
}

pub(super) fn scrubbed(scrubber: &Scrubber, raw: Option<String>) -> Option<String> {
    let raw = raw?;
    let cleaned = scrubber.scrub_str(&raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub(super) fn json_str(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub(super) fn json_first<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| value.get(*key))
}

pub(super) fn json_id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

pub(super) fn json_value_to_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().map(normalize_epoch),
        Value::String(text) => parse_time_ms(text),
        _ => None,
    }
}

pub(super) fn json_value_to_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(|v| v.max(0) as u64)
            .or_else(|| number.as_f64().map(|v| v.max(0.0) as u64)),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub(super) fn trace_id_from_traceparent(traceparent: &str) -> Option<String> {
    let candidate = traceparent.split('-').nth(1)?.trim();
    if candidate.len() == 32
        && candidate.chars().all(|ch| ch.is_ascii_hexdigit())
        && candidate.chars().any(|ch| ch != '0')
    {
        Some(candidate.to_owned())
    } else {
        None
    }
}

pub(super) fn sql_text(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number.to_string()),
        ValueRef::Real(number) => Some(number.to_string()),
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        ValueRef::Blob(_) => None,
    }
}

pub(super) fn sql_ms(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(normalize_epoch(number as f64)),
        ValueRef::Real(number) => {
            if number.is_finite() {
                Some(normalize_epoch(number))
            } else {
                None
            }
        }
        ValueRef::Text(bytes) => parse_time_ms(&String::from_utf8_lossy(bytes)),
        ValueRef::Blob(_) => None,
    }
}

pub(super) fn sql_u64(value: ValueRef<'_>) -> Option<u64> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number.max(0) as u64),
        ValueRef::Real(number) => {
            if number.is_finite() && number >= 0.0 {
                Some(number.round() as u64)
            } else {
                None
            }
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).trim().parse::<u64>().ok(),
        ValueRef::Blob(_) => None,
    }
}

pub(super) fn sql_nano(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number),
        ValueRef::Real(number) => {
            if number.is_finite() {
                Some(number.round() as i64)
            } else {
                None
            }
        }
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            text.trim()
                .parse::<i64>()
                .ok()
                .or_else(|| text.trim().parse::<f64>().ok().map(|v| v.round() as i64))
        }
        ValueRef::Blob(_) => None,
    }
}

pub(super) fn sql_usd(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(usd_to_nano(number as f64)),
        ValueRef::Real(number) => {
            if number.is_finite() {
                Some(usd_to_nano(number))
            } else {
                None
            }
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(usd_to_nano),
        ValueRef::Blob(_) => None,
    }
}

pub(super) fn usd_to_nano(usd: f64) -> i64 {
    (usd * 1_000_000_000.0).round() as i64
}

pub(super) fn sorted_subdirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(root)? {
        if dirs.len() >= crate::ingest::bounds::MAX_INGEST_BATCH {
            break;
        }
        let entry = entry?;
        // `file_type` reads link metadata: a symlinked directory is skipped
        // so the walk cannot escape `root`.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        dirs.push(entry.path());
    }
    dirs.sort();
    Ok(dirs)
}

pub(super) fn token_usage(
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
) -> Option<TokenUsage> {
    match (input, output) {
        (Some(input), Some(output)) => Some(TokenUsage {
            input,
            output,
            cached,
        }),
        (Some(input), None) => Some(TokenUsage {
            input,
            output: 0,
            cached,
        }),
        (None, Some(output)) => Some(TokenUsage {
            input: 0,
            output,
            cached,
        }),
        (None, None) => None,
    }
}

pub(super) fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| row.get::<usize, String>(1))?;
    let mut columns = HashSet::new();
    for row in rows {
        columns.insert(row?.to_ascii_lowercase());
    }
    Ok(columns)
}

pub(super) fn has(columns: &HashSet<String>, name: &str) -> bool {
    columns.contains(name)
}

pub(super) fn first_present<'a>(columns: &HashSet<String>, names: &[&'a str]) -> Option<&'a str> {
    names.iter().copied().find(|name| has(columns, name))
}

pub(super) fn column_expr(columns: &HashSet<String>, name: &str) -> String {
    if has(columns, name) {
        format!("\"{name}\"")
    } else {
        "NULL".to_owned()
    }
}

pub(super) fn open_read_only(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

pub(super) fn index_sqlite_by_rowid<F>(
    archive: &crate::archive::TrailArchive,
    db_path: &Path,
    table: &str,
    cursor_prefix: &str,
    parse_since: F,
) -> Result<usize>
where
    F: FnOnce(&Connection, Option<i64>) -> Result<Vec<crate::types::Event>>,
{
    if !db_path.exists() {
        return Ok(0);
    }
    let conn = open_read_only(db_path)?;
    let max_sql = format!("SELECT COALESCE(MAX(rowid), 0) FROM {table}");
    let max_rowid: i64 = match conn.query_row(&max_sql, [], |row| row.get(0)) {
        Ok(val) => val,
        Err(_) => {
            // Fall back to full parse so missing-table validation errors match `parse_*_db`.
            let events = parse_since(&conn, None)?;
            return archive.insert_events_with_cursor(&events, None);
        }
    };
    let cursor_key = format!("{cursor_prefix}:{}", db_path.display());
    let saved = archive
        .cursor_get(&cursor_key)?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    if max_rowid == saved && (max_rowid > 0 || saved == 0) {
        return Ok(0);
    }
    let start_rowid = if max_rowid < saved { 0 } else { saved };
    let events = parse_since(&conn, (start_rowid > 0).then_some(start_rowid))?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let next_cursor = max_rowid.to_string();
    archive.insert_events_with_cursor(&events, Some((&cursor_key, &next_cursor, now_ms)))
}
