#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;

const UNIQUE: &str = "quokka9582";
const KNOWN_MODEL: &str = "e2e-model-known";
const UNKNOWN_MODEL: &str = "e2e-model-unknown";

fn trail_binary() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = option_env!("CARGO_BIN_EXE_trail") {
        candidates.push(PathBuf::from(path));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("trail"));
            if let Some(debug_dir) = dir.parent() {
                candidates.push(debug_dir.join("trail"));
            }
        }
    }
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        candidates.push(PathBuf::from(target).join("debug").join("trail"));
    }
    if let Ok(bin) = std::env::var("SAGE_TRAIL_BIN") {
        let trimmed = bin.trim();
        if !trimmed.is_empty() {
            candidates.insert(0, PathBuf::from(trimmed));
        }
    }
    candidates.push(PathBuf::from("trail"));
    match candidates.iter().find(|path| path.is_file()) {
        Some(path) => path.clone(),
        None => panic!("trail binary not found; tried {candidates:?}"),
    }
}

struct RunOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl RunOutput {
    fn expect_code(&self, expected: i32, context: &str) {
        assert_eq!(
            self.code,
            Some(expected),
            "{context} failed\nstdout:\n{}\nstderr:\n{}",
            self.stdout,
            self.stderr
        );
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).expect("trail stdout should be valid JSON")
    }
}

fn run_trail(db: &Path, json: bool, args: &[String]) -> RunOutput {
    let mut command = Command::new(trail_binary());
    command.arg("--db").arg(db);
    if json {
        command.arg("--json");
    }
    let output = command
        .args(args)
        .output()
        .expect("failed to spawn trail binary");
    RunOutput {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("trail stdout should be UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("trail stderr should be UTF-8"),
    }
}

fn s(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn p(path: &Path) -> String {
    path.display().to_string()
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value.get(key) {
        Some(found) => found,
        None => panic!("missing field {key} in {value}"),
    }
}

fn write_text(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture parent dir");
    }
    std::fs::write(path, contents).expect("write fixture file");
}

fn unused_traces_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("loopback listener addr");
    drop(listener);
    format!("http://127.0.0.1:{}", addr.port())
}

struct Fixture {
    dir: TempDir,
    db: PathBuf,
    gate_logs: PathBuf,
    workers: PathBuf,
    claude_root: PathBuf,
    codex_root: PathBuf,
    opencode_db: PathBuf,
    usage_db: PathBuf,
    commons_db: PathBuf,
    tokens_dir: PathBuf,
}

impl Fixture {
    fn populate() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let root = dir.path().to_path_buf();
        let fx = Self {
            db: root.join("trail.sqlite"),
            gate_logs: root.join("gates"),
            workers: root.join("workers"),
            claude_root: root.join("claude"),
            codex_root: root.join("codex"),
            opencode_db: root.join("opencode.db"),
            usage_db: root.join("usage.sqlite"),
            commons_db: root.join("missing-commons.db"),
            tokens_dir: root.join("tokens"),
            dir,
        };

        // Gate logs: same category/step for two trees, distinct walls.
        write_text(
            &fx.gate_logs.join("gates.log"),
            "2026-11-26T02:23:56Z START clippy tree=e2e-tree-a\n\
             2026-11-26T02:23:57Z END passed 0.100s clippy tree=e2e-tree-a\n\
             2026-11-26T02:24:56Z START clippy tree=e2e-tree-b\n\
             2026-11-26T02:24:57Z END passed 0.250s clippy tree=e2e-tree-b\n",
        );

        // Worker results: run-a/run-b differ in wall + known cost; run-c
        // has no est_cost_usd, so its cost stays NULL/unknown.
        let workers = [
            (
                "run-a",
                json!({
                    "id": "run-a", "mode": "e2e-worker", "model": KNOWN_MODEL,
                    "exit_code": 0, "wall_s": 0.1, "est_cost_usd": 0.002,
                    "started_at": "2026-11-26T02:23:56Z", "agent_id": "agent-a",
                    "trace_id": "trace-run-a", "tree_sha": "e2e-tree-a",
                    "tokens": {"input": 10, "output": 5, "cached": 2}
                }),
            ),
            (
                "run-b",
                json!({
                    "id": "run-b", "mode": "e2e-worker", "model": KNOWN_MODEL,
                    "exit_code": 0, "wall_s": 0.25, "est_cost_usd": 0.0035,
                    "started_at": "2026-11-26T02:24:56Z", "agent_id": "agent-b",
                    "trace_id": "trace-run-b", "tree_sha": "e2e-tree-b",
                    "tokens": {"input": 10, "output": 5, "cached": 2}
                }),
            ),
            (
                "run-c",
                json!({
                    "id": "run-c", "mode": "e2e-worker-unknown", "model": UNKNOWN_MODEL,
                    "exit_code": 0, "wall_s": 0.05,
                    "started_at": "2026-11-26T02:25:56Z", "agent_id": "agent-c",
                    "tree_sha": "e2e-tree-c"
                }),
            ),
        ];
        for (id, value) in &workers {
            write_text(&fx.workers.join(id).join("result.json"), &value.to_string());
        }

        // Claude JSONL session carrying the unique searchable phrase.
        write_text(
            &fx.claude_root.join("profile").join("session.jsonl"),
            &json!({
                "type": "user",
                "sessionId": "e2e-claude-session",
                "timestamp": "2026-11-26T02:25:00Z",
                "message": {"role": "user",
                    "content": format!("please remember {UNIQUE} lantern token")}
            })
            .to_string(),
        );
        std::fs::create_dir_all(&fx.codex_root).expect("create empty codex root");
        std::fs::create_dir_all(&fx.tokens_dir).expect("create empty tokens dir");

        // opencode SQLite: explicit rowid 10 for the session row so its
        // event id cannot collide with the message row (rowid 1).
        {
            let conn = Connection::open(&fx.opencode_db).expect("create opencode db");
            let message = json!({
                "role": "user",
                "content": format!("opencode note {UNIQUE} lantern token")
            })
            .to_string();
            conn.execute_batch(
                "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, title TEXT, \
                 directory TEXT, time_created INTEGER, time_updated INTEGER); \
                 CREATE TABLE session_message (session_id TEXT, \
                 time_created INTEGER, data TEXT);",
            )
            .expect("opencode schema");
            let opencode_dir = root.join("e2e-opencode").display().to_string();
            conn.execute(
                "INSERT INTO session_v2 (rowid, id, title, directory, \
                 time_created, time_updated) VALUES (10, ?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    "e2e-opencode-session",
                    "opencode title",
                    opencode_dir,
                    1_705_314_600_000_i64,
                    1_705_314_600_000_i64
                ],
            )
            .expect("insert opencode session");
            conn.execute(
                "INSERT INTO session_message (session_id, time_created, data) \
                 VALUES (?1, ?2, ?3)",
                rusqlite::params!["e2e-opencode-session", 1_705_314_660_000_i64, message],
            )
            .expect("insert opencode message");
        }

        // Usage ledger with a NULL-cost row for the unknown model.
        {
            let conn = Connection::open(&fx.usage_db).expect("create usage db");
            conn.execute_batch(
                "CREATE TABLE usage_calls (id TEXT PRIMARY KEY, trace_id TEXT, \
                 agent_id TEXT, model TEXT, provider TEXT, input_tokens INTEGER, \
                 output_tokens INTEGER, cache_read_tokens INTEGER, \
                 cost_nano_usd INTEGER, cost_usd REAL, created_at TEXT);",
            )
            .expect("usage schema");
            conn.execute(
                "INSERT INTO usage_calls VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, \
                 NULL, NULL, ?9)",
                rusqlite::params![
                    "ledger-unknown-1",
                    "trace-ledger-unknown",
                    "agent-unknown",
                    UNKNOWN_MODEL,
                    "test-provider",
                    11_i64,
                    7_i64,
                    3_i64,
                    "2026-11-26T02:24:56Z"
                ],
            )
            .expect("insert null-cost ledger row");
        }

        fx.index();
        fx
    }

    fn index(&self) {
        let url = unused_traces_url();
        let out = run_trail(
            &self.db,
            false,
            &[
                "index".to_owned(),
                "--traces-url".to_owned(),
                url,
                "--gate-logs-dir".to_owned(),
                p(&self.gate_logs),
                "--workers-dir".to_owned(),
                p(&self.workers),
                "--claude-root".to_owned(),
                p(&self.claude_root),
                "--codex-root".to_owned(),
                p(&self.codex_root),
                "--opencode-db".to_owned(),
                p(&self.opencode_db),
                "--usage-db".to_owned(),
                p(&self.usage_db),
                "--commons-db".to_owned(),
                p(&self.commons_db),
                "--tokens-dir".to_owned(),
                p(&self.tokens_dir),
            ],
        );
        out.expect_code(0, "trail index");
        assert!(
            out.stdout.contains("gate_steps=2"),
            "index should report 2 gate steps:\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("worker_runs=3"),
            "index should report 3 worker runs:\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("ledger_rows=1"),
            "index should report 1 ledger row:\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("traces unreachable"),
            "unused traces port should be a warning, not fatal:\n{}",
            out.stdout
        );
    }
}

fn ids(events: &Value) -> Vec<String> {
    let arr = events.as_array().expect("events should be a JSON array");
    arr.iter()
        .map(|event| {
            field(event, "id")
                .as_str()
                .expect("event id should be a string")
                .to_owned()
        })
        .collect()
}

#[test]
fn index_then_list_and_show_json() {
    let fx = Fixture::populate();

    let listed = run_trail(&fx.db, true, &s(&["list"]));
    listed.expect_code(0, "trail list");
    let found = ids(&listed.json());
    // gates=2, workers=3, claude=1, opencode=2, ledger=1
    assert_eq!(found.len(), 9, "listed ids: {found:?}");
    for expected in [
        "gate:e2e-tree-a:clippy:0",
        "gate:e2e-tree-b:clippy:1",
        "run:run-a",
        "run:run-b",
        "run:run-c",
        "ledger:ledger-unknown-1",
        "session:claude-code:e2e-claude-session:0",
        "session:opencode:e2e-opencode-session:10",
        "session:opencode:e2e-opencode-session:1",
    ] {
        assert!(found.iter().any(|id| id == expected), "missing {expected}");
    }

    let shown = run_trail(&fx.db, true, &s(&["show", "run-a"]));
    shown.expect_code(0, "trail show");
    let report = shown.json();
    assert_eq!(field(&report, "query_id"), &json!("run-a"));
    assert_eq!(ids(field(&report, "primary")), vec!["run:run-a".to_owned()]);
    let related = ids(field(&report, "related"));
    assert!(
        related.iter().any(|id| id == "gate:e2e-tree-a:clippy:0"),
        "related should include the same-tree gate step: {related:?}"
    );
}

#[test]
fn stats_by_model_unknown_cost_is_unknown_never_zero() {
    let fx = Fixture::populate();

    let out = run_trail(&fx.db, true, &s(&["stats", "--by", "model"]));
    out.expect_code(0, "trail stats --json");
    assert!(
        !out.stdout.contains("\"display\":\"$0\""),
        "JSON must never render unknown cost as $0:\n{}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("\"display\":\"0\""),
        "JSON must never render unknown cost as 0:\n{}",
        out.stdout
    );
    let buckets = out.json();
    let arr = buckets.as_array().expect("stats should be an array");
    for bucket in arr {
        let cost = field(bucket, "cost");
        if field(cost, "known_nano_usd").is_null() {
            assert_eq!(
                field(cost, "display"),
                &json!("unknown"),
                "null-cost bucket must display unknown: {bucket}"
            );
        }
    }
    let unknown = arr
        .iter()
        .find(|bucket| field(bucket, "key") == &json!(UNKNOWN_MODEL))
        .expect("unknown-model bucket");
    let unknown_cost = field(unknown, "cost");
    assert!(field(unknown_cost, "known_nano_usd").is_null());
    assert_eq!(field(unknown_cost, "display"), &json!("unknown"));
    // run-c worker + NULL-cost ledger row.
    assert_eq!(field(unknown_cost, "unknown_count"), &json!(2));

    let known = arr
        .iter()
        .find(|bucket| field(bucket, "key") == &json!(KNOWN_MODEL))
        .expect("known-model bucket");
    let known_cost = field(known, "cost");
    assert_eq!(field(known_cost, "known_nano_usd"), &json!(5_500_000_i64));
    assert_eq!(field(known_cost, "unknown_count"), &json!(0));
    assert!(field(known_cost, "display")
        .as_str()
        .expect("known display is a string")
        .starts_with('$'));

    let human = run_trail(&fx.db, false, &s(&["stats", "--by", "model"]));
    human.expect_code(0, "trail stats (human)");
    let line = human
        .stdout
        .lines()
        .find(|line| line.starts_with(UNKNOWN_MODEL))
        .expect("human stats should contain the unknown-model bucket");
    assert!(
        !line.contains("$0"),
        "human unknown-cost line must not contain $0: {line}"
    );
    let last = line
        .split_whitespace()
        .last()
        .expect("stats line has tokens");
    assert_eq!(last, "unknown", "human unknown-cost line: {line}");
}

#[test]
fn diff_json_and_human_uses_ms_for_duration_and_dollars_for_cost() {
    let fx = Fixture::populate();

    let out = run_trail(&fx.db, true, &s(&["diff", "run-a", "run-b"]));
    out.expect_code(0, "trail diff --json");
    let report = out.json();
    assert_eq!(field(&report, "id_a"), &json!("run-a"));
    assert_eq!(field(&report, "id_b"), &json!("run-b"));
    let rows = field(&report, "rows")
        .as_array()
        .expect("diff rows should be an array");
    assert_eq!(rows.len(), 1);
    let row = rows.first().expect("one diff row");
    assert_eq!(field(row, "duration_ms_a"), &json!(100));
    assert_eq!(field(row, "duration_ms_b"), &json!(250));
    assert_eq!(field(row, "duration_delta_ms"), &json!(150));
    assert_eq!(field(row, "cost_a_nano_usd"), &json!(2_000_000_i64));
    assert_eq!(field(row, "cost_b_nano_usd"), &json!(3_500_000_i64));
    assert_eq!(field(row, "cost_delta_nano_usd"), &json!(1_500_000_i64));

    let human = run_trail(&fx.db, false, &s(&["diff", "run-a", "run-b"]));
    human.expect_code(0, "trail diff (human)");
    assert!(
        human.stdout.contains("duration_delta=+150ms"),
        "human diff should render duration delta in ms:\n{}",
        human.stdout
    );
    assert!(
        !human.stdout.contains("duration_delta=$"),
        "duration delta must never use $:\n{}",
        human.stdout
    );
    assert!(
        human.stdout.contains("cost_delta=$0.001500000"),
        "human diff should render cost delta in dollars:\n{}",
        human.stdout
    );
}

#[test]
fn search_json_finds_indexed_session_text() {
    let fx = Fixture::populate();
    let out = run_trail(&fx.db, true, &s(&["search", UNIQUE]));
    out.expect_code(0, "trail search --json");
    let hits = out.json();
    let arr = hits.as_array().expect("search hits should be an array");
    assert!(!arr.is_empty(), "FTS5 should find {UNIQUE}: {hits}");
    assert!(
        arr.iter().any(|hit| {
            let id = field(hit, "event_id")
                .as_str()
                .expect("hit event_id is a string");
            id.contains("e2e-opencode-session") || id.contains("e2e-claude-session")
        }),
        "hits should reference an indexed session: {hits}"
    );
    assert!(
        arr.iter().any(|hit| field(hit, "snippet")
            .as_str()
            .expect("hit snippet is a string")
            .contains(UNIQUE)),
        "a snippet should contain {UNIQUE}: {hits}"
    );
}

#[test]
fn assert_exit_codes_pass_fail_unreachable_and_missing_why() {
    let fx = Fixture::populate();
    let spec_dir = fx.dir.path().join("specs");
    std::fs::create_dir_all(&spec_dir).expect("create spec dir");
    let write_spec = |name: &str, body: &Value| {
        let path = spec_dir.join(name);
        write_text(&path, &body.to_string());
        path
    };

    let pass = write_spec(
        "pass.json",
        &json!({
            "name": "e2e workers indexed",
            "source": "worker_run",
            "expect": {"count_gte": 3},
            "why": "e2e fixture indexed three worker runs"
        }),
    );
    let out = run_trail(&fx.db, false, &["assert".to_owned(), p(&pass)]);
    out.expect_code(0, "trail assert (passing bound)");
    assert!(out.stdout.contains("overall: pass"), "{}", out.stdout);

    // Mutating either numeric bound flips the same archive to Failed (1).
    for (name, expect) in [
        ("fail-gte.json", json!({"gte": 99})),
        ("fail-count.json", json!({"count_gte": 99})),
    ] {
        let spec = write_spec(
            name,
            &json!({
                "name": "mutated bound must fail",
                "source": "worker_run",
                "expect": expect,
                "why": "e2e mutation check: bound exceeds the three workers"
            }),
        );
        let out = run_trail(&fx.db, false, &["assert".to_owned(), p(&spec)]);
        out.expect_code(1, "trail assert (mutated bound)");
        assert!(out.stdout.contains("overall: failed"), "{}", out.stdout);
    }

    let live = write_spec(
        "live.json",
        &json!({
            "name": "live traces reachable",
            "source": "victoriatraces",
            "require_live_traces": true,
            "expect": {"count_gte": 1},
            "why": "closed port must never be reported as a pass"
        }),
    );
    let out = run_trail(
        &fx.db,
        false,
        &[
            "assert".to_owned(),
            p(&live),
            "--traces-url".to_owned(),
            "http://127.0.0.1:1".to_owned(),
        ],
    );
    out.expect_code(2, "trail assert (live traces unreachable)");
    assert!(
        out.stdout.contains("source_unreachable"),
        "unreachable traces should be reported:\n{}",
        out.stdout
    );

    let no_why = write_spec(
        "no-why.json",
        &json!({
            "name": "missing why",
            "source": "worker_run",
            "expect": {"count_gte": 1}
        }),
    );
    let out = run_trail(&fx.db, false, &["assert".to_owned(), p(&no_why)]);
    out.expect_code(2, "trail assert (missing why)");
    assert!(
        out.stderr.contains("why"),
        "missing-why error should name the why field:\n{}",
        out.stderr
    );

    let unknown_field = write_spec(
        "typo.json",
        &json!({
            "name": "misspelled expect key",
            "source": "worker_run",
            "expect": {"count_gtee": 999},
            "why": "misspelled bound must exit 2 instead of silently passing"
        }),
    );
    let out = run_trail(&fx.db, false, &["assert".to_owned(), p(&unknown_field)]);
    out.expect_code(2, "trail assert (unknown expect field)");
    assert!(
        out.stderr.contains("count_gtee"),
        "unknown-field error should name count_gtee:\n{}",
        out.stderr
    );
}

fn sqlite_counts(path: &Path) -> (i64, i64, i64) {
    let conn = Connection::open(path).expect("open sqlite archive");
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count table rows")
    };
    (
        count("events"),
        count("session_blobs"),
        count("ingest_cursors"),
    )
}

#[test]
fn backup_keep_two_prunes_and_matches_live_counts() {
    let fx = Fixture::populate();
    let backup_dir = fx.dir.path().join("backups");
    let mut newest: Option<PathBuf> = None;
    let mut verified: Option<(i64, i64, i64)> = None;
    for attempt in 0..3 {
        let out = run_trail(
            &fx.db,
            true,
            &[
                "backup".to_owned(),
                "--to".to_owned(),
                p(&backup_dir),
                "--keep".to_owned(),
                "2".to_owned(),
            ],
        );
        out.expect_code(0, "trail backup");
        let report = out.json();
        let counts = field(&report, "verified_counts");
        verified = Some((
            field(counts, "events").as_i64().expect("events count"),
            field(counts, "session_blobs")
                .as_i64()
                .expect("session_blobs count"),
            field(counts, "ingest_cursors")
                .as_i64()
                .expect("ingest_cursors count"),
        ));
        newest = Some(PathBuf::from(
            field(&report, "backup_path")
                .as_str()
                .expect("backup_path is a string"),
        ));
        if attempt < 2 {
            // Backup filenames encode the wall-clock millisecond; wait so
            // each call gets a strictly newer filename.
            std::thread::sleep(Duration::from_millis(1_100));
        }
    }

    let mut files: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&backup_dir).expect("read backup dir") {
        let entry = entry.expect("backup dir entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("trail-") && name.ends_with(".sqlite") {
            files.push(entry.path());
        }
    }
    assert_eq!(files.len(), 2, "keep=2 should retain 2 backups: {files:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in &files {
            let mode = std::fs::metadata(file)
                .expect("backup metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "backup mode for {}", file.display());
        }
    }

    let newest = newest.expect("three backups should produce a newest path");
    assert!(
        files.contains(&newest),
        "newest backup must survive pruning"
    );
    let backup_counts = sqlite_counts(&newest);
    let live_counts = sqlite_counts(&fx.db);
    assert_eq!(backup_counts, live_counts);
    assert_eq!(Some(backup_counts), verified);
    assert!(
        backup_counts.0 > 0 && backup_counts.1 > 0 && backup_counts.2 > 0,
        "expected events/blobs/cursors in backup: {backup_counts:?}"
    );
}
