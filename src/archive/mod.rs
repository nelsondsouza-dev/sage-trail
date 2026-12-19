pub mod backup;
pub mod query;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::error::{Result, TrailError};
use crate::types::Event;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveCounts {
    pub events: u64,
    pub session_blobs: u64,
    pub ingest_cursors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupReport {
    pub backup_path: PathBuf,
    pub verified_counts: ArchiveCounts,
    pub pruned_count: usize,
}

/// Borrowed parameters for writing one scrubbed session payload to the archive.
#[derive(Debug, Clone, Copy)]
pub struct SessionBlob<'a> {
    pub event_id: &'a str,
    pub harness: &'a str,
    pub session_id: &'a str,
    pub file_path: &'a str,
    pub byte_offset: i64,
    pub redacted_payload: &'a str,
    pub fts_text: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub event_id: String,
    pub snippet: String,
    pub event: Event,
}

/// Column list for `events`, in the exact order used by [`row_to_event`].
const EVENT_COLS: &str = "id, source, at_ms, end_ms, name, trace_id, parent_id, session_id, \
    run_id, tree, thread, agent_id, harness, outcome, cost_nano_usd, tokens_in, tokens_out, \
    tokens_cached, attrs_json, ref_store, ref_locator";

/// Same column list qualified with the `events` table name, for joins.
const EVENT_COLS_E: &str = "events.id, events.source, events.at_ms, events.end_ms, events.name, \
    events.trace_id, events.parent_id, events.session_id, events.run_id, events.tree, \
    events.thread, events.agent_id, events.harness, events.outcome, events.cost_nano_usd, \
    events.tokens_in, events.tokens_out, events.tokens_cached, events.attrs_json, \
    events.ref_store, events.ref_locator";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS events (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    end_ms INTEGER,
    name TEXT NOT NULL,
    trace_id TEXT,
    parent_id TEXT,
    session_id TEXT,
    run_id TEXT,
    tree TEXT,
    thread TEXT,
    agent_id TEXT,
    harness TEXT NOT NULL,
    outcome TEXT NOT NULL,
    cost_nano_usd INTEGER,
    tokens_in INTEGER,
    tokens_out INTEGER,
    tokens_cached INTEGER,
    attrs_json TEXT NOT NULL,
    ref_store TEXT NOT NULL,
    ref_locator TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_at_ms ON events(at_ms);
CREATE INDEX IF NOT EXISTS idx_events_source ON events(source);
CREATE INDEX IF NOT EXISTS idx_events_trace_id ON events(trace_id);
CREATE INDEX IF NOT EXISTS idx_events_session_id ON events(session_id);
CREATE INDEX IF NOT EXISTS idx_events_run_id ON events(run_id);
CREATE INDEX IF NOT EXISTS idx_events_tree ON events(tree);
CREATE INDEX IF NOT EXISTS idx_events_thread ON events(thread);
CREATE INDEX IF NOT EXISTS idx_events_agent_id ON events(agent_id);
CREATE INDEX IF NOT EXISTS idx_events_source_at_ms ON events(source, at_ms);
CREATE TABLE IF NOT EXISTS session_blobs (
    event_id TEXT PRIMARY KEY,
    harness TEXT NOT NULL,
    session_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    byte_offset INTEGER NOT NULL,
    compressed_payload BLOB NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS session_fts USING fts5(event_id UNINDEXED, content);
CREATE TABLE IF NOT EXISTS ingest_cursors (
    source_key TEXT PRIMARY KEY,
    cursor_val TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
";

/// Permanent local archive (`trail.sqlite`).
///
/// The single SQLite connection is wrapped in a [`Mutex`] so that
/// `TrailArchive` is `Send + Sync` and every method takes `&self`.
pub struct TrailArchive {
    path: PathBuf,
    conn: Mutex<Connection>,
    file_backed: bool,
}

impl TrailArchive {
    pub fn open(path: &Path) -> Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(TrailError::Validation(
                "archive path must not be empty".into(),
            ));
        }
        if path == Path::new(":memory:") {
            return Self::open_in_memory();
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        let archive = Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
            file_backed: true,
        };
        set_private_permissions(path)?;
        Ok(archive)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        configure_connection(&conn)?;
        Ok(Self {
            path: PathBuf::from(":memory:"),
            conn: Mutex::new(conn),
            file_backed: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>> {
        match self.conn.lock() {
            Ok(guard) => Ok(guard),
            // A panicked holder poisoned the mutex; recover the guard rather
            // than permanently bricking the archive.
            Err(poisoned) => Ok(poisoned.into_inner()),
        }
    }

    /// Insert an event idempotently.
    ///
    /// Returns `Ok(true)` when the row was newly inserted and `Ok(false)`
    /// when an event with the same `id` was already present.
    pub fn insert_event(&self, event: &Event) -> Result<bool> {
        let fields = prepare_event_fields(event)?;
        let conn = self.lock_conn()?;
        exec_insert_event(&conn, event, &fields)
    }

    /// Insert many events and optionally advance an ingest cursor in one transaction.
    pub fn insert_events_with_cursor(
        &self,
        events: &[Event],
        cursor: Option<(&str, &str, i64)>,
    ) -> Result<usize> {
        if events.is_empty() && cursor.is_none() {
            return Ok(0);
        }
        let mut prepared = Vec::with_capacity(events.len());
        for event in events {
            prepared.push((event, prepare_event_fields(event)?));
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut added = 0usize;
        for (event, fields) in &prepared {
            if exec_insert_event(&tx, event, fields)? {
                added += 1;
            }
        }
        if let Some((source_key, cursor_val, updated_at_ms)) = cursor {
            exec_cursor_set(&tx, source_key, cursor_val, updated_at_ms)?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Insert a batch of session blobs (with FTS5 rows), matching events, and
    /// an optional ingest cursor update inside one SQLite write transaction.
    pub fn insert_session_batch(
        &self,
        items: &[(&SessionBlob<'_>, &Event)],
        cursor: Option<(&str, &str, i64)>,
    ) -> Result<usize> {
        if items.is_empty() && cursor.is_none() {
            return Ok(0);
        }
        let mut prepared = Vec::with_capacity(items.len());
        for (blob, event) in items {
            let compressed = compress_session_payload(blob)?;
            let fields = prepare_event_fields(event)?;
            prepared.push((*blob, compressed, *event, fields));
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut added = 0usize;
        for (blob, compressed, event, fields) in &prepared {
            exec_insert_session_blob(&tx, blob, compressed)?;
            if exec_insert_event(&tx, event, fields)? {
                added += 1;
            }
        }
        if let Some((source_key, cursor_val, updated_at_ms)) = cursor {
            exec_cursor_set(&tx, source_key, cursor_val, updated_at_ms)?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Store a gzip-compressed, already-scrubbed session payload.
    ///
    /// The FTS5 row is written only when the blob row is newly inserted, so
    /// replaying the same `event_id` never duplicates search entries.
    pub fn insert_session_blob(&self, blob: &SessionBlob<'_>) -> Result<()> {
        let compressed = compress_session_payload(blob)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        exec_insert_session_blob(&tx, blob, &compressed)?;
        tx.commit()?;
        Ok(())
    }

    /// Read and gunzip a previously stored session payload.
    pub fn read_session_blob(&self, event_id: &str) -> Result<Option<String>> {
        let conn = self.lock_conn()?;
        let compressed: Vec<u8> = match conn.query_row(
            "SELECT compressed_payload FROM session_blobs WHERE event_id = ?1",
            params![event_id],
            |row| row.get(0),
        ) {
            Ok(bytes) => bytes,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        drop(conn);
        let mut decoder = GzDecoder::new(&compressed[..]);
        let mut payload = String::new();
        decoder.read_to_string(&mut payload)?;
        Ok(Some(payload))
    }

    pub fn cursor_get(&self, source_key: &str) -> Result<Option<String>> {
        let conn = self.lock_conn()?;
        match conn.query_row(
            "SELECT cursor_val FROM ingest_cursors WHERE source_key = ?1",
            params![source_key],
            |row| row.get(0),
        ) {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn cursor_set(&self, source_key: &str, cursor_val: &str, updated_at_ms: i64) -> Result<()> {
        let conn = self.lock_conn()?;
        exec_cursor_set(&conn, source_key, cursor_val, updated_at_ms)
    }
}

struct PreparedEventFields {
    attrs_json: String,
    tokens_in: Option<i64>,
    tokens_out: Option<i64>,
    tokens_cached: Option<i64>,
}

fn prepare_event_fields(event: &Event) -> Result<PreparedEventFields> {
    let attrs_json = serde_json::to_string(&event.attrs)?;
    let (tokens_in, tokens_out, tokens_cached) = match &event.tokens {
        Some(tokens) => (
            Some(i64::try_from(tokens.input).map_err(|_| {
                TrailError::Validation("tokens.input exceeds the i64 range".into())
            })?),
            Some(i64::try_from(tokens.output).map_err(|_| {
                TrailError::Validation("tokens.output exceeds the i64 range".into())
            })?),
            match tokens.cached {
                Some(cached) => Some(i64::try_from(cached).map_err(|_| {
                    TrailError::Validation("tokens.cached exceeds the i64 range".into())
                })?),
                None => None,
            },
        ),
        None => (None, None, None),
    };
    Ok(PreparedEventFields {
        attrs_json,
        tokens_in,
        tokens_out,
        tokens_cached,
    })
}

fn exec_insert_event(
    conn: &Connection,
    event: &Event,
    fields: &PreparedEventFields,
) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO events (id, source, at_ms, end_ms, name, trace_id, \
         parent_id, session_id, run_id, tree, thread, agent_id, harness, outcome, \
         cost_nano_usd, tokens_in, tokens_out, tokens_cached, attrs_json, ref_store, \
         ref_locator) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, \
         ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
    )?;
    let changed = stmt.execute(params![
        event.id,
        event.source.as_str(),
        event.at_ms,
        event.end_ms,
        event.name,
        event.trace_id,
        event.parent_id,
        event.session_id,
        event.run_id,
        event.tree,
        event.thread,
        event.agent_id,
        event.harness.as_str(),
        event.outcome.as_str(),
        event.cost_nano_usd,
        fields.tokens_in,
        fields.tokens_out,
        fields.tokens_cached,
        fields.attrs_json,
        event.ref_locator.store,
        event.ref_locator.locator,
    ])?;
    Ok(changed == 1)
}

fn compress_session_payload(blob: &SessionBlob<'_>) -> Result<Vec<u8>> {
    if blob.event_id.trim().is_empty() {
        return Err(TrailError::Validation(
            "session blob event_id must not be empty".into(),
        ));
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(blob.redacted_payload.as_bytes())?;
    Ok(encoder.finish()?)
}

fn exec_insert_session_blob(
    conn: &Connection,
    blob: &SessionBlob<'_>,
    compressed: &[u8],
) -> Result<()> {
    let mut blob_stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO session_blobs (event_id, harness, session_id, file_path, \
         byte_offset, compressed_payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let changed = blob_stmt.execute(params![
        blob.event_id,
        blob.harness,
        blob.session_id,
        blob.file_path,
        blob.byte_offset,
        compressed
    ])?;
    if changed == 1 {
        let mut fts_stmt =
            conn.prepare_cached("INSERT INTO session_fts(event_id, content) VALUES (?1, ?2)")?;
        fts_stmt.execute(params![blob.event_id, blob.fts_text])?;
    }
    Ok(())
}

fn exec_cursor_set(
    conn: &Connection,
    source_key: &str,
    cursor_val: &str,
    updated_at_ms: i64,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO ingest_cursors (source_key, cursor_val, updated_at_ms) \
         VALUES (?1, ?2, ?3) \
         ON CONFLICT(source_key) DO UPDATE SET cursor_val = excluded.cursor_val, \
         updated_at_ms = excluded.updated_at_ms",
    )?;
    stmt.execute(params![source_key, cursor_val, updated_at_ms])?;
    Ok(())
}

fn configure_connection(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", 1_i64)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

#[cfg(unix)]
fn set_private_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

pub(crate) fn count_from_conn(conn: &Connection, table: &str) -> Result<u64> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
    u64::try_from(count)
        .map_err(|_| TrailError::Validation(format!("negative row count for table {table}")))
}

pub(crate) fn counts_from_conn(conn: &Connection) -> Result<ArchiveCounts> {
    Ok(ArchiveCounts {
        events: count_from_conn(conn, "events")?,
        session_blobs: count_from_conn(conn, "session_blobs")?,
        ingest_cursors: count_from_conn(conn, "ingest_cursors")?,
    })
}

#[cfg(test)]
#[path = "../archive_tests.rs"]
mod tests;
