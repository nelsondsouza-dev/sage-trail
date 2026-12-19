# Ingest sessions and search them

Task: populate the `trail` archive from every local source, keep ingestion
incremental and idempotent, and find text inside stored session payloads
with full-text search.

## Configure the sources

`trail index` refreshes every configured source in one pass. Defaults
(from `src/cli.rs`):

| Flag | Default |
| --- | --- |
| `--traces-url` | `http://127.0.0.1:10428` (loopback only) |
| `--gate-logs-dir` | `~/.cache/ship-gate/logs` |
| `--workers-dir` | `~/.cache/sage-workers` |
| `--claude-root` | `~/.claude-profiles` |
| `--codex-root` | `~/.codex/sessions` |
| `--opencode-db` | `~/.local/share/opencode/opencode.db` |
| `--usage-db` | `~/.sage/data/usage.sqlite` |
| `--commons-db` | `~/.sage/commons/commons.db` |
| `--tokens-dir` | `~/.sage/tokens` |
| `--since` | spans lookback, e.g. `24h`, `7d`, `90m` (spans default `24h` when unset) |

```sh
trail index --traces-url http://127.0.0.1:10428 --since 7d
trail --db /path/trail.sqlite index --gate-logs-dir /var/log/gates
```

Semantics to rely on:

- Missing directories and databases are skipped silently; a missing
  `index.jsonl` beside gate logs is fine.
- A non-loopback `--traces-url` is **fatal** (validation error). A loopback
  but unreachable traces endpoint is recorded as a `traces unreachable: ...`
  warning so local sources still index.
- Each adapter writes only through stable `Event.id` (`INSERT OR IGNORE`),
  so re-running `index` is fully idempotent; the report line prints
  `spans=… gate_steps=… worker_runs=… session_events=… ledger_rows=… wakes=…`
  plus `shrunk <path>` and `warning: …` lines.

Adapter inputs:

- **Spans** — VictoriaTraces `GET /select/logsql/query` with
  `query=_time:{since} name:* | limit {limit}` (fetch cap 10,000), JSON
  lines or a JSON array; event id `span:<span_id>` (SHA-256 fallback when
  absent).
- **Gates** — every `*.log` under the gate dir with `START`/`END` marker
  pairs, optionally enriched by a sibling `index.jsonl`
  (`log`, `tree`, `start`, `end`, `wall_s`, `verdict`); event id
  `gate:<tree>:<category>:<ordinal>`.
- **Workers** — `<workers-dir>/<run-id>/result.json`; event id
  `run:<run_id>`; `est_cost_usd` converts to nano-USD, missing cost stays
  unknown.
- **Sessions** — Claude/Codex `*.jsonl` (recursive to depth 6) plus
  opencode `session_v2`/`session_message` rows; event id
  `session:<harness>:<session_id>:<byte_offset-or-rowid>`.
- **Ledger** — `usage_calls` rows (`id`, `trace_id`, `agent_id`, `model`,
  `provider`, token counts, `cost_nano_usd` else `cost_usd`, `at_ms` else
  `created_at`); event id `ledger:<id>`.
- **Commons wakes** — `wakes` rows by `mention`/`id`; body text is never
  selected; event id `wake:<mention>`.

## Keep ingestion incremental

Session JSONL files are read line-by-line from a byte-offset cursor
(`file:<path>` in `ingest_cursors`); the file is never loaded whole. If a
file shrinks below its cursor, ingestion restarts at offset `0` and the
path is reported in the index output as `shrunk <path>` (and in
`IndexReport.shrunk_files`). The opencode adapter keeps rowid cursors
`opencode:rowid:session_v2` and `opencode:rowid:session_message`.

SQLite upstreams (`usage.sqlite`, `commons.db`, `opencode.db`) open strictly
read-only (`SQLITE_OPEN_READ_ONLY`); ingestion never writes to them.

## Search indexed session payloads

```sh
trail search "unique phrase"
trail search "unique phrase" --limit 50      # default 20, hard cap 500
trail --json search "unique phrase"          # [{event_id, snippet, event}]
```

Pipeline: each session line is scrubbed (`Scrubber::scrub_json`), the
scrubbed payload is gzip-compressed into `session_blobs`, and the scrubbed
searchable text is indexed in the FTS5 table `session_fts`. The FTS row is
written only when the blob row is newly inserted, so replays never
duplicate search entries. The query is wrapped in double quotes, making
FTS5 operators literal phrase text; if FTS5 parsing still fails, a `LIKE`
fallback over the indexed content runs instead of surfacing an error.
Secrets loaded from the tokens directory are therefore not searchable —
searching for a planted secret returns no hits.

## Related surfaces

- `trail tail [--source S] [--interval-ms 500] [--max-polls 10] [--limit 50]`
  polls the archive for newly arrived events.
- `trail grep --name <span> [--attr k=v] [--since 30m] [--limit 100]` greps
  persisted span events by name substring and exact attribute.
- `trail list [--source span|session_event|gate_step|worker_run|wake|ledger_row]
  [--since 1h|RFC3339] [--outcome failed] [--agent id] [--limit 100]`.

See [CLI and storage](../reference/cli-and-storage.md) for exact flags and
bounds.
