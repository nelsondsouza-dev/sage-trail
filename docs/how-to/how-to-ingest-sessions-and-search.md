# How to ingest sessions and search them

This guide shows you how to gather local logs into one index and look up events safely.

## Configure source paths

Run `trail index` to pull every configured local input in one pass. All source flags accept explicit overrides when your data lives outside the standard paths (`trail index --help` prints every compiled default):

| Flag | Purpose | Default location |
| --- | --- | --- |
| `--traces-url` | Loopback trace collector | `http://127.0.0.1:10428` |
| `--gate-logs-dir` | Gate run logs and `index.jsonl` | User cache gate logs directory |
| `--workers-dir` | Worker `<run-id>/result.json` outputs | `~/.cache/sage-workers` |
| `--claude-root` | Claude Code session JSONL files | `~/.claude-profiles` |
| `--codex-root` | Codex session JSONL files | `~/.codex/sessions` |
| `--opencode-db` | OpenCode SQLite store (read-only) | `~/.local/share/opencode/opencode.db` |
| `--usage-db` | Usage ledger SQLite store (read-only) | `~/.sage/data/usage.sqlite` |
| `--commons-db` | Commons SQLite store (read-only) | `~/.sage/commons/commons.db` |
| `--tokens-dir` | Secret token files for redaction | `~/.sage/commons/tokens` |
| `--since` | Trace lookback window (`24h`, `7d`, `90m`) | `24h` when omitted |

Pass `--usage-db ~/.sage/spine/spine.db` if you record model calls with `spine` outside the default usage path:

```sh
trail index --traces-url http://127.0.0.1:10428 --usage-db ~/.sage/spine/spine.db --since 7d
```

Missing folders and databases are skipped cleanly. Loopback-but-unreachable trace endpoints emit a warning while local files still index, whereas non-loopback `--traces-url` hosts fail validation immediately.

## Rely on incremental cursors

Session JSONL files stream line-by-line from a stored `file:<path>` byte offset in `ingest_cursors`. If an upstream file shrinks below its saved offset, `trail index` resets the cursor to `0`, re-reads from the start, and prints `shrunk <path>` in the report.

OpenCode tables advance via `opencode:rowid:session_v2` and `opencode:rowid:session_message` cursors. All SQLite upstreams open with `SQLITE_OPEN_READ_ONLY`, guaranteeing `trail` never mutates source databases.

## Search compressed payloads

Query the full-text index with `trail search`:

```sh
trail search "connection refused" --limit 50
trail --json search "connection refused"
```

Each session line passes through `Scrubber::scrub_json` prior to gzip compression in `session_blobs` and insertion into `session_fts`. Because FTS entries write only alongside newly inserted blobs, re-indexing never creates duplicate hits.

Queries are wrapped as literal phrases so FTS operators do not trigger syntax errors; if FTS parsing still fails, `trail` falls back to a tokenized `LIKE` scan.

## Query recent activity and spans

Use `list`, `tail`, and `grep` for targeted event inspection:

```sh
trail list --source ledger_row --since 24h --limit 100
trail tail --source worker_run --interval-ms 500 --max-polls 10
trail grep --name "gen_ai" --attr "gen_ai.request.model=gpt-4o" --since 1h
```

Consult the [CLI and storage reference](../reference/cli-and-storage.md) for every filter, alias, and output structure.
