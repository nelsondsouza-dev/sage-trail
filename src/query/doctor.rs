use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::scan::query_all_events;
use crate::archive::{ArchiveCounts, TrailArchive};
use crate::error::{Result, TrailError};
use crate::ingest::spans::validate_loopback_url;
use crate::ingest::IndexSources;
use crate::scrub::Scrubber;
use crate::types::EventFilter;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub counts: ArchiveCounts,
    pub file_size_bytes: u64,
    pub reachable_sources: BTreeMap<String, bool>,
    pub secret_violations: usize,
}

/// Collect a doctor report without failing on secret violations.
///
/// Callers that must fail closed should use [`run_doctor`], which turns a
/// non-zero `secret_violations` count into [`TrailError::SecretLeak`].
pub async fn collect_doctor_report(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
) -> Result<DoctorReport> {
    let counts = archive.table_counts()?;
    let file_size_bytes = archive.file_size_bytes()?;
    let mut reachable_sources: BTreeMap<String, bool> = BTreeMap::new();

    if let Some(url) = sources.traces_url.as_deref() {
        reachable_sources.insert("traces".to_owned(), traces_reachable(url).await);
    }
    insert_path_source(
        &mut reachable_sources,
        "gate_logs",
        sources.gate_logs_dir.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "workers",
        sources.workers_dir.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "claude_sessions",
        sources.claude_sessions_root.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "codex_sessions",
        sources.codex_sessions_root.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "opencode_db",
        sources.opencode_db_path.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "usage_db",
        sources.usage_db_path.as_deref(),
    );
    insert_path_source(
        &mut reachable_sources,
        "commons_db",
        sources.commons_db_path.as_deref(),
    );

    let mut secret_violations = 0_usize;
    let all_events = query_all_events(archive, &EventFilter::default())?;
    for event in all_events {
        for (key, value) in &event.attrs {
            if scrubber.contains_secret(key) {
                secret_violations += 1;
            }
            if scrubber.contains_secret(value) {
                secret_violations += 1;
            }
        }
    }

    Ok(DoctorReport {
        counts,
        file_size_bytes,
        reachable_sources,
        secret_violations,
    })
}

/// Run the archive doctor and fail closed when stored attributes leak secrets.
pub async fn run_doctor(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
) -> Result<DoctorReport> {
    let report = collect_doctor_report(archive, sources, scrubber).await?;
    if report.secret_violations > 0 {
        return Err(TrailError::SecretLeak(format!(
            "{} stored attribute(s) matched secret patterns",
            report.secret_violations
        )));
    }
    Ok(report)
}

/// Alias for [`collect_doctor_report`].
pub async fn collect_doctor(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
) -> Result<DoctorReport> {
    collect_doctor_report(archive, sources, scrubber).await
}

/// Fail-closed doctor check; equivalent to [`run_doctor`].
pub async fn check_doctor_clean(
    archive: &TrailArchive,
    sources: &IndexSources,
    scrubber: &Scrubber,
) -> Result<DoctorReport> {
    run_doctor(archive, sources, scrubber).await
}

fn insert_path_source(
    map: &mut BTreeMap<String, bool>,
    label: &str,
    path: Option<&std::path::Path>,
) {
    if let Some(path) = path {
        map.insert(label.to_owned(), path.exists());
    }
}

async fn traces_reachable(url: &str) -> bool {
    if validate_loopback_url(url).is_err() {
        return false;
    }
    match reqwest::Client::builder()
        .timeout(Duration::from_millis(1_500))
        .build()
    {
        Ok(client) => client.get(url).send().await.is_ok(),
        Err(_) => false,
    }
}
