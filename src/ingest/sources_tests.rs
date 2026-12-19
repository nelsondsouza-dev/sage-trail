use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::{
    index_commons, index_ledger, index_workers, parse_commons_db, parse_ledger_db, parse_worker_dir,
};
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::ingest::write_test_file as write_file;
use crate::scrub::Scrubber;
use crate::types::{EventSource, HarnessKind, Outcome};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("sage-trail-sources-{tag}-{nanos}"));
    fs::create_dir_all(&dir).expect("tempdir");
    dir
}

fn archive_added(result: Result<usize>) -> Option<usize> {
    match result {
        Ok(count) => Some(count),
        Err(error) => panic!("unexpected archive error: {error}"),
    }
}

#[test]
fn worker_cost_and_tokens_parse_and_null_cost_stays_none() {
    let dir = temp_dir("workers");
    write_file(
        &dir.join("run-1").join("result.json"),
        "{\"id\":\"run-1\",\"mode\":\"claude-code\",\"model\":\"claude-x\",\"repo\":\"sage\",\"base_sha\":\"aaa\",\"head_sha\":\"bbb\",\"exit_code\":0,\"wall_s\":2.5,\"tokens\":{\"input\":10,\"output\":5,\"cached\":2},\"est_cost_usd\":0.25,\"started_at\":\"2026-11-26T02:23:56Z\",\"traceparent\":\"00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01\",\"agent_id\":\"agent-a\",\"thread\":\"thread-1\"}\n",
    );
    write_file(
        &dir.join("run-2").join("result.json"),
        "{\"id\":\"run-2\",\"mode\":\"codex\",\"exit_code\":2,\"est_cost_usd\":null,\"at\":\"2026-11-26T03:00:00Z\"}\n",
    );
    fs::create_dir_all(dir.join("no-result")).expect("no result dir");

    let scrubber = Scrubber::default();
    let events = parse_worker_dir(&dir, &scrubber).expect("parse workers");
    assert_eq!(events.len(), 2);

    let first = events.iter().find(|e| e.id == "run:run-1").expect("run-1");
    assert_eq!(first.source, EventSource::WorkerRun);
    assert_eq!(first.outcome, Outcome::Succeeded);
    assert_eq!(first.cost_nano_usd, Some(250_000_000));
    assert_eq!(
        first.trace_id.as_deref(),
        Some("4bf92f3577b34da6a3ce929d0e0e4736")
    );
    assert_eq!(first.agent_id.as_deref(), Some("agent-a"));
    assert_eq!(first.thread.as_deref(), Some("thread-1"));
    assert_eq!(
        first.attrs.get("gen_ai.request.model").map(String::as_str),
        Some("claude-x")
    );
    assert_eq!(
        first.attrs.get("vcs.ref.head.revision").map(String::as_str),
        Some("bbb")
    );
    let tokens = first.tokens.as_ref().expect("tokens");
    assert_eq!(tokens.input, 10);
    assert_eq!(tokens.output, 5);
    assert_eq!(tokens.cached, Some(2));

    let second = events.iter().find(|e| e.id == "run:run-2").expect("run-2");
    assert_eq!(second.cost_nano_usd, None);
    assert_eq!(second.outcome, Outcome::Failed);

    let archive = TrailArchive::open_in_memory().expect("archive");
    if let Some(added) = archive_added(index_workers(&archive, &dir, &scrubber)) {
        assert_eq!(added, 2);
        assert_eq!(
            archive_added(index_workers(&archive, &dir, &scrubber)),
            Some(0)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn worker_walk_skips_symlinked_dirs_and_result_files() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir("worker-symlink");
    let outside = temp_dir("worker-symlink-outside");
    write_file(
        &outside.join("run-9").join("result.json"),
        "{\"id\":\"run-9\",\"exit_code\":0}\n",
    );
    symlink(outside.join("run-9"), dir.join("run-9")).expect("symlink dir");
    fs::create_dir_all(dir.join("run-1")).expect("mkdir run-1");
    symlink(
        outside.join("run-9/result.json"),
        dir.join("run-1/result.json"),
    )
    .expect("symlink result");

    let events = parse_worker_dir(&dir, &Scrubber::default()).expect("parse workers");
    assert!(events.is_empty(), "events={events:?}");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn missing_worker_dir_is_zero() {
    let scrubber = Scrubber::default();
    let missing = Path::new("/nonexistent/sage-trail-workers");
    assert!(parse_worker_dir(missing, &scrubber)
        .expect("missing")
        .is_empty());
    let archive = TrailArchive::open_in_memory().expect("archive");
    assert_eq!(
        archive_added(index_workers(&archive, missing, &scrubber)),
        Some(0)
    );
}

#[test]
fn ledger_spine_schema_preserves_null_cost() {
    let dir = temp_dir("ledger-spine");
    let db = dir.join("usage.sqlite");
    {
        let conn = Connection::open(&db).expect("db");
        conn.execute_batch(
            "CREATE TABLE usage_calls (id TEXT PRIMARY KEY, trace_id TEXT, agent_id TEXT, model TEXT, provider TEXT, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cost_usd REAL, created_at TEXT);
             INSERT INTO usage_calls VALUES ('a','trace-a','agent-a','model-a','anthropic',10,20,3,NULL,'2026-11-26T02:23:56Z');
             INSERT INTO usage_calls VALUES ('b','trace-b','agent-b','model-b','openai',1,2,NULL,0.5,'2026-11-26T02:24:56Z');",
        )
        .expect("schema");
    }
    let scrubber = Scrubber::default();
    let events = parse_ledger_db(&db, &scrubber).expect("ledger");
    assert_eq!(events.len(), 2);
    let a = events.iter().find(|e| e.id == "ledger:a").expect("a");
    assert_eq!(a.cost_nano_usd, None);
    assert_eq!(a.source, EventSource::LedgerRow);
    assert_eq!(a.at_ms, 1_795_659_836_000);
    let b = events.iter().find(|e| e.id == "ledger:b").expect("b");
    assert_eq!(b.cost_nano_usd, Some(500_000_000));

    let archive = TrailArchive::open_in_memory().expect("archive");
    if let Some(added) = archive_added(index_ledger(&archive, &db)) {
        assert_eq!(added, 2);
        assert_eq!(archive_added(index_ledger(&archive, &db)), Some(0));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ledger_sage_schema_uses_nano_and_at_ms() {
    let dir = temp_dir("ledger-sage");
    let db = dir.join("usage.sqlite");
    {
        let conn = Connection::open(&db).expect("db");
        conn.execute_batch(
            "CREATE TABLE usage_calls (id INTEGER PRIMARY KEY, trace_id TEXT, agent_id TEXT, model TEXT, provider TEXT, input_tokens INTEGER, output_tokens INTEGER, cost_nano_usd INTEGER, at_ms INTEGER);
             INSERT INTO usage_calls VALUES (7,'trace-7','agent-7','model-7','openrouter',100,200,1234,1700000000000);
             INSERT INTO usage_calls VALUES (8,'trace-8','agent-8','model-8','openrouter',1,2,NULL,1700000001000);",
        )
        .expect("schema");
    }
    let scrubber = Scrubber::default();
    let events = parse_ledger_db(&db, &scrubber).expect("ledger");
    let seven = events.iter().find(|e| e.id == "ledger:7").expect("7");
    assert_eq!(seven.cost_nano_usd, Some(1234));
    assert_eq!(seven.at_ms, 1_700_000_000_000);
    let eight = events.iter().find(|e| e.id == "ledger:8").expect("8");
    assert_eq!(eight.cost_nano_usd, None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn commons_wakes_preserve_thread_and_agent_without_body() {
    let dir = temp_dir("commons");
    let db = dir.join("commons.db");
    {
        let conn = Connection::open(&db).expect("db");
        conn.execute_batch(
            "CREATE TABLE wakes (mention TEXT PRIMARY KEY, target TEXT, thread TEXT, state TEXT, born_at TEXT, body TEXT);
             INSERT INTO wakes VALUES ('wake-1','agent-a','thread-9','replied','2026-11-26T02:23:56Z','SECRET BODY TEXT');",
        )
        .expect("schema");
    }
    let scrubber = Scrubber::default();
    let events = parse_commons_db(&db, &scrubber).expect("commons");
    assert_eq!(events.len(), 1);
    let wake = &events[0];
    assert_eq!(wake.id, "wake:wake-1");
    assert_eq!(wake.source, EventSource::Wake);
    assert_eq!(wake.harness, HarnessKind::Commons);
    assert_eq!(wake.thread.as_deref(), Some("thread-9"));
    assert_eq!(wake.agent_id.as_deref(), Some("agent-a"));
    assert_eq!(wake.outcome, Outcome::Succeeded);
    let debug = format!("{wake:?}");
    assert!(!debug.contains("SECRET BODY TEXT"));

    let archive = TrailArchive::open_in_memory().expect("archive");
    if let Some(added) = archive_added(index_commons(&archive, &db)) {
        assert_eq!(added, 1);
        assert_eq!(archive_added(index_commons(&archive, &db)), Some(0));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_sqlite_paths_are_graceful() {
    let archive = TrailArchive::open_in_memory().expect("archive");
    let missing = Path::new("/nonexistent/sage-trail-usage.sqlite");
    assert_eq!(archive_added(index_ledger(&archive, missing)), Some(0));
    assert_eq!(archive_added(index_commons(&archive, missing)), Some(0));
}

#[test]
fn existing_sqlite_without_table_errors() {
    let dir = temp_dir("ledger-empty");
    let db = dir.join("usage.sqlite");
    {
        let conn = Connection::open(&db).expect("db");
        conn.execute_batch("CREATE TABLE unrelated (id TEXT);")
            .expect("schema");
    }
    let scrubber = Scrubber::default();
    assert!(parse_ledger_db(&db, &scrubber).is_err());
    let _ = fs::remove_dir_all(&dir);
}
