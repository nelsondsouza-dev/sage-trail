# sage-trail

`sage-trail` is a local history CLI (`trail`) that archives, indexes, searches, diffs, asserts, and backs up operational records from traces, sessions, gate runs, worker runs, and usage databases into one SQLite file. It never opens a listening socket and always opens upstream SQLite databases read-only.

This is one of the tools I built for Sage, my personal assistant. [How Sage works](https://www.nelsondsouza.dev/work/sage).

```mermaid
flowchart LR
  CLI[trail CLI] --> ING[Ingest adapters and Scrubber]
  VT[Loopback traces] --> ING
  GL[Gate logs] --> ING
  WK[Worker results] --> ING
  SS[Session JSONL and opencode] --> ING
  LD[Usage ledger read-only] --> ING
  CM[Commons wakes read-only] --> ING
  ING --> ARC[(trail.sqlite WAL)]
  CLI --> READ[Query, search, assert]
  CLI --> BAK[Backup VACUUM INTO]
  READ --> ARC
  BAK --> ARC
```

## Install

**Homebrew (macOS Apple Silicon & Linux):**

```sh
brew tap nelsondsouza-dev/tap
brew install sage-trail
```

**Prebuilt binaries:** Download the archive for your platform and verify it with `SHA256SUMS.txt` on the [GitHub Releases](https://github.com/nelsondsouza-dev/sage-trail/releases) page.

**Cargo ([crates.io](https://crates.io/crates/sage-trail)):**

```sh
cargo binstall sage-trail
# or build from crates.io:
cargo install sage-trail
```

## Quick start

Build the binary and run the local test suite:

```sh
cargo build --bin trail
CARGO_BUILD_JOBS=1 cargo test -- --test-threads=1
```

Create a temporary workspace, ingest a local fixture, search sessions, run a declarative assertion, and take a verified backup:

```sh
TRAIL_TMP="$(mktemp -d)"
DB="$TRAIL_TMP/trail.sqlite"
mkdir -p "$TRAIL_TMP/tokens" "$TRAIL_TMP/workers/run-a" "$TRAIL_TMP/claude"

cat > "$TRAIL_TMP/workers/run-a/result.json" <<'EOF'
{"id":"run-a","mode":"worker","model":"demo-model","exit_code":0,"wall_s":0.25,"est_cost_usd":0.0035,"started_at":"2026-12-19T10:00:00Z","agent_id":"agent-a","tokens":{"input":10,"output":5,"cached":2}}
EOF
cat > "$TRAIL_TMP/claude/session.jsonl" <<'EOF'
{"type":"user","sessionId":"demo-session","timestamp":"2026-12-19T10:02:00Z","message":{"role":"user","content":"remember zebra-lantern finds the archive"}}
EOF

./target/debug/trail --db "$DB" index \
  --traces-url http://127.0.0.1:1 \
  --gate-logs-dir "$TRAIL_TMP/none" --workers-dir "$TRAIL_TMP/workers" \
  --claude-root "$TRAIL_TMP/claude" --codex-root "$TRAIL_TMP/none" \
  --opencode-db "$TRAIL_TMP/none.db" --usage-db "$TRAIL_TMP/none.sqlite" \
  --commons-db "$TRAIL_TMP/none.db" --tokens-dir "$TRAIL_TMP/tokens"

./target/debug/trail --db "$DB" search zebra-lantern
./target/debug/trail --db "$DB" stats --by model --since 30d
./target/debug/trail --db "$DB" backup --to "$TRAIL_TMP/backups" --keep 7
rm -rf "$TRAIL_TMP"
```

## Capabilities

- Permanent SQLite WAL archive (`~/.sage/data/trail.sqlite`, mode `0600`) with idempotent `INSERT OR IGNORE` ingestion and byte-offset/rowid cursors.
- Secret scrubbing (`[REDACTED:<sha256-first-8>]`) before gzip compression and FTS5 indexing, paired with a strict `events.attrs` allow-list and `trail doctor` leak checks.
- Nullable nano-USD cost tracking that reports unknown costs as `"unknown"` rather than `$0`, plus exact `p50`/`p90`/`p99`/`max` latency percentiles.
- Fail-closed declarative assertions (`trail assert`) exiting `0` on pass, `1` on failed check, and `2` on invalid specs, unknown JSON fields, or unreachable live trace endpoints.

## Development and checks

Run the local CI script before opening a pull request:

```sh
./scripts/ci.sh
```

All changes to `main` go through a pull request reviewed by `@nelsondsouza-dev` (`.github/CODEOWNERS`).

## Docs

- [Documentation index](docs/index.md)
- [Tutorials](docs/tutorials/index.md): [Walkthrough](docs/tutorials/learn-sage-trail.md)
- [How-to guides](docs/how-to/index.md): [Ingest and search](docs/how-to/how-to-ingest-sessions-and-search.md), [Retention and redaction](docs/how-to/how-to-enforce-retention-and-redaction.md)
- [Reference](docs/reference/index.md): [CLI and storage](docs/reference/cli-and-storage.md)
- [Explanation](docs/explanation/index.md): [Architecture and design](docs/explanation/architecture-and-design.md)

## License

Licensed under the [Apache License, Version 2.0](LICENSE) with attribution preserved in [NOTICE](NOTICE).
