use std::collections::BTreeMap;

use super::*;
use crate::error::{Result, TrailError};
use crate::types::{Event, EventFilter, EventRef, EventSource, HarnessKind, Outcome, TokenUsage};

fn sample_event(id: &str, at_ms: i64) -> Event {
    Event {
        id: id.to_string(),
        source: EventSource::Span,
        at_ms,
        end_ms: Some(at_ms + 10),
        name: "test-span".to_string(),
        trace_id: Some("trace-1".to_string()),
        parent_id: None,
        session_id: Some("sess-1".to_string()),
        run_id: Some("run-1".to_string()),
        tree: Some("tree-1".to_string()),
        thread: Some("thread-1".to_string()),
        agent_id: Some("agent-1".to_string()),
        harness: HarnessKind::Opencode,
        outcome: Outcome::Succeeded,
        cost_nano_usd: None,
        tokens: Some(TokenUsage {
            input: 10,
            output: 20,
            cached: Some(5),
        }),
        attrs: BTreeMap::from([("k".to_string(), "v".to_string())]),
        ref_locator: EventRef {
            store: "test-store".to_string(),
            locator: "test-locator".to_string(),
        },
    }
}

fn event_ids(events: &[Event]) -> Vec<&str> {
    events.iter().map(|event| event.id.as_str()).collect()
}

#[test]
fn archive_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<TrailArchive>();
}

#[test]
fn insert_event_is_idempotent_and_preserves_null_cost() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    let event = sample_event("e1", 1000);
    assert!(archive.insert_event(&event)?);
    assert!(!archive.insert_event(&event)?);

    let counts = archive.table_counts()?;
    assert_eq!(counts.events, 1);
    assert_eq!(counts.session_blobs, 0);
    assert_eq!(counts.ingest_cursors, 0);

    // NULL in SQL, never a stored zero.
    {
        let conn = archive.lock_conn()?;
        let is_null: i64 = conn.query_row(
            "SELECT cost_nano_usd IS NULL FROM events WHERE id = 'e1'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(is_null, 1);
    }

    let fetched = archive.query_events(&EventFilter::default())?;
    assert_eq!(fetched.len(), 1);
    assert_eq!(&fetched[0], &event);
    assert_eq!(fetched[0].cost_nano_usd, None);

    let mut priced = sample_event("e2", 2000);
    priced.cost_nano_usd = Some(999);
    priced.tokens = None;
    assert!(archive.insert_event(&priced)?);
    match archive.get_event("e2")? {
        Some(found) => {
            assert_eq!(found, priced);
            assert_eq!(found.cost_nano_usd, Some(999));
        }
        None => panic!("expected e2 to be stored"),
    }
    assert!(archive.file_size_bytes()? > 0);
    Ok(())
}

#[test]
fn file_backed_open_sets_wal_pragmas_and_0600() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("nested").join("trail.sqlite");
    let archive = TrailArchive::open(&db_path)?;
    {
        let conn = archive.lock_conn()?;
        let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        assert_eq!(journal_mode.to_lowercase(), "wal");
        let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        assert_eq!(foreign_keys, 1);
        let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        assert_eq!(busy_timeout, 5000);
        let index_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'index' AND tbl_name = 'events' AND name LIKE 'idx_events_%'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(index_count, 9);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&db_path)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(archive.file_size_bytes()? > 0);
    assert!(archive.insert_event(&sample_event("e1", 100))?);
    drop(archive);

    // Reopening an existing archive is idempotent.
    let reopened = TrailArchive::open(&db_path)?;
    assert_eq!(reopened.table_counts()?.events, 1);
    Ok(())
}

#[test]
fn session_blob_gzip_round_trip_and_fts_search() -> Result<()> {
    use crate::archive::SessionBlob;
    let archive = TrailArchive::open_in_memory()?;
    assert!(archive.insert_event(&sample_event("e1", 1000))?);
    archive.insert_session_blob(&SessionBlob {
        event_id: "e1",
        harness: "opencode",
        session_id: "sess-1",
        file_path: "session.jsonl",
        byte_offset: 0,
        redacted_payload: "hello unique-zebra-token world",
        fts_text: "hello unique-zebra-token world",
    })?;

    // Replaying the same blob is ignored, including its FTS row.
    archive.insert_session_blob(&SessionBlob {
        event_id: "e1",
        harness: "opencode",
        session_id: "sess-1",
        file_path: "session.jsonl",
        byte_offset: 0,
        redacted_payload: "replacement payload",
        fts_text: "replacement payload",
    })?;
    assert_eq!(archive.table_counts()?.session_blobs, 1);

    match archive.read_session_blob("e1")? {
        Some(payload) => assert_eq!(payload, "hello unique-zebra-token world"),
        None => panic!("expected stored session blob"),
    }
    assert!(archive.read_session_blob("missing")?.is_none());

    let hits = archive.search_sessions("unique-zebra-token", 10)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].event_id, "e1");
    assert!(hits[0].snippet.contains("zebra"));
    assert_eq!(hits[0].event.id, "e1");

    let hits = archive.search_sessions("zebra", 10)?;
    assert_eq!(hits.len(), 1);

    // The second (ignored) payload must not be searchable.
    assert_eq!(archive.search_sessions("replacement", 10)?.len(), 0);

    // FTS5-hostile input fails cleanly (empty result), never a parse error.
    assert!(archive.search_sessions("\"unterminated", 10)?.is_empty());
    assert!(archive.search_sessions("*** nobody ***", 10)?.is_empty());

    assert!(matches!(
        archive.search_sessions("   ", 10),
        Err(TrailError::Validation(_))
    ));
    Ok(())
}

#[test]
fn query_filters_and_events_matching_any_id() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;

    let e1 = sample_event("e1", 1000);
    let mut e2 = sample_event("e2", 2000);
    e2.name = "other-span".to_string();
    e2.outcome = Outcome::Failed;
    e2.agent_id = Some("agent-2".to_string());
    e2.trace_id = Some("trace-2".to_string());
    e2.session_id = Some("sess-2".to_string());
    e2.run_id = Some("run-2".to_string());
    e2.tree = Some("tree-2".to_string());
    e2.thread = Some("thread-2".to_string());
    e2.cost_nano_usd = Some(42);
    e2.attrs = BTreeMap::from([("k".to_string(), "v2".to_string())]);

    let e3 = sample_event("e3", 500);

    assert!(archive.insert_event(&e1)?);
    assert!(archive.insert_event(&e2)?);
    assert!(archive.insert_event(&e3)?);

    // Default ordering: at_ms DESC, id ASC.
    let all = archive.query_events(&EventFilter::default())?;
    assert_eq!(event_ids(&all), ["e2", "e1", "e3"]);
    assert_eq!(
        event_ids(&archive.list_events(&EventFilter::default())?),
        ["e2", "e1", "e3"]
    );

    let by_source = archive.query_events(&EventFilter {
        source: Some(EventSource::Span),
        ..EventFilter::default()
    })?;
    assert_eq!(by_source.len(), 3);
    let by_wrong_source = archive.query_events(&EventFilter {
        source: Some(EventSource::Wake),
        ..EventFilter::default()
    })?;
    assert!(by_wrong_source.is_empty());

    let since = archive.query_events(&EventFilter {
        since_ms: Some(1500),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&since), ["e2"]);

    let until = archive.query_events(&EventFilter {
        until_ms: Some(1000),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&until), ["e1", "e3"]);

    let failed = archive.query_events(&EventFilter {
        outcome: Some(Outcome::Failed),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&failed), ["e2"]);

    let by_agent = archive.query_events(&EventFilter {
        agent_id: Some("agent-1".to_string()),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&by_agent), ["e1", "e3"]);

    let by_name = archive.query_events(&EventFilter {
        name_contains: Some("other".to_string()),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&by_name), ["e2"]);

    // LIKE wildcards in the needle are literal.
    let wildcard = archive.query_events(&EventFilter {
        name_contains: Some("%".to_string()),
        ..EventFilter::default()
    })?;
    assert!(wildcard.is_empty());

    let limited = archive.query_events(&EventFilter {
        limit: Some(1),
        ..EventFilter::default()
    })?;
    assert_eq!(event_ids(&limited), ["e2"]);

    // Matching any identifier column, oldest first.
    assert_eq!(
        event_ids(&archive.events_matching_any_id("trace-1")?),
        ["e3", "e1"]
    );
    assert_eq!(
        event_ids(&archive.events_matching_any_id("sess-2")?),
        ["e2"]
    );
    assert_eq!(event_ids(&archive.events_matching_any_id("run-2")?), ["e2"]);
    assert_eq!(
        event_ids(&archive.events_matching_any_id("tree-1")?),
        ["e3", "e1"]
    );
    assert_eq!(
        event_ids(&archive.events_matching_any_id("thread-2")?),
        ["e2"]
    );
    assert_eq!(event_ids(&archive.events_matching_any_id("e2")?), ["e2"]);
    assert!(archive.events_matching_any_id("no-such-id")?.is_empty());
    assert!(matches!(
        archive.events_matching_any_id(""),
        Err(TrailError::Validation(_))
    ));

    // Attribute helper.
    assert_eq!(
        event_ids(&archive.query_events_by_attr("k", "v2", None)?),
        ["e2"]
    );
    assert_eq!(
        event_ids(&archive.query_events_by_attr("k", "v", None)?),
        ["e1", "e3"]
    );
    assert!(archive
        .query_events_by_attr("absent", "x", None)?
        .is_empty());
    Ok(())
}

#[test]
fn cursor_get_and_set_upserts() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    assert!(archive.cursor_get("src")?.is_none());
    archive.cursor_set("src", "cursor-1", 100)?;
    match archive.cursor_get("src")? {
        Some(value) => assert_eq!(value, "cursor-1"),
        None => panic!("expected cursor to be stored"),
    }
    archive.cursor_set("src", "cursor-2", 200)?;
    match archive.cursor_get("src")? {
        Some(value) => assert_eq!(value, "cursor-2"),
        None => panic!("expected cursor to be stored"),
    }
    assert_eq!(archive.table_counts()?.ingest_cursors, 1);
    Ok(())
}

#[test]
fn backup_to_verifies_counts_and_prunes_oldest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("trail.sqlite");
    let archive = TrailArchive::open(&db_path)?;
    assert!(archive.insert_event(&sample_event("e1", 1000))?);
    assert!(archive.insert_event(&sample_event("e2", 2000))?);
    archive.insert_session_blob(&crate::archive::SessionBlob {
        event_id: "e2",
        harness: "opencode",
        session_id: "sess-1",
        file_path: "session.jsonl",
        byte_offset: 0,
        redacted_payload: "backup-payload",
        fts_text: "backup-payload",
    })?;
    archive.cursor_set("src", "cursor-1", 123)?;

    let dest = dir.path().join("backups");
    std::fs::create_dir_all(&dest)?;
    // Write out of timestamp order to prove pruning keys on the filename.
    for ts in [1002_i64, 1000, 1001] {
        std::fs::write(dest.join(format!("trail-{ts}.sqlite")), b"old-backup")?;
    }

    assert!(matches!(
        archive.backup_to(&dest, 0, 5000),
        Err(TrailError::Validation(_))
    ));

    let report = archive.backup_to(&dest, 2, 5000)?;
    assert_eq!(report.verified_counts, archive.table_counts()?);
    assert_eq!(report.verified_counts.events, 2);
    assert_eq!(report.verified_counts.session_blobs, 1);
    assert_eq!(report.verified_counts.ingest_cursors, 1);
    assert_eq!(report.pruned_count, 2);
    assert!(report.backup_path.exists());
    assert_eq!(
        report.backup_path.file_name(),
        Some(std::ffi::OsStr::new("trail-5000.sqlite"))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&report.backup_path)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let mut remaining: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&dest)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("trail-") && name.ends_with(".sqlite") {
            remaining.push(name);
        }
    }
    remaining.sort();
    assert_eq!(
        remaining,
        vec![
            "trail-1002.sqlite".to_string(),
            "trail-5000.sqlite".to_string()
        ]
    );

    // The verified backup reopened as an archive carries the same data.
    let reopened = TrailArchive::open(&report.backup_path)?;
    assert_eq!(reopened.table_counts()?, report.verified_counts);
    assert_eq!(reopened.query_events(&EventFilter::default())?.len(), 2);
    match reopened.read_session_blob("e2")? {
        Some(payload) => assert_eq!(payload, "backup-payload"),
        None => panic!("expected session blob in backup"),
    }
    match reopened.cursor_get("src")? {
        Some(value) => assert_eq!(value, "cursor-1"),
        None => panic!("expected cursor in backup"),
    }

    // In-memory archives refuse to back up.
    let memory = TrailArchive::open_in_memory()?;
    assert!(matches!(
        memory.backup_to(&dest, 1, 6000),
        Err(TrailError::Validation(_))
    ));
    Ok(())
}

#[test]
fn query_events_by_attr_scans_past_5000_events_with_quoted_key() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    for idx in 0..5_050_i64 {
        let mut event = sample_event(&format!("e-{idx:04}"), idx);
        event.attrs = if idx < 5 {
            BTreeMap::from([("k.quoted\"x".to_owned(), "v".to_owned())])
        } else {
            BTreeMap::from([("other".to_owned(), "v".to_owned())])
        };
        archive.insert_event(&event)?;
    }
    let hits = archive.query_events_by_attr("k.quoted\"x", "v", Some(10))?;
    assert_eq!(
        event_ids(&hits),
        ["e-0004", "e-0003", "e-0002", "e-0001", "e-0000"]
    );
    Ok(())
}

#[test]
fn run_like_search_requires_all_tokens() -> Result<()> {
    use crate::archive::SessionBlob;
    let archive = TrailArchive::open_in_memory()?;
    for (id, at_ms, text) in [
        ("e1", 1000, "alpha only"),
        ("e2", 2000, "beta only"),
        ("e3", 3000, "alpha and beta"),
    ] {
        archive.insert_event(&sample_event(id, at_ms))?;
        archive.insert_session_blob(&SessionBlob {
            event_id: id,
            harness: "opencode",
            session_id: "sess-1",
            file_path: "session.jsonl",
            byte_offset: at_ms,
            redacted_payload: text,
            fts_text: text,
        })?;
    }
    let conn = archive.lock_conn()?;
    let hits = super::query::run_like_search(&conn, "alpha beta", 10)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].event_id, "e3");
    Ok(())
}

#[test]
fn concurrent_backup_to_allocates_unique_names_and_prunes_base_before_suffix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let archive = std::sync::Arc::new(TrailArchive::open(&dir.path().join("trail.sqlite"))?);
    archive.insert_event(&sample_event("e1", 1000))?;
    let dest = dir.path().join("backups");
    let reports: Vec<_> = std::thread::scope(|scope| {
        (0..4)
            .map(|_| {
                let archive = std::sync::Arc::clone(&archive);
                let dest = dest.clone();
                scope.spawn(move || archive.backup_to(&dest, 2, 5000))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().expect("backup thread"))
            .collect()
    });
    let mut allocated = std::collections::BTreeSet::new();
    for report in &reports {
        let report = report
            .as_ref()
            .unwrap_or_else(|error| panic!("unexpected backup error: {error:?}"));
        assert!(
            allocated.insert(report.backup_path.clone()),
            "duplicate backup path allocated: {:?}",
            report.backup_path
        );
    }
    let mut concurrent_left: Vec<String> = std::fs::read_dir(&dest)?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    concurrent_left.sort();
    assert_eq!(
        concurrent_left,
        vec![
            "trail-5000-2.sqlite".to_owned(),
            "trail-5000-3.sqlite".to_owned(),
        ]
    );

    let ordered = dir.path().join("ordered");
    std::fs::create_dir_all(&ordered)?;
    std::fs::write(ordered.join("trail-5000.sqlite"), b"base")?;
    std::fs::write(ordered.join("trail-5000-1.sqlite"), b"suffix-1")?;
    let report = archive.backup_to(&ordered, 2, 5000)?;
    assert_eq!(report.pruned_count, 1);
    assert!(!ordered.join("trail-5000.sqlite").exists());
    assert!(ordered.join("trail-5000-1.sqlite").exists());
    assert!(ordered.join("trail-5000-2.sqlite").exists());
    Ok(())
}

#[test]
fn backup_allocation_is_monotonic_per_timestamp_and_rejects_overflow() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let archive = TrailArchive::open(&dir.path().join("trail.sqlite"))?;
    archive.insert_event(&sample_event("e1", 1000))?;

    let dest = dir.path().join("backups");
    std::fs::create_dir_all(&dest)?;
    std::fs::write(dest.join("unrelated.txt"), b"ignore")?;
    std::fs::write(dest.join("trail-4000.sqlite"), b"older")?;
    std::fs::write(dest.join("trail-5000-2.sqlite"), b"s2")?;
    std::fs::write(dest.join("trail-5000-1.sqlite"), b"s1")?;

    let other_stamp = archive.backup_to(&dest, 10, 6000)?;
    assert_eq!(
        other_stamp.backup_path.file_name().and_then(|n| n.to_str()),
        Some("trail-6000.sqlite")
    );
    let same_stamp = archive.backup_to(&dest, 10, 5000)?;
    assert_eq!(
        same_stamp.backup_path.file_name().and_then(|n| n.to_str()),
        Some("trail-5000-3.sqlite")
    );

    let overflow_dir = dir.path().join("overflow");
    std::fs::create_dir_all(&overflow_dir)?;
    std::fs::write(
        overflow_dir.join(format!("trail-5000-{}.sqlite", usize::MAX)),
        b"max",
    )?;
    let err = archive
        .backup_to(&overflow_dir, 2, 5000)
        .expect_err("usize::MAX suffix must fail");
    assert!(matches!(err, crate::error::TrailError::Validation(_)));
    Ok(())
}
