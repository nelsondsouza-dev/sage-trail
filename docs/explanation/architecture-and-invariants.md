# Architecture and invariants

`sage-trail` exists to answer three questions from local history: *what
happened, why, and what did it cost?* It does so by copying identifying
history from many local producers into one permanent SQLite archive, then
offering read-only query, comparison, assertion, search, and backup over
that copy. This page explains why the pieces are shaped this way and which
invariants the implementation relies on.

## System shape

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontFamily": "Berkeley Mono, JetBrains Mono, IBM Plex Mono, ui-monospace, Consolas, monospace", "primaryColor": "#fafaf7", "primaryTextColor": "#1a1a1a", "primaryBorderColor": "#1a1a1a", "lineColor": "#3a3a3a", "secondaryColor": "#efefe7", "tertiaryColor": "#e2e2da"}}}%%
flowchart TB
  OP[Operator] --> CLI[trail CLI]
  SRC[Upstream sources] --> IDX[Ingest orchestrator]
  CLI --> IDX
  IDX --> SCR[Scrubber and allow-list]
  SCR --> ARC[(Trail archive)]
  CLI --> QRY[Query, stats, diff, search]
  CLI --> ASR[Assert engine]
  CLI --> BKP[Backup verify and prune]
  QRY --> ARC
  ASR --> ARC
  BKP --> ARC
```

The upstreams are loopback VictoriaTraces, ship-gate logs, worker result
directories, Claude/Codex session files, the opencode database, the usage
ledger, and the Commons wake table. The archive is the only durable output;
there is no server process, no remote API, and no write path back upstream.

## Invariants

### 1. Local-only, read-only upstreams

The binary has no `serve` subcommand and never opens a listening socket.
SQLite upstreams open with `OpenFlags::SQLITE_OPEN_READ_ONLY`; the
end-to-end ingest test reads the fixture bytes before and after indexing and
asserts they are unchanged. Span queries validate the URL scheme and host:
only `127.0.0.1`, `localhost`, and `[::1]` are accepted. A non-loopback host
is a fatal validation error, not a warning.

The distinction between *unreachable* and *invalid* matters:

- `index` treats a loopback-but-down VictoriaTraces as a warning so the
  local sources still index; it treats a non-loopback URL as fatal.
- `doctor` records reachability as booleans and still succeeds (unless
  secrets are found).
- `assert` treats an unreachable or unconfigured required source as
  `SourceUnreachable` (exit `2`), never as a pass.

### 2. One private, durable archive

The default archive is `~/.sage/data/trail.sqlite`. Opening it creates
parent directories, applies WAL journal mode, `synchronous = NORMAL`,
foreign keys on, and a 5,000 ms busy timeout, and sets Unix mode `0o600`.
One `rusqlite::Connection` is wrapped in a `Mutex`, making `TrailArchive`
`Send + Sync` while every method takes `&self`. That design deliberately
trades concurrent read throughput for a simple, panic-tolerant local
process; a poisoned mutex guard is recovered rather than bricking the
archive.

Four tables carry all state: `events` (one row per event plus eight
lookup indexes), `session_blobs` (gzip payloads keyed by event id),
`session_fts` (FTS5 over scrubbed session text), and `ingest_cursors`
(per-source progress). The schema is created idempotently with
`CREATE TABLE IF NOT EXISTS`; this crate contains no separate migration
framework.

### 3. Idempotent ingestion on stable identities

Every adapter derives a deterministic event id:

| Source | Event id |
| --- | --- |
| Span | `span:<span_id>` (SHA-256 prefix fallback) |
| Gate step | `gate:<tree-or-filename>:<category>:<ordinal>` |
| Worker run | `run:<run_id>` |
| Session line | `session:<harness>:<session_id>:<byte_offset>` |
| opencode row | `session:<harness>:<session_id>:<rowid>` |
| Ledger row | `ledger:<id>` |
| Commons wake | `wake:<mention-or-id>` |

`insert_event` uses `INSERT OR IGNORE` on `events.id`, so replaying any
source is a no-op. Incremental session reads add a second layer: Claude and
Codex files resume from a `file:<path>` byte offset, and opencode tables
resume from `opencode:rowid:<table>` cursors. If a session file shrinks
below its saved offset, the adapter re-reads from zero and reports the path
in `shrunk_files` rather than silently skipping history.

The session-blob path is idempotent at both layers: the blob uses
`INSERT OR IGNORE`, and the FTS row is written only when the blob row was
newly inserted. Replaying an event can therefore never duplicate search
hits, even if the payload text changed upstream.

### 4. Scrub before persist, then restrict attributes

Secrets are removed before durable storage, not on read:

1. Literal tokens from `--tokens-dir` (visible files, whitespace-split,
   at least 6 characters) are applied longest-first.
2. Built-in regexes cover Anthropic, OpenAI, OpenRouter, GitHub, Slack, AWS,
   Telegram, PEM private keys, and `Bearer` headers.
3. Replacements are deterministic: `[REDACTED:<sha256-first-8>]`.
4. Session JSON is scrubbed recursively, including object keys, *before*
   gzip compression and FTS indexing.

This ordering is the reason `trail doctor` can inspect only `events.attrs`
and still make a meaningful guarantee about session text: blobs and the FTS
index are downstream of the scrubber. The attribute allow-list is a second,
independent barrier. `events.attrs` accepts only identifying keys plus the
`gen_ai.`, `sage.`, and `commons.` prefixes, and rejects free-text or
credential-ish final segments (`prompt`, `message`, `content`, `token`,
`secret`, and similar) *before* consulting the allow-list. A permissive
prefix therefore cannot smuggle a message body into attributes.

There are deliberate limits to this claim. The ledger and Commons index
adapters construct a default scrubber, so their fields are checked against
built-in patterns but not against literal tokens from `--tokens-dir` when
driven by `trail index`; gate adapters apply no scrubber at all. `doctor`
scans attributes only, not decompressed blobs. These are implementation
boundaries, not silent guarantees.

### 5. Honest cost and exact observed statistics

Cost is `Option<i64>` nano-USD. `None` means *unknown* and is stored as SQL
`NULL`; it is never coerced to zero. Human output renders `unknown`, JSON
renders `null`, and stats keeps `known_nano_usd` separate from
`unknown_count`. This prevents the common dashboard lie where missing
pricing looks free.

Stats group events by name, agent, model, step, harness, or source, then
compute `p50`, `p90`, `p99`, and `max` with an exact nearest-rank selection
over the observed, non-negative durations. Known costs are summed; unknown
costs increment a counter and append `(+N unknown)` to the display. If no
duration was observed, the percentile fields are `None`, not zero.

`stats`, `grep`, and `doctor` deliberately page past the archive's 5,000-row
per-query cap to see all matching events. That favors exact local answers
over streaming or bounded-memory aggregation; the archive is local and the
expected data volume is a single operator's history.

### 6. Assertions fail closed

`trail assert` is a declarative gate, so its defaults are conservative:

- Every rule must have a non-empty `name` and a non-empty `why` citing the
  rule's origin.
- An unreadable or invalid spec exits `2`.
- A rule requiring live traces performs a TCP probe of the loopback host
  before evaluating; a missing URL or refused connection is
  `SourceUnreachable`, never a pass.
- Overall status precedence is `SourceUnreachable` > `Failed` > `Pass`.
- Exit codes are `0` pass, `1` assertion failed, `2` unreachable/invalid.

The distinct/group-by check is existential: a grouped rule passes if at
least one group satisfies the bound. This is useful for “some trace showed
three services” checks, but it is weaker than “every trace showed three
services”; the detail text reports the strongest group on failure, and
callers who need universal quantification must shape the filter or use
per-group rules.

### 7. Backups are verified snapshots, not copies

`trail backup` writes `VACUUM INTO <dest>/trail-<ts_ms>.sqlite`, not a raw
file copy. It holds the connection lock across snapshot, permission change,
and verification, sets mode `0o600`, reopens the snapshot read-only, and
requires the `events`, `session_blobs`, and `ingest_cursors` counts to match
the live archive. Only then does it prune older `trail-*.sqlite` files.
`--keep` defaults to 7, must be at least 1, and in-memory archives are
refused.

Retention is therefore a backup-retention policy. No command deletes
events from the archive; the “permanent” archive is permanent by absence of
a deletion surface, not by an enforced TTL.

### 8. Rust quality baseline

The crate uses edition 2021, `#![forbid(unsafe_code)]`,
`#![deny(clippy::unwrap_used)]`, `thiserror` in the library, and `anyhow`
in the `trail` binary. Errors from the library are typed (`TrailError`);
the binary prints `trail: {error:#}` and returns a failure exit code.
Output is plain ASCII (no emojis), and every query is parameterized.

## Data lifecycle in one pass

1. `run_index` calls adapters in a fixed order: spans, gates, workers,
   sessions, ledger, Commons.
2. Missing directories/databases are skipped; adapter errors become
   warnings where the orchestrator allows partial success.
3. Each adapter parses upstream data into `Event` values, scrubs
   identifying fields where applicable, and inserts through
   `insert_event`.
4. Session adapters additionally write a scrubbed gzip blob and its FTS
   text in one transaction, then advance the byte/rowid cursor.
5. Query surfaces read the archive: `list`/`show` by filters and
   identifiers, `grep` over span events, `stats` by dimension, `diff` by
   paired `(source, name)` rows, and `search` over FTS5.
6. `assert` and `doctor` read the archive to make a pass/fail decision;
   `backup` reads it to produce and verify a snapshot.

## Trade-offs and consequences

- **Single connection, single process.** A mutex-serialized connection is
  simple and safe; it is not built for concurrent writers or a shared
  network service.
- **Allow-list over fidelity.** Attributes are intentionally lossy. Message
  bodies live only in scrubbed session blobs, not in the searchable event
  row.
- **Standalone FTS table.** `session_fts` is application-managed with no
  triggers; correctness depends on the insert path, which writes the FTS
  row only with a new blob.
- **Permanent history.** There is no event-pruning command and no
  compaction policy beyond backup pruning; operators own archive growth.
- **Local trust model.** File mode `0o600` protects the archive on a
  multi-user host, but there is no encryption at rest, authentication, or
  authorization layer.
- **Polling, not streaming.** `tail` polls the archive a bounded number of
  times; it is not a subscription or a daemon.
- **Exactness over scale.** Stats and grep materialize all matching events
  (paging past 5,000) to keep percentile and matching semantics exact.

## Failure modes worth knowing

| Symptom | Cause | Observed behavior |
| --- | --- | --- |
| `traces URL host must be loopback` | Non-loopback `--traces-url` | Fatal validation error |
| `warning: traces unreachable` | Loopback port closed | `index` continues; `assert` exits `2` if that source is required |
| `secret detected in stored archive` | Stored attribute matches a pattern | `doctor` exits `2` |
| `backup keep_max must be at least 1` | `--keep 0` | Validation error |
| `backup verification mismatch` | Snapshot counts differ | Backup command fails |
| `shrunk <path>` | Session file shorter than cursor | Re-read from offset `0` |
| `no hits` for a planted secret | Secret was redacted before FTS | Expected; search cannot recover it |
| `assert ... source_unreachable` | Missing/refused live traces | Exit `2` |
| `assert ... must cite its origin` | Missing/blank `why` | Validation error, exit `2` |

## How the tests pin these invariants

- `tests/e2e_trail_ingest.rs` drives every adapter against a loopback mock,
  asserts the 16-event/7-blob/4-cursor fixture, checks that read-only
  upstream bytes are unchanged, verifies scrubbed blobs and non-searchable
  secrets, confirms the second index run adds zero, appends one session line
  to prove delta ingestion, and finally injects a secret to prove `doctor`
  fails closed.
- `tests/e2e_trail_cli.rs` drives the compiled binary: index/list/show,
  stats with an unknown-cost bucket that must not render `$0`, diff
  duration/cost deltas, FTS search, all three assert exit codes, and
  `backup --keep 2` pruning with `0o600` permissions.
- Unit tests in `src/archive.rs`, `src/query.rs`, `src/scrub.rs`,
  `src/types.rs`, `src/assert_engine.rs`, and `src/ingest/*` cover pragmas,
  idempotency, allow-list rejection, scrubber idempotency/deep JSON,
  percentile math, diff pairing, FTS fallback, loopback validation, cursor
  shrink handling, and assert status precedence.

## Open questions

- Should the ledger and Commons CLI adapters receive the tokens-directory
  scrubber (as their library-level parse functions allow), and should gate
  logs be scrubbed at all?
- Should `doctor` decompress session blobs and re-scan them, or is
  scrub-before-store sufficient by design?
- How should the schema evolve once it changes? The crate currently only
  creates tables idempotently and has no migration mechanism.
- Should `stats`/`grep`/`doctor` stream or bound their full-archive scans
  instead of paging through every match?
- Should `show` cap how many one-hop related events it follows, and should
  `show`'s identifier expansion have an explicit bound?
- Is unbounded event growth acceptable indefinitely, or should a future
  command add archive compaction or export?
