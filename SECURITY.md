# Security Policy

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

Report vulnerabilities privately through GitHub's Private Vulnerability Reporting flow:
- Open a draft security advisory at `https://github.com/nelsondsouza-dev/sage-trail/security/advisories/new`.

Please include a clear reproduction, affected version/commit SHA, and security impact.
We aim to acknowledge reports within 72 hours.

## Supported Versions

Only the latest release and `main` receive security fixes.

## Key Security Boundaries in `sage-trail`

Best-effort credential redaction during ingest (`Scrubber`), fail-closed `assert` policy evaluation, bounded query results, `forbid(unsafe_code)`, and `deny(clippy::unwrap_used)`.
