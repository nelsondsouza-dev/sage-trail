# sage-trail documentation

`sage-trail` archives operational history from local traces, gate logs, worker runs, agent sessions, usage ledgers, and Commons wakes into one SQLite WAL database. It publishes the `sage_trail` library (`src/lib.rs`) and the `trail` binary (`src/bin/trail.rs`).

| Section | Focus | Links |
| --- | --- | --- |
| Tutorials | Guided walkthrough from an empty directory | [Learn sage-trail](tutorials/learn-sage-trail.md) |
| How-to guides | Task recipes for ingest, search, backup, and redaction | [Ingest sessions and search them](how-to/how-to-ingest-sessions-and-search.md), [Enforce retention and redaction](how-to/how-to-enforce-retention-and-redaction.md) |
| Reference | Subcommands, flags, exit codes, schemas, and patterns | [CLI and storage reference](reference/cli-and-storage.md) |
| Explanation | Local-only invariants, SQLite WAL tradeoffs, and boundaries | [Architecture and design](explanation/architecture-and-design.md) |
| Defaults | Runtime paths and database modes | Archive `~/.sage/data/trail.sqlite` (`0600`), global `--json` flag |
