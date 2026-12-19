mod diff;
mod doctor;
mod scan;
mod show;
mod stats;

use crate::archive::{SearchHit, TrailArchive};
use crate::error::Result;
use crate::types::{Event, EventFilter};

pub use diff::{diff_runs, DiffReport, DiffRow};
pub use doctor::{
    check_doctor_clean, collect_doctor, collect_doctor_report, run_doctor, DoctorReport,
};
pub use show::{grep_spans, show_run, ShowReport};
pub use stats::{compute_stats, CostSummary, StatsBucket};

pub const MAX_QUERY_LIMIT: usize = 5000;
const MAX_SEARCH_LIMIT: usize = 500;

/// Delegate a structured event query to the archive.
pub fn list_events(archive: &TrailArchive, filter: &EventFilter) -> Result<Vec<Event>> {
    archive.query_events(filter)
}

/// Delegate a full-text session search to the archive.
pub fn search_archive(archive: &TrailArchive, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
    archive.search_sessions(query, limit.clamp(1, MAX_SEARCH_LIMIT))
}

#[cfg(test)]
#[path = "../query_tests.rs"]
mod tests;
