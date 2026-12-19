#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]

pub mod archive;
pub mod assert_engine;
pub mod cli;
pub mod error;
pub mod ingest;
pub mod query;
pub mod retention;
pub mod scrub;
pub mod types;

pub use error::{Result, TrailError};
pub use types::{Event, EventFilter, EventRef, EventSource, HarnessKind, Outcome, TokenUsage};

#[cfg(test)]
#[path = "perf_tests.rs"]
mod perf_tests;
