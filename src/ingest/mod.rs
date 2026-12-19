pub(crate) mod bounds;
pub(crate) mod epoch;
pub(crate) mod gate_tree;
pub mod gates;
pub mod sessions;
pub mod sources;
pub mod spans;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::scrub::Scrubber;

#[derive(Debug, Clone, Default)]
pub struct IndexSources {
    pub traces_url: Option<String>,
    pub gate_logs_dir: Option<PathBuf>,
    pub workers_dir: Option<PathBuf>,
    pub claude_sessions_root: Option<PathBuf>,
    pub codex_sessions_root: Option<PathBuf>,
    pub opencode_db_path: Option<PathBuf>,
    pub usage_db_path: Option<PathBuf>,
    pub commons_db_path: Option<PathBuf>,
    pub spans_since: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexReport {
    pub spans_added: usize,
    pub gate_steps_added: usize,
    pub worker_runs_added: usize,
    pub sessions_events_added: usize,
    pub ledger_rows_added: usize,
    pub wakes_added: usize,
    pub shrunk_files: Vec<String>,
    pub warnings: Vec<String>,
}

const SPANS_LIMIT: usize = 10_000;

/// Run every configured ingest source and accumulate a single report.
///
/// Missing directories/databases are skipped silently.  A loopback
/// validation failure for the traces URL is fatal; an unreachable traces
/// endpoint is recorded as a warning so other local sources still index.
pub async fn run_index(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
    now_ms: i64,
) -> Result<IndexReport> {
    let mut report = IndexReport::default();
    index_traces(archive, sources, scrubber, now_ms, &mut report).await?;
    index_gate_logs(archive, sources, &mut report);
    index_worker_runs(archive, sources, scrubber, &mut report);
    index_session_logs(archive, sources, scrubber, now_ms, &mut report);
    index_ledger_rows(archive, sources, &mut report);
    index_commons_wakes(archive, sources, &mut report);
    Ok(report)
}

async fn index_traces(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut IndexReport,
) -> Result<()> {
    let Some(traces_url) = &sources.traces_url else {
        return Ok(());
    };
    // Fatal on non-loopback, warning on unreachable (see module docs).
    spans::validate_loopback_url(traces_url)?;
    let fetched = spans::index_spans(
        archive,
        traces_url,
        sources.spans_since.as_deref(),
        scrubber,
        now_ms,
        SPANS_LIMIT,
    )
    .await;
    match fetched {
        Ok(count) => report.spans_added += count,
        Err(TrailError::SourceUnreachable(message)) => report
            .warnings
            .push(format!("traces unreachable: {message}")),
        Err(TrailError::Validation(_)) => {
            return Err(TrailError::Validation(
                "traces URL failed loopback validation".to_owned(),
            ))
        }
        Err(err) => report.warnings.push(format!("traces ingest failed: {err}")),
    }
    Ok(())
}

fn index_gate_logs(archive: &TrailArchive, sources: &IndexSources, report: &mut IndexReport) {
    let Some(dir) = &sources.gate_logs_dir else {
        return;
    };
    if !dir.exists() {
        return;
    }
    match gates::index_gates(archive, dir) {
        Ok(count) => report.gate_steps_added += count,
        Err(err) => report.warnings.push(format!("gate ingest failed: {err}")),
    }
}

fn index_worker_runs(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
    report: &mut IndexReport,
) {
    let Some(dir) = &sources.workers_dir else {
        return;
    };
    if !dir.exists() {
        return;
    }
    match sources::index_workers(archive, dir, scrubber) {
        Ok(count) => report.worker_runs_added += count,
        Err(err) => report.warnings.push(format!("worker ingest failed: {err}")),
    }
}

fn index_session_logs(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut IndexReport,
) {
    // Sessions: skip missing roots/DB cleanly inside index_sessions.
    match sessions::index_sessions(
        archive,
        sources.claude_sessions_root.as_deref(),
        sources.codex_sessions_root.as_deref(),
        sources.opencode_db_path.as_deref(),
        scrubber,
        now_ms,
    ) {
        Ok(session_report) => {
            report.sessions_events_added += session_report.events_added;
            report.shrunk_files.extend(session_report.shrunk_files);
        }
        Err(err) => report
            .warnings
            .push(format!("session ingest failed: {err}")),
    }
}

fn index_ledger_rows(archive: &TrailArchive, sources: &IndexSources, report: &mut IndexReport) {
    let Some(db) = &sources.usage_db_path else {
        return;
    };
    if !db.exists() {
        return;
    }
    match sources::index_ledger(archive, db) {
        Ok(count) => report.ledger_rows_added += count,
        Err(err) => report.warnings.push(format!("ledger ingest failed: {err}")),
    }
}

fn index_commons_wakes(archive: &TrailArchive, sources: &IndexSources, report: &mut IndexReport) {
    let Some(db) = &sources.commons_db_path else {
        return;
    };
    if !db.exists() {
        return;
    }
    match sources::index_commons(archive, db) {
        Ok(count) => report.wakes_added += count,
        Err(err) => report
            .warnings
            .push(format!("commons ingest failed: {err}")),
    }
}

#[cfg(test)]
pub(crate) fn write_test_file(path: &std::path::Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(path, contents).expect("write");
}

#[cfg(test)]
mod tests {
    use super::{run_index, IndexSources};
    use crate::archive::TrailArchive;
    use crate::error::{Result, TrailError};
    use crate::scrub::Scrubber;

    #[tokio::test]
    async fn run_index_with_no_sources_is_empty() -> Result<()> {
        let archive = TrailArchive::open_in_memory()?;
        let sources = IndexSources::default();
        let report = run_index(&archive, &sources, &Scrubber::default(), 1_705_314_600_000).await?;
        assert_eq!(report.spans_added, 0);
        assert_eq!(report.sessions_events_added, 0);
        assert!(report.warnings.is_empty(), "warnings={:?}", report.warnings);
        Ok(())
    }

    #[tokio::test]
    async fn run_index_rejects_non_loopback_traces() -> Result<()> {
        let archive = TrailArchive::open_in_memory()?;
        let sources = IndexSources {
            traces_url: Some("http://example.com:9428".to_owned()),
            ..IndexSources::default()
        };
        let err = run_index(&archive, &sources, &Scrubber::default(), 1_705_314_600_000).await;
        match err {
            Err(TrailError::Validation(_)) => Ok(()),
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn run_index_captures_unreachable_traces_as_warning() -> Result<()> {
        let archive = TrailArchive::open_in_memory()?;
        let sources = IndexSources {
            traces_url: Some("http://127.0.0.1:1".to_owned()),
            ..IndexSources::default()
        };
        let report = run_index(&archive, &sources, &Scrubber::default(), 1_705_314_600_000).await?;
        assert_eq!(report.spans_added, 0);
        assert!(
            report.warnings.iter().any(|w| w.contains("traces")),
            "expected traces warning, got {:?}",
            report.warnings
        );
        Ok(())
    }
}
