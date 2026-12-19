# CLI and storage reference

Package `sage-trail` 0.1.0 (edition 2021) exports `sage_trail` (`src/lib.rs`) and compiles `trail` (`src/bin/trail.rs`). Crate attributes enforce `#![forbid(unsafe_code)]` and `#![deny(clippy::unwrap_used)]`.

## Binary flags and exit status

Two global flags apply before or after any subcommand:

- `--db <PATH>`: permanent SQLite archive (env `TRAIL_DB`, default `~/.sage/data/trail.sqlite`). Passing `:memory:` opens an ephemeral in-memory archive (`backup` refuses it).
- `--json`: emits JSON on stdout instead of human tables.

| Exit code | Scope | Meaning |
| --- | --- | --- |
| `0` | All commands | Completed successfully |
| `1` | Runtime errors, failing `assert` | `anyhow` error on stderr (`trail: ...`), or assertion threshold missed |
| `2` | Usage errors, `assert`, `doctor` | Clap argument error, invalid/unreachable `assert` spec, or credential match in `doctor` |

## Archive storage (`src/archive/`)

Opening a file archive creates parent directories, sets Unix permissions `0o600`, and applies `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, and `busy_timeout = 5000`. One `rusqlite::Connection` sits behind a `Mutex`.

| Table | Columns and indexes | Purpose |
| --- | --- | --- |
| `events` | `id TEXT PRIMARY KEY`, `source`, `at_ms`, `end_ms`, `name`, `trace_id`, `parent_id`, `session_id`, `run_id`, `tree`, `thread`, `agent_id`, `harness`, `outcome`, `cost_nano_usd`, `tokens_in`, `tokens_out`, `tokens_cached`, `attrs_json`, `ref_store`, `ref_locator`; 8 lookup indexes | Permanent deduplicated event log (`INSERT OR IGNORE`) |
| `session_blobs` | `event_id TEXT PRIMARY KEY`, `harness`, `session_id`, `file_path`, `byte_offset`, `compressed_payload BLOB` | Gzip-compressed scrubbed session payloads |
| `session_fts` | `FTS5(event_id UNINDEXED, content)` | Application-managed full-text index (written only on new blob insert) |
| `ingest_cursors` | `source_key TEXT PRIMARY KEY`, `cursor_val`, `updated_at_ms` | Byte-offset and rowid checkpoints |

## Query limits and cost formatting

- `query_events` clamps limits to `filter.limit.unwrap_or(500).min(5000)` ordered `at_ms DESC, id ASC`.
- `stats`, `grep`, and `doctor` page past `5,000` via `query_all_events`.
- `search_sessions` wraps queries in double quotes for literal FTS5 phrase matching, falling back to tokenized `LIKE` on FTS parse errors; limits clamp to `1..=500`.
- `CostSummary` reports `{ known_nano_usd: Option<i64>, unknown_count, display }`. Absent costs stay SQL `NULL` and render as `"unknown"` (never `"$0"`).

## Subcommands

| Command | Positional | Options and defaults |
| --- | --- | --- |
| `index` | None | `--traces-url` (`http://127.0.0.1:10428`), `--gate-logs-dir` (user cache gate logs dir), `--workers-dir` (`~/.cache/sage-workers`), `--claude-root` (`~/.claude-profiles`), `--codex-root` (`~/.codex/sessions`), `--opencode-db` (`~/.local/share/opencode/opencode.db`), `--usage-db` (`~/.sage/data/usage.sqlite`), `--commons-db` (`~/.sage/commons/commons.db`), `--tokens-dir` (`~/.sage/commons/tokens`), `--since <DURATION>` |
| `list` | None | `--source`, `--since`, `--outcome`, `--agent`, `--limit` (`100`) |
| `show` | `<ID>` | None |
| `tail` | None | `--source`, `--interval-ms` (`500`), `--max-polls` (`10`), `--limit` (`50`) |
| `grep` | None | `--name` (required), `--attr <K=V>`, `--since`, `--limit` (`100`) |
| `stats` | None | `--by <FIELD>` (`name`; `name`, `agent`, `model`, `step`, `harness`, `source`), `--since` |
| `diff` | `<ID_A> <ID_B>` | None |
| `assert` | `<SPEC_FILE>` | `--traces-url <URL>` |
| `search` | `<QUERY>` | `--limit` (`20`) |
| `backup` | None | `--to <DIR>` (required), `--keep` (`7`, minimum `1`) |
| `doctor` | None | Same source flags as `index` without `--since` |

`--since` accepts positive integer durations (`ms`, `s`, `m`, `h`, `d`), RFC3339 timestamps, Unix seconds (magnitude `<= 100_000_000_000`), or Unix milliseconds. Fractional durations fail validation.

## Enumerations

- `EventSource`: `span`, `session_event`, `gate_step`, `worker_run`, `wake`, `ledger_row`.
- `Outcome`: `succeeded` (`ok`, `pass`, `passed`, `replied`), `failed` (`error`, `fail`), `cancelled` (`canceled`), `refused` (`denied`), `degraded` (`skipped`), `unknown`.
- `HarnessKind` (`kebab-case`): `claude-code`, `codex`, `opencode`, `antigravity`, `gateway`, `commons`, `bob`, `other`.

## Ingest adapters and backup bounds

- **Spans**: loopback `http`/`https` (`127.0.0.1`, `localhost`, `[::1]`) `GET {base}/select/logsql/query?query=_time:{since} name:* | limit {limit}` (`SPANS_LIMIT = 10_000`); id `span:<span_id>` (SHA-256 prefix fallback).
- **Gates**: `*.log` files with `START`/`END` markers and optional `index.jsonl`; id `gate:<tree-or-filename-key>:<category>:<ordinal>`.
- **Workers**: `<workers-dir>/<run-id>/result.json`; id `run:<run_id>`.
- **Sessions**: recursive `*.jsonl` to depth `6` under Claude/Codex roots (`file:<path>` cursors) plus read-only OpenCode `session_v2`/`session_message` rows; id `session:<harness>:<session_id>:<byte_offset-or-rowid>`.
- **Ledger**: read-only `usage_calls` rows (`id`, `trace_id`, `agent_id`, `model`, `provider`, token counts, `cost_nano_usd` else `cost_usd`, `at_ms` else `created_at`); id `ledger:<id>`. Missing `usage_calls` table on an existing file returns an error.
- **Commons**: read-only `wakes` rows (`body` column never queried); id `wake:<key>`.
- **Backups**: `VACUUM INTO <dest>/trail-<ts_ms>.sqlite` (`0o600`), reopened read-only to verify `events`, `session_blobs`, and `ingest_cursors` counts, pruning oldest `trail-*.sqlite` files beyond `--keep` (default `7`, min `1`).

## Assert specification (`src/assert_engine/`)

Top-level JSON accepts one rule object, an array of rules, or `{"checks": [...]}` (empty suites fail). Both `AssertRule` and `ExpectSpec` use `#[serde(deny_unknown_fields)]`, failing closed with exit `2` when an unrecognized key appears.

Allowed `AssertRule` fields: `name` (non-empty), `why` (non-empty), `source` (event source or `victoriatraces`/`victoria_traces`/`victoria-traces`), `since`, `group_by`, `filter` (`BTreeMap<String, String>`), `expect`, `require_live_traces`.

Allowed `ExpectSpec` fields: `distinct`, `gte`, `lte`, `eq`, `count_gte`, `count_lte` (`count_gte <= count_lte`), `max_p99_ms`, `zero_failures`.

Evaluation inspects up to `5,000` events (`MAX_ASSERT_EVENTS`). Live-trace rules (`require_live_traces: true` or `victoriatraces` source) run a 750 ms TCP connect probe against the loopback URL; missing URLs, non-loopback hosts, or refused connections yield `AssertStatus::SourceUnreachable` (`exit 2`). Status precedence is `SourceUnreachable > Failed > Pass`.

## Attribute allow-list and secret scrubber

`events.attrs` accepts exact keys (`trace_id`, `span_id`, `parent_id`, `session_id`, `run_id`, `tree`, `thread`, `agent_id`, `http.route`, `vcs.ref.head.revision`, `deployment.environment.name`, `resource_attr:service.name`, `resource_attr:service.namespace`, `resource_attr:deployment.environment.name`) plus `gen_ai.`, `sage.`, and `commons.` prefixes. Keys whose full name or final dot-segment matches `authorization`, `auth`, `api_key`, `apikey`, `body`, `completion`, `completions`, `content`, `credential`, `credentials`, `input`, `message`, `messages`, `output`, `password`, `passwd`, `payload`, `prompt`, `secret`, `text`, or `token` are dropped before prefix matching.

`Scrubber` (`src/scrub.rs`) reads visible non-dot files from `--tokens-dir` (whitespace-split, length `>= 6`, longest-first; unreadable folders fail closed) and matches built-in patterns for `sk-ant-...`, `sk-or-...`, `sk-(?:proj-|svcacct-)?...`, `gh[pousr]_...` / `github_pat_...`, `xox[baprs]-...`, `AKIA...`, Telegram bot tokens, PEM private keys, and `Bearer` credentials. Matches become `[REDACTED:<sha256-first-8>]`.
