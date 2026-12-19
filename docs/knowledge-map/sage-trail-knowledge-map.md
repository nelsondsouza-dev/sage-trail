# sage-trail Knowledge Map

A four-view map of `sage-trail` `0.1.0`: what it means, where it lives, how it
behaves, and how it is operated. Every statement is grounded in `src/`,
`tests/`, `Cargo.toml`, or `SPEC.md`. Read the
[end-to-end summary](sage-trail-summary.md) for the narrative version.

## How to use this map

| View | Question it answers | Best for |
| --- | --- | --- |
| 1. Conceptual | What is this system, in one picture? | Orientation, onboarding |
| 2. Structural | Which code and data own each responsibility? | Navigation, change planning |
| 3. Behavioral | What happens, in what order, on each command? | Debugging, correctness review |
| 4. Operational | How is it configured, verified, and kept safe? | Running it, CI gates, incidents |

## At a glance

| Fact | Value |
| --- | --- |
| Package / binary | `sage-trail` 0.1.0 / `trail` |
| Library | `sage_trail` (`src/lib.rs`) |
| Entry point | `src/bin/trail.rs` → `cli::run` → `cli::run_cli` |
| Subcommands | `index`, `list`, `show`, `tail`, `grep`, `stats`, `diff`, `assert`, `search`, `backup`, `doctor` |
| Archive | `~/.sage/data/trail.sqlite` (override `--db` / `TRAIL_DB`) |
| Tables | `events`, `session_blobs`, `session_fts`, `ingest_cursors` |
| Inputs | Loopback VictoriaTraces, gate logs, worker results, Claude/Codex sessions, opencode DB, usage ledger, Commons wakes |
| Guarantees | Local-only, read-only upstreams, idempotent ingest, scrub-before-index, unknown cost ≠ 0, fail-closed assert |
| Verification | `cargo test --offline -- --test-threads=1` (the task's prescribed command) |

## View 1 — Conceptual

`sage-trail` is a one-way history copier and question answerer. Producers
write their own stores; the CLI reads them, reduces them to identifying
events, makes the events safe to keep, and stores them in one local archive.
Queries never need the upstreams again.

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontFamily": "Berkeley Mono, JetBrains Mono, IBM Plex Mono, ui-monospace, Consolas, monospace", "primaryColor": "#fafaf7", "primaryTextColor": "#1a1a1a", "primaryBorderColor": "#1a1a1a", "lineColor": "#3a3a3a", "secondaryColor": "#efefe7", "tertiaryColor": "#e2e2da"}}}%%
flowchart LR
  OP[Operator] --> CLI[trail CLI]
  SRC[Upstream sources<br/>traces, gates, workers,<br/>sessions, ledger, wakes] --> IDX[Ingest]
  CLI --> IDX
  IDX --> SCR[Scrub and restrict]
  SCR --> ARC[(Trail archive)]
  CLI --> QRY[Query and search]
  CLI --> ASR[Assert]
  CLI --> BKP[Backup]
  QRY --> ARC
  ASR --> ARC
  BKP --> ARC
  QRY --> ANS[What happened,<br/>why, and what it cost]
```

Core concepts:

- **Event** — the atomic history row: source, time range, name, identifiers,
  harness, outcome, optional cost/tokens, allow-listed attributes, and a
  pointer back to the upstream record.
- **Source** — where the event came from: `span`, `session_event`,
  `gate_step`, `worker_run`, `wake`, or `ledger_row`.
- **Archive** — the only durable output; events plus scrubbed session
  payloads, a search index, and cursors.
- **Scrub** — deterministic removal of secrets before persistence.
- **Assert** — a policy gate over the archive, not over the upstreams
  (except the optional live-traces probe).
- **Backup** — a verified snapshot with a bounded number of retained files.

What the system deliberately is not: a server, a collector daemon, a
metrics backend, an upstream writer, a remote-sync tool, or an
authentication boundary.

## View 2 — Structural

### Module ownership

| Module | Owns | Reads from | Used by |
| --- | --- | --- | --- |
| `src/bin/trail.rs` | Process entry and exit-code mapping | `cli` | OS |
| `src/cli.rs` | Argument grammar, dispatch, human rendering, default paths | all modules | binary |
| `src/error.rs` | `TrailError`, `Result` | `thiserror`, `rusqlite`, IO/JSON | everything |
| `src/types.rs` | Event model, enums, filter, allow-list, time parsing | `error` | archive, query, ingest, assert, cli |
| `src/archive.rs` | Schema, connection, writes, queries, FTS, backup | `types`, `error` | query, ingest, assert, cli |
| `src/query.rs` | Show, grep, stats, diff, search, doctor | `archive`, `ingest`, `scrub`, `types` | cli |
| `src/scrub.rs` | Token loading, regex redaction, JSON scrub | `error` | ingest, query, cli |
| `src/assert_engine.rs` | Spec parsing, filtering, expectations, live probe | `archive`, `ingest`, `types` | cli |
| `src/ingest/mod.rs` | Source set, report, adapter order, warning policy | adapters, archive, scrub | cli, query |
| `src/ingest/spans.rs` | Loopback validation, VictoriaTraces fetch/parse | archive, scrub, types | ingest, query, assert |
| `src/ingest/gates.rs` | Gate log/index parsing, epoch normalization | archive, types | ingest |
| `src/ingest/sources.rs` | Worker, ledger, Commons adapters | archive, scrub, types | ingest |
| `src/ingest/sessions.rs` | JSONL/opencode streaming, blobs, cursors | archive, scrub, types | ingest |
| `tests/e2e_trail_cli.rs` | Binary-level behavior | compiled `trail` | CI |
| `tests/e2e_trail_ingest.rs` | Library-level multi-source behavior | public library API | CI |

Dependency direction is acyclic: `cli` → `{query, ingest, assert_engine,
archive, scrub}`; `query`/`assert_engine` → `archive`/`ingest`; `ingest` →
`archive`/`scrub`; `archive` → `types`/`error`. No module imports `cli`.

### Data ownership

| Object | Key | Cardinality | Notes |
| --- | --- | --- | --- |
| `events` | `id` TEXT PK | one row per event | Eight indexes; `attrs_json` is a JSON object of allow-listed strings |
| `session_blobs` | `event_id` TEXT PK | zero or one per session event | gzip `compressed_payload`; no declared FK |
| `session_fts` | FTS5 rowid | zero or one per blob | `event_id UNINDEXED, content`; no triggers, no declared FK |
| `ingest_cursors` | `source_key` TEXT PK | one per file/table cursor | `cursor_val` is text; `updated_at_ms` is informational |

`PRAGMA foreign_keys = ON` is set on every connection, but the schema
declares no `REFERENCES` clauses, so referential integrity is maintained by
the application (blob and FTS rows are written with their event, in one
transaction, only when the blob is new).

### Configuration surface

The only configuration that changes behavior is CLI input: `--db`,
`--json`, and the per-command flags. The archive path also reads
`TRAIL_DB`. There is no config file, environment-driven source override,
plugin system, or network listener.

## View 3 — Behavioral

### Command workflows

| Command | Ordered behavior |
| --- | --- |
| `index` | Build `IndexSources` → validate traces loopback → spans → gates → workers → sessions → ledger → Commons → accumulate `IndexReport` |
| `list` | Parse source/outcome/since/agent/limit → single `query_events` → `at_ms DESC, id ASC` → table or JSON |
| `show` | `events_matching_any_id` → collect secondary identifiers (columns + allowed attrs) → one-hop expansion → dedupe → sort ascending |
| `tail` | Up to `max_polls`: query by source, keep events newer than the last max `at_ms`, emit, sleep between polls |
| `grep` | Query span events by name substring (paged) → apply exact attribute filter → truncate to limit |
| `stats` | Query by dimension/since (paged) → bucket → sort durations → p50/p90/p99/max → sum known cost, count unknown |
| `diff` | Match both ids → group by `(source, name)` → pair by ordinal → compute `b - a` deltas → rows |
| `assert` | Parse/validate spec → probe traces if required → query ≤5,000 events → filter → expectations → suite status → exit code |
| `search` | Empty check → FTS5 phrase query → on parse failure tokenized `LIKE` → snippet + event hits |
| `backup` | Reject 0/in-memory → lock → live counts → `VACUUM INTO` → `0600` → reopen read-only → compare counts → prune → report |
| `doctor` | Counts + file bytes + source reachability → scrub-scan `events.attrs` → `SecretLeak`/exit 2 if violations |

### State transitions

```text
Session file cursor:   absent --read--> offset --append--> larger offset
                       offset --file shrinks--> 0 (reported as shrunk)
opencode cursor:       absent --read--> last rowid --new rows--> larger rowid
Blob/FTS write:        absent --new blob--> blob row + FTS row
                       present --replay--> no-op (neither row changes)
Backup lifecycle:      snapshot --verify--> verified --prune--> retained set
Assert suite:          Pass | Failed | SourceUnreachable
                       precedence: SourceUnreachable > Failed > Pass
```

### Decision points that matter

- **Span fetch vs local warning** — a non-loopback traces URL aborts the
  whole index; a loopback-but-unreachable one only warns.
- **Session line acceptance** — everything is indexed except
  `system-reminder`, `debug`, `keepalive`, and `heartbeat`.
- **Cost presence** — `Some(n)` is known; `None` stays unknown through
  storage, stats, diff, and rendering.
- **Assert group semantics** — grouped distinct rules pass if any one
  group satisfies the bound; they are not universal checks.
- **Doctor scope** — attributes only; blobs are assumed already scrubbed.
- **Backup pruning** — keyed on the timestamp encoded in the filename, not
  on filesystem mtime.

## View 4 — Operational

### Runbook

| Goal | Command | Expected |
| --- | --- | --- |
| Refresh everything | `trail index --since 7d` | Report counts + warnings; exit 0 |
| Inspect recent failures | `trail list --outcome failed --since 24h` | Table/JSON |
| Explain one run | `trail show <run-id>` | `primary` + one-hop `related` |
| Find a span | `trail grep --name model_generate --attr gen_ai.request.model=...` | Span events only |
| Measure cost/latency | `trail stats --by model --since 7d` | Buckets with p50/p90/p99/max |
| Compare two runs | `trail diff <id-a> <id-b>` | Paired deltas |
| Find session text | `trail search "phrase"` | Scrubbed FTS hits |
| Gate a pipeline | `trail assert checks.json` | Exit 0/1/2 |
| Verify hygiene | `trail doctor` | Exit 2 on stored secrets |
| Snapshot | `trail backup --to DIR --keep 7` | Verified snapshot + prune |

### Defaults and limits

| Item | Default / limit |
| --- | --- |
| Archive | `~/.sage/data/trail.sqlite`, mode `0600`, WAL, `synchronous=NORMAL`, FK on, busy 5,000 ms |
| Traces | `http://127.0.0.1:10428`, loopback only, `24h` lookback, 10,000 spans |
| Event query | 500 default, 5,000 per page; stats/grep/doctor page all matches |
| Assert | 5,000 events per check; 750 ms TCP probe |
| Search | 20 default, 500 hard cap |
| Tail | 500 ms, 10 polls, 50 rows |
| Sessions | JSONL depth 6; byte/rowid cursors |
| Backup | `--keep 7`, minimum 1; 10,000 filename attempts |
| Tokens | Visible files, whitespace-split, minimum 6 characters |

### Failure and safety posture

| Situation | Behavior |
| --- | --- |
| Traces URL non-loopback | Fatal validation error |
| Traces loopback down | `index` warning; `assert` exit 2 if required |
| Tokens directory unreadable | Fail closed (command error) |
| Secret in stored attrs | `doctor` exit 2 |
| `--keep 0` | Validation error |
| Backup count mismatch | Command fails; snapshot not trusted |
| Session file shrinks | Re-read from 0, report `shrunk` |
| FTS-hostile query | LIKE fallback, then empty result |
| Invalid assert spec / missing `why` | Exit 2, never pass |

### Change-impact guide

| Change | Touch |
| --- | --- |
| Add a CLI flag | `src/cli.rs` (struct + dispatch + render) and this docs tree |
| Add an ingest adapter | `src/ingest/mod.rs` (`IndexSources`, order, report), new/edited adapter, `src/cli.rs` flags, tests |
| Add an event column | `SCHEMA_SQL`, `EVENT_COLS`, `insert_event`, `row_to_event`, `src/types.rs`, tests; there is no migration framework |
| Add an allow-listed attribute | `ALLOWED_EXACT_ATTRS`/prefixes or rejected segments in `src/types.rs`, tests, reference |
| Add a scrub pattern | `CREDENTIAL_PATTERNS` in `src/scrub.rs`, tests, reference |
| Add an assert expectation | `ExpectSpec` + validation + evaluation in `src/assert_engine.rs`, tests, reference |
| Change backup retention | `backup_to` in `src/archive.rs` and `BackupArgs` in `src/cli.rs`, tests, docs |
| Change a default path | `src/cli.rs` default functions and the reference table |

## Cross-view trace: one worker run

1. **Conceptual** — the operator asks “what did `run-a` cost, and how long
   did it take?” History must be copied once and kept safely.
2. **Structural** — `index` → `sources::parse_worker_result` → `Event` with
   `source=worker_run`, `id=run:<run_id>` → `archive.insert_event` →
   `events` row; `stats` reads it back through `query_events` and
   `BucketAccumulator`.
3. **Behavioral** — parse `exit_code` → outcome; `wall_s` → `end_ms`;
   `tokens` → input/output/cached; `est_cost_usd` → nano-USD; insert
   ignores duplicates; stats groups by name/agent/model and computes
   nearest-rank p50/p90/p99/max plus known-cost sum and unknown count.
4. **Operational** — `trail index --workers-dir ...`; `trail stats --by
   model --since 7d`; inspect `cost_nano_usd: null` and `display:
   "unknown"` when pricing is absent; `trail diff run-a run-b` for deltas.

## Invariant matrix

| Invariant | Conceptual | Structural | Behavioral | Operational |
| --- | --- | --- | --- | --- |
| Local-only | No server, one operator | `cli.rs`, `spans.rs` | No listen call | No port, no remote API |
| Read-only upstreams | Copy, never mutate | `sources.rs`, `sessions.rs` open flags | SQLite open read-only | E2E byte-equality check |
| Idempotent ingest | Replay is safe | `archive.rs` `INSERT OR IGNORE` | Stable ids + cursors | Second index adds 0 |
| Scrub before store | Secrets never persist | `scrub.rs` → `sessions.rs` | Scrub → gzip → FTS | `doctor` attrs scan |
| Allow-listed attrs | Bodies stay out of columns | `types.rs` | Reject before prefix | Attr scan |
| Honest cost | Unknown ≠ free | `Option<i64>` | `NULL` → `"unknown"` | Stats/diff render |
| Fail-closed assert | Non-pass is explicit | `assert_engine.rs` | 0/1/2 + probe | CI gate |
| Verified backup | Snapshots are checked | `archive.rs` | VACUUM → reopen → compare | `--keep` prune |

## Glossary

| Term | Meaning here |
| --- | --- |
| Event | One normalized history row in `events` |
| Source | `span`, `session_event`, `gate_step`, `worker_run`, `wake`, `ledger_row` |
| Harness | `claude-code`, `codex`, `opencode`, `antigravity`, `gateway`, `commons`, `bob`, `other` |
| Outcome | `succeeded`, `failed`, `cancelled`, `refused`, `degraded`, `unknown` |
| Cursor | Saved read position: `file:<path>` or `opencode:rowid:<table>` |
| Blob | Scrubbed, gzip-compressed session payload in `session_blobs` |
| FTS | SQLite FTS5 `session_fts` over scrubbed session text |
| Allow-list | Exact keys plus `gen_ai.`/`sage.`/`commons.` prefixes permitted in `attrs` |
| Marker | Gate-log `START`/`END` token that delimits a step |
| Retention | Backup-count cap (`--keep`); events are never pruned by a command |
| Fail closed | Invalid/unreachable input produces non-success, never an implicit pass |

## Gaps and open questions

- Literal-token scrubbing is not applied by the ledger/Commons CLI index
  adapters (they use a default scrubber), and gate events are not scrubbed.
- `doctor` does not decompress or rescan session blobs.
- There is no schema migration mechanism; schema evolution relies on
  `CREATE TABLE IF NOT EXISTS`.
- Grouped assert rules are existential, not universal.
- `stats`, `grep`, and `doctor` materialize all matching events rather than
  streaming or applying a total cap.
- No event compaction/export command exists; archive growth is unbounded by
  design.
