use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::get;
use axum::Router;
use rusqlite::{params, Connection};

use sage_trail::archive::TrailArchive;
use sage_trail::error::{Result, TrailError};
use sage_trail::ingest::{run_index, IndexSources};
use sage_trail::query::{collect_doctor_report, run_doctor};
use sage_trail::scrub::Scrubber;
use sage_trail::types::{Event, EventFilter, EventSource, HarnessKind, Outcome};

const NOW_MS: i64 = 1_705_314_600_000;
const LITERAL_SECRET: &str = "planted-literal-secret-9f8e7d6c";
const SK_SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
const GATE_TREE: &str = "0123456789abcdef0123456789abcdef";

async fn mock_traces(State(body): State<Arc<String>>) -> String {
    (*body).clone()
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)?;
    Ok(())
}

#[cfg(unix)]
fn make_read_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_read_only(_path: &Path) -> Result<()> {
    Ok(())
}

fn get_required(archive: &TrailArchive, id: &str) -> Result<Event> {
    Ok(archive
        .get_event(id)?
        .unwrap_or_else(|| panic!("expected event {id}")))
}

fn has_redacted_marker(text: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = b"[REDACTED:";
    let mut start = 0_usize;
    while start + needle.len() + 9 <= bytes.len() {
        if &bytes[start..start + needle.len()] == needle {
            let marker_start = start + needle.len();
            let digits = &bytes[marker_start..marker_start + 8];
            if digits.iter().all(u8::is_ascii_hexdigit) && bytes[marker_start + 8] == b']' {
                return true;
            }
        }
        start += 1;
    }
    false
}

fn assert_no_secrets(text: &str, context: &str) {
    assert!(
        !text.contains(LITERAL_SECRET),
        "{context} leaked the literal secret: {text}"
    );
    assert!(
        !text.contains(SK_SECRET),
        "{context} leaked the sk- secret: {text}"
    );
}

fn assert_redacted(text: &str, context: &str) {
    assert!(
        has_redacted_marker(text),
        "{context} missing [REDACTED:<8hex>] marker: {text}"
    );
}

fn file_len(path: &Path) -> Result<i64> {
    i64::try_from(std::fs::metadata(path)?.len())
        .map_err(|_| TrailError::Validation("file length out of range".to_owned()))
}

fn cursor_as_i64(archive: &TrailArchive, key: &str) -> Result<i64> {
    let raw = archive
        .cursor_get(key)?
        .unwrap_or_else(|| panic!("expected cursor {key}"));
    raw.parse::<i64>()
        .map_err(|_| TrailError::Validation(format!("cursor {key} is not an integer: {raw}")))
}

#[tokio::test]
async fn multi_source_ingest_scrubs_is_idempotent_and_doctor_gates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    // Literal secret loaded from tokens_dir; the sk-... string is caught by
    // the scrubber's built-in credential patterns.
    let tokens_dir = root.join("tokens");
    write_file(
        &tokens_dir.join("main.token"),
        &format!("{LITERAL_SECRET}\n"),
    )?;
    let scrubber = Scrubber::from_tokens_dir(&tokens_dir)?;
    assert!(scrubber.contains_secret(LITERAL_SECRET));
    assert!(scrubber.contains_secret(SK_SECRET));
    assert_no_secrets(&scrubber.scrub_str(LITERAL_SECRET), "scrubbed literal");
    assert_redacted(&scrubber.scrub_str(SK_SECRET), "scrubbed sk-");

    // ---- VictoriaTraces mock body (JSON lines) ----
    let span1 = serde_json::json!({
        "trace_id": "trace-e2e-1",
        "span_id": "span-e2e-1",
        "parent_id": "parent-e2e-1",
        "name": "e2e-span",
        "_time": "2024-01-15T10:30:00Z",
        "duration_ns": 2_500_000,
        "status_code": "ok",
        "resource_attr:service.name": "sage-gateway",
        "span_attr:http.route": format!("/v1/{LITERAL_SECRET}/run/{SK_SECRET}"),
        "span_attr:session_id": "sess-e2e-1",
        "span_attr:prompt": format!("prompt {LITERAL_SECRET} {SK_SECRET}"),
        "span_attr:message": format!("message {LITERAL_SECRET}"),
        "span_attr:authorization": format!("Bearer {SK_SECRET}"),
        "custom_disallowed": format!("custom {LITERAL_SECRET}")
    });
    let span2 = serde_json::json!({
        "trace_id": "trace-e2e-1",
        "span_id": "span-e2e-2",
        "name": "costly-ingest-span",
        "_time": "2024-01-15T10:30:01Z",
        "duration_ns": 5_000_000,
        "status_code": "error",
        "resource_attr:service.name": "claude-code",
        "span_attr:http.route": "/v1/clean",
        "span_attr:gen_ai.request.model": format!("model-{LITERAL_SECRET}")
    });
    let spans_body = format!("{span1}\n{span2}\n");

    // ---- Ship-gate logs + index.jsonl ----
    let gate_dir = root.join("gates");
    write_file(
        &gate_dir.join("index.jsonl"),
        &format!(
            "{{\"tree\":\"{GATE_TREE}\",\"start\":\"2024-01-15T10:30:00Z\",\
             \"end\":\"2024-01-15T10:30:03Z\",\"wall_s\":3.0,\"verdict\":\"passed\",\
             \"log\":\"ship.log\"}}\n"
        ),
    )?;
    write_file(
        &gate_dir.join("ship.log"),
        "2024-01-15T10:30:00Z START clippy\n\
         2024-01-15T10:30:02Z END passed 2.0s clippy\n\
         START fmt\nEND passed 0.5s fmt\n",
    )?;

    // ---- Worker run ----
    let workers_dir = root.join("workers");
    let worker = serde_json::json!({
        "id": "run-e2e-1",
        "mode": "claude-code",
        "model": "claude-e2e-model",
        "repo": "sage",
        "head_sha": "bbb111222333444",
        "exit_code": 0,
        "wall_s": 2.5,
        "tokens": {"input": 120, "output": 45, "cached": 10},
        "est_cost_usd": 0.25,
        "started_at": "2024-01-15T10:30:00Z",
        "traceparent": "00-11112222333344445555666677778888-00f067aa0ba902b7-01",
        "agent_id": "agent-e2e",
        "thread": "thread-e2e-1"
    });
    write_file(
        &workers_dir.join("run-e2e-1").join("result.json"),
        &worker.to_string(),
    )?;

    // ---- Claude Code session JSONL ----
    let claude_root = root.join("claude");
    let claude_path = claude_root.join("claude-e2e-session.jsonl");
    let claude_lines = [
        serde_json::json!({
            "type": "user", "sessionId": "claude-e2e-session",
            "timestamp": "2024-01-15T10:30:00Z",
            "message": {"role": "user",
                "content": format!("hello {LITERAL_SECRET} and {SK_SECRET} unique-zebra-claude")}
        }),
        serde_json::json!({
            "type": "assistant", "sessionId": "claude-e2e-session",
            "timestamp": "2024-01-15T10:30:01Z",
            "message": {"role": "assistant",
                "content": format!("reply {LITERAL_SECRET} unique-claude-reply")},
            "usage": {"input_tokens": 321, "output_tokens": 123,
                      "cache_read_input_tokens": 45}
        }),
        serde_json::json!({
            "type": "cost-state", "sessionId": "claude-e2e-session",
            "timestamp": "2024-01-15T10:30:02Z", "totalCostUSD": 0.75
        }),
    ];
    let claude_text = claude_lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    write_file(&claude_path, &claude_text)?;

    // ---- Codex session JSONL ----
    let codex_root = root.join("codex");
    let codex_path = codex_root.join("codex-e2e-session.jsonl");
    let codex_lines = [
        serde_json::json!({
            "timestamp": "2024-01-15T10:30:00Z", "type": "session_meta",
            "payload": {"id": "codex-e2e-session", "cwd": "/work/e2e-project"}
        }),
        serde_json::json!({
            "timestamp": "2024-01-15T10:30:01Z", "type": "event_msg",
            "payload": {"type": "user_message",
                "message": format!("codex {LITERAL_SECRET} {SK_SECRET} unique-codexword")}
        }),
    ];
    let codex_text = codex_lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    write_file(&codex_path, &codex_text)?;

    // ---- opencode.db (session_v2 + session_message) ----
    let opencode_db = root.join("opencode").join("opencode.db");
    if let Some(parent) = opencode_db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    {
        let conn = Connection::open(&opencode_db)?;
        conn.execute_batch(
            "CREATE TABLE session_v2 (id TEXT, title TEXT, directory TEXT, \
             time_created INTEGER, time_updated INTEGER); \
             CREATE TABLE session_message (session_id TEXT, time_created INTEGER, data TEXT);",
        )?;
        conn.execute(
            "INSERT INTO session_v2 (rowid, id, title, directory, time_created, time_updated) \
             VALUES (1, ?1, ?2, ?3, ?4, ?5)",
            params![
                "opencode-e2e-session",
                format!("Title {LITERAL_SECRET} {SK_SECRET} unique-opencodetitle"),
                "/work/e2e-opencode",
                NOW_MS,
                NOW_MS + 1_000
            ],
        )?;
        let message_data = serde_json::json!({
            "role": "user",
            "content": format!("opencode hello {LITERAL_SECRET} {SK_SECRET} unique-opencodeword")
        })
        .to_string();
        // Rowid 101 avoids colliding with the session_v2 rowid in event ids.
        conn.execute(
            "INSERT INTO session_message (rowid, session_id, time_created, data) \
             VALUES (101, ?1, ?2, ?3)",
            params!["opencode-e2e-session", NOW_MS + 10, message_data],
        )?;
    }

    // ---- Read-only usage.sqlite: one priced row, one NULL-cost row ----
    let usage_db = root.join("usage.sqlite");
    {
        let conn = Connection::open(&usage_db)?;
        conn.execute_batch(
            "CREATE TABLE usage_calls (id INTEGER PRIMARY KEY, trace_id TEXT, \
             agent_id TEXT, model TEXT, provider TEXT, input_tokens INTEGER, \
             output_tokens INTEGER, cache_read_tokens INTEGER, cost_nano_usd INTEGER, \
             at_ms INTEGER);",
        )?;
        conn.execute(
            "INSERT INTO usage_calls VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                1_i64,
                "trace-e2e-1",
                "agent-e2e",
                "model-priced",
                SK_SECRET,
                1000_i64,
                2000_i64,
                300_i64,
                123_456_789_i64,
                NOW_MS
            ],
        )?;
        conn.execute(
            "INSERT INTO usage_calls VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                2_i64,
                "trace-e2e-2",
                "agent-e2e",
                "model-unpriced",
                "test-provider",
                10_i64,
                20_i64,
                rusqlite::types::Null,
                rusqlite::types::Null,
                NOW_MS + 1_000
            ],
        )?;
    }
    let usage_bytes_before = std::fs::read(&usage_db)?;
    make_read_only(&usage_db)?;

    // ---- Read-only commons.db wakes fixture (body must never persist) ----
    let commons_db = root.join("commons.db");
    {
        let conn = Connection::open(&commons_db)?;
        conn.execute_batch(
            "CREATE TABLE wakes (mention TEXT PRIMARY KEY, target TEXT, thread TEXT, \
             state TEXT, born_at TEXT, body TEXT);",
        )?;
        conn.execute(
            "INSERT INTO wakes VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                "wake-e2e-1",
                "agent-e2e",
                "thread-e2e-1",
                "replied",
                "2024-01-15T10:30:00Z",
                format!("wake body {LITERAL_SECRET} {SK_SECRET}")
            ],
        )?;
        conn.execute(
            "INSERT INTO wakes VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                "wake-e2e-2",
                "agent-other",
                "thread-e2e-2",
                "unknown",
                "2024-01-15T10:30:05Z",
                format!("second body {LITERAL_SECRET}")
            ],
        )?;
    }
    let commons_bytes_before = std::fs::read(&commons_db)?;
    make_read_only(&commons_db)?;

    // ---- Loopback VictoriaTraces mock on 127.0.0.1:0 ----
    let app = Router::new()
        .route("/select/logsql/query", get(mock_traces))
        .with_state(Arc::new(spans_body));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(TrailError::Io)?;
    let addr = listener.local_addr().map_err(TrailError::Io)?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let traces_url = format!("http://{addr}");

    let archive_path = root.join("trail.sqlite");
    let archive = TrailArchive::open(&archive_path)?;
    let sources = IndexSources {
        traces_url: Some(traces_url.clone()),
        gate_logs_dir: Some(gate_dir.clone()),
        workers_dir: Some(workers_dir.clone()),
        claude_sessions_root: Some(claude_root.clone()),
        codex_sessions_root: Some(codex_root.clone()),
        opencode_db_path: Some(opencode_db.clone()),
        usage_db_path: Some(usage_db.clone()),
        commons_db_path: Some(commons_db.clone()),
        spans_since: Some("24h".to_owned()),
    };

    let report = run_index(&archive, &sources, &scrubber, NOW_MS).await?;
    assert_eq!(report.spans_added, 2, "report={report:?}");
    assert_eq!(report.gate_steps_added, 2, "report={report:?}");
    assert_eq!(report.worker_runs_added, 1, "report={report:?}");
    // Claude 3 + Codex 2 + opencode (1 session + 1 message).
    assert_eq!(report.sessions_events_added, 7, "report={report:?}");
    assert_eq!(report.ledger_rows_added, 2, "report={report:?}");
    assert_eq!(report.wakes_added, 2, "report={report:?}");
    assert!(report.warnings.is_empty(), "warnings={:?}", report.warnings);
    assert!(
        report.shrunk_files.is_empty(),
        "shrunk={:?}",
        report.shrunk_files
    );

    let counts = archive.table_counts()?;
    assert_eq!(counts.events, 16, "counts={counts:?}");
    assert_eq!(counts.session_blobs, 7, "counts={counts:?}");
    assert_eq!(counts.ingest_cursors, 6, "counts={counts:?}");

    // Read-only fixtures are untouched by ingestion.
    assert_eq!(std::fs::read(&usage_db)?, usage_bytes_before);
    assert_eq!(std::fs::read(&commons_db)?, commons_bytes_before);

    // ---- Span assertions: allow-list, scrubbing, latency ----
    let span1 = get_required(&archive, "span:span-e2e-1")?;
    assert_eq!(span1.source, EventSource::Span);
    assert_eq!(span1.harness, HarnessKind::Gateway);
    assert_eq!(span1.trace_id.as_deref(), Some("trace-e2e-1"));
    assert_eq!(span1.session_id.as_deref(), Some("sess-e2e-1"));
    assert_eq!(span1.at_ms, NOW_MS);
    assert_eq!(span1.duration_ms(), Some(2));
    assert_eq!(span1.outcome, Outcome::Succeeded);
    assert_eq!(span1.cost_nano_usd, None);
    assert_eq!(span1.tokens, None);
    let route1 = span1
        .attrs
        .get("http.route")
        .map(String::as_str)
        .unwrap_or_else(|| panic!("span1 http.route missing: {:?}", span1.attrs));
    assert_redacted(route1, "span1 http.route");
    assert_no_secrets(route1, "span1 http.route");
    assert_eq!(
        span1
            .attrs
            .get("resource_attr:service.name")
            .map(String::as_str),
        Some("sage-gateway")
    );
    for disallowed in ["prompt", "message", "authorization", "custom_disallowed"] {
        assert!(
            !span1.attrs.contains_key(disallowed),
            "disallowed attr {disallowed} persisted: {:?}",
            span1.attrs
        );
    }
    let span2 = get_required(&archive, "span:span-e2e-2")?;
    assert_eq!(span2.harness, HarnessKind::ClaudeCode);
    assert_eq!(span2.outcome, Outcome::Failed);
    assert_eq!(span2.duration_ms(), Some(5));
    let model2 = span2
        .attrs
        .get("gen_ai.request.model")
        .map(String::as_str)
        .unwrap_or_else(|| panic!("span2 model missing: {:?}", span2.attrs));
    assert_redacted(model2, "span2 gen_ai.request.model");
    assert_no_secrets(model2, "span2 gen_ai.request.model");

    // ---- Gate assertions ----
    let gate_clippy = get_required(&archive, &format!("gate:{GATE_TREE}:clippy:0"))?;
    assert_eq!(gate_clippy.source, EventSource::GateStep);
    assert_eq!(gate_clippy.name, "clippy");
    assert_eq!(gate_clippy.outcome, Outcome::Succeeded);
    assert_eq!(gate_clippy.tree.as_deref(), Some(GATE_TREE));
    assert_eq!(gate_clippy.at_ms, NOW_MS);
    assert_eq!(gate_clippy.duration_ms(), Some(2_000));
    let gate_fmt = get_required(&archive, &format!("gate:{GATE_TREE}:fmt:0"))?;
    assert_eq!(gate_fmt.name, "fmt");
    assert_eq!(gate_fmt.outcome, Outcome::Succeeded);
    assert_eq!(gate_fmt.duration_ms(), Some(500));

    // ---- Worker assertions: latency, tokens, cost ----
    let worker = get_required(&archive, "run:run-e2e-1")?;
    assert_eq!(worker.source, EventSource::WorkerRun);
    assert_eq!(worker.outcome, Outcome::Succeeded);
    assert_eq!(worker.cost_nano_usd, Some(250_000_000));
    assert_eq!(worker.duration_ms(), Some(2_500));
    assert_eq!(
        worker.trace_id.as_deref(),
        Some("11112222333344445555666677778888")
    );
    assert_eq!(worker.agent_id.as_deref(), Some("agent-e2e"));
    assert_eq!(worker.thread.as_deref(), Some("thread-e2e-1"));
    assert_eq!(
        worker.attrs.get("gen_ai.request.model").map(String::as_str),
        Some("claude-e2e-model")
    );
    let worker_tokens = worker
        .tokens
        .as_ref()
        .unwrap_or_else(|| panic!("worker tokens missing"));
    assert_eq!(worker_tokens.input, 120);
    assert_eq!(worker_tokens.output, 45);
    assert_eq!(worker_tokens.cached, Some(10));

    // ---- Ledger assertions: priced vs NULL cost stays None ----
    let priced = get_required(&archive, "ledger:1")?;
    assert_eq!(priced.source, EventSource::LedgerRow);
    assert_eq!(priced.cost_nano_usd, Some(123_456_789));
    assert_eq!(priced.at_ms, NOW_MS);
    assert_eq!(priced.trace_id.as_deref(), Some("trace-e2e-1"));
    let priced_provider = priced
        .attrs
        .get("gen_ai.provider.name")
        .map(String::as_str)
        .unwrap_or_else(|| panic!("ledger provider missing: {:?}", priced.attrs));
    assert_redacted(priced_provider, "ledger provider (sk- pattern)");
    let priced_tokens = priced
        .tokens
        .as_ref()
        .unwrap_or_else(|| panic!("priced tokens missing"));
    assert_eq!((priced_tokens.input, priced_tokens.output), (1000, 2000));
    assert_eq!(priced_tokens.cached, Some(300));

    let unpriced = get_required(&archive, "ledger:2")?;
    assert_eq!(unpriced.cost_nano_usd, None);
    assert_ne!(unpriced.cost_nano_usd, Some(0));
    let unpriced_tokens = unpriced
        .tokens
        .as_ref()
        .unwrap_or_else(|| panic!("unpriced tokens missing"));
    assert_eq!((unpriced_tokens.input, unpriced_tokens.output), (10, 20));
    assert_eq!(unpriced_tokens.cached, None);

    // ---- Wake assertions (body text never persisted) ----
    let wake1 = get_required(&archive, "wake:wake-e2e-1")?;
    assert_eq!(wake1.source, EventSource::Wake);
    assert_eq!(wake1.harness, HarnessKind::Commons);
    assert_eq!(wake1.outcome, Outcome::Succeeded);
    assert_eq!(wake1.agent_id.as_deref(), Some("agent-e2e"));
    assert_eq!(wake1.thread.as_deref(), Some("thread-e2e-1"));
    assert_eq!(wake1.at_ms, NOW_MS);
    assert_eq!(
        wake1.attrs.get("commons.state").map(String::as_str),
        Some("replied")
    );
    let wake2 = get_required(&archive, "wake:wake-e2e-2")?;
    assert_eq!(wake2.outcome, Outcome::Unknown);

    // ---- Session assertions (Claude / Codex / opencode) ----
    let session_events = archive.query_events(&EventFilter {
        source: Some(EventSource::SessionEvent),
        limit: Some(5000),
        ..EventFilter::default()
    })?;
    assert_eq!(session_events.len(), 7);
    let by_session = |session_id: &str| -> Vec<&Event> {
        session_events
            .iter()
            .filter(|event| event.session_id.as_deref() == Some(session_id))
            .collect()
    };
    let claude_events = by_session("claude-e2e-session");
    assert_eq!(claude_events.len(), 3);
    assert!(claude_events
        .iter()
        .all(|event| event.harness == HarnessKind::ClaudeCode));
    let claude_assistant = claude_events
        .iter()
        .find(|event| matches!(event.tokens.as_ref(), Some(tokens) if tokens.input == 321))
        .unwrap_or_else(|| panic!("claude assistant tokens event missing"));
    let assistant_tokens = claude_assistant
        .tokens
        .as_ref()
        .unwrap_or_else(|| panic!("claude assistant tokens missing"));
    assert_eq!(assistant_tokens.output, 123);
    assert_eq!(assistant_tokens.cached, Some(45));
    assert_eq!(claude_assistant.cost_nano_usd, None);
    let claude_cost = claude_events
        .iter()
        .find(|event| event.name == "session:cost-state")
        .unwrap_or_else(|| panic!("claude cost-state event missing"));
    assert_eq!(claude_cost.cost_nano_usd, Some(750_000_000));

    let codex_events = by_session("codex-e2e-session");
    assert_eq!(codex_events.len(), 2);
    assert!(codex_events
        .iter()
        .all(|event| event.harness == HarnessKind::Codex));
    assert!(codex_events
        .iter()
        .all(|event| event.tree.as_deref() == Some("/work/e2e-project")));

    let opencode_events = by_session("opencode-e2e-session");
    assert_eq!(opencode_events.len(), 2);
    assert!(opencode_events
        .iter()
        .all(|event| event.harness == HarnessKind::Opencode));
    let opencode_session = get_required(&archive, "session:opencode:opencode-e2e-session:1")?;
    assert_eq!(opencode_session.name, "session:created");
    assert_eq!(opencode_session.tree.as_deref(), Some("/work/e2e-opencode"));
    let opencode_message = get_required(&archive, "session:opencode:opencode-e2e-session:101")?;
    assert_eq!(opencode_message.name, "session:message");

    // ---- Stored rows + session blobs: redacted, never plaintext ----
    let all = archive.query_events(&EventFilter {
        limit: Some(5000),
        ..EventFilter::default()
    })?;
    assert_eq!(all.len(), 16);
    let mut any_redacted = false;
    for event in &all {
        let rendered = format!("{event:?}");
        assert_no_secrets(&rendered, &event.id);
        assert!(!scrubber.contains_secret(&rendered), "{}", event.id);
        if has_redacted_marker(&rendered) {
            any_redacted = true;
        }
    }
    assert!(any_redacted, "expected at least one [REDACTED:<8hex>] row");
    let mut blobs_scanned = 0_usize;
    let mut any_blob_redacted = false;
    for event in &session_events {
        let blob = archive
            .read_session_blob(&event.id)?
            .unwrap_or_else(|| panic!("missing session blob for {}", event.id));
        blobs_scanned += 1;
        assert_no_secrets(&blob, &event.id);
        if has_redacted_marker(&blob) {
            any_blob_redacted = true;
        }
    }
    assert_eq!(blobs_scanned, 7);
    assert!(any_blob_redacted, "expected a redacted session blob");
    assert!(
        archive.search_sessions(LITERAL_SECRET, 10)?.is_empty(),
        "literal secret must not be searchable"
    );
    let hits = archive.search_sessions("unique-zebra-claude", 10)?;
    assert_eq!(hits.len(), 1);
    assert_no_secrets(&hits[0].snippet, "claude FTS snippet");
    assert_eq!(archive.search_sessions("unique-opencodeword", 10)?.len(), 1);
    assert_eq!(archive.search_sessions("unique-codexword", 10)?.len(), 1);

    // ---- Cursors advanced to end-of-file / last rowid ----
    let claude_key = format!("file:{}", claude_path.display());
    let codex_key = format!("file:{}", codex_path.display());
    assert_eq!(
        cursor_as_i64(&archive, &claude_key)?,
        file_len(&claude_path)?
    );
    assert_eq!(cursor_as_i64(&archive, &codex_key)?, file_len(&codex_path)?);
    assert_eq!(cursor_as_i64(&archive, "opencode:rowid:session_v2")?, 1);
    assert_eq!(
        cursor_as_i64(&archive, "opencode:rowid:session_message")?,
        101
    );

    // ---- Second identical run_index is fully idempotent ----
    let second = run_index(&archive, &sources, &scrubber, NOW_MS + 60_000).await?;
    assert_eq!(second.spans_added, 0, "second={second:?}");
    assert_eq!(second.gate_steps_added, 0, "second={second:?}");
    assert_eq!(second.worker_runs_added, 0, "second={second:?}");
    assert_eq!(second.sessions_events_added, 0, "second={second:?}");
    assert_eq!(second.ledger_rows_added, 0, "second={second:?}");
    assert_eq!(second.wakes_added, 0, "second={second:?}");
    assert!(second.warnings.is_empty(), "warnings={:?}", second.warnings);
    assert!(second.shrunk_files.is_empty());
    let counts2 = archive.table_counts()?;
    assert_eq!(counts2.events, 16);
    assert_eq!(counts2.session_blobs, 7);
    assert_eq!(
        cursor_as_i64(&archive, &claude_key)?,
        file_len(&claude_path)?
    );
    assert_eq!(std::fs::read(&usage_db)?, usage_bytes_before);
    assert_eq!(std::fs::read(&commons_db)?, commons_bytes_before);

    // ---- Appending one session line ingests only that delta ----
    let cursor_before = cursor_as_i64(&archive, &claude_key)?;
    let delta = serde_json::json!({
        "type": "assistant", "sessionId": "claude-e2e-session",
        "timestamp": "2024-01-15T10:30:03Z",
        "message": {"role": "assistant",
            "content": format!("delta {LITERAL_SECRET} {SK_SECRET} unique-delta-claude")}
    });
    {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&claude_path)?;
        writeln!(file, "{delta}")?;
    }
    assert!(file_len(&claude_path)? > cursor_before);
    let third = run_index(&archive, &sources, &scrubber, NOW_MS + 120_000).await?;
    assert_eq!(third.sessions_events_added, 1, "third={third:?}");
    assert_eq!(third.spans_added, 0, "third={third:?}");
    assert_eq!(third.gate_steps_added, 0, "third={third:?}");
    assert_eq!(third.worker_runs_added, 0, "third={third:?}");
    assert_eq!(third.ledger_rows_added, 0, "third={third:?}");
    assert_eq!(third.wakes_added, 0, "third={third:?}");
    assert!(third.warnings.is_empty(), "warnings={:?}", third.warnings);
    let counts3 = archive.table_counts()?;
    assert_eq!(counts3.events, 17);
    assert_eq!(counts3.session_blobs, 8);
    assert_eq!(
        cursor_as_i64(&archive, &claude_key)?,
        file_len(&claude_path)?
    );

    let mut found_delta_blob = false;
    for event in archive.query_events(&EventFilter {
        source: Some(EventSource::SessionEvent),
        limit: Some(5000),
        ..EventFilter::default()
    })? {
        if let Some(blob) = archive.read_session_blob(&event.id)? {
            assert_no_secrets(&blob, &event.id);
            if blob.contains("unique-delta-claude") {
                assert_redacted(&blob, "delta blob");
                found_delta_blob = true;
            }
        }
    }
    assert!(found_delta_blob, "delta session blob not found");

    // ---- Doctor: clean when scrubbed, SecretLeak after manual injection ----
    let doctor = run_doctor(&archive, &sources, &scrubber).await?;
    assert_eq!(doctor.secret_violations, 0);
    assert_eq!(doctor.counts.events, 17);
    assert!(doctor.file_size_bytes > 0);
    assert_eq!(doctor.reachable_sources.get("gate_logs"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("workers"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("claude_sessions"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("codex_sessions"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("opencode_db"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("usage_db"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("commons_db"), Some(&true));
    assert_eq!(doctor.reachable_sources.get("traces"), Some(&true));

    let mut leaky = get_required(&archive, "span:span-e2e-1")?;
    leaky.id = "span:leaky-e2e".to_owned();
    leaky.attrs = BTreeMap::from([(
        "gen_ai.request.model".to_owned(),
        format!("model-{SK_SECRET}"),
    )]);
    assert!(archive.insert_event(&leaky)?);
    let collected = collect_doctor_report(&archive, &sources, &scrubber).await?;
    assert!(collected.secret_violations >= 1, "{collected:?}");
    match run_doctor(&archive, &sources, &scrubber).await {
        Err(TrailError::SecretLeak(_)) => {}
        other => panic!("expected SecretLeak, got {other:?}"),
    }

    server.abort();
    Ok(())
}
