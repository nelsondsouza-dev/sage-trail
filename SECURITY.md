# Security policy

## Reporting vulnerabilities

Do not open public issues. Submit disclosures privately via GitHub Private Vulnerability Reporting by opening a draft advisory at `https://github.com/nelsondsouza-dev/sage-trail/security/advisories/new`.

Include reproduction steps, affected versions or commit SHAs, and security impact so we can respond within 72 hours. Only `main` and the latest tagged release receive security patches.

## Hardening boundaries

- Best-effort credential redaction during ingest (`Scrubber`) before gzip compression and FTS5 indexing, strict `events.attrs` allow-listing, and fail-closed `trail doctor` secret scanning (`exit 2`).
- Loopback-only validation for trace queries, read-only SQLite access to upstream databases, fail-closed `trail assert` spec parsing, `#![forbid(unsafe_code)]`, and `#![deny(clippy::unwrap_used)]`.
