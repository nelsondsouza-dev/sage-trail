# How-to guides

How-to guides are task-oriented: each one assumes you already know the
basics and want to accomplish a specific outcome.

- [Ingest sessions and search them](how-to-ingest-sessions-and-search.md) —
  configure the trace, gate, worker, session, ledger, and Commons adapters;
  run an idempotent incremental index; and search the scrubbed session
  full-text index.
- [Enforce retention and redaction](how-to-enforce-retention-and-redaction.md) —
  bound verified backups with `--keep`, prune in filename-timestamp order,
  and make secret handling fail closed with the tokens directory and
  `trail doctor`.

For a guided first run, start with the [tutorials](../tutorials/index.md).
