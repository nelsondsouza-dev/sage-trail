# Enforce retention and redaction

Task: bound how many verified backups are kept, and guarantee that stored
attributes and session payloads never carry secrets — failing closed when
they might.

## Retention: verified backups with a keep cap

`sage-trail` has no TTL or event-deletion command; retention is enforced at
the backup layer, while query surfaces are bounded by explicit caps (below).

```sh
trail backup --to /backups --keep 7        # --keep defaults to 7, must be >= 1
trail backup --to /backups                 # keeps the 7 newest verified backups
```

Behaviour (`TrailArchive::backup_to`):

1. `keep_max == 0` and in-memory archives are refused with a validation
   error.
2. The destination snapshot is `trail-<ts_ms>.sqlite` (with a `-<n>` suffix
   on collision, up to 10,000 attempts), written by `VACUUM INTO` under the
   archive lock and set to mode `0o600` on Unix.
3. The backup is reopened **read-only** and its row counts for `events`,
   `session_blobs`, and `ingest_cursors` must equal the live counts,
   otherwise the command fails with a verification-mismatch error.
4. Older `trail-<ts_ms>.sqlite` files are pruned oldest-first (by the
   timestamp encoded in the filename) until at most `--keep` remain; the
   report prints `verified events=… session_blobs=… ingest_cursors=…` and
   `pruned=<n>`.

To enforce a shorter retention window, lower `--keep` (e.g. `--keep 3`);
there is no other retention knob, and events themselves are never deleted
from the archive by any command.

Bounded read caps: a single event query defaults to 500 rows and caps at
5,000 (`MAX_QUERY_LIMIT`), though `stats`, `grep`, and `doctor` page through
all matching events via `query_all_events`; session search caps at 500 hits
(`MAX_SEARCH_LIMIT`); each assert check considers at most 5,000 events in one
query; span fetching caps at 10,000 rows. These are query-load bounds, not
event deletion — events themselves are never pruned by any command.

## Redaction: scrub before persist, verify after

Redaction happens at ingestion time, deterministically:

1. **Literal tokens** — every visible regular file in `--tokens-dir`
   (default `~/.sage/tokens`; dotfiles skipped) contributes
   whitespace-split tokens of at least 6 characters. A directory that
   exists but cannot be enumerated or read **fails closed** — ingestion
   aborts rather than risk leaking. A missing directory means "no tokens
   configured".
2. **Built-in credential patterns** — Anthropic (`sk-ant-…`), OpenAI
   (`sk-…`/`sk-proj-…`/`sk-svcacct-…`), OpenRouter (`sk-or-…`), GitHub
   (`gh[pousr]_…`, `github_pat_…`), Slack (`xox[baprs]-…`), AWS access keys
   (`AKIA…`), Telegram bot tokens (`\d{6,}:…`), PEM private keys, and
   `Bearer` headers.
3. **Deterministic replacement** — each secret becomes
   `[REDACTED:<sha256-first-8-hex>]` (the `Bearer` scheme is preserved;
   only the credential is hashed). Scrubbing is idempotent.
4. **Ordering** — session payloads are scrubbed (`scrub_json`, including
   object keys) *before* gzip compression and FTS5 indexing, so plaintext
   secrets never reach `session_blobs`, `session_fts`, or `events.attrs`.
   Span, worker, and session identifying fields are scrubbed with the
   tokens-directory scrubber. Ledger and wake identifiers are scrubbed with
   the built-in patterns only (the `index_ledger` / `index_commons`
   adapters construct a default scrubber), and Commons wake bodies are
   never read at all.
5. **Attribute allow-list** — `events.attrs` persists only exact keys
   (`trace_id`, `span_id`, `session_id`, `run_id`, `tree`, `thread`,
   `agent_id`, `http.route`, `vcs.ref.head.revision`,
   `deployment.environment.name`, `resource_attr:service.name`, …) and the
   `gen_ai.` / `sage.` / `commons.` prefixes. Free-text or credential-ish
   final segments (`prompt`, `message`, `content`, `token`, `secret`, …)
   are rejected *before* the allow-list is consulted, so a permissive
   prefix can never smuggle a prompt body through.

## Verify with `trail doctor`

```sh
trail doctor                               # exit 0 clean, exit 2 on stored secrets
trail --json doctor
```

`doctor` prints row counts, archive file bytes, per-source reachability
(`traces`, `gate_logs`, `workers`, `claude_sessions`, `codex_sessions`,
`opencode_db`, `usage_db`, `commons_db`), and `secret_violations` — the
count of stored `events.attrs` keys/values matching any secret pattern. A
non-zero count makes the command fail with `TrailError::SecretLeak` and
exit `2`. Configure the same `--tokens-dir` you ingest with, so doctor
checks against the tokens that matter.

To exercise the gate: ingest fixtures containing a planted token from your
tokens directory, confirm `search` returns nothing for it and alerts show
`[REDACTED:…]` markers; then hand-insert a secret into an attribute (a
test-only trick) and watch `doctor` exit `2`.

## Related

- [Architecture and invariants](../explanation/architecture-and-invariants.md)
  explains why scrubbing precedes indexing and why `doctor` fails closed.
- [CLI and storage reference](../reference/cli-and-storage.md) lists every
  pattern, cap, and flag.
