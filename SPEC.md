# sage-trail Specification (ADR-0056)

Standalone archival, indexing, query, diff, assertion, search, and verified backup CLI answering:
what happened, why, and what did it cost across traces, agent sessions, gate runs, worker runs, usage ledger rows, and Commons wakes.

## Hard Architectural Rules

1. Local-only operation:
   - Never open a listening socket (`serve` does not exist).
   - Never modify upstream stores (`usage.sqlite`, `commons.db`, `opencode.db`, `~/.claude-profiles`, `~/.codex`, `~/.cache/ship-gate`, `~/.cache/sage-workers`). SQLite upstream sources open strictly with `SQLITE_OPEN_READ_ONLY`.
   - Span queries to VictoriaTraces refuse any non-loopback host (`127.0.0.1`, `localhost`, `[::1]`).
2. Permanent SQLite archive (`~/.sage/data/trail.sqlite`):
   - Created with WAL journal mode, `foreign_keys = ON`, `busy_timeout = 5000`, and Unix file permissions `0o600`.
   - Idempotent ingestion keyed on stable `Event.id` (`INSERT OR IGNORE`) plus `ingest_cursors`.
   - Session payloads are compressed with gzip (`flate2`) in `session_blobs` and indexed in `session_fts` (FTS5) AFTER secret scrubbing.
   - `Event.attrs` only persists allow-listed identifying attribute keys (`trace_id`, `span_id`, `parent_id`, `session_id`, `run_id`, `tree`, `thread`, `agent_id`, `gen_ai.*`, `sage.*`, `commons.*`, `http.route`, `resource_attr:service.name`, `deployment.environment.name`, `vcs.ref.head.revision`). Free-text message bodies never appear in `Event.attrs`.
3. Secret scrubbing & verification:
   - `Scrubber` loads token files from `<tokens_dir>` (failing closed if the directory exists and is unreadable) plus built-in credential regexes (Anthropic, OpenAI, OpenRouter, GitHub, Slack, AWS, Telegram bot token, PEM private keys, Bearer headers).
   - Replaced deterministically with `[REDACTED:<sha256_first8>]`.
   - `trail doctor` scans stored `events.attrs` and fails with `TrailError::SecretLeak` if any secret pattern matches.
4. Honest cost & latency accounting:
   - `cost_nano_usd: Option<i64>` (`None` = SQL `NULL` = unknown cost, formatted as `"unknown"` in reports, NEVER `0`).
   - Stats compute exact `p50`, `p90`, `p99`, and `max` latency and cost distributions over observed samples.
5. `assert` exit codes (fail closed):
   - Exit `0`: all checks pass.
   - Exit `1`: at least one check assertion failed.
   - Exit `2`: any required source was unreachable or invalid (never treated as pass).
6. Online backups (`trail backup`):
   - Writes `VACUUM INTO <dest>/trail-<ts_ms>.sqlite` with `0o600` permissions, reopens read-only to verify row counts (`events`, `session_blobs`, `ingest_cursors`), and prunes older backups beyond `keep_max`.
7. Rust quality baseline:
   - Edition 2021, `#![forbid(unsafe_code)]`, `#![deny(clippy::unwrap_used)]`, `thiserror` in library, `anyhow` in `trail` binary, zero emojis.
