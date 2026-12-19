use serde::Serialize;

use crate::archive::{BackupReport, SearchHit};
use crate::assert_engine::{AssertStatus, AssertSuiteReport};
use crate::ingest::IndexReport;
use crate::query::{CostSummary, DiffReport, DoctorReport, ShowReport, StatsBucket};
use crate::types::Event;

pub(super) fn emit<T, F>(json: bool, value: &T, render: F) -> anyhow::Result<()>
where
    T: Serialize,
    F: FnOnce(&T),
{
    if json {
        emit_json(value)
    } else {
        render(value);
        Ok(())
    }
}

pub(super) fn emit_json<T: Serialize>(value: &T) -> anyhow::Result<()> {
    let text = serde_json::to_string(value)?;
    println!("{text}");
    Ok(())
}

pub(crate) fn normalize_cost_summary(cost: &mut CostSummary) {
    if cost.known_nano_usd.is_none() {
        cost.display = "unknown".to_owned();
    } else if cost.display.trim().is_empty() {
        cost.display = format_nano_usd(cost.known_nano_usd.unwrap_or(0));
    }
}

pub(super) fn print_index(report: &IndexReport) {
    println!(
        "spans={} gate_steps={} worker_runs={} session_events={} ledger_rows={} wakes={}",
        report.spans_added,
        report.gate_steps_added,
        report.worker_runs_added,
        report.sessions_events_added,
        report.ledger_rows_added,
        report.wakes_added
    );
    for file in &report.shrunk_files {
        println!("shrunk {file}");
    }
    for warning in &report.warnings {
        println!("warning: {warning}");
    }
}

pub(super) fn print_events(events: &[Event]) {
    if events.is_empty() {
        println!("no events");
        return;
    }
    for event in events {
        print_event(event);
    }
}

pub(super) fn print_event(event: &Event) {
    let duration = match event.duration_ms() {
        Some(ms) => format!("{ms}ms"),
        None => "-".to_owned(),
    };
    println!(
        "{} {:<13} {:<10} {:<12} {:<24} {} {} cost={}",
        event.at_ms,
        event.source.as_str(),
        event.outcome.as_str(),
        event.harness.as_str(),
        event.name,
        event.id,
        duration,
        format_cost(event.cost_nano_usd),
    );
}

pub(super) fn print_show(report: &ShowReport) {
    println!("query: {}", report.query_id);
    println!("primary ({}):", report.primary.len());
    print_events(&report.primary);
    println!("related ({}):", report.related.len());
    print_events(&report.related);
}

pub(super) fn print_stats(buckets: &[StatsBucket]) {
    if buckets.is_empty() {
        println!("no stats");
        return;
    }
    println!("key count p50 p90 p99 max cost");
    for bucket in buckets {
        println!(
            "{} {} {} {} {} {} {}",
            bucket.key,
            bucket.count,
            latency_text(bucket.latency_ms_p50),
            latency_text(bucket.latency_ms_p90),
            latency_text(bucket.latency_ms_p99),
            latency_text(bucket.latency_ms_max),
            cost_text(&bucket.cost),
        );
    }
}

fn latency_text(value: Option<i64>) -> String {
    match value {
        Some(ms) => format!("{ms}ms"),
        None => "-".to_owned(),
    }
}

pub(crate) fn cost_text(cost: &CostSummary) -> String {
    if cost.known_nano_usd.is_none() {
        return "unknown".to_owned();
    }
    if cost.display.trim().is_empty() {
        return format_nano_usd(cost.known_nano_usd.unwrap_or(0));
    }
    cost.display.clone()
}

fn signed_ms_text(value: Option<i64>) -> String {
    match value {
        Some(ms) if ms > 0 => format!("+{ms}ms"),
        Some(ms) => format!("{ms}ms"),
        None => "-".to_owned(),
    }
}

pub(super) fn print_diff(report: &DiffReport) {
    println!("diff {} vs {}", report.id_a, report.id_b);
    if report.rows.is_empty() {
        println!("no rows");
        return;
    }
    for row in &report.rows {
        println!(
            "{} a={:?}/{} b={:?}/{} duration_delta={} cost_delta={}",
            row.key,
            row.outcome_a,
            latency_text(row.duration_ms_a),
            row.outcome_b,
            latency_text(row.duration_ms_b),
            signed_ms_text(row.duration_delta_ms),
            format_cost(row.cost_delta_nano_usd),
        );
    }
}

pub(super) fn print_assert(report: &AssertSuiteReport) {
    println!("overall: {}", assert_status_text(&report.overall));
    for result in &report.results {
        println!(
            "{}: {} - {}",
            result.name,
            assert_status_text(&result.status),
            result.detail
        );
    }
}

fn assert_status_text(status: &AssertStatus) -> &'static str {
    match status {
        AssertStatus::Pass => "pass",
        AssertStatus::Failed => "failed",
        AssertStatus::SourceUnreachable => "source_unreachable",
    }
}

pub(super) fn print_search(hits: &[SearchHit]) {
    if hits.is_empty() {
        println!("no hits");
        return;
    }
    for hit in hits {
        println!(
            "{} cost={} {}",
            hit.event_id,
            format_cost(hit.event.cost_nano_usd),
            hit.snippet
        );
    }
}

pub(super) fn print_backup(report: &BackupReport) {
    println!("backup: {}", report.backup_path.display());
    println!(
        "verified events={} session_blobs={} ingest_cursors={}",
        report.verified_counts.events,
        report.verified_counts.session_blobs,
        report.verified_counts.ingest_cursors
    );
    println!("pruned={}", report.pruned_count);
}

pub(super) fn print_doctor(report: &DoctorReport) {
    println!(
        "events={} session_blobs={} ingest_cursors={} file_bytes={} secret_violations={}",
        report.counts.events,
        report.counts.session_blobs,
        report.counts.ingest_cursors,
        report.file_size_bytes,
        report.secret_violations
    );
    for (source, reachable) in &report.reachable_sources {
        println!(
            "{}: {}",
            source,
            if *reachable {
                "reachable"
            } else {
                "unreachable"
            }
        );
    }
}

pub(crate) fn format_cost(value: Option<i64>) -> String {
    match value {
        Some(nano) => format_nano_usd(nano),
        None => "unknown".to_owned(),
    }
}

fn format_nano_usd(nano: i64) -> String {
    let negative = nano < 0;
    let magnitude = nano.unsigned_abs();
    let dollars = magnitude / 1_000_000_000;
    let cents = magnitude % 1_000_000_000;
    let sign = if negative { "-" } else { "" };
    if cents == 0 {
        format!("{sign}${dollars}")
    } else {
        format!("{sign}${dollars}.{cents:09}")
    }
}
