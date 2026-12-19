# sage-trail

`sage-trail` is a local-only history CLI (`trail` binary, ADR-0056) that
archives, indexes, queries, diffs, asserts, searches, and backs up one
permanent SQLite history over traces, agent sessions, gate runs, worker
runs, usage-ledger rows, and Commons wakes — answering *what happened, why,
and what did it cost* without ever modifying an upstream store or opening a
listening socket.

- **Permanent archive** — `~/.sage/data/trail.sqlite` (WAL, `0o600`) holding
  `events`, gzip-compressed `session_blobs`, an FTS5 `session_fts` index, and
  `ingest_cursors`; ingestion is idempotent on stable `Event.id`.
- **Secret-safe storage** — session payloads are scrubbed before compression
  and indexing (`[REDACTED:<sha256-first-8>]`); `events.attrs` persists only
  an allow-list of identifying keys, never free-text bodies.
- **Honest accounting** — unknown cost is `NULL` / `"unknown"`, never `0`;
  `stats` reports exact `p50`/`p90`/`p99`/`max` latency and cost.
- **Fail-closed assertions** — `trail assert` exits `0` (pass), `1`
  (assertion failed), or `2` (required source unreachable or invalid).

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontFamily": "Berkeley Mono, JetBrains Mono, IBM Plex Mono, ui-monospace, Consolas, monospace", "primaryColor": "#fafaf7", "primaryTextColor": "#1a1a1a", "primaryBorderColor": "#1a1a1a", "lineColor": "#3a3a3a", "secondaryColor": "#efefe7", "tertiaryColor": "#e2e2da"}}}%%
flowchart LR
  CLI[trail CLI] --> ING[run_index adapters + Scrubber]
  VT[VictoriaTraces loopback] --> ING
  GL[Gate logs + index.jsonl] --> ING
  WK[workers result.json] --> ING
  SS[Session JSONL + opencode.db] --> ING
  LD[usage.sqlite read-only] --> ING
  CM[commons.db wakes] --> ING
  ING --> ARC[(trail.sqlite events, blobs, cursors)]
  CLI --> READ[Query, search, assert fast fail-closed]
  CLI --> BAK[Backup VACUUM INTO + verify + prune]
  READ --> ARC
  BAK --> ARC
```

## Quick start

```sh
cargo build --release            # builds the `trail` binary (src/bin/trail.rs)
# 1. Refresh the archive from every configured source (idempotent):
./target/release/trail index
# 2. Inspect recent history:
./target/release/trail list --source span --since 24h --limit 20
./target/release/trail show <run-id>
# 3. Find a session phrase and measure cost/latency:
./target/release/trail search "unique phrase"
./target/release/trail stats --by model --since 7d
# 4. Compare two runs and gate on declarative bounds:
./target/release/trail diff <id-a> <id-b>
./target/release/trail assert checks.json        # exit 0 / 1 / 2
# 5. Verify secrets never persisted, and snapshot the archive:
./target/release/trail doctor
./target/release/trail backup --to ~/backups --keep 7
```

Global flags: `--db <PATH>` (env `TRAIL_DB`, default
`~/.sage/data/trail.sqlite`) and `--json` (JSON on stdout instead of tables).
All eleven subcommands: `index`, `list`, `show`, `tail`, `grep`, `stats`,
`diff`, `assert`, `search`, `backup`, `doctor`. See
[CLI and storage reference](docs/reference/cli-and-storage.md).

## Docs

- [Documentation index](docs/index.md) — Diátaxis entry point (tutorials,
  how-to guides, reference, explanation).
- [Knowledge map](docs/knowledge-map/) — the
  [end-to-end summary](docs/knowledge-map/sage-trail-summary.md) and the
  [4-view knowledge map](docs/knowledge-map/sage-trail-knowledge-map.md).
- [`SPEC.md`](SPEC.md) is the ADR-0056 specification; `Cargo.toml` declares
  package `sage-trail` `0.1.0` with library `sage_trail` and binary `trail`.

## License & Attribution

Licensed under the [Apache License, Version 2.0](LICENSE) with mandatory
attribution preserved in [`NOTICE`](NOTICE) — Copyright 2026 Nelson D'Souza
(Dsouza Data Labs).
