//! Enforcement of the `[trail]` retention bounds from `sage-config`.
//!
//! [`enforce`] first drops rows older than `retention_days_max` (when set),
//! then deletes the oldest events in doubling batches until the SQLite live
//! size fits `retention_bytes_max`. `ingest_cursors` rows are never touched:
//! they are resume positions, not history. When deletions freed pages the
//! archive is vacuumed and the WAL checkpointed, and enforcement fails
//! closed with [`TrailError::RetentionCap`] if the footprint still exceeds
//! the byte cap.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};

const DAY_MS: i64 = 86_400_000;
const INITIAL_BATCH: usize = 1;
const MAX_BATCH: usize = 5_000;

/// Retention bounds resolved from the `[trail]` config section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub bytes_max: u64,
    pub days_max: Option<u32>,
}

/// Outcome of one [`enforce`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub events_deleted: u64,
    pub blobs_deleted: u64,
    pub passes: u32,
    pub before_bytes: u64,
    pub after_bytes: u64,
}

/// Total on-disk footprint of `db` plus its `-wal` sidecar, ignoring
/// either file when it does not exist.
pub fn footprint_bytes(db: &Path) -> Result<u64> {
    let main = file_len(db)?;
    let wal = file_len(&wal_path(db))?;
    main.checked_add(wal)
        .ok_or_else(|| TrailError::Validation("archive footprint overflow".into()))
}

fn wal_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

fn file_len(path: &Path) -> Result<u64> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

struct LiveMeasure {
    live_bytes: u64,
    freelist_count: i64,
}

fn pragma_i64(conn: &Connection, name: &str) -> Result<i64> {
    let sql = format!("PRAGMA {name}");
    Ok(conn.query_row(&sql, [], |row| row.get(0))?)
}

fn measure(conn: &Connection) -> Result<LiveMeasure> {
    let page_count = pragma_i64(conn, "page_count")?;
    let freelist_count = pragma_i64(conn, "freelist_count")?;
    let page_size = pragma_i64(conn, "page_size")?;
    let live_pages = page_count.checked_sub(freelist_count).ok_or_else(|| {
        TrailError::Validation(format!(
            "freelist_count {freelist_count} exceeds page_count {page_count}"
        ))
    })?;
    let live_pages = u64::try_from(live_pages)
        .map_err(|_| TrailError::Validation("negative live page count".into()))?;
    let page_size = u64::try_from(page_size)
        .map_err(|_| TrailError::Validation("negative page size".into()))?;
    let live_bytes = live_pages
        .checked_mul(page_size)
        .ok_or_else(|| TrailError::Validation("live archive size overflow".into()))?;
    Ok(LiveMeasure {
        live_bytes,
        freelist_count,
    })
}

fn delete_older_than(conn: &mut Connection, cutoff_ms: i64) -> Result<(u64, u64)> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM session_fts WHERE event_id IN \
         (SELECT id FROM events WHERE at_ms < ?1)",
        rusqlite::params![cutoff_ms],
    )?;
    let blobs = tx.execute(
        "DELETE FROM session_blobs WHERE event_id IN \
         (SELECT id FROM events WHERE at_ms < ?1)",
        rusqlite::params![cutoff_ms],
    )?;
    let events = tx.execute(
        "DELETE FROM events WHERE at_ms < ?1",
        rusqlite::params![cutoff_ms],
    )?;
    tx.commit()?;
    Ok((count(events)?, count(blobs)?))
}

fn delete_oldest_batch(conn: &mut Connection, batch: usize) -> Result<(u64, u64)> {
    let limit = i64::try_from(batch)
        .map_err(|_| TrailError::Validation("retention batch out of range".into()))?;
    let oldest = "SELECT id FROM events ORDER BY at_ms ASC, id ASC LIMIT ?1";
    let tx = conn.transaction()?;
    tx.execute(
        &format!("DELETE FROM session_fts WHERE event_id IN ({oldest})"),
        rusqlite::params![limit],
    )?;
    let blobs = tx.execute(
        &format!("DELETE FROM session_blobs WHERE event_id IN ({oldest})"),
        rusqlite::params![limit],
    )?;
    let events = tx.execute(
        &format!("DELETE FROM events WHERE id IN ({oldest})"),
        rusqlite::params![limit],
    )?;
    tx.commit()?;
    Ok((count(events)?, count(blobs)?))
}

fn count(changed: usize) -> Result<u64> {
    u64::try_from(changed).map_err(|_| TrailError::Validation("deleted row count overflow".into()))
}

fn prune_by_age(conn: &mut Connection, now_ms: i64, days_max: u32) -> Result<(u64, u64)> {
    let span = i64::from(days_max).saturating_mul(DAY_MS);
    let cutoff_ms = now_ms.saturating_sub(span);
    delete_older_than(conn, cutoff_ms)
}

fn prune_to_cap(
    conn: &mut Connection,
    cap: u64,
    events_deleted: &mut u64,
    blobs_deleted: &mut u64,
    passes: &mut u32,
) -> Result<()> {
    let mut batch = INITIAL_BATCH;
    loop {
        if measure(conn)?.live_bytes <= cap {
            return Ok(());
        }
        let (events, blobs) = delete_oldest_batch(conn, batch)?;
        if events == 0 {
            return Ok(());
        }
        *events_deleted += events;
        *blobs_deleted += blobs;
        *passes = passes.saturating_add(1);
        batch = (batch.saturating_mul(2)).min(MAX_BATCH);
    }
}

fn legacy_tables(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name IN ('session_events', 'spans', 'session_files', 'cursors') \
         ORDER BY name",
    )?;
    let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut names = Vec::new();
    for row in mapped {
        names.push(row?);
    }
    Ok(names)
}

fn reject_legacy_over_cap(conn: &Connection, cap: u64) -> Result<()> {
    if measure(conn)?.live_bytes <= cap {
        return Ok(());
    }
    let legacy = legacy_tables(conn)?;
    if legacy.is_empty() {
        return Ok(());
    }
    Err(TrailError::Validation(format!(
        "archive exceeds retention_bytes_max ({cap}) and contains legacy v1 tables ({}); \
         rotate the archive or raise retention_bytes_max before pruning",
        legacy.join(", ")
    )))
}

fn vacuum_and_check(conn: &Connection, db: &Path, cap: u64) -> Result<u64> {
    let stats = measure(conn)?;
    if stats.live_bytes <= cap && stats.freelist_count > 0 {
        conn.execute_batch("VACUUM")?;
    }
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    let footprint = footprint_bytes(db)?;
    if footprint > cap {
        return Err(TrailError::RetentionCap { footprint, cap });
    }
    Ok(footprint)
}

/// Prune `archive` to the `[trail]` retention bounds and report what was
/// removed. Fails closed with [`TrailError::RetentionCap`] when the byte
/// cap cannot be reached even after pruning, vacuuming, and checkpointing.
pub fn enforce(
    archive: &TrailArchive,
    db: &Path,
    now_ms: i64,
    retention: Retention,
) -> Result<PruneReport> {
    let before_bytes = footprint_bytes(db)?;
    let mut events_deleted = 0_u64;
    let mut blobs_deleted = 0_u64;
    let mut passes = 0_u32;
    {
        let mut conn = archive.lock_conn()?;
        reject_legacy_over_cap(&conn, retention.bytes_max)?;
        if let Some(days_max) = retention.days_max {
            let (events, blobs) = prune_by_age(&mut conn, now_ms, days_max)?;
            if events > 0 {
                passes = passes.saturating_add(1);
            }
            events_deleted += events;
            blobs_deleted += blobs;
        }
        prune_to_cap(
            &mut conn,
            retention.bytes_max,
            &mut events_deleted,
            &mut blobs_deleted,
            &mut passes,
        )?;
        let _ = vacuum_and_check(&conn, db, retention.bytes_max)?;
    }
    let after_bytes = footprint_bytes(db)?;
    Ok(PruneReport {
        events_deleted,
        blobs_deleted,
        passes,
        before_bytes,
        after_bytes,
    })
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
