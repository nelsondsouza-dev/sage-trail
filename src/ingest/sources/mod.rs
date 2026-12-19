//! Ingest non-session sources into the trail archive.
//!
//! Three source families feed events here: per-run worker result JSON,
//! the usage ledger SQLite database, and the commons wake SQLite database.
//! Every parser is read-only and scrubs values before they reach the archive.

mod common;
mod commons;
mod ledger;
mod workers;

pub use commons::{index_commons, parse_commons_db};
pub use ledger::{index_ledger, parse_ledger_db};
pub use workers::{index_workers, parse_worker_dir, parse_worker_result};

#[cfg(test)]
#[path = "../sources_tests.rs"]
mod tests;
