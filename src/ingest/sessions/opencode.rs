use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::OpenFlags;
use serde_json::Value;

use super::text::searchable_text;
use super::SessionIndexReport;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

fn opencode_cursor_key(table: &str) -> String {
    format!("opencode:rowid:{table}")
}

pub(super) fn index_opencode_db(
    db_path: &Path,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    if !db_path.exists() {
        return Ok(());
    }
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    let session_key = opencode_cursor_key("session_v2");
    let start = archive
        .cursor_get(&session_key)?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let last = index_opencode_sessions(&conn, archive, scrubber, now_ms, report, start)?;
    archive.cursor_set(&session_key, &last.to_string(), now_ms)?;

    let message_key = opencode_cursor_key("session_message");
    let start = archive
        .cursor_get(&message_key)?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let last = index_opencode_messages(&conn, archive, scrubber, now_ms, report, start)?;
    archive.cursor_set(&message_key, &last.to_string(), now_ms)?;
    Ok(())
}

struct SessionRow {
    rowid: i64,
    id: Option<String>,
    title: Option<String>,
    directory: Option<String>,
    created: Option<i64>,
    updated: Option<i64>,
}

fn insert_opencode_session(
    row: SessionRow,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    let session_id = row.id.unwrap_or_else(|| format!("opencode-{}", row.rowid));
    let scrubbed_id = scrubber.scrub_str(&session_id);
    let event_id = format!(
        "session:{}:{}:{}",
        HarnessKind::Opencode.as_str(),
        scrubbed_id,
        row.rowid
    );
    let at_ms = row.created.or(row.updated).unwrap_or(now_ms);
    let title = scrubber.scrub_str(row.title.as_deref().unwrap_or(""));
    let directory = scrubber.scrub_str(row.directory.as_deref().unwrap_or(""));
    let text = format!("{title} {directory}");
    let payload =
        format!("{{\"id\":{scrubbed_id:?},\"title\":{title:?},\"directory\":{directory:?}}}");
    let mut event = base_opencode_event(
        event_id.clone(),
        scrubbed_id.clone(),
        at_ms,
        "session:created",
    );
    event.tree = (!directory.is_empty()).then_some(directory);
    archive.insert_session_blob(&crate::archive::SessionBlob {
        event_id: &event_id,
        harness: HarnessKind::Opencode.as_str(),
        session_id: &scrubbed_id,
        file_path: &db_session_locator(row.rowid),
        byte_offset: row.rowid,
        redacted_payload: &scrubber.scrub_str(&payload),
        fts_text: &scrubber.scrub_str(&text),
    })?;
    if archive.insert_event(&event)? {
        report.events_added += 1;
    }
    Ok(())
}

fn index_opencode_sessions(
    conn: &rusqlite::Connection,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
    start_rowid: i64,
) -> Result<i64> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT rowid, id, title, directory, time_created, time_updated \
         FROM session_v2 WHERE rowid > ?1 ORDER BY rowid",
    ) else {
        return Ok(start_rowid);
    };
    let rows = stmt.query_map([start_rowid], |row| {
        Ok(SessionRow {
            rowid: row.get(0)?,
            id: row.get(1)?,
            title: row.get(2)?,
            directory: row.get(3)?,
            created: row.get(4)?,
            updated: row.get(5)?,
        })
    });
    let Ok(rows) = rows else {
        return Ok(start_rowid);
    };
    let mut last_rowid = start_rowid;
    for row in rows {
        let Ok(row) = row else { continue };
        last_rowid = last_rowid.max(row.rowid);
        insert_opencode_session(row, archive, scrubber, now_ms, report)?;
    }
    Ok(last_rowid)
}

struct MessageRow {
    rowid: i64,
    session_id: Option<String>,
    created: Option<i64>,
    data: Option<String>,
}

fn insert_opencode_message(
    row: MessageRow,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    let session_id = scrubber.scrub_str(row.session_id.as_deref().unwrap_or("unknown"));
    let raw = row.data.unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(&raw).ok();
    let (text, payload_value) = match &parsed {
        Some(value) => (searchable_text(value, scrubber), scrubber.scrub_json(value)),
        None => (
            scrubber.scrub_str(&raw),
            Value::String(scrubber.scrub_str(&raw)),
        ),
    };
    let payload =
        serde_json::to_string(&payload_value).unwrap_or_else(|_| scrubber.scrub_str(&raw));
    let event_id = format!(
        "session:{}:{}:{}",
        HarnessKind::Opencode.as_str(),
        session_id,
        row.rowid
    );
    let at_ms = row.created.unwrap_or(now_ms);
    let event = base_opencode_event(
        event_id.clone(),
        session_id.clone(),
        at_ms,
        "session:message",
    );
    archive.insert_session_blob(&crate::archive::SessionBlob {
        event_id: &event_id,
        harness: HarnessKind::Opencode.as_str(),
        session_id: &session_id,
        file_path: &db_session_locator(row.rowid),
        byte_offset: row.rowid,
        redacted_payload: &scrubber.scrub_str(&payload),
        fts_text: &scrubber.scrub_str(&text),
    })?;
    if archive.insert_event(&event)? {
        report.events_added += 1;
    }
    Ok(())
}

fn index_opencode_messages(
    conn: &rusqlite::Connection,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
    start_rowid: i64,
) -> Result<i64> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT rowid, session_id, time_created, data \
         FROM session_message WHERE rowid > ?1 ORDER BY rowid",
    ) else {
        return Ok(start_rowid);
    };
    let rows = stmt.query_map([start_rowid], |row| {
        Ok(MessageRow {
            rowid: row.get(0)?,
            session_id: row.get(1)?,
            created: row.get(2)?,
            data: row.get(3)?,
        })
    });
    let Ok(rows) = rows else {
        return Ok(start_rowid);
    };
    let mut last_rowid = start_rowid;
    for row in rows {
        let Ok(row) = row else { continue };
        last_rowid = last_rowid.max(row.rowid);
        insert_opencode_message(row, archive, scrubber, now_ms, report)?;
    }
    Ok(last_rowid)
}

fn base_opencode_event(id: String, session_id: String, at_ms: i64, name: &str) -> Event {
    Event {
        id,
        source: EventSource::SessionEvent,
        at_ms,
        end_ms: None,
        name: name.to_owned(),
        trace_id: None,
        parent_id: None,
        session_id: Some(session_id),
        run_id: None,
        tree: None,
        thread: None,
        agent_id: None,
        harness: HarnessKind::Opencode,
        outcome: Outcome::Unknown,
        cost_nano_usd: None,
        tokens: None,
        attrs: BTreeMap::new(),
        ref_locator: EventRef {
            store: "opencode_db".to_owned(),
            locator: String::new(),
        },
    }
}

fn db_session_locator(rowid: i64) -> String {
    format!("opencode:rowid:{rowid}")
}
