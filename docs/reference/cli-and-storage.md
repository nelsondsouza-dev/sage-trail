# CLI and storage reference

Everything on this page is taken from `src/cli.rs`, `src/types.rs`,
`src/archive.rs`, `src/query.rs`, `src/scrub.rs`, `src/assert_engine.rs`, and
`src/ingest/*.rs` in this repository. When prose and code disagree, the code
wins.

## Binary and global options

| Item | Value |
| --- | --- |
| Binary | `trail` (`src/bin/trail.rs`), async `tokio` main returning a process exit code |
| Library | `sage_trail` (`src/lib.rs`), `#![forbid(unsafe_code)]`, `#![deny(clippy::unwrap_used)]` |
| `--db <PATH>` | Global archive path; env `TRAIL_DB`; default `~/.sage/data/trail.sqlite` |
| `--json` | Global; emit JSON on stdout instead of the human table |

`--db` is accepted before or after the subcommand because it is a clap global
argument. `:memory:` opens a non-file-backed archive (used by tests; backup
refuses it).

## Subcommands

| Subcommand | Positional | Options (default) |
| --- | --- | --- |
| `index` | — | `--traces-url <URL>` (`http://127.0.0.1:10428`), `--gate-logs-dir <DIR>` (`~/.cache/ship-gate/logs`), `--workers-dir <DIR>` (`~/.cache/sage-workers`), `--claude-root <DIR>` (`~/.claude-profiles`), `--codex-root <DIR>` (`~/.codex/sessions`), `--opencode-db <PATH>` (`~/.local/share/opencode/opencode.db`), `--usage-db <PATH>` (`~/.sage/data/usage.sqlite`), `--commons-db <PATH>` (`~/.sage/commons/commons.db`), `--tokens-dir <DIR>` (`~/.sage/tokens`), `--since <DURATION>` (none) |
| `list` | — | `--source <SOURCE>`, `--since <SINCE>`, `--outcome <OUTCOME>`, `--agent <AGENT>`, `--limit <N>` (100) |
| `show` | `<ID>` | — |
| `tail` | — | `--source <SOURCE>`, `--interval-ms <MS>` (500), `--max-polls <N>` (10), `--limit <N>` (50) |
| `grep` | — | `--name <NAME>` (required), `--attr <K=V>`, `--since <SINCE>`, `--limit <N>` (100) |
| `stats` | — | `--by <FIELD>` (`name`; one of `name`, `agent`, `model`, `step`, `harness`, `source`), `--since <SINCE>` |
| `diff` | `<ID_A> <ID_B>` | — |
| `assert` | `<SPEC_FILE>` | `--traces-url <URL>` (none) |
| `search` | `<QUERY>` | `--limit <N>` (20) |
| `backup` | — | `--to <DIR>` (required), `--keep <N>` (7; must be ≥ 1) |
| `doctor` | — | `--traces-url`, `--gate-logs-dir`, `--workers-dir`, `--claude-root`, `--codex-root`, `--opencode-db`, `--usage-db`, `--commons-db`, `--tokens-dir` (same defaults as `index`; no `--since`) |

`--since` accepts a positive integer duration with unit `ms`, `s`, `m`, `h`,
or `d` (for example `250ms`, `90m`, `24h`, `7d`), or an RFC3339 timestamp, or
Unix seconds (values with absolute magnitude ≤ 100,000,000,000) / Unix
milliseconds (larger values). Fractional durations such as `1.5h` are
rejected. When `--since` is a duration it resolves to `now - duration` at
command start.

## Enumerations

**Event sources** (`--source`, assert `source`):

`span`, `session_event`, `gate_step`, `worker_run`, `wake`, `ledger_row`.

**Outcomes** (`--outcome`, assert filters):

| Canonical | Accepted input aliases |
| --- | --- |
| `succeeded` | `succeeded`, `ok`, `pass`, `passed`, `replied` |
| `failed` | `failed`, `error`, `fail` |
| `cancelled` | `cancelled`, `canceled` |
| `refused` | `refused`, `denied` |
| `degraded` | `degraded`, `skipped` |
| `unknown` | `unknown` |

**Harness kinds** (serialized kebab-case):

| Canonical | Accepted input aliases |
| --- | --- |
| `claude-code` | `claude-code`, `claude_code`, `claude` |
| `codex` | `codex` |
| `opencode` | `opencode` |
| `antigravity` | `antigravity`, `agy` |
| `gateway` | `gateway`, `sage-gateway` |
| `commons` | `commons` |
| `bob` | `bob`, `autonomous-dev`, `adev` |
| `other` | `other` |

## Exit codes

| Command | Code | Meaning |
| --- | --- | --- |
| Any successful command | `0` | Completed |
| Invalid arguments | `2` | clap usage error from `Cli::parse()` (missing required argument, unknown flag, …) |
| Any runtime error from `main` | `1` | `anyhow` error printed as `trail: {error:#}` (e.g. archive open failure, bad `--since`, malformed `--attr`) |
| `assert` | `0` | Every check passed (`AssertStatus::Pass`) |
| `assert` | `1` | At least one check failed (`AssertStatus::Failed`) |
| `assert` | `2` | A required source was unreachable/invalid, the spec was unreadable, or the spec failed validation (`AssertStatus::SourceUnreachable`) |
| `doctor` | `0` | `secret_violations == 0` |
| `doctor` | `2` | One or more stored attributes matched a secret pattern (`SecretLeak`) |

`assert` fails closed: an unreadable or invalid spec is caught and mapped to
exit `2`, never treated as a pass. Overall status precedence is
`SourceUnreachable` > `Failed` > `Pass`.

## JSON report shapes

All structs derive `Serialize`; `EventSource` uses `snake_case`, `Outcome` uses
`snake_case`, and `HarnessKind` uses `kebab-case`.

```text
Event {
  id, source, at_ms, end_ms, name, trace_id, parent_id, session_id, run_id,
  tree, thread, agent_id, harness, outcome, cost_nano_usd, tokens,
  attrs: {string: string}, ref_locator: {store, locator}
}
TokenUsage { input: u64, output: u64, cached: Option<u64> }
```

| Command | JSON value |
| --- | --- |
| `index` | `IndexReport { spans_added, gate_steps_added, worker_runs_added, sessions_events_added, ledger_rows_added, wakes_added, shrunk_files: [], warnings: [] }` |
| `list` | `[Event]` |
| `show` | `ShowReport { query_id, primary: [Event], related: [Event] }` |
| `tail` | one `Event` per line (JSON Lines), not a single array |
| `grep` | `[Event]` |
| `stats` | `[StatsBucket { key, count, latency_ms_p50, latency_ms_p90, latency_ms_p99, latency_ms_max, cost: CostSummary }]` |
| `diff` | `DiffReport { id_a, id_b, rows: [DiffRow] }` |
| `assert` | `AssertSuiteReport { overall: Pass|Failed|SourceUnreachable, results: [AssertOutcome { name, status, detail }] }` |
| `search` | `[SearchHit { event_id, snippet, event: Event }]` |
| `backup` | `BackupReport { backup_path, verified_counts: {events, session_blobs, ingest_cursors}, pruned_count }` |
| `doctor` | `DoctorReport { counts: {events, session_blobs, ingest_cursors}, file_size_bytes, reachable_sources: {name: bool}, secret_violations }` |

`CostSummary` is `{ known_nano_usd: Option<i64>, unknown_count, display }`.
When `known_nano_usd` is `null`, `display` is `"unknown"` — never `"$0"` or
`"0"`. Stats cost `display` trims trailing fraction zeros and appends
`" (+N unknown)"` when some samples have unknown cost.

Human cost formatting (`cli::format_nano_usd`) is `$<whole>` when the
fraction is zero, otherwise `$<whole>.<nine digits>`; negatives are
`-$…`. Human diff durations are signed (`+150ms`, `-150ms`), while
`list`/`show` print `-` for a missing duration.

For `stats`, the `agent` key falls back to the `agent_id` or `agent`
attribute and then to `<none>`; the `model` key reads `gen_ai.request.model`,
`gen_ai.model`, then `model`, falling back to `<none>`. The `step` dimension
restricts to `gate_step` events and keys by event name.

## Assert spec

Accepted top-level shapes: a single rule object, a bare array of rules, or
`{"checks":[...]}`. An empty suite is rejected.

```json
{
  "name": "three services per trace",
  "source": "span",
  "since": "24h",
  "group_by": "trace_id",
  "filter": {"harness": "gateway", "outcome": "succeeded"},
  "expect": {
    "distinct": "resource_attr:service.name",
    "gte": 3,
    "lte": 4,
    "eq": 3,
    "count_gte": 1,
    "count_lte": 100,
    "max_p99_ms": 500,
    "zero_failures": true
  },
  "require_live_traces": false,
  "why": "ADR-0056 requires the harness services to appear per trace"
}
```

Validation rules:

- `name` and `why` must be non-empty after trimming; a missing `why` is a
  validation error and exits `2`.
- `source` is an event source name or `victoriatraces` /
  `victoria_traces` / `victoria-traces` (treated as `span`).
- `since` must be a positive duration string.
- `count_gte` must not exceed `count_lte` when both are present.
- `expect.distinct` may not be empty.

Evaluation:

- Query the archive by `source`/`since` with a limit of `5,000`
  (`MAX_ASSERT_EVENTS`), then apply `filter` in Rust.
- `filter` keys match `name`, `outcome`, `harness`, `trace_id`,
  `session_id`, `agent_id`, `run_id`, `tree`, `thread`, `id`, `source`;
  other keys match attributes, with `attrs:`, `attrs.`, `attr:`,
  `resource_attr:`, and `span_attr:` aliases, and `service.name` aliased to
  `resource_attr:service.name`.
- With `expect.distinct`, the flat metric is the number of distinct values.
  When `group_by` is set, the check passes if **at least one group's**
  distinct count satisfies the `gte`/`lte`/`eq` bounds (existential
  semantics); on failure the detail reports the group with the largest
  distinct count. Without `distinct`, the `gte`/`lte`/`eq` bounds apply to
  the matched event count.
- `count_gte`/`count_lte` always apply to the matched event count.
- `zero_failures` fails if any matched event has outcome `failed`.
- `max_p99_ms` uses the same nearest-rank p99 as `stats`; no latency samples
  is a failure.
- Live traces are required by `require_live_traces: true` or a
  `victoriatraces` source. The probe is a synchronous TCP connect to the
  loopback host (750 ms timeout). A missing URL, non-loopback host, or
  refused connection produces `SourceUnreachable`.

## Archive storage

Default path: `~/.sage/data/trail.sqlite` (parent directories are created).
On Unix the file is chmod `0o600`. SQLite connection settings applied on
open: `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`,
`busy_timeout = 5000` ms. A single `rusqlite::Connection` is guarded by a
`Mutex`, so the archive is `Send + Sync` and every method takes `&self`.

Schema (`SCHEMA_SQL`):

```sql
CREATE TABLE IF NOT EXISTS events (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    end_ms INTEGER,
    name TEXT NOT NULL,
    trace_id TEXT,
    parent_id TEXT,
    session_id TEXT,
    run_id TEXT,
    tree TEXT,
    thread TEXT,
    agent_id TEXT,
    harness TEXT NOT NULL,
    outcome TEXT NOT NULL,
    cost_nano_usd INTEGER,
    tokens_in INTEGER,
    tokens_out INTEGER,
    tokens_cached INTEGER,
    attrs_json TEXT NOT NULL,
    ref_store TEXT NOT NULL,
    ref_locator TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_at_ms ON events(at_ms);
CREATE INDEX IF NOT EXISTS idx_events_source ON events(source);
CREATE INDEX IF NOT EXISTS idx_events_trace_id ON events(trace_id);
CREATE INDEX IF NOT EXISTS idx_events_session_id ON events(session_id);
CREATE INDEX IF NOT EXISTS idx_events_run_id ON events(run_id);
CREATE INDEX IF NOT EXISTS idx_events_tree ON events(tree);
CREATE INDEX IF NOT EXISTS idx_events_thread ON events(thread);
CREATE INDEX IF NOT EXISTS idx_events_agent_id ON events(agent_id);
CREATE TABLE IF NOT EXISTS session_blobs (
    event_id TEXT PRIMARY KEY,
    harness TEXT NOT NULL,
    session_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    byte_offset INTEGER NOT NULL,
    compressed_payload BLOB NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS session_fts USING fts5(event_id UNINDEXED, content);
CREATE TABLE IF NOT EXISTS ingest_cursors (
    source_key TEXT PRIMARY KEY,
    cursor_val TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
```

Eight indexes exist on `events` (`idx_events_*`). `session_fts` is an
ordinary FTS5 table written by the application — there are no SQL triggers.
`session_blobs.compressed_payload` is a gzip stream of the already-scrubbed
payload; `session_fts` holds the already-scrubbed searchable text. The FTS
row is inserted only when the blob row is newly inserted, so replaying an
`event_id` never duplicates a search entry.

Query semantics:

- `insert_event` is `INSERT OR IGNORE` keyed on `events.id`; it returns
  whether a row was newly added.
- `query_events` limits to `filter.limit.unwrap_or(500).min(5000)` and orders
  `at_ms DESC, id ASC`. Every filter field is parameterized; `name_contains`
  escapes `\`, `%`, and `_` and uses `LIKE`.
- `events_matching_any_id(id)` matches `id`, `trace_id`, `session_id`,
  `run_id`, `tree`, or `thread` exactly, ordered `at_ms ASC, id ASC`.
- `query_events_by_attr` filters in Rust over a bounded event set, avoiding
  JSON-path escaping for dotted/quoted attribute keys.
- `search_sessions` wraps the query as an FTS5 phrase (doubling embedded
  quotes), clamps the limit to `1..=500`, and on FTS parse failure falls back
  to a tokenized `LIKE` search with a ±40-character excerpt window around
  the first match (first 120 characters when nothing matches).
- `cursor_get` / `cursor_set` upsert `ingest_cursors` on `source_key`.

## Attribute allow-list

`Event.attrs` may persist only these exact keys:

```text
trace_id  span_id  parent_id  session_id  run_id  tree  thread  agent_id
http.route  vcs.ref.head.revision  deployment.environment.name
resource_attr:service.name  resource_attr:service.namespace
resource_attr:deployment.environment.name
```

plus any key starting with `gen_ai.`, `sage.`, or `commons.` that is longer
than the bare prefix.

A key is rejected when it is empty, when the whole lowercased key or its
final dot-segment is one of:

```text
authorization auth api_key apikey body completion completions content
credential credentials input message messages output password passwd
payload prompt secret text token
```

The final-segment rejection runs before the allow-list, so `gen_ai.prompt`
and `commons.content` are rejected even though their prefixes are allowed.
This is why free-text message bodies never appear in `events.attrs`.

## Secret scrubber

`Scrubber` (in `src/scrub.rs`) loads literal tokens from `--tokens-dir`
plus these built-in regexes (in order):

```text
sk-ant-[A-Za-z0-9_-]{10,}
sk-or-[A-Za-z0-9_-]{10,}
sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{16,}
gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,}
xox[baprs]-[A-Za-z0-9-]{10,}
AKIA[0-9A-Z]{16}
\b\d{6,}:[A-Za-z0-9_-]{20,}\b
-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----
(?i)\bbearer\s+[A-Za-z0-9._~+/-]{8,}=*
```

Token-directory rules:

- A missing directory means no literal tokens; this is not an error.
- If the directory exists, an unreadable directory or unreadable visible
  regular file is an error (fail closed). Hidden files (leading `.`) and
  non-files are skipped.
- Visible files are split on whitespace; tokens shorter than 6 characters
  are dropped. Tokens are deduplicated and applied longest-first so a short
  token cannot partially redact a longer one. (`Scrubber::from_tokens`
  uses a 4-character threshold; the directory loader uses 6.)
- Each replacement is `[REDACTED:<first 8 hex chars of SHA-256(secret)>]`.
  Scrubbing is deterministic and idempotent.
- A `Bearer` match keeps the scheme and hashes only the credential:
  `Bearer abcdefgh` → `Bearer [REDACTED:…]`.
- `scrub_json` walks arrays and objects iteratively (explicit stack, no
  recursion), scrubbing both string values and object keys.

`trail doctor` scans stored `events.attrs` keys and values with a scrubber
built from `--tokens-dir` (the same literal tokens plus built-ins);
`secret_violations` counts matches. It does not decompress session blobs,
because those are scrubbed before storage.

Adapter scrubber coverage differs. Span, worker, and session ingestion use
the tokens-directory scrubber. The ledger and Commons index adapters
construct a default scrubber, so their identifying fields are checked
against the built-in patterns but not against literal `--tokens-dir`
tokens when driven by `trail index`; doctor can still flag such a stored
literal token afterwards. Gate events apply no scrubber at all. (The
library-level `parse_ledger_db` / `parse_commons_db` functions do accept a
scrubber argument; the CLI index adapters do not pass the tokens-dir one.)

## Ingest adapters

`trail index` runs adapters in this order and accumulates one `IndexReport`:
spans, gates, workers, sessions, ledger, Commons. Missing directories and
databases are skipped. A non-loopback traces URL is fatal; an unreachable
loopback traces endpoint becomes a warning so local sources still index.
Every source writes through idempotent `insert_event`.

### VictoriaTraces spans

- URL must be `http`/`https` with host `127.0.0.1`, `localhost`, or `[::1]`;
  anything else is a validation error.
- Request: `GET {base}/select/logsql/query?query=_time:{since} name:* | limit {limit}`.
  `--since` defaults to `24h`; the fetch limit is `10,000`
  (`SPANS_LIMIT`).
- Response: JSON Lines or a JSON array. Per span: `span_id`/`spanId`/`id`,
  `name`/`span_name`/`operation`, `trace_id`, `parent_id`/`parent_span_id`,
  session/run/tree/thread/agent ids, `start_time_unix_nano` or `_time`,
  `duration_ns`/`duration`/`durationNanos`, `status_code`/`error`, and
  `resource_attr:service.name` (or nested resource attributes).
- Event id: `span:<span_id>` or `span:<first-8-bytes-of-SHA-256(JSON)>` when
  no id is present. Outcome maps error/2/failed → `failed`, ok/1/succeeded →
  `succeeded`, otherwise `unknown`.
- Harness maps service names containing `sage-gateway`, `commons`, `claude`,
  `bob`/`autonomous-dev`/`adev`, `codex`, `opencode`, `antigravity`/`agy`;
  unknown services become `other`.
- Attributes are normalized (`span_attr:x`/`resource_attr:x` stripped, except
  `resource_attr:service.name`), filtered through the allow-list, scrubbed,
  and stored. Span cost/tokens are always `None`.

### Ship-gate steps

- Input: every `*.log` under the gate directory, optionally described by
  `index.jsonl` lines with `log`, `tree`, `start`, `end`, `wall_s`,
  `verdict`.
- Marker parsing finds a whitespace token equal to `START` or `END`.
  `key=value` fields recognized: `ts`/`time`/`timestamp`/`at`/`start`/
  `started_at`, `tree`/`tree_sha`/`head`, `wall_s`/`wall`, `category`/
  `step`/`name`, `verdict`/`outcome`/`result`.
- A `START` opens a pending gate for its category; the next matching `END`
  closes it. Unclosed gates are emitted with outcome `unknown` and no end.
- Event id: `gate:<tree-or-filename-key>:<category>:<ordinal>`; tree can
  come from the marker, `index.jsonl`, or a hex token in the filename.
  Duration comes from an explicit end timestamp or `wall_s`; missing
  timestamps become `0`. Gate events carry no cost or tokens.

### Worker runs

- Input: `<workers-dir>/<run-id>/result.json`, sorted by directory.
- Event id: `run:<run_id>` (`id` or `run_id`, else directory name). Outcome:
  `exit_code == 0` → `succeeded`, non-zero → `failed`, absent → `unknown`.
- `at_ms` from `started_at`/`at`/`created_at`; `end_ms` = `at_ms + wall_s *
  1000` when `wall_s` is present.
- Tokens come from `tokens.input|input_tokens|prompt_tokens`,
  `tokens.output|output_tokens|completion_tokens`, and
  `tokens.cached|cache_read_tokens|cached_tokens`, with top-level fallbacks.
- `est_cost_usd` converts to nano-USD; absent cost stays `None`. `model`,
  `trace_id` (or `traceparent` trace id), `agent_id`, `thread`, `head_sha`,
  `tree_sha`/`tree`, and `mode` populate identifying fields/attributes.
  Harness is `other`.

### Sessions (Claude, Codex, opencode)

- Claude and Codex roots are walked recursively for `*.jsonl` to depth 6.
  Files are read line-by-line from a saved byte-offset cursor
  (`file:<path>`); a file that shrinks below its cursor is re-read from `0`
  and reported as `shrunk`.
- Every JSON line except type `system-reminder`, `debug`, `keepalive`, or
  `heartbeat` is indexed. Event id:
  `session:<harness>:<session_id>:<byte_offset>`; name is
  `session:<type>`; timestamp falls back to command `now`.
- Session id is taken from `sessionId`/`session_id`/`sessionID` (or nested
  `payload`), else `file-<stem>`. Codex `session_meta` `cwd` becomes `tree`.
  `run_id`, `thread`, `agent_id`, and `tree`/`workspace` are scrubbed.
- `cost-state` lines use `totalCostUSD`; absent cost stays unknown. `usage`
  provides `input_tokens`, `output_tokens`, and
  `cache_read_input_tokens`/`cached_input_tokens`. Other line types have no
  cost but may still carry token usage.
- opencode reads `session_v2` (`rowid, id, title, directory,
  time_created, time_updated`) and `session_message` (`rowid, session_id,
  time_created, data`) read-only, with cursors
  `opencode:rowid:session_v2` and `opencode:rowid:session_message`. Event
  names are `session:created` and `session:message`; ids use the opencode
  rowid.
- Every indexed session line stores a scrubbed gzip payload in
  `session_blobs` and scrubbed text in `session_fts`.

### Usage ledger

- Input: `usage.sqlite` table `usage_calls`, opened
  `SQLITE_OPEN_READ_ONLY`. Missing column names fall back to `NULL`;
  `id` may be the column `id` or `rowid`.
- Event id: `ledger:<id>`. Time comes from `at_ms` or `created_at`. Cost
  prefers `cost_nano_usd`, else `cost_usd * 1e9`; absent cost stays `None`.
- Tokens use `input_tokens`, `output_tokens`, and
  `cache_read_tokens`/`cached_tokens`. `model` (as
  `gen_ai.request.model`), `provider` (`gen_ai.provider.name`), `trace_id`,
  and `agent_id` are identifying attributes. Outcome is `unknown`; harness
  is `other`. A file that exists without a `usage_calls` table is an error.

### Commons wakes

- Input: `commons.db` table `wakes`, opened read-only. Key comes from
  `mention` or `id`; agent from `target` or `agent_id`; time from `born_at`
  or `created_at`; `thread` and `state` are read when present.
- Event id: `wake:<key>`. Name is the state (or `wake`); outcome is the
  parsed state or `unknown`; harness is `commons`; cost/tokens are `None`.
  The `body` column is never selected, so wake text can never persist.

## Caps, limits, and retention

| Bound | Value | Where |
| --- | --- | --- |
| Span fetch cap | 10,000 | `SPANS_LIMIT` in `ingest/mod.rs` |
| Default event query | 500 | `query_events` |
| Maximum rows per event query | 5,000 | `MAX_QUERY_LIMIT` / archive clamp |
| Stats/grep/doctor scan | all matching events | `query_all_events` pages past the 5,000-row page cap |
| Assert events per check | 5,000 total | `MAX_ASSERT_EVENTS` (single query, no paging) |
| Search hits | default 20, hard cap 500 | CLI default / `MAX_SEARCH_LIMIT` |
| Tail | 500 ms interval, 10 polls, 50 rows | CLI defaults |
| Session JSONL depth | 6 | `MAX_DEPTH` |
| Tokens-directory minimum | 6 characters | `from_tokens_dir` |
| Traces probe timeout | 750 ms | `TRACES_PROBE_TIMEOUT` |
| Doctor reachability timeout | 1,500 ms | `traces_reachable` |
| Backup keep | default 7, minimum 1 | CLI / `backup_to` |
| Backup filename attempts | 10,000 | `backup_to` collision loop |

Backups are `VACUUM INTO <dest>/trail-<ts_ms>.sqlite` (mode `0600`),
reopened read-only to verify `events`, `session_blobs`, and
`ingest_cursors` counts, then pruned oldest-first by the timestamp encoded
in the filename until at most `--keep` files remain. Only files named
`trail-*.sqlite` are candidates; in-memory archives cannot be backed up.
