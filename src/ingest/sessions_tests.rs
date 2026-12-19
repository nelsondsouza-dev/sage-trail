use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::jsonl::{
    collect_jsonl_files, fallback_session_id, index_jsonl_file, parse_session_line,
    resolve_cursor_offset, usd_to_nano, LineContext, ParsedLine,
};
use super::SessionIndexReport;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::scrub::Scrubber;
use crate::types::HarnessKind;

const NOW_MS: i64 = 1_705_314_600_000;

fn parse_line(
    harness: HarnessKind,
    json: &str,
    byte_offset: i64,
    scrubber: &Scrubber,
) -> Option<ParsedLine> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut hint = None;
    let mut cwd_hint = None;
    let context = LineContext {
        harness,
        raw_line: json,
        path: Path::new("session.jsonl"),
        byte_offset,
        now_ms: NOW_MS,
    };
    parse_session_line(&value, &context, &mut hint, &mut cwd_hint, scrubber)
}

#[test]
fn parses_claude_user_line() {
    let scrubber = Scrubber::default();
    let parsed = parse_line(
        HarnessKind::ClaudeCode,
        r#"{"type":"user","sessionId":"sess-1","timestamp":"2024-01-15T10:30:00Z","message":{"role":"user","content":"hello world"}}"#,
        0,
        &scrubber,
    );
    let parsed = match parsed {
        Some(p) => p,
        None => panic!("expected parsed line"),
    };
    assert_eq!(parsed.event.id, "session:claude-code:sess-1:0");
    assert_eq!(parsed.session_id, "sess-1");
    assert_eq!(parsed.event.at_ms, NOW_MS);
    assert_eq!(parsed.event.cost_nano_usd, None);
    assert!(
        parsed.fts_text.contains("hello world"),
        "fts={}",
        parsed.fts_text
    );
    assert_eq!(parsed.byte_offset, 0);
    assert!(parsed.file_path.contains("session.jsonl"));
}

#[test]
fn parses_cost_state_with_cost() {
    let scrubber = Scrubber::default();
    let parsed = parse_line(
        HarnessKind::ClaudeCode,
        r#"{"type":"cost-state","sessionId":"sess-2","timestamp":"2024-01-15T10:30:00Z","totalCostUSD":0.5}"#,
        42,
        &scrubber,
    );
    let parsed = match parsed {
        Some(p) => p,
        None => panic!("expected cost-state line"),
    };
    assert_eq!(parsed.event.cost_nano_usd, Some(500_000_000));
    assert_eq!(parsed.event.id, "session:claude-code:sess-2:42");
    assert_eq!(parsed.byte_offset, 42);
}

#[test]
fn parses_cost_state_without_cost_as_unknown() {
    let scrubber = Scrubber::default();
    let parsed = parse_line(
        HarnessKind::ClaudeCode,
        r#"{"type":"cost-state","sessionId":"sess-3","timestamp":"2024-01-15T10:30:00Z"}"#,
        0,
        &scrubber,
    );
    let parsed = match parsed {
        Some(p) => p,
        None => panic!("expected cost-state line"),
    };
    assert_eq!(parsed.event.cost_nano_usd, None);
}

#[test]
fn codex_line_keeps_session_and_cwd() {
    let scrubber = Scrubber::from_tokens(vec!["s3cr3t-token".to_owned()]);
    let parsed = parse_line(
        HarnessKind::Codex,
        r#"{"timestamp":"2024-01-15T10:30:00Z","type":"session_meta","payload":{"id":"codex-1","cwd":"/work/project"}}"#,
        0,
        &scrubber,
    );
    let parsed = match parsed {
        Some(parsed) => parsed,
        None => panic!("expected codex session_meta line"),
    };
    assert_eq!(parsed.session_id, "codex-1");
    assert_eq!(parsed.event.tree.as_deref(), Some("/work/project"));
    assert!(parsed.event.id.starts_with("session:codex:codex-1:"));
}

#[test]
fn usd_conversion() {
    assert_eq!(usd_to_nano(0.0), Some(0));
    assert_eq!(usd_to_nano(1.25), Some(1_250_000_000));
    assert_eq!(usd_to_nano(f64::INFINITY), None);
}

#[test]
fn fallback_session_id_uses_stem() {
    assert_eq!(
        fallback_session_id(Path::new("/x/y/my-log.jsonl")),
        "file-my-log"
    );
}

#[test]
fn collects_only_jsonl_within_depth() -> Result<()> {
    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let root = dir.path().to_path_buf();
    write_file(&root.join("a.jsonl"), "{}\n")?;
    write_file(&root.join("b.txt"), "{}\n")?;
    std::fs::create_dir_all(root.join("sub/deep")).map_err(crate::error::TrailError::Io)?;
    write_file(&root.join("sub/deep/c.jsonl"), "{}\n")?;
    let mut files = Vec::new();
    collect_jsonl_files(&root, 0, &mut files);
    files.sort();
    assert_eq!(files.len(), 2, "files={files:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn collect_jsonl_files_skips_symlinked_files_and_directories() -> Result<()> {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let outside = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let root = dir.path();
    write_file(&root.join("real.jsonl"), "{}\n")?;
    write_file(&outside.path().join("outside.jsonl"), "{}\n")?;
    symlink(
        outside.path().join("outside.jsonl"),
        root.join("linked.jsonl"),
    )
    .expect("symlink file");
    symlink(outside.path(), root.join("linked-dir")).expect("symlink dir");

    let mut files = Vec::new();
    collect_jsonl_files(root, 0, &mut files);
    assert_eq!(files, vec![root.join("real.jsonl")], "files={files:?}");
    Ok(())
}

#[test]
fn shrunk_offset_resets_to_zero_and_flags() {
    assert_eq!(resolve_cursor_offset(100, 50), (0, true));
    assert_eq!(resolve_cursor_offset(100, 100), (100, false));
    assert_eq!(resolve_cursor_offset(100, 250), (100, false));
    assert_eq!(resolve_cursor_offset(0, 0), (0, false));
    assert_eq!(resolve_cursor_offset(-5, 10), (0, false));
}

#[test]
fn shrunk_file_is_reported_when_cursor_roundtrips() -> Result<()> {
    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let path: PathBuf = dir.path().join("session.jsonl");
    write_file(&path, &"{\"type\":\"user\",\"sessionId\":\"s1\",\"timestamp\":\"2024-01-15T10:30:00Z\",\"message\":{\"content\":\"first\"}}\n".repeat(4))?;
    let archive = TrailArchive::open_in_memory()?;
    let key = format!("file:{}", path.display());
    let roundtrip = archive.cursor_set(&key, "100000", NOW_MS).is_ok();
    let mut report = SessionIndexReport::default();
    let _ = index_jsonl_file(
        HarnessKind::ClaudeCode,
        &path,
        &archive,
        &Scrubber::default(),
        NOW_MS,
        &mut report,
    );
    if roundtrip {
        assert!(
            report.shrunk_files.contains(&path.display().to_string()),
            "expected shrink report, got {:?}",
            report.shrunk_files
        );
    }
    Ok(())
}

#[test]
fn preserves_byte_offsets_when_seeking() -> Result<()> {
    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let path = dir.path().join("offsets.jsonl");
    let line1 = "{\"type\":\"user\",\"sessionId\":\"s\",\"timestamp\":\"2024-01-15T10:30:00Z\"}\n";
    let line2 =
        "{\"type\":\"assistant\",\"sessionId\":\"s\",\"timestamp\":\"2024-01-15T10:31:00Z\"}\n";
    write_file(&path, &format!("{line1}{line2}"))?;
    let mut file = File::open(&path).map_err(crate::error::TrailError::Io)?;
    file.seek(SeekFrom::Start(line1.len() as u64))
        .map_err(crate::error::TrailError::Io)?;
    let mut buf = String::new();
    use std::io::Read;
    file.read_to_string(&mut buf)
        .map_err(crate::error::TrailError::Io)?;
    assert_eq!(buf, line2);
    Ok(())
}

#[test]
fn invalid_utf8_byte_does_not_truncate_subsequent_lines() -> Result<()> {
    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let path = dir.path().join("bad-utf8.jsonl");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(
        br#"{"type":"user","sessionId":"s1","timestamp":"2024-01-15T10:30:00Z","message":{"content":"first"}}"#,
    );
    bytes.push(b'\n');
    bytes.extend_from_slice(b"{\"type\":\"user\",\"bad\":\xff}\n");
    bytes.extend_from_slice(
        br#"{"type":"assistant","sessionId":"s1","timestamp":"2024-01-15T10:31:00Z","message":{"content":"after-bad"}}"#,
    );
    bytes.push(b'\n');
    std::fs::write(&path, &bytes).map_err(crate::error::TrailError::Io)?;

    let archive = TrailArchive::open_in_memory()?;
    let mut report = SessionIndexReport::default();
    index_jsonl_file(
        HarnessKind::ClaudeCode,
        &path,
        &archive,
        &Scrubber::default(),
        NOW_MS,
        &mut report,
    )?;
    assert_eq!(report.events_added, 2);
    assert_eq!(archive.table_counts()?.events, 2);
    Ok(())
}

#[test]
fn partial_eof_line_without_newline_is_picked_up_on_next_run() -> Result<()> {
    let dir = tempfile::tempdir().map_err(crate::error::TrailError::Io)?;
    let path = dir.path().join("growing.jsonl");
    let line1 =
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-resume\",\"cwd\":\"/work/app\"}}\n";
    let partial_prefix = "{\"type\":\"user\",\"message\":{\"content\":\"part";
    let partial_suffix = "ial-done\"}}\n";
    write_file(&path, &format!("{line1}{partial_prefix}"))?;

    let archive = TrailArchive::open_in_memory()?;
    let mut report1 = SessionIndexReport::default();
    index_jsonl_file(
        HarnessKind::Codex,
        &path,
        &archive,
        &Scrubber::default(),
        NOW_MS,
        &mut report1,
    )?;
    assert_eq!(report1.events_added, 1);

    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(crate::error::TrailError::Io)?;
    file.write_all(partial_suffix.as_bytes())
        .map_err(crate::error::TrailError::Io)?;
    drop(file);

    let mut report2 = SessionIndexReport::default();
    index_jsonl_file(
        HarnessKind::Codex,
        &path,
        &archive,
        &Scrubber::default(),
        NOW_MS,
        &mut report2,
    )?;
    assert_eq!(report2.events_added, 1);
    let events = archive.query_events(&crate::types::EventFilter::default())?;
    assert_eq!(events.len(), 2);
    assert!(events
        .iter()
        .all(|e| e.session_id.as_deref() == Some("codex-resume")));
    Ok(())
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(crate::error::TrailError::Io)?;
    }
    let mut file = File::create(path).map_err(crate::error::TrailError::Io)?;
    file.write_all(contents.as_bytes())
        .map_err(crate::error::TrailError::Io)?;
    Ok(())
}
