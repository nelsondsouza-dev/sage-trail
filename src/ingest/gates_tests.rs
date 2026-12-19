use std::fs;
use std::path::{Path, PathBuf};

use super::{index_gates, parse_gate_dir, parse_gate_log};
use crate::archive::TrailArchive;
use crate::ingest::write_test_file as write_file;
use crate::types::Outcome;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("sage-trail-gates-{tag}-{nanos}"));
    fs::create_dir_all(&dir).expect("tempdir");
    dir
}

#[test]
fn parses_paired_start_end_with_tree_and_wall() {
    let dir = temp_dir("paired");
    let log = dir.join("gate.log");
    write_file(
            &log,
            "2026-11-26T02:23:56Z START clippy tree=abc1234\n2026-11-26T02:23:57Z END passed 1.25s clippy tree=abc1234\n",
        );
    let events = parse_gate_log(&log).expect("parse");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].id, "gate:abc1234:clippy:0");
    assert_eq!(events[0].name, "clippy");
    assert_eq!(events[0].outcome, Outcome::Succeeded);
    assert_eq!(events[0].tree.as_deref(), Some("abc1234"));
    assert_eq!(events[0].duration_ms(), Some(1250));
    assert_eq!(
        events[0].attrs.get("tree").map(String::as_str),
        Some("abc1234")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wall_delta_derives_end_when_timestamp_missing() {
    let dir = temp_dir("wall");
    let log = dir.join("plain.log");
    write_file(&log, "START unit\nEND failed 1.5s unit\n");
    let events = parse_gate_log(&log).expect("parse");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, Outcome::Failed);
    assert_eq!(events[0].duration_ms(), Some(1500));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn incomplete_start_at_eof_becomes_unknown() {
    let dir = temp_dir("incomplete");
    let log = dir.join("open.log");
    write_file(&log, "START fmt\nSTART clippy\nEND passed 0.25s clippy\n");
    let events = parse_gate_log(&log).expect("parse");
    assert_eq!(events.len(), 2);
    let fmt = events.iter().find(|e| e.name == "fmt").expect("fmt");
    assert_eq!(fmt.outcome, Outcome::Unknown);
    assert_eq!(fmt.end_ms, None);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn filename_tree_and_index_jsonl_resolve() {
    let dir = temp_dir("index");
    let tree = "0123456789abcdef";
    let log = dir.join(format!("gate-{tree}.log"));
    write_file(&log, "START clippy\nEND passed 0.5s clippy\n");
    write_file(
            &dir.join("index.jsonl"),
            "{\"repo\":\"sage\",\"branch\":\"main\",\"head\":\"cafebabe\",\"tree\":\"1122334455667788\",\"mode\":\"fast\",\"start\":\"2026-11-26T02:00:00Z\",\"end\":\"2026-11-26T02:01:00Z\",\"wall_s\":60.0,\"exit_code\":0,\"verdict\":\"passed\",\"log\":\"gate-0123456789abcdef.log\"}\n",
        );
    let events = parse_gate_dir(&dir).expect("parse dir");
    assert_eq!(events.len(), 1);
    assert!(events[0].id.contains("0123456789abcdef"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deterministic_ids_repeat_parse() {
    let dir = temp_dir("det");
    let log = dir.join("run.log");
    write_file(
        &log,
        "START clippy\nEND passed 0.1s clippy\nSTART clippy\nEND failed 0.2s clippy\n",
    );
    let first = parse_gate_log(&log).expect("first");
    let second = parse_gate_log(&log).expect("second");
    let first_ids: Vec<&str> = first.iter().map(|e| e.id.as_str()).collect();
    let second_ids: Vec<&str> = second.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(first_ids, second_ids);
    assert_eq!(first_ids.len(), 2);
    assert_ne!(first_ids[0], first_ids[1]);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn symlinked_logs_and_index_are_skipped_not_followed() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir("symlink");
    let outside = temp_dir("symlink-outside");
    let secret = outside.join("secret.log");
    write_file(&secret, "START leaked\nEND passed 0.1s leaked\n");
    symlink(&secret, dir.join("linked.log")).expect("symlink log");
    symlink(outside.join("missing.log"), dir.join("index.jsonl")).expect("symlink index");
    write_file(&dir.join("real.log"), "START real\nEND passed 0.2s real\n");

    let events = parse_gate_dir(&dir).expect("parse dir");
    assert_eq!(events.len(), 1, "events={events:?}");
    assert_eq!(events[0].name, "real");
    assert!(!events.iter().any(|event| event.name == "leaked"));

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn missing_dir_is_zero_events_and_adapter_tolerates_stub() {
    let missing = Path::new("/nonexistent/sage-trail-gates");
    assert!(parse_gate_dir(missing).expect("missing").is_empty());
    let archive = TrailArchive::open_in_memory().expect("archive");
    let added = index_gates(&archive, missing);
    assert!(added.is_ok());
    assert_eq!(added.expect("ok"), 0);
}
