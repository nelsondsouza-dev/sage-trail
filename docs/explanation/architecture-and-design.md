# Architecture and design

Operational history across traces, sessions, gate runs, worker outputs, and model billing scatters easily across ephemeral logs and tool-specific stores. Consolidating those streams into one embedded ledger lets an operator inspect, compare, and gate runs offline without modifying upstream producers or running a daemon.

```mermaid
flowchart TB
  CLI[trail CLI] --> IDX[Ingest orchestrator]
  SRC[Local sources] --> IDX
  IDX --> SCR[Scrubber and allow-list]
  SCR --> ARC[(trail.sqlite WAL)]
  CLI --> QRY[Query, stats, diff, search]
  CLI --> ASR[Assert engine]
  CLI --> BKP[Backup and doctor]
  QRY --> ARC
  ASR --> ARC
  BKP --> ARC
```

## Local-only and read-only boundary

The executable exposes no `serve` command and binds no listening socket. Upstream SQLite files (`usage.sqlite`, `commons.db`, `opencode.db`) open strictly with `SQLITE_OPEN_READ_ONLY`, ensuring indexing never takes write locks or alters producer state. Trace ingestion enforces loopback host validation (`127.0.0.1`, `localhost`, `[::1]`) so credentials or queries never leave the host.

Handling unreachable inputs distinguishes between informational indexing and declarative gating:

- `trail index` logs a warning when a loopback trace collector is down so local files still archive, while rejecting non-loopback URLs outright.
- `trail doctor` records per-source reachability booleans and exits `0` unless stored attributes violate redaction rules.
- `trail assert` treats an unreachable or unconfigured live-trace dependency as `SourceUnreachable` (`exit 2`), never as a passing check.

## Idempotent ingestion and shrinking files

Every adapter derives a deterministic `Event.id` (`span:<id>`, `gate:<tree>:<category>:<ordinal>`, `run:<id>`, `session:<harness>:<session>:<offset>`, `ledger:<id>`, `wake:<key>`) and inserts via `INSERT OR IGNORE`. Re-running `trail index` over unchanged directories produces zero new rows.

Session JSONL files stream incrementally using saved `file:<path>` byte offsets in `ingest_cursors`. Should a source file shrink below its recorded offset (for example after log truncation), the adapter resets the cursor to `0`, re-reads from the start, and flags the file in `shrunk_files` instead of silently skipping lines. Because `session_fts` receives rows only when a `session_blobs` insert succeeds, replaying an already-indexed event never duplicates full-text hits.

## Scrub-before-index and attribute filtering

Secrets are stripped before anything durable hits disk. Literal tokens from `--tokens-dir` (longest-first) and built-in regex patterns rewrite matched secrets to `[REDACTED:<sha256-first-8>]` inside `Scrubber::scrub_json` before gzip compression or FTS5 indexing.

`events.attrs` enforces an orthogonal barrier: final key segments matching secret or body names (`prompt`, `message`, `content`, `token`, `secret`) are rejected before checking the allow-list, preventing permissive prefixes like `gen_ai.` from smuggling raw conversation bodies into attributes. Ledger and Commons index adapters run the built-in scrubber patterns without loading `--tokens-dir`, and `trail doctor` inspects `events.attrs` rather than decompressing `session_blobs`.

## Honest nullable costs and exact percentiles

Missing provider pricing stays `Option<i64>` (`NULL` in SQLite) and renders as `"unknown"`. Collapsing missing costs to `$0` would disguise unpriced items as free. `stats` reports `known_nano_usd` alongside `unknown_count`, computing exact nearest-rank `p50`, `p90`, `p99`, and `max` durations by paging through all matching rows past the 5,000-row cap.

## Fail-closed assertions and verified snapshots

`AssertRule` and `ExpectSpec` use `#[serde(deny_unknown_fields)]` so typos or obsolete keys in a JSON spec abort immediately rather than falling back to permissive defaults. Grouped `distinct` checks use existential semantics (succeeding if at least one group satisfies the bound) and report the strongest group on failure.

Snapshots use `VACUUM INTO` under the mutex rather than raw file copies, apply mode `0o600`, reopen read-only to confirm identical `events`, `session_blobs`, and `ingest_cursors` row counts, and prune older snapshots only after verification succeeds.

## SQLite WAL tradeoffs

`TrailArchive` wraps a single `rusqlite::Connection` in a `Mutex` with `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, and a 5,000 ms `busy_timeout`, restricting the database to mode `0o600`. Serializing writes in one process trades multi-writer concurrency for straightforward lock-free reads and deterministic snapshot verification. Retention lives at the snapshot layer via `--keep`, capping single-call row reads at 5,000 and FTS search results at 500.
