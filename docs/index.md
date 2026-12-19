# sage-trail documentation

`sage-trail` is the standalone local history archive, query, diff, assert,
search, and verified-backup CLI of **ADR-0056**. One permanent SQLite archive
(`~/.sage/data/trail.sqlite`) answers *what happened, why, and what did it
cost* across trace spans, agent sessions, ship-gate steps, worker runs,
usage-ledger rows, and Commons wakes. It never opens a listening socket and
never mutates an upstream store: SQLite sources open with
`SQLITE_OPEN_READ_ONLY`, and span queries accept only loopback
VictoriaTraces hosts.

This tree follows [Diátaxis](https://diataxis.fr): learn by doing in the
tutorials, solve a task in the how-to guides, look up exact facts in the
reference, and understand why in the explanation.

## Tutorials

- [Tutorial index](tutorials/index.md)
- [Learn sage-trail](tutorials/learn-sage-trail.md) — build the `trail`
  binary, ingest a small local fixture, then list, show, diff, search, assert,
  back up, and doctor the archive end to end.

## How-to guides

- [How-to index](how-to/index.md)
- [Ingest sessions and search them](how-to/how-to-ingest-sessions-and-search.md)
  — point the adapters at Claude/Codex/opencode/gate/worker/ledger/Commons
  sources, ingest incrementally, and search the scrubbed FTS5 index.
- [Enforce retention and redaction](how-to/how-to-enforce-retention-and-redaction.md)
  — keep the 7-backup cap, verify a backup, and make redaction fail closed
  with `trail doctor` and the tokens directory.

## Reference

- [Reference index](reference/index.md)
- [CLI and storage](reference/cli-and-storage.md) — every subcommand, flag,
  default path, exit code, the SQLite schema, the attribute allow-list, and
  the scrubber patterns, exactly as implemented.

## Explanation

- [Explanation index](explanation/index.md)
- [Architecture and invariants](explanation/architecture-and-invariants.md) —
  the local-only boundary, idempotent ingestion, scrub-before-index, honest
  cost, and fail-closed assertion design decisions.

## Knowledge map

- [End-to-end summary](knowledge-map/sage-trail-summary.md)
- [4-view knowledge map](knowledge-map/sage-trail-knowledge-map.md)

## Source of truth

[`SPEC.md`](../SPEC.md) is the ADR-0056 specification. [`Cargo.toml`](../Cargo.toml)
declares package `sage-trail` `0.1.0`: library `sage_trail` (`src/lib.rs`)
and binary `trail` (`src/bin/trail.rs`). The library uses `thiserror`,
the binary uses `anyhow`, and the crate forbids unsafe code and denies
`clippy::unwrap_used`.
