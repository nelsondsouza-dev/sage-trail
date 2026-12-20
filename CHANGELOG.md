# Changelog

All notable changes to `sage-trail` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.3] - 2026-12-20

### Added
- Tag-only release workflow building prebuilt binaries for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, and `aarch64-apple-darwin` with `SHA256SUMS.txt`.
- Homebrew tap install instructions (`nelsondsouza-dev/tap`), `cargo-binstall` metadata, and crates.io publish metadata.
- Local `./scripts/release.sh` helper enforcing clean tree, matching version, changelog entry, and passing CI before tagging.

### Changed
- Enable bundled SQLite (`rusqlite` `bundled` feature) so release binaries have no runtime `libsqlite3` dependency.
- Bump crate version to `0.2.3`.

## [0.2.2] - 2026-12-20

### Fixed
- Refuse retention enforcement when an archive exceeds `retention_bytes_max` and contains legacy v1 tables (`session_events`, `spans`, `session_files`, `cursors`), running that guard before age-based pruning so no rows are dropped before erroring.
- Skip futile `VACUUM` when `live_bytes` already exceeds the retention cap.

## [0.2.1] - 2026-12-19

### Fixed
- Serialize backup pruning under the archive connection lock and allocate monotonic backup suffixes.

## [0.2.0] - 2026-12-19

### Added
- Session ingest source tracking and fail-closed validation on unknown assert fields.
- Rewritten `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, and Diataxis documentation tree.

## [0.1.0] - 2026-12-18

### Added
- Initial public release of `sage-trail` (`trail` CLI and `sage_trail` library).

[0.2.3]: https://github.com/nelsondsouza-dev/sage-trail/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/nelsondsouza-dev/sage-trail/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/nelsondsouza-dev/sage-trail/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/nelsondsouza-dev/sage-trail/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/nelsondsouza-dev/sage-trail/releases/tag/v0.1.0
