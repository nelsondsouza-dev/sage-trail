# sage-trail Architecture, Flow, and Audit

## Scope

This document summarizes the `sage-trail` repository at package version
`0.1.0`. It describes only behavior that is directly present in `src/`,
`tests/`, `Cargo.toml`, and `SPEC.md`. The crate is the standalone Trail
local history CLI of ADR-0056: one permanent SQLite archive, eight ingest
sources, eleven subcommands, and one `trail` binary. No behavior is inferred
from documentation outside this repository.

## Executive Summary

- The crate has one library target, `sage_trail` (`src/lib.rs`), and one
  binary target, `trail` (`src/bin/trail.rs`). The binary maps an `Ok`
  exit code through; a propagated `anyhow` error prints `trail: {error:#}`
  and exits `1`. One permanent archive, eight ingest sources, and eleven
  subcommands define the surface.
- The CLI exposes eleven subcommands: `index`, `list`, `show`, `tail`,
  `grep`, `stats`, `diff`, `assert`, `search`, `backup`, and `doctor`.
  Global options are `--db <PATH>` (env `TRAIL_DB`, default
  `~/.sage/data/trail.sqlite`) and `--json`.
- The permanent archive is SQLite with WAL, `synchronous = NORMAL`,
  foreign keys on, a 5,000 ms busy timeout, and Unix mode `0o600`. It has
  four tables: `events`, `session_blobs`, `session_fts` (FTS5), and
  `ingest_cursors`, plus eight indexes on `events`.
- Ingestion is idempotent on stable `Event.id` values (`INSERT OR IGNORE`).
  Session files add byte-offset cursors; opencode adds rowid cursors. A
  session file that shrinks is re-read from offset `0` and reported as
  `shrunk`.
- Inputs are VictoriaTraces spans (loopback only), ship-gate logs with an
  optional `index.jsonl`, worker `result.json` files, Claude/Codex session
  JSONL, opencode `session_v2`/`session_message`, the usage ledger, and
  Commons `wakes`. SQLite upstreams open strictly read-only.
- Secrets are scrubbed before persistence: literal tokens from
  `--tokens-dir` plus nine built-in credential regex families, replaced
  deterministically with `[REDACTED:<sha256-first-8>]`. Session JSON is
  scrubbed, then gzip-compressed, then indexed in FTS5.
- `events.attrs` is restricted to identifying keys and `gen_ai.`/`sage.`/
  `commons.` prefixes. Free-text and credential-ish final segments are
  rejected before the allow-list is consulted, so message bodies never
  appear in attributes.
- Cost is `Option<i64>` nano-USD. Unknown cost is SQL `NULL` and renders as
  `"unknown"`, never `0`. Stats report exact nearest-rank `p50`, `p90`,
  `p99`, and `max` over observed durations.
- `assert` is fail-closed: exit `0` pass, `1` assertion failed, `2`
  unreachable/invalid source or invalid spec. Every rule must cite a
  non-empty `why`. Live-traces checks probe loopback TCP before evaluating.
- `backup` uses `VACUUM INTO`, sets `0o600`, reopens read-only to verify
  `events`/`session_blobs`/`ingest_cursors` counts, then prunes older
  `trail-<ts_ms>.sqlite` files beyond `--keep` (default 7, minimum 1).

## Repository Map

| Path | Responsibility |
| --- | --- |
| `Cargo.toml` | Package `sage-trail` 0.1.0; library `sage_trail`; binary `trail`; dependency and lint baseline. |
| `SPEC.md` | ADR-0056 specification: local-only rules, archive, scrubbing, cost honesty, assert exits, backups, quality baseline. |
| `src/lib.rs` | Module list; `forbid(unsafe_code)`, `deny(clippy::unwrap_used)`; re-exports `Event`, `EventFilter`, `EventSource`, `HarnessKind`, `Outcome`, `TokenUsage`. |
| `src/bin/trail.rs` | Async `main`; calls `cli::run`; prints `trail: {error:#}` on error. |
| `src/cli.rs` | Clap definitions for all global flags and eleven subcommands; dispatcher; human renderers; duration/attribute parsing; default paths. |
| `src/error.rs` | `TrailError` (`thiserror`) and `Result` alias covering validation, storage, IO, HTTP, JSON, unreachable source, assertion, secret leak, not found. |
| `src/types.rs` | `Event`, `EventSource`, `HarnessKind`, `Outcome`, `TokenUsage`, `EventRef`, `EventFilter`; attribute allow-list; duration/timestamp parsers. |
| `src/archive.rs` | SQLite schema and pragmas; idempotent event/blob/cursor writes; filtered queries; FTS search with LIKE fallback; verified backup and pruning. |
| `src/query.rs` | `show`, `grep`, `stats`, `diff`, `search` wrappers; nearest-rank percentiles; cost summaries; doctor report and source reachability. |
| `src/scrub.rs` | Literal-token loader, nine built-in credential regexes, deterministic redaction, recursive JSON scrubbing, `contains_secret`. |
| `src/assert_engine.rs` | Assert spec parsing/validation; filter matching; distinct/grouped bounds; count/zero-failure/p99 checks; loopback TCP probe; suite status. |
| `src/ingest/mod.rs` | `IndexSources`, `IndexReport`, adapter orchestration, span cap, warning policy. |
| `src/ingest/spans.rs` | Loopback URL validation; VictoriaTraces query URL; JSON-lines/array span parsing; service-to-harness mapping; span attributes. |
| `src/ingest/gates.rs` | Gate log scanning; `index.jsonl`; START/END marker parsing; timestamp/epoch normalization; deterministic gate ids. |
| `src/ingest/sources.rs` | Worker result parsing; usage-ledger parsing; Commons wake parsing; read-only SQLite access; column fallbacks. |
| `src/ingest/sessions.rs` | Streaming JSONL ingestion with byte cursors; Claude/Codex parsing; opencode DB rowid cursors; session blob + FTS persistence. |
| `tests/e2e_trail_cli.rs` | Compiled-binary E2E: index/list/show, unknown-cost stats, diff deltas, search, assert exits, backup keep/prune/permissions. |
| `tests/e2e_trail_ingest.rs` | Library E2E: all adapters, scrubbing, read-only upstream bytes, idempotent second run, delta append, doctor secret gate. |

## Runtime Architecture

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontFamily": "Berkeley Mono, JetBrains Mono, IBM Plex Mono, ui-monospace, Consolas, monospace", "primaryColor": "#fafaf7", "primaryTextColor": "#1a1a1a", "primaryBorderColor": "#1a1a1a", "lineColor": "#3a3a3a", "secondaryColor": "#efefe7", "tertiaryColor": "#e2e2da"}}}%%
flowchart LR
  CLI[trail CLI] --> IDX[run_index orchestrator]
  SRC[Upstream sources<br/>loopback traces, gates, workers,<br/>sessions, ledger, wakes] --> IDX
  IDX --> SCR[Scrubber and allow-list]
  SCR --> DB[(trail.sqlite)]
  CLI --> READ[list, show, grep,<br/>stats, diff, search]
  CLI --> ASR[assert engine]
  CLI --> BKP[backup verify and prune]
  READ --> DB
  ASR --> DB
  BKP --> DB
```

The CLI is the only entry point. `run_index` is the only writer of source
data; `assert`, `doctor`, and `backup` read the archive; query commands read
the archive through parameterized SQL. There is no server, socket, daemon,
or remote client in the crate.

## End-To-End Request Or Workflow Flow

The sequence below shows a full `index` followed by an assertion and a
backup. The same archive connection serves every step.

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontFamily": "Berkeley Mono, JetBrains Mono, IBM Plex Mono, ui-monospace, Consolas, monospace", "primaryColor": "#fafaf7", "primaryTextColor": "#1a1a1a", "primaryBorderColor": "#1a1a1a", "lineColor": "#3a3a3a", "secondaryColor": "#efefe7", "tertiaryColor": "#e2e2da"}}}%%
sequenceDiagram
  participant O as Operator
  participant C as trail CLI
  participant A as Adapters
  participant S as Scrubber
  participant H as TrailArchive
  participant Q as SQLite
  O->>C: trail index ...
  C->>H: open archive (WAL, 0600)
  C->>A: run_index(sources, scrubber)
  A->>A: parse spans, gates, workers, sessions, ledger, wakes
  A->>S: scrub identifying fields and session JSON
  S-->>A: [REDACTED:hash] replacements
  A->>H: insert_event / insert_session_blob / cursor_set
  H->>Q: INSERT OR IGNORE, gzip blob, FTS row, cursor upsert
  Q-->>H: row counts and IDs
  A-->>C: IndexReport
  C-->>O: spans=... warnings=...
  O->>C: trail assert checks.json
  C->>H: query events, probe loopback if required
  H->>Q: SELECT ... LIMIT 5000
  Q-->>H: events
  C-->>O: overall: pass|failed|source_unreachable + exit 0|1|2
  O->>C: trail backup --to DIR --keep 7
  C->>H: VACUUM INTO, reopen read-only, verify counts, prune
  H->>Q: snapshot + COUNT(*)
  Q-->>H: verified counts
  C-->>O: backup path, verified counts, pruned count
```

## Primary Runtime Behavior

### Command surface

`index` refreshes all configured sources. `list` filters events by source,
since, outcome, agent, and limit (default 100). `show <ID>` resolves an
event/trace/session/run/tree/thread identifier and returns direct matches
plus one hop of related events. `tail` polls up to `--max-polls` times at
`--interval-ms`, printing new events. `grep` filters span events by name
substring and an exact `key=value` attribute. `stats` groups by name, agent,
model, step, harness, or source. `diff` pairs two identifiers by
`(source, name)` with ordinal suffixes. `assert` evaluates a JSON rule file.
`search` queries FTS5 session text. `backup` writes a verified snapshot.
`doctor` reports archive health and fails on stored secrets.

### Ingestion and cursors

- Spans: loopback validation, `select/logsql/query` with
  `_time:{since} name:* | limit {limit}`, default `24h`, cap `10,000`.
- Gates: `*.log` marker pairs, optional `index.jsonl` enrichment, tree from
  marker/index/filename, unclosed gates emitted as `unknown`.
- Workers: `<run-id>/result.json`, `exit_code` maps outcome, `wall_s`
  derives duration, `est_cost_usd` converts to nano-USD.
- Sessions: recursive JSONL to depth 6 with `file:<path>` byte cursors;
  opencode `session_v2`/`session_message` with rowid cursors; excluded line
  types are `system-reminder`, `debug`, `keepalive`, `heartbeat`.
- Ledger: `usage_calls` read-only, flexible column names, `cost_nano_usd`
  preferred over `cost_usd`, missing cost stays `None`.
- Commons: `wakes` read-only, `mention`/`id`, `target`/`agent_id`,
  `thread`, `state`, `born_at`/`created_at`; `body` is never selected.

### Query, cost, and diff semantics

All event queries are parameterized. Default ordering is `at_ms DESC, id
ASC`; identifier expansion is `at_ms ASC, id ASC`. `name_contains` escapes
`\`, `%`, and `_`. Attribute filtering happens in Rust to avoid JSON-path
escaping. `show` distinguishes `primary` from one-hop `related` and never
merges unrelated identifiers. `stats` uses exact nearest-rank percentiles;
missing durations produce `None`; unknown costs are counted, not zeroed.
`diff` computes `b - a` for duration and cost and renders `None` when
either side is unknown. `search` wraps the query as an FTS5 phrase and
falls back to tokenized `LIKE` with an excerpt if FTS parsing fails.

### Assertion semantics

Rules accept `source`, `since`, `group_by`, `filter`, `expect`,
`require_live_traces`, and a mandatory `why`. `expect` supports `distinct`,
`gte`/`lte`/`eq`, `count_gte`/`count_lte`, `max_p99_ms`, and
`zero_failures`. Live traces are required by `require_live_traces: true` or
a `victoriatraces` source; the probe is a 750 ms loopback TCP connect.
Suite status is `SourceUnreachable` if any check is unreachable, else
`Failed` if any check failed, else `Pass`.

## Contracts And Interfaces

### CLI contract

| Command | Required arguments | Defaults that matter |
| --- | --- | --- |
| `index` | none | traces `http://127.0.0.1:10428`; nine source paths; span `--since` unset → `24h` |
| `list` | none | `--limit 100`; source/outcome/since/agent optional |
| `show` | `<ID>` | — |
| `tail` | none | `--interval-ms 500`, `--max-polls 10`, `--limit 50` |
| `grep` | `--name` | `--limit 100`; `--attr k=v`, `--since` optional |
| `stats` | none | `--by name`; allowed `name, agent, model, step, harness, source` |
| `diff` | `<ID_A> <ID_B>` | — |
| `assert` | `<SPEC_FILE>` | `--traces-url` optional |
| `search` | `<QUERY>` | `--limit 20`, hard cap 500 |
| `backup` | `--to` | `--keep 7`, minimum 1 |
| `doctor` | none | same source paths as `index`; no `--since` |

Enumerations: sources are `span`, `session_event`, `gate_step`,
`worker_run`, `wake`, `ledger_row`; outcomes are `succeeded`, `failed`,
`cancelled`, `refused`, `degraded`, `unknown`; harnesses are `claude-code`,
`codex`, `opencode`, `antigravity`, `gateway`, `commons`, `bob`, `other`.
Durations accept `ms`, `s`, `m`, `h`, `d`; timestamps accept RFC3339 or
Unix seconds/milliseconds.

### Storage contract

| Object | Columns / keys |
| --- | --- |
| `events` | `id` PK, `source`, `at_ms`, `end_ms`, `name`, `trace_id`, `parent_id`, `session_id`, `run_id`, `tree`, `thread`, `agent_id`, `harness`, `outcome`, `cost_nano_usd`, `tokens_in/out/cached`, `attrs_json`, `ref_store`, `ref_locator` |
| `session_blobs` | `event_id` PK, `harness`, `session_id`, `file_path`, `byte_offset`, `compressed_payload` (gzip) |
| `session_fts` | FTS5 `(event_id UNINDEXED, content)` over scrubbed text |
| `ingest_cursors` | `source_key` PK, `cursor_val`, `updated_at_ms` |

Indexes: `at_ms`, `source`, `trace_id`, `session_id`, `run_id`, `tree`,
`thread`, `agent_id` (eight). `insert_event` is `INSERT OR IGNORE`;
`insert_session_blob` writes the FTS row only for a newly inserted blob;
`cursor_set` is an upsert.

### Attribute contract

Exact allowed keys: `trace_id`, `span_id`, `parent_id`, `session_id`,
`run_id`, `tree`, `thread`, `agent_id`, `http.route`,
`vcs.ref.head.revision`, `deployment.environment.name`,
`resource_attr:service.name`, `resource_attr:service.namespace`,
`resource_attr:deployment.environment.name`. Prefixes: `gen_ai.`, `sage.`,
`commons.`. Rejected final segments (before allow-list): `authorization`,
`auth`, `api_key`, `apikey`, `body`, `completion`, `completions`,
`content`, `credential`, `credentials`, `input`, `message`, `messages`,
`output`, `password`, `passwd`, `payload`, `prompt`, `secret`, `text`,
`token`.

### Scrubber contract

Built-ins: `sk-ant-…`, `sk-or-…`, `sk-…`/`sk-proj-…`/`sk-svcacct-…`,
GitHub `gh[pousr]_…`/`github_pat_…`, Slack `xox[baprs]-…`, AWS `AKIA…`,
Telegram `\d{6,}:…`, PEM private keys, and `Bearer` headers. Replacement:
`[REDACTED:<sha256-first-8-hex>]`, preserving the `Bearer` scheme and
hashing only the credential. Literal tokens come from visible files in
`--tokens-dir`, are split on whitespace, minimum 6 characters, sorted
longest-first, and deduplicated. A missing directory is empty; an existing
unreadable directory/file fails closed.

### Exit codes

| Code | Source |
| --- | --- |
| `0` | Successful command; `assert` all pass; `doctor` no violations |
| `1` | Any propagated `anyhow` error from `main`; `assert` failed check |
| `2` | clap usage error; `assert` unreachable/invalid source or spec; `doctor` secret violation |

## Deployment/Operations/Observability

- **Build.** `cargo build --release` produces `target/release/trail`.
  `Cargo.toml` declares dependencies `anyhow`, `chrono`, `clap` (derive,
  env), `dirs`, `flate2`, `hex`, `regex`, `reqwest` (rustls, json, query),
  `rusqlite`, `serde`, `serde_json`, `sha2`, `thiserror`, and `tokio`
  (full); dev-dependencies are `axum` and `tempfile`.
- **Archive defaults.** `--db` → `TRAIL_DB` → `~/.sage/data/trail.sqlite`.
  Parent directories are created. `:memory:` is supported for tests and
  cannot be backed up.
- **Source defaults.** Gate logs `~/.cache/ship-gate/logs`; workers
  `~/.cache/sage-workers`; Claude `~/.claude-profiles`; Codex
  `~/.codex/sessions`; opencode `~/.local/share/opencode/opencode.db`;
  usage `~/.sage/data/usage.sqlite`; Commons `~/.sage/commons/commons.db`;
  tokens `~/.sage/tokens`; traces `http://127.0.0.1:10428`.
- **Safety.** No listening socket; upstream SQLite read-only; traces host
  allow-list; no `unsafe`; no `unwrap` in library code; attribute
  allow-list; scrub-before-index.
- **Automation.** Every command accepts `--json`; reports are stable serde
  shapes. `tail` emits one JSON event per line.
- **Health.** `doctor` prints counts, file bytes, per-source reachability,
  and secret violations; `assert` is the policy gate for CI or operators.
- **Backups.** `backup --to DIR --keep N` is the only retention mechanism;
  backups are verified snapshots, mode `0o600`, pruned oldest-first.
- **No observability stack.** The crate defines no metrics endpoint,
  tracing subscriber, or log file; operator output is the CLI's stdout and
  stderr.

## Audit Findings

1. **Stable IDs make replay safe.** Every adapter derives ids from upstream
   identifiers or deterministic position, and `insert_event` ignores
   duplicates. The E2E ingest test proves a second full index adds zero.
2. **Cursors are independent per source.** Claude/Codex use
   `file:<path>`; opencode uses `opencode:rowid:<table>`; shrink detection
   resets to zero and is reported rather than hidden.
3. **Scrubbing precedes compression and indexing.** Session JSON is
   scrubbed, then gzipped into `session_blobs`, then indexed in
   `session_fts`; the search index cannot contain pre-scrub text.
4. **Attribute filtering is two-stage.** Free-text/credential final
   segments are rejected before the prefix allow-list, preventing
   `gen_ai.prompt`-style leakage.
5. **Doctor is attribute-only by design.** It inspects stored
   `events.attrs` and does not decompress blobs; its guarantee depends on
   the scrub-before-store order.
6. **Literal-token coverage has adapter gaps.** Span, worker, and session
   adapters receive the tokens-dir scrubber; the ledger and Commons index
   adapters construct a default scrubber, and gate events are not scrubbed.
   `doctor` can still detect a stored literal token afterwards.
7. **Unknown cost cannot become zero.** `Option<i64>` maps to SQL `NULL`;
   stats keeps `known_nano_usd` and `unknown_count` separate, and tests
   assert that JSON/human output never renders `$0` for an unknown bucket.
8. **Percentiles are exact, not approximate.** Stats sort observed
   non-negative durations and use nearest-rank selection; no histogram or
   streaming approximation exists.
9. **Assertions fail closed in three directions.** Invalid spec, failed
   bound, and unreachable source are all non-pass; status precedence is
   source-unreachable over failed over pass.
10. **Grouped distinct checks are existential.** A grouped rule passes if
    at least one group satisfies the bound; it does not enforce universal
    quantification across groups.
11. **Backup verification is count-based and read-only.** The snapshot is
    reopened read-only and compared on `events`, `session_blobs`, and
    `ingest_cursors`; a mismatch fails the command.
12. **Retention is backup-only.** No command deletes events or session
    blobs; `--keep` prunes `trail-*.sqlite` files by filename timestamp.
13. **FTS is application-managed.** `session_fts` has no triggers; the
    archive writes its row only when the blob is newly inserted, so the
    insert path is the single correctness point.
14. **Concurrency is intentionally simple.** One mutex-guarded SQLite
    connection; there is no server and no multi-writer coordination beyond
    SQLite's own locking and busy timeout.

## Open Questions

- Should the ledger and Commons CLI adapters pass the tokens-dir scrubber
  to their library parsers, and should gate logs be scrubbed?
- Should `doctor` also decompress and scan session blobs, or is
  scrub-before-store the intended guarantee?
- How will the schema migrate when columns change? The crate only creates
  tables idempotently and has no migration mechanism.
- Should `stats`, `grep`, and `doctor` continue to materialize all matching
  events, or gain streaming/bounded aggregation?
- Is unbounded event growth acceptable, or is archive compaction/export a
  future command?
- Should grouped assert rules offer universal (“every group”) semantics in
  addition to the current existential check?
