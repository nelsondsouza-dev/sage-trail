use std::collections::BTreeMap;
use std::path::Path;

use super::{enforce, footprint_bytes, Retention};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

const NOW_MS: i64 = 1_705_314_600_000;

fn sample_event(id: &str, at_ms: i64) -> Event {
    Event {
        id: id.to_owned(),
        source: EventSource::SessionEvent,
        at_ms,
        end_ms: None,
        name: "session:user".to_owned(),
        trace_id: None,
        parent_id: None,
        session_id: Some("sess-1".to_owned()),
        run_id: None,
        tree: None,
        thread: None,
        agent_id: None,
        harness: HarnessKind::Opencode,
        outcome: Outcome::Succeeded,
        cost_nano_usd: None,
        tokens: None,
        attrs: BTreeMap::new(),
        ref_locator: EventRef {
            store: "session_file".to_owned(),
            locator: id.to_owned(),
        },
    }
}

fn incompressible_payload(seed_idx: i64, len: usize) -> String {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64 ^ (seed_idx as u64).wrapping_add(1);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let byte = b'!' + (state % 90) as u8;
        out.push(byte as char);
    }
    out
}

fn seed_with_fts(
    archive: &TrailArchive,
    id: &str,
    at_ms: i64,
    payload: &str,
    fts_text: &str,
) -> Result<()> {
    use crate::archive::SessionBlob;
    archive.insert_event(&sample_event(id, at_ms))?;
    archive.insert_session_blob(&SessionBlob {
        event_id: id,
        harness: "opencode",
        session_id: "sess-1",
        file_path: "session.jsonl",
        byte_offset: 0,
        redacted_payload: payload,
        fts_text,
    })
}

fn seed(archive: &TrailArchive, id: &str, at_ms: i64, payload: &str) -> Result<()> {
    seed_with_fts(archive, id, at_ms, payload, payload)
}

fn live_bytes(archive: &TrailArchive) -> Result<u64> {
    let conn = archive.lock_conn()?;
    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let freelist: i64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let live = u64::try_from(page_count - freelist)
        .map_err(|_| TrailError::Validation("negative live pages".into()))?;
    let size = u64::try_from(page_size)
        .map_err(|_| TrailError::Validation("negative page size".into()))?;
    Ok(live * size)
}

fn file_archive(dir: &Path) -> Result<TrailArchive> {
    TrailArchive::open(&dir.join("trail.sqlite"))
}

#[test]
fn small_bytes_cap_prunes_oldest_events_and_blobs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db)?;
    for index in 0..16_i64 {
        let payload = incompressible_payload(index, 24 * 1024);
        seed_with_fts(
            &archive,
            &format!("e{index}"),
            NOW_MS - 10_000 + index,
            &payload,
            &format!("token-{index}"),
        )?;
    }
    archive.cursor_set("src", "cursor-1", NOW_MS)?;

    let cap = live_bytes(&archive)? / 2;
    let before_bytes = footprint_bytes(&db)?;
    let report = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: cap,
            days_max: None,
        },
    )?;

    assert!(report.events_deleted >= 1, "report={report:?}");
    assert!(report.blobs_deleted >= 1, "report={report:?}");
    assert!(report.passes >= 1);
    assert_eq!(report.before_bytes, before_bytes);
    assert!(report.after_bytes <= cap, "report={report:?}, cap={cap}");
    assert!(report.after_bytes < report.before_bytes);
    assert!(archive.get_event("e0")?.is_none(), "oldest must be pruned");
    assert!(archive.get_event("e15")?.is_some(), "newest must survive");
    assert_eq!(archive.cursor_get("src")?, Some("cursor-1".to_owned()));
    assert_eq!(archive.table_counts()?.ingest_cursors, 1);
    Ok(())
}

#[test]
fn days_max_drops_old_events_without_touching_cursors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = file_archive(dir.path())?;
    seed(&archive, "old", NOW_MS - 10 * 86_400_000, "old-payload")?;
    seed(&archive, "fresh", NOW_MS - 1_000, "fresh-payload")?;
    archive.cursor_set("file:/sessions/a.jsonl", "4096", NOW_MS)?;

    let report = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: u64::MAX,
            days_max: Some(7),
        },
    )?;

    assert_eq!(report.events_deleted, 1);
    assert_eq!(report.blobs_deleted, 1);
    assert!(archive.get_event("old")?.is_none());
    assert!(archive.get_event("fresh")?.is_some());
    assert_eq!(
        archive.cursor_get("file:/sessions/a.jsonl")?,
        Some("4096".to_owned())
    );
    Ok(())
}

#[test]
fn unachievable_cap_fails_closed_with_retention_cap() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = file_archive(dir.path())?;
    seed(&archive, "e0", NOW_MS - 2, "payload-0")?;
    seed(&archive, "e1", NOW_MS - 1, "payload-1")?;

    let outcome = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: 1,
            days_max: None,
        },
    );

    match outcome {
        Err(TrailError::RetentionCap { footprint, cap }) => {
            assert_eq!(cap, 1);
            assert!(footprint > cap, "footprint={footprint}");
        }
        other => panic!("expected RetentionCap, got {other:?}"),
    }
    assert_eq!(archive.table_counts()?.events, 0);
    Ok(())
}

fn freelist_count(archive: &TrailArchive) -> Result<i64> {
    let conn = archive.lock_conn()?;
    Ok(super::measure(&conn)?.freelist_count)
}

#[test]
fn unachievable_cap_skips_futile_vacuum() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db)?;
    for index in 0..4_i64 {
        let payload = incompressible_payload(index, 24 * 1024);
        seed_with_fts(
            &archive,
            &format!("e{index}"),
            NOW_MS - 10 + index,
            &payload,
            "t",
        )?;
    }
    let err = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: 1,
            days_max: None,
        },
    )
    .expect_err("cap of 1 byte must fail closed");
    assert!(
        matches!(err, TrailError::RetentionCap { footprint, cap: 1 } if footprint > 1),
        "unexpected error: {err:?}"
    );
    assert_eq!(archive.table_counts()?.events, 0);
    assert!(
        freelist_count(&archive)? > 0,
        "futile VACUUM must be skipped"
    );
    Ok(())
}

#[test]
fn exact_live_bytes_cap_runs_vacuum_to_reclaim_freelist() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db)?;
    for index in 0..4_i64 {
        let payload = incompressible_payload(index, 24 * 1024);
        seed_with_fts(
            &archive,
            &format!("e{index}"),
            NOW_MS - 10 + index,
            &payload,
            "t",
        )?;
    }
    let mut conn = archive.lock_conn()?;
    super::delete_oldest_batch(&mut conn, 3)?;
    let stats = super::measure(&conn)?;
    assert!(stats.freelist_count > 0);
    assert!(footprint_bytes(&db)? > stats.live_bytes);
    let after = super::vacuum_and_check(&conn, &db, stats.live_bytes)?;
    assert!(
        after <= stats.live_bytes,
        "after={after}, live={}",
        stats.live_bytes
    );
    assert_eq!(super::measure(&conn)?.freelist_count, 0);
    Ok(())
}

#[test]
fn legacy_v1_tables_refuse_pruning_over_cap_and_allow_under_cap() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db)?;
    seed(&archive, "e0", NOW_MS - 2, "payload-0")?;
    seed(&archive, "e1", NOW_MS - 1, "payload-1")?;
    let payload = incompressible_payload(7, 128 * 1024);
    let conn = archive.lock_conn()?;
    conn.execute_batch(
        "CREATE TABLE spans (id TEXT PRIMARY KEY); \
         CREATE TABLE session_events (id TEXT PRIMARY KEY, body TEXT);",
    )?;
    conn.execute("INSERT INTO session_events VALUES ('s1', ?1)", [&payload])?;
    drop(conn);
    let err = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: 16 * 1024,
            days_max: None,
        },
    )
    .expect_err("legacy v1 archive over cap must refuse pruning");
    let message = err.to_string();
    assert!(
        message.contains("legacy v1 tables (session_events, spans)") && message.contains("16384"),
        "unexpected message: {message}"
    );
    assert_eq!(archive.table_counts()?.events, 2);

    let exact = live_bytes(&archive)?;
    let schema_before = super::pragma_i64(&*archive.lock_conn()?, "schema_version")?;
    let report = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: exact,
            days_max: None,
        },
    )?;
    assert_eq!(report.events_deleted, 0);
    assert_eq!(archive.table_counts()?.events, 2);
    assert_eq!(
        super::pragma_i64(&*archive.lock_conn()?, "schema_version")?,
        schema_before,
        "zero-freelist archive must skip VACUUM"
    );
    Ok(())
}

#[test]
fn legacy_v1_tables_refuse_before_age_pruning_and_preserve_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db)?;
    seed(&archive, "old", NOW_MS - 10 * 86_400_000, "old-payload")?;
    seed(&archive, "fresh", NOW_MS - 1_000, "fresh-payload")?;
    let payload = incompressible_payload(11, 1024 * 1024);
    let conn = archive.lock_conn()?;
    conn.execute_batch("CREATE TABLE session_events (id TEXT PRIMARY KEY, body TEXT);")?;
    conn.execute("INSERT INTO session_events VALUES ('s1', ?1)", [&payload])?;
    drop(conn);
    drop(archive);

    let archive = TrailArchive::open(&db)?;
    let err = enforce(
        &archive,
        &db,
        NOW_MS,
        Retention {
            bytes_max: 512 * 1024,
            days_max: Some(7),
        },
    )
    .expect_err("legacy v1 archive over cap must refuse before age pruning");
    assert!(
        matches!(err, TrailError::Validation(ref m) if m.contains("legacy v1 tables (session_events)")),
        "unexpected error: {err:?}"
    );
    drop(archive);

    let reopened = TrailArchive::open(&db)?;
    assert!(reopened.get_event("old")?.is_some(), "old event lost");
    assert!(reopened.get_event("fresh")?.is_some(), "fresh event lost");
    assert_eq!(reopened.table_counts()?.session_blobs, 2, "blobs lost");
    Ok(())
}
