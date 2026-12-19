use std::collections::BTreeMap;
use std::io::Write;

use rusqlite::Connection;

use crate::archive::{SessionBlob, TrailArchive};
use crate::error::{Result, TrailError};
use crate::ingest::sessions::index_sessions;
use crate::ingest::sources::{index_commons, index_ledger};
use crate::query::compute_stats;
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome, TokenUsage};

fn mk_event(id: &str, src: EventSource, at: i64, end: Option<i64>, cost: Option<i64>) -> Event {
    Event {
        id: id.to_owned(),
        source: src,
        at_ms: at,
        end_ms: end,
        name: format!("op-{id}"),
        trace_id: None,
        parent_id: None,
        session_id: None,
        run_id: None,
        tree: None,
        thread: None,
        agent_id: None,
        harness: HarnessKind::Gateway,
        outcome: Outcome::Succeeded,
        cost_nano_usd: cost,
        tokens: None,
        attrs: BTreeMap::new(),
        ref_locator: EventRef {
            store: "perf_test".to_owned(),
            locator: id.to_owned(),
        },
    }
}

fn mk_blob<'a>(event_id: &'a str, offset: i64, payload: &'a str, fts: &'a str) -> SessionBlob<'a> {
    SessionBlob {
        event_id,
        harness: "claude-code",
        session_id: "s1",
        file_path: "f.jsonl",
        byte_offset: offset,
        redacted_payload: payload,
        fts_text: fts,
    }
}

#[test]
fn insert_events_with_cursor_handles_empty_duplicates_rollback_and_overflow() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    assert_eq!(archive.insert_events_with_cursor(&[], None)?, 0);
    let e1 = mk_event("ev-1", EventSource::Span, 1000, Some(1050), Some(100));
    let e2 = mk_event("ev-2", EventSource::Span, 2000, None, None);
    assert_eq!(
        archive.insert_events_with_cursor(std::slice::from_ref(&e1), None)?,
        1
    );
    assert_eq!(
        archive.insert_events_with_cursor(&[e1, e2], Some(("src:cur", "10", 500)))?,
        1
    );
    assert_eq!(archive.cursor_get("src:cur")?.as_deref(), Some("10"));

    let e3 = mk_event("ev-3", EventSource::Span, 3000, None, None);
    for (id, input, output, cached) in [
        ("bad-in", u64::MAX, 1, None),
        ("bad-out", 1, u64::MAX, None),
        ("bad-cached", 1, 2, Some(u64::MAX)),
    ] {
        let mut bad = mk_event(id, EventSource::Span, 3001, None, None);
        bad.tokens = Some(TokenUsage {
            input,
            output,
            cached,
        });
        assert!(matches!(
            archive.insert_events_with_cursor(&[e3.clone(), bad], Some(("src:cur", "20", 600))),
            Err(TrailError::Validation(_))
        ));
        assert!(archive.get_event("ev-3")?.is_none());
        assert_eq!(archive.cursor_get("src:cur")?.as_deref(), Some("10"));
    }
    Ok(())
}

#[test]
fn insert_session_batch_handles_empty_duplicates_cursor_none_and_rollback() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    assert_eq!(archive.insert_session_batch(&[], None)?, 0);

    let e1 = mk_event("sb-1", EventSource::SessionEvent, 1000, None, None);
    let e2 = mk_event("sb-2", EventSource::SessionEvent, 2000, None, None);
    let b1 = mk_blob("sb-1", 0, "{\"msg\":\"alpha\"}", "alpha");
    let b2 = mk_blob("sb-2", 10, "{\"msg\":\"beta\"}", "beta");
    assert_eq!(archive.insert_session_batch(&[(&b1, &e1)], None)?, 1);
    assert_eq!(
        archive.insert_session_batch(&[(&b1, &e1), (&b2, &e2)], Some(("sess:f", "20", 700)))?,
        1
    );
    assert_eq!(archive.cursor_get("sess:f")?.as_deref(), Some("20"));

    let e3 = mk_event("sb-3", EventSource::SessionEvent, 3000, None, None);
    let b3 = mk_blob("sb-3", 20, "{\"msg\":\"gamma_rollback\"}", "gamma_rollback");
    let b_bad = mk_blob("   ", 30, "{}", "");
    assert!(matches!(
        archive.insert_session_batch(&[(&b3, &e3), (&b_bad, &e3)], Some(("sess:f", "99", 800))),
        Err(TrailError::Validation(_))
    ));
    assert!(archive.get_event("sb-3")?.is_none());
    assert!(archive.read_session_blob("sb-3")?.is_none());
    assert!(archive.search_sessions("gamma_rollback", 10)?.is_empty());
    assert_eq!(archive.cursor_get("sess:f")?.as_deref(), Some("20"));
    Ok(())
}

#[test]
fn jsonl_batch_flush_boundary_scrubs_secrets_across_blobs_and_fts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let claude_root = dir.path().join("claude");
    std::fs::create_dir_all(&claude_root)?;
    let literal_secret = "tok-perf-trail-secret-999111";
    let pattern_secret = "sk-ant-api03-abcdefghijklmnop";

    let mut file = std::fs::File::create(claude_root.join("batch-session.jsonl"))?;
    for idx in 0..260 {
        let extra = if idx == 0 || idx == 259 {
            format!(" {literal_secret} {pattern_secret}")
        } else {
            String::new()
        };
        writeln!(
            file,
            "{{\"type\":\"user\",\"sessionId\":\"sess-batch\",\"timestamp\":\"2024-01-15T10:30:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"marker_line_{idx}{extra}\"}}}}"
        )?;
    }
    file.flush()?;

    let archive = TrailArchive::open_in_memory()?;
    let scrubber = Scrubber::from_tokens(vec![literal_secret.to_owned()]);
    let report = index_sessions(&archive, Some(&claude_root), None, None, &scrubber, 1_000)?;
    assert_eq!(report.events_added, 260);
    assert_eq!(archive.table_counts()?.session_blobs, 260);
    assert!(archive.search_sessions(literal_secret, 10)?.is_empty());
    assert!(archive.search_sessions("abcdefghijklmnop", 10)?.is_empty());

    for marker in ["marker_line_0", "marker_line_259"] {
        let hits = archive.search_sessions(marker, 10)?;
        assert_eq!(hits.len(), 1);
        let payload = archive.read_session_blob(&hits[0].event_id)?.expect("blob");
        assert!(!payload.contains(literal_secret));
        assert!(!payload.contains(pattern_secret));
        assert!(payload.contains("[REDACTED:"));
    }
    Ok(())
}

#[test]
fn sqlite_sources_handle_missing_table_incremental_rowid_watermark_and_reset() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let missing_commons = dir.path().join("missing-commons.db");
    let missing_ledger = dir.path().join("missing-ledger.db");
    for path in [&missing_commons, &missing_ledger] {
        Connection::open(path)?.execute("CREATE TABLE other (x INTEGER)", [])?;
    }
    let archive = TrailArchive::open_in_memory()?;
    assert!(matches!(
        index_commons(&archive, &missing_commons),
        Err(TrailError::SourceUnreachable(_))
    ));
    assert!(matches!(
        index_ledger(&archive, &missing_ledger),
        Err(TrailError::SourceUnreachable(_))
    ));
    assert_eq!(archive.table_counts()?.ingest_cursors, 0);

    let commons_db = dir.path().join("commons.db");
    let ledger_db = dir.path().join("usage.sqlite");
    Connection::open(&commons_db)?.execute_batch(
        "CREATE TABLE wakes (mention TEXT, target TEXT, thread TEXT, state TEXT, born_at INTEGER);
         INSERT INTO wakes VALUES ('w1', 'a1', 't1', 'done', 1000), ('w2', 'a2', 't1', 'done', 2000);",
    )?;
    Connection::open(&ledger_db)?.execute_batch(
        "CREATE TABLE usage_calls (id TEXT, agent_id TEXT, model TEXT, input_tokens INTEGER, output_tokens INTEGER, cost_nano_usd INTEGER, at_ms INTEGER);
         INSERT INTO usage_calls VALUES ('u1', 'a1', 'm1', 10, 5, 100, 1000), ('u2', 'a2', 'm1', 20, 10, 200, 2000);",
    )?;

    assert_eq!(index_commons(&archive, &commons_db)?, 2);
    assert_eq!(index_ledger(&archive, &ledger_db)?, 2);
    assert_eq!(index_commons(&archive, &commons_db)?, 0);
    assert_eq!(index_ledger(&archive, &ledger_db)?, 0);

    Connection::open(&commons_db)?.execute(
        "INSERT INTO wakes VALUES ('w3', 'a3', 't2', 'done', 3000)",
        [],
    )?;
    Connection::open(&ledger_db)?.execute(
        "INSERT INTO usage_calls VALUES ('u3', 'a3', 'm2', 30, 15, 300, 3000)",
        [],
    )?;
    assert_eq!(index_commons(&archive, &commons_db)?, 1);
    assert_eq!(index_ledger(&archive, &ledger_db)?, 1);

    Connection::open(&commons_db)?.execute_batch(
        "DELETE FROM wakes; VACUUM; INSERT INTO wakes VALUES ('w4', 'a4', 't3', 'done', 4000);",
    )?;
    Connection::open(&ledger_db)?.execute_batch(
        "DELETE FROM usage_calls; VACUUM; INSERT INTO usage_calls VALUES ('u4', 'a4', 'm3', 40, 20, 400, 4000);",
    )?;
    assert_eq!(index_commons(&archive, &commons_db)?, 1);
    assert_eq!(index_ledger(&archive, &ledger_db)?, 1);

    let without_rowid_db = dir.path().join("without-rowid.db");
    Connection::open(&without_rowid_db)?.execute_batch(
        "CREATE TABLE wakes (mention TEXT PRIMARY KEY, target TEXT, thread TEXT, state TEXT, born_at INTEGER) WITHOUT ROWID;
         INSERT INTO wakes VALUES ('w5', 'a5', 't4', 'done', 5000);",
    )?;
    assert_eq!(index_commons(&archive, &without_rowid_db)?, 1);
    Ok(())
}

#[test]
fn stats_sample_streaming_covers_all_dimensions_empty_null_and_error_branches() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    let mut empty_samples = Vec::new();
    archive.for_each_stats_sample("name", None, |k, d, c| empty_samples.push((k, d, c)))?;
    assert!(empty_samples.is_empty());
    assert!(matches!(
        archive.for_each_stats_sample("bogus", None, |_, _, _| {}),
        Err(TrailError::Validation(_))
    ));

    let mut step_ev = mk_event("st-1", EventSource::GateStep, 1000, Some(1250), Some(500));
    step_ev.agent_id = Some("ag-col".to_owned());
    let mut attr_agent_ev = mk_event("sp-1", EventSource::Span, 2000, None, None);
    attr_agent_ev
        .attrs
        .insert("agent_id".to_owned(), "ag-attr".to_owned());
    attr_agent_ev
        .attrs
        .insert("gen_ai.model".to_owned(), "model-2".to_owned());
    let mut fallback_ev = mk_event("sp-2", EventSource::Span, 3000, Some(3100), Some(200));
    fallback_ev
        .attrs
        .insert("agent".to_owned(), "ag-fallback".to_owned());
    fallback_ev
        .attrs
        .insert("model".to_owned(), "   ".to_owned());
    let bare_ev = mk_event("sp-3", EventSource::Span, 4000, None, None);

    archive.insert_events_with_cursor(&[step_ev, attr_agent_ev, fallback_ev, bare_ev], None)?;

    let by_harness = compute_stats(&archive, "harness", None)?;
    assert_eq!(
        (by_harness[0].key.as_str(), by_harness[0].count),
        ("gateway", 4)
    );
    let by_source = compute_stats(&archive, "source", Some(2000))?;
    assert_eq!((by_source[0].key.as_str(), by_source[0].count), ("span", 3));

    let by_agent: BTreeMap<String, usize> = compute_stats(&archive, "agent", None)?
        .into_iter()
        .map(|b| (b.key, b.count))
        .collect();
    assert_eq!(by_agent.get("ag-col"), Some(&1));
    assert_eq!(by_agent.get("ag-attr"), Some(&1));
    assert_eq!(by_agent.get("ag-fallback"), Some(&1));
    assert_eq!(by_agent.get("<none>"), Some(&1));

    let by_model: BTreeMap<String, usize> = compute_stats(&archive, "model", None)?
        .into_iter()
        .map(|b| (b.key, b.count))
        .collect();
    assert_eq!(by_model.get("model-2"), Some(&1));
    assert_eq!(by_model.get("<none>"), Some(&3));

    let step_since = compute_stats(&archive, "step", Some(1000))?;
    assert_eq!(step_since[0].latency_ms_p50, Some(250));
    assert!(compute_stats(&archive, "step", Some(5000))?.is_empty());
    Ok(())
}
