# How to enforce retention and redaction

This guide shows you how to bound verified SQLite snapshots and keep stored attributes free of secrets.

## Snapshot and prune backups

`sage-trail` keeps a permanent event table and enforces retention at the snapshot layer rather than deleting historical rows:

```sh
trail backup --to /var/backups/trail --keep 7
```

Passing `--keep 0` or targeting an `:memory:` database fails validation immediately, whereas disk backups run `VACUUM INTO <dest>/trail-<ts_ms>.sqlite` under the lock, apply Unix mode `0600`, reopen the snapshot read-only, and verify that `events`, `session_blobs`, and `ingest_cursors` row counts match the live database. Older `trail-*.sqlite` files prune oldest-first by filename timestamp only after verification passes, so lower `--keep` (for instance `--keep 3`) if disk space requires fewer retained snapshots.

## Configure token redaction

Place literal token files (one or more whitespace-separated secrets of at least 6 characters) inside `--tokens-dir` (default `~/.sage/commons/tokens`). Hidden files starting with `.` are skipped.

An absent `--tokens-dir` disables literal token matching without error. If the directory exists but cannot be read, ingestion aborts fail-closed rather than storing unredacted text.

Alongside literal tokens, `Scrubber` applies built-in patterns for Anthropic (`sk-ant-...`), OpenAI (`sk-...`), OpenRouter (`sk-or-...`), GitHub (`gh[pousr]_...`, `github_pat_...`), Slack (`xox[baprs]-...`), AWS (`AKIA...`), Telegram bot tokens, PEM private keys, and `Bearer` headers. Each match becomes `[REDACTED:<sha256-first-8>]` before gzip compression and FTS insertion.

`events.attrs` enforces a second guard: only exact identifying keys and `gen_ai.`, `sage.`, or `commons.` prefixes persist, and final segments such as `prompt`, `message`, `content`, `token`, or `secret` are dropped before consulting the prefix allow-list.

## Audit with `trail doctor`

Run `doctor` with the same `--tokens-dir` used during ingestion to scan `events.attrs` keys and values:

```sh
trail doctor --tokens-dir ~/.sage/commons/tokens
```

Non-zero violations trigger `TrailError::SecretLeak` and exit `2`. Diagnostic output reports row numbers, file bytes, and reachability booleans per local source.

Note that `doctor` scans `events.attrs` without decompressing blobs, because payloads pass through `Scrubber::scrub_json` prior to persisting. Read the [CLI and storage reference](../reference/cli-and-storage.md) for the exact regex list and attribute allow-list.
