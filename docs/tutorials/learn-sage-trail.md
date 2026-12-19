# Learn sage-trail

In this lesson we exercise `trail` end to end against a temporary store, checking queries, cost rollups, and database checks.

Everything stays inside a temporary directory without altering system files or opening any listening socket. No daemon runs. Removing that directory at the end leaves your machine untouched.

## Prerequisites

Ensure you have a checkout of this repository, a Rust toolchain, a POSIX shell, and `python3`. Run every command from the repository root.

## Build the binary and workspace

Let's compile `trail` first:

```sh
cargo build --bin trail
```

```text
Finished `dev` profile [unoptimized + debuginfo] target(s)
```

Create an isolated directory and pick a closed loopback port dynamically so the trace query warns cleanly without touching a live collector:

```sh
export TRAIL_DIR="$(mktemp -d)"
export DB="$TRAIL_DIR/trail.sqlite"
export CLOSED_TRACES_PORT="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
mkdir -p "$TRAIL_DIR/tokens" "$TRAIL_DIR/gates" "$TRAIL_DIR/workers/run-a" "$TRAIL_DIR/workers/run-b" "$TRAIL_DIR/claude"
```

No output prints.

## Create local fixtures and a usage ledger

Write a gate log, two worker `result.json` outputs, and one Claude session JSONL entry:

```sh
cat > "$TRAIL_DIR/gates/gates.log" <<'EOF'
2026-12-19T10:00:00Z START clippy tree=tutorial-tree-a
2026-12-19T10:00:01Z END passed 0.100s clippy tree=tutorial-tree-a
EOF

cat > "$TRAIL_DIR/workers/run-a/result.json" <<'EOF'
{"id":"run-a","mode":"worker","model":"tutorial-model","exit_code":0,"wall_s":0.25,"est_cost_usd":0.0035,"started_at":"2026-12-19T10:00:00Z","agent_id":"agent-a","tree_sha":"tutorial-tree-a","tokens":{"input":10,"output":5,"cached":2}}
EOF

cat > "$TRAIL_DIR/workers/run-b/result.json" <<'EOF'
{"id":"run-b","mode":"worker","model":"tutorial-model","exit_code":0,"wall_s":0.10,"est_cost_usd":0.002,"started_at":"2026-12-19T10:01:00Z","agent_id":"agent-b","tree_sha":"tutorial-tree-b","tokens":{"input":10,"output":5,"cached":2}}
EOF

cat > "$TRAIL_DIR/claude/session.jsonl" <<'EOF'
{"type":"user","sessionId":"tutorial-session","timestamp":"2026-12-19T10:02:00Z","message":{"role":"user","content":"please remember zebra-lantern finds the trace archive"}}
EOF
```

Now populate a `sage-spine` ledger database at `$TRAIL_DIR/spine.db` with one priced call and one unpriced call (`cost_usd` = `NULL`) so we can exercise cross-tool ingestion via `--usage-db`, either by running `spine ledger-record-call` from a `sage-spine` checkout or by inserting into the `usage_calls` table directly via Python:

```sh
python3 - <<'PY'
import os, sqlite3, time
conn = sqlite3.connect(os.path.join(os.environ["TRAIL_DIR"], "spine.db"))
conn.execute("""
CREATE TABLE IF NOT EXISTS usage_calls (
    id TEXT PRIMARY KEY, trace_id TEXT NOT NULL, agent_id TEXT NOT NULL,
    model TEXT NOT NULL, provider TEXT NOT NULL,
    input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
    cost_usd REAL, created_at INTEGER NOT NULL
) STRICT
""")
now = int(time.time() * 1000)
conn.execute(
    "INSERT INTO usage_calls VALUES (?,?,?,?,?,?,?,?,?)",
    ("01a28efa-6a32-75cc-b6a2-37802a04174f", "trace-tutorial-1", "agent-tutorial", "gpt-4o", "openai", 120, 30, 0.042, now),
)
conn.execute(
    "INSERT INTO usage_calls VALUES (?,?,?,?,?,?,?,?,?)",
    ("01a28efa-6a66-7227-bd62-399f9f07ecc8", "trace-tutorial-2", "agent-tutorial", "local-model", "local", 40, 10, None, now + 1),
)
conn.commit()
conn.close()
PY
```

Expect no output.

## Ingest sources twice to verify idempotency

Point every adapter explicitly at our temporary paths, passing `$TRAIL_DIR/spine.db` to `--usage-db`:

```sh
./target/debug/trail --db "$DB" index \
  --traces-url "http://127.0.0.1:$CLOSED_TRACES_PORT" \
  --gate-logs-dir "$TRAIL_DIR/gates" \
  --workers-dir "$TRAIL_DIR/workers" \
  --claude-root "$TRAIL_DIR/claude" \
  --codex-root "$TRAIL_DIR/none-codex" \
  --opencode-db "$TRAIL_DIR/none-opencode.db" \
  --usage-db "$TRAIL_DIR/spine.db" \
  --commons-db "$TRAIL_DIR/none-commons.db" \
  --tokens-dir "$TRAIL_DIR/tokens"
```

```text
spans=0 gate_steps=1 worker_runs=2 session_events=1 ledger_rows=2 wakes=0
warning: traces unreachable: cannot query traces at http://127.0.0.1:40079: error sending request for url (http://127.0.0.1:40079/select/logsql/query?query=_time%3A24h+name%3A*+%7C+limit+10000)
```

Notice `ledger_rows=2` read both rows from the `sage-spine` database read-only while the closed trace port emitted a warning without aborting local adapters. Run the exact same `index` command once more:

```sh
./target/debug/trail --db "$DB" index \
  --traces-url "http://127.0.0.1:$CLOSED_TRACES_PORT" \
  --gate-logs-dir "$TRAIL_DIR/gates" \
  --workers-dir "$TRAIL_DIR/workers" \
  --claude-root "$TRAIL_DIR/claude" \
  --codex-root "$TRAIL_DIR/none-codex" \
  --opencode-db "$TRAIL_DIR/none-opencode.db" \
  --usage-db "$TRAIL_DIR/spine.db" \
  --commons-db "$TRAIL_DIR/none-commons.db" \
  --tokens-dir "$TRAIL_DIR/tokens"
```

```text
spans=0 gate_steps=0 worker_runs=0 session_events=0 ledger_rows=0 wakes=0
warning: traces unreachable: cannot query traces at http://127.0.0.1:40079: error sending request for url (http://127.0.0.1:40079/select/logsql/query?query=_time%3A24h+name%3A*+%7C+limit+10000)
```

Every added count drops to `0` because stable `Event.id` keys deduplicate repeats and cursors track byte offsets.

## Inspect events with list and show

List the indexed worker runs and ledger rows, then view `run-a` alongside its related gate event:

```sh
./target/debug/trail --db "$DB" list --source ledger_row
./target/debug/trail --db "$DB" list --source worker_run --outcome succeeded
./target/debug/trail --db "$DB" show run-a
```

```text
1797695105638 ledger_row    unknown    other        local-model              ledger:01a28efa-6a66-7227-bd62-399f9f07ecc8 - cost=unknown
1797695105586 ledger_row    unknown    other        gpt-4o                   ledger:01a28efa-6a32-75cc-b6a2-37802a04174f - cost=$0.042000000
1797674460000 worker_run    succeeded  other        worker                   run:run-b 100ms cost=$0.002000000
1797674400000 worker_run    succeeded  other        worker                   run:run-a 250ms cost=$0.003500000
query: run-a
primary (1):
1797674400000 worker_run    succeeded  other        worker                   run:run-a 250ms cost=$0.003500000
related (1):
1797674400000 gate_step     succeeded  other        clippy                   gate:tutorial-tree-a:clippy:0 100ms cost=unknown
```

Notice `local-model` renders `cost=unknown` rather than `$0`, and `show run-a` links `gate:tutorial-tree-a:clippy:0` automatically through their shared `tutorial-tree-a` identifier.

## Search sessions, compute stats, and diff runs

Query the FTS5 index, group latency and cost by model, and compare `run-a` against `run-b`:

```sh
./target/debug/trail --db "$DB" search zebra-lantern
./target/debug/trail --db "$DB" stats --by model --since 30d
./target/debug/trail --db "$DB" diff run-a run-b
```

```text
session:claude-code:tutorial-session:0 cost=unknown please remember [zebra-lantern] finds the trace archive
key count p50 p90 p99 max cost
<none> 2 100ms 100ms 100ms 100ms unknown
gpt-4o 1 - - - - $0.042
local-model 1 - - - - unknown
tutorial-model 2 100ms 250ms 250ms 250ms $0.0055
diff run-a vs run-b
worker_run:worker a=Some(Succeeded)/250ms b=Some(Succeeded)/100ms duration_delta=-150ms cost_delta=-$0.001500000
```

Look at the diff line: `run-b` finished `150ms` faster and cost `$0.001500000` less than `run-a`.

## Evaluate passing and fail-closed assertions

Save a rule requiring at least two `worker_run` events and run `trail assert`:

```sh
cat > "$TRAIL_DIR/checks.json" <<'EOF'
{"name":"two workers indexed","source":"worker_run","expect":{"count_gte":2},"why":"tutorial fixture wrote run-a and run-b"}
EOF
./target/debug/trail --db "$DB" assert "$TRAIL_DIR/checks.json"
echo "exit=$?"
```

```text
overall: pass
two workers indexed: pass - matched 2 event(s); bounds satisfied; why: tutorial fixture wrote run-a and run-b
exit=0
```

Exit code is `0`. Now test a rule containing an unrecognized key (`bogus_field`), which `AssertRule` rejects fail-closed with exit `2`:

```sh
cat > "$TRAIL_DIR/bad-checks.json" <<'EOF'
{"name":"bad field","source":"worker_run","bogus_field":true,"why":"unknown field must fail closed"}
EOF
./target/debug/trail --db "$DB" assert "$TRAIL_DIR/bad-checks.json"
echo "exit=$?"
```

```text
trail assert: json error: unknown field `bogus_field`, expected one of `name`, `source`, `since`, `group_by`, `filter`, `expect`, `require_live_traces`, `why`
exit=2
```

Typos fail loudly rather than passing silently.

## Snapshot with backup and scan with doctor

Take an online snapshot and confirm stored attributes contain zero leaked secrets:

```sh
./target/debug/trail --db "$DB" backup --to "$TRAIL_DIR/backups" --keep 7
./target/debug/trail --db "$DB" doctor \
  --traces-url "http://127.0.0.1:$CLOSED_TRACES_PORT" \
  --gate-logs-dir "$TRAIL_DIR/gates" \
  --workers-dir "$TRAIL_DIR/workers" \
  --claude-root "$TRAIL_DIR/claude" \
  --codex-root "$TRAIL_DIR/none-codex" \
  --opencode-db "$TRAIL_DIR/none-opencode.db" \
  --usage-db "$TRAIL_DIR/spine.db" \
  --commons-db "$TRAIL_DIR/none-commons.db" \
  --tokens-dir "$TRAIL_DIR/tokens"
```

```text
backup: /tmp/tmp.sZ0FUARYSL/backups/trail-1797695106022.sqlite
verified events=6 session_blobs=1 ingest_cursors=2
pruned=0
events=6 session_blobs=1 ingest_cursors=2 file_bytes=86016 secret_violations=0
claude_sessions: reachable
codex_sessions: unreachable
commons_db: unreachable
gate_logs: reachable
opencode_db: unreachable
traces: unreachable
usage_db: reachable
workers: reachable
```

All 6 events, 1 compressed payload, and 2 cursors matched cleanly with zero secret violations.

## Clean up

Remove the scratch folder and unset your exports:

```sh
rm -rf "$TRAIL_DIR"
unset TRAIL_DIR DB CLOSED_TRACES_PORT
```

Continue to [how to ingest sessions and search them](../how-to/how-to-ingest-sessions-and-search.md) or [architecture and design](../explanation/architecture-and-design.md).
