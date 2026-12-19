# Learn sage-trail

This tutorial takes you from an empty shell prompt to a verified local
history archive. You will build the `trail` binary, ingest a small fixture
made of a gate log, two worker results, and a Claude session line, then
walk the read surfaces `list`, `show`, `search`, `stats`, `diff`, and
`assert`, finishing with `backup` and `doctor`.

Nothing here modifies an upstream store or opens a listening socket: the
fixtures live in a temporary directory, SQLite upstreams open read-only,
and the traces URL points at a closed loopback port so indexing simply
records a warning.

## 1. Build `trail`

```sh
cargo build --release        # produces target/release/trail (binary: src/bin/trail.rs)
export TRAIL_BIN=./target/release/trail
$TRAIL_BIN --help             # lists all eleven subcommands
```

Every command opens (creating if needed) the permanent archive. To isolate
this tutorial, pass a scratch `--db` everywhere:

```sh
export T=/tmp/sage-trail-tutorial
mkdir -p "$T/tokens"
export DB="$T/trail.sqlite"
```

## 2. Create a minimal fixture

A ship-gate log with a `START`/`END` marker pair, one worker `result.json`
with a known cost, one Claude Code session line carrying a searchable
phrase, and a one-row usage ledger. The gate adapter derives the tree from
the marker's `tree=` field, and the worker adapter reads
`<workers>/<run-id>/result.json`.

```sh
mkdir -p "$T/gates" "$T/workers/run-a" "$T/claude"
cat > "$T/gates/gates.log" <<'EOF'
2026-11-26T02:23:56Z START clippy tree=tutorial-tree-a
2026-11-26T02:23:57Z END passed 0.100s clippy tree=tutorial-tree-a
EOF
cat > "$T/workers/run-a/result.json" <<'EOF'
{"id":"run-a","mode":"worker","model":"tutorial-model","exit_code":0,"wall_s":0.25,"est_cost_usd":0.0035,"started_at":"2026-11-26T02:23:56Z","agent_id":"agent-a","tree_sha":"tutorial-tree-a","tokens":{"input":10,"output":5,"cached":2}}
EOF
mkdir -p "$T/workers/run-b"
cat > "$T/workers/run-b/result.json" <<'EOF'
{"id":"run-b","mode":"worker","model":"tutorial-model","exit_code":0,"wall_s":0.10,"est_cost_usd":0.002,"started_at":"2026-11-26T02:24:56Z","agent_id":"agent-b","tree_sha":"tutorial-tree-b","tokens":{"input":10,"output":5,"cached":2}}
EOF
cat > "$T/claude/session.jsonl" <<'EOF'
{"type":"user","sessionId":"tutorial-session","timestamp":"2026-11-26T02:25:00Z","message":{"role":"user","content":"please remember zebra-lantern finds the gate trail"}}
EOF
```

## 3. Ingest (idempotent)

Point every adapter at an explicit path. `--traces-url` must be loopback;
point it at a closed port (`127.0.0.1:1`) and the run records a
`traces unreachable` warning while the local sources still index.

```sh
$TRAIL_BIN --db "$DB" index \
  --traces-url http://127.0.0.1:1 \
  --gate-logs-dir "$T/gates" --workers-dir "$T/workers" \
  --claude-root "$T/claude" --codex-root "$T/none-codex" \
  --opencode-db "$T/none-opencode.db" --usage-db "$T/none-usage.sqlite" \
  --commons-db "$T/none-commons.db" --tokens-dir "$T/tokens"
# spans=0 gate_steps=1 worker_runs=2 session_events=1 ledger_rows=0 wakes=0
# warning: traces unreachable: ...
```

Run it again: every count is `0`. Ingestion is keyed on stable `Event.id`
(`INSERT OR IGNORE`), and session files resume from a byte-offset cursor in
`ingest_cursors`.

## 4. List and show

```sh
$TRAIL_BIN --db "$DB" list --since 30d --json
$TRAIL_BIN --db "$DB" list --source worker_run --outcome succeeded
$TRAIL_BIN --db "$DB" show run-a        # primary + one hop of related events
```

`show` accepts any of event id, trace id, session id, run id, tree hash, or
thread id, and separates direct matches (`primary`) from one-hop neighbours
(`related`). With no VictoriaTraces running, this fixture has no span
events, so `trail grep` (span-only) would print `no events`; the
[ingest how-to](../how-to/how-to-ingest-sessions-and-search.md) covers span
ingestion and `grep`.

## 5. Search, stats, diff

Session payloads are scrubbed, then gzip-compressed and indexed in FTS5, so
search finds your phrase without ever storing it in plain text:

```sh
$TRAIL_BIN --db "$DB" search zebra-lantern
$TRAIL_BIN --db "$DB" stats --by model --since 30d
$TRAIL_BIN --db "$DB" diff run-a run-b
```

Rows pair by `(source, name)` with an ordinal suffix for duplicates; human
output renders signed duration deltas (for example `-150ms`) and costs as
dollar amounts. Unknown cost renders as `unknown`, never `$0`.

## 6. Assert (fail closed)

Every rule needs a non-empty `name` and an origin-citing `why`. Exit codes:
`0` pass, `1` a check failed, `2` a required source was unreachable or the
spec invalid.

```sh
cat > "$T/checks.json" <<'EOF'
{"name":"two workers indexed","source":"worker_run","expect":{"count_gte":2},"why":"tutorial fixture wrote run-a and run-b"}
EOF
$TRAIL_BIN --db "$DB" assert "$T/checks.json"; echo "exit=$?"
# overall: pass / two workers indexed: pass - matched 2 event(s); bounds satisfied; why: ...
```

Change `count_gte` to `99`, re-run, and watch the same archive flip to
`overall: failed` with exit `1`. A rule with `"source":"victoriatraces"`
and a `--traces-url` pointing at a closed port reports
`source_unreachable` with exit `2` — never a pass.

## 7. Back up and doctor

```sh
$TRAIL_BIN --db "$DB" backup --to "$T/backups" --keep 7
$TRAIL_BIN --db "$DB" doctor
```

The backup is a `VACUUM INTO` snapshot (`trail-<ts_ms>.sqlite`, mode
`0o600`), reopened read-only and verified against live
`events`/`session_blobs`/`ingest_cursors` counts. `doctor` reports counts,
file bytes, per-source reachability, and `secret_violations`; any stored
secret pattern makes it exit `2`.

## Where to go next

- [Ingest sessions and search them](../how-to/how-to-ingest-sessions-and-search.md)
  for the full adapter surface and incremental cursor behaviour.
- [Enforce retention and redaction](../how-to/how-to-enforce-retention-and-redaction.md)
  for backup pruning and fail-closed scrubbing.
- [CLI and storage reference](../reference/cli-and-storage.md) for every flag
  and default.
