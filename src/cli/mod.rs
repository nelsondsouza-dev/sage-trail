pub mod args;
mod render;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::anyhow;
use clap::Parser as _;

use crate::archive::TrailArchive;
use crate::assert_engine::{evaluate_assert_file, AssertStatus};
use crate::error::TrailError;
use crate::ingest::{run_index, IndexSources};
use crate::query::{
    compute_stats, diff_runs, grep_spans, list_events, run_doctor, search_archive, show_run,
};
use crate::retention::{self, Retention};
use crate::scrub::Scrubber;
use crate::types::{
    parse_since_duration_ms, parse_timestamp_ms, Event, EventFilter, EventSource, Outcome,
};

#[cfg(test)]
pub(crate) use args::{
    default_claude_root, default_codex_root, default_commons_db, default_gate_logs_dir,
    default_opencode_db, default_tokens_dir, default_usage_db, default_workers_dir, home_dir,
    DEFAULT_TRACES_URL,
};
pub use args::{
    AssertArgs, BackupArgs, Cli, Command, DiffArgs, DoctorArgs, GrepArgs, IndexArgs, ListArgs,
    SearchArgs, ShowArgs, StatsArgs, TailArgs,
};
#[cfg(test)]
pub(crate) use render::{cost_text, format_cost};
use render::{emit, emit_json, normalize_cost_summary};
use render::{
    print_assert, print_backup, print_diff, print_doctor, print_event, print_events, print_index,
    print_search, print_show, print_stats,
};

/// Parse arguments from the process environment and run the selected command.
pub async fn run() -> anyhow::Result<ExitCode> {
    run_cli(Cli::parse()).await
}

/// Execute a parsed [`Cli`]. Kept separate so tests can drive the dispatcher.
pub async fn run_cli(cli: Cli) -> anyhow::Result<ExitCode> {
    let archive = TrailArchive::open(&cli.db)?;
    let json = cli.json;
    let now_ms = now_ms();

    match &cli.command {
        Command::Index(args) => run_index_command(&archive, &cli.db, args, json, now_ms).await,
        Command::List(args) => run_list_command(&archive, args, json, now_ms),
        Command::Show(args) => run_show_command(&archive, args, json),
        Command::Tail(args) => run_tail_command(&archive, args, json).await,
        Command::Grep(args) => run_grep_command(&archive, args, json, now_ms),
        Command::Stats(args) => run_stats_command(&archive, args, json, now_ms),
        Command::Diff(args) => run_diff_command(&archive, args, json),
        Command::Assert(args) => run_assert_command(&archive, args, json, now_ms),
        Command::Search(args) => run_search_command(&archive, args, json),
        Command::Backup(args) => run_backup_command(&archive, args, json, now_ms),
        Command::Doctor(args) => run_doctor_command(&archive, args, json).await,
    }
}

async fn run_index_command(
    archive: &TrailArchive,
    db: &Path,
    args: &IndexArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    let scrubber = Scrubber::from_tokens_dir(&args.tokens_dir)?;
    let sources = IndexSources {
        traces_url: Some(args.traces_url.clone()),
        gate_logs_dir: Some(args.gate_logs_dir.clone()),
        workers_dir: Some(args.workers_dir.clone()),
        claude_sessions_root: Some(args.claude_root.clone()),
        codex_sessions_root: Some(args.codex_root.clone()),
        opencode_db_path: Some(args.opencode_db.clone()),
        usage_db_path: Some(args.usage_db.clone()),
        commons_db_path: Some(args.commons_db.clone()),
        spans_since: args.since.clone(),
    };
    let report = run_index(archive, &sources, &scrubber, now_ms).await?;
    let bytes_max = std::env::var("SAGE_TRAIL_RETENTION_BYTES_MAX")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1024 * 1024 * 1024);
    let days_max = std::env::var("SAGE_TRAIL_RETENTION_DAYS_MAX")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&n| n > 0);
    retention::enforce(
        archive,
        db,
        now_ms,
        Retention {
            bytes_max,
            days_max,
        },
    )?;
    emit(json, &report, print_index)?;
    Ok(ExitCode::SUCCESS)
}

fn run_list_command(
    archive: &TrailArchive,
    args: &ListArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    let filter = EventFilter {
        source: parse_source(args.source.as_deref())?,
        since_ms: resolve_since(args.since.as_deref(), now_ms)?,
        outcome: parse_outcome(args.outcome.as_deref())?,
        agent_id: args.agent.clone(),
        limit: Some(args.limit),
        ..EventFilter::default()
    };
    let events = list_events(archive, &filter)?;
    emit(json, &events, |events| print_events(events))?;
    Ok(ExitCode::SUCCESS)
}

fn run_show_command(
    archive: &TrailArchive,
    args: &ShowArgs,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let report = show_run(archive, &args.id)?;
    emit(json, &report, print_show)?;
    Ok(ExitCode::SUCCESS)
}

async fn run_tail_command(
    archive: &TrailArchive,
    args: &TailArgs,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let source = parse_source(args.source.as_deref())?;
    let limit = args.limit.max(1);
    let mut last_seen: Option<i64> = None;

    for poll in 0..args.max_polls {
        let mut filter = EventFilter {
            source,
            limit: Some(limit),
            ..EventFilter::default()
        };
        if let Some(last) = last_seen {
            filter.since_ms = Some(last);
        }
        let events = list_events(archive, &filter)?;
        let max_at = events.iter().map(|event| event.at_ms).max();
        let fresh: Vec<Event> = match last_seen {
            None => events,
            Some(last) => events
                .into_iter()
                .filter(|event| event.at_ms > last)
                .collect(),
        };
        if let Some(max_at) = max_at {
            last_seen = Some(last_seen.map_or(max_at, |last| last.max(max_at)));
        }
        if json {
            for event in &fresh {
                emit_json(event)?;
            }
        } else {
            for event in fresh.iter().rev() {
                print_event(event);
            }
        }
        if poll + 1 < args.max_polls {
            tokio::time::sleep(Duration::from_millis(args.interval_ms)).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_grep_command(
    archive: &TrailArchive,
    args: &GrepArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    let attr = parse_attr(args.attr.as_deref())?;
    let attr_ref = attr
        .as_ref()
        .map(|(key, value)| (key.as_str(), value.as_str()));
    let since_ms = resolve_since(args.since.as_deref(), now_ms)?;
    let events = grep_spans(archive, &args.name, attr_ref, since_ms, args.limit)?;
    emit(json, &events, |events| print_events(events))?;
    Ok(ExitCode::SUCCESS)
}

fn run_stats_command(
    archive: &TrailArchive,
    args: &StatsArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    let dimension = args.by.trim().to_ascii_lowercase();
    if !matches!(
        dimension.as_str(),
        "name" | "agent" | "model" | "step" | "harness" | "source"
    ) {
        return Err(anyhow!(
            "unknown stats group_by: {} (expected name, agent, model, step, harness, or source)",
            args.by
        ));
    }
    let since_ms = resolve_since(args.since.as_deref(), now_ms)?;
    let mut buckets = compute_stats(archive, &dimension, since_ms)?;
    for bucket in &mut buckets {
        normalize_cost_summary(&mut bucket.cost);
    }
    emit(json, &buckets, |buckets| print_stats(buckets))?;
    Ok(ExitCode::SUCCESS)
}

fn run_diff_command(
    archive: &TrailArchive,
    args: &DiffArgs,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let report = diff_runs(archive, &args.id_a, &args.id_b)?;
    emit(json, &report, print_diff)?;
    Ok(ExitCode::SUCCESS)
}

fn run_assert_command(
    archive: &TrailArchive,
    args: &AssertArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    match evaluate_assert_file(archive, &args.spec_file, args.traces_url.as_deref(), now_ms) {
        Ok(report) => {
            emit(json, &report, print_assert)?;
            match &report.overall {
                AssertStatus::Pass => Ok(ExitCode::SUCCESS),
                AssertStatus::Failed => Ok(ExitCode::from(1)),
                AssertStatus::SourceUnreachable => Ok(ExitCode::from(2)),
            }
        }
        Err(error) => {
            eprintln!("trail assert: {error}");
            // Fail closed: an unreadable or invalid spec, or an unreachable
            // required source, is never a pass.
            Ok(ExitCode::from(2))
        }
    }
}

fn run_search_command(
    archive: &TrailArchive,
    args: &SearchArgs,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let hits = search_archive(archive, &args.query, args.limit)?;
    emit(json, &hits, |hits| print_search(hits))?;
    Ok(ExitCode::SUCCESS)
}

fn run_backup_command(
    archive: &TrailArchive,
    args: &BackupArgs,
    json: bool,
    now_ms: i64,
) -> anyhow::Result<ExitCode> {
    let report = archive.backup_to(&args.to, args.keep, now_ms)?;
    emit(json, &report, print_backup)?;
    Ok(ExitCode::SUCCESS)
}

async fn run_doctor_command(
    archive: &TrailArchive,
    args: &DoctorArgs,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let scrubber = Scrubber::from_tokens_dir(&args.tokens_dir)?;
    let sources = IndexSources {
        traces_url: Some(args.traces_url.clone()),
        gate_logs_dir: Some(args.gate_logs_dir.clone()),
        workers_dir: Some(args.workers_dir.clone()),
        claude_sessions_root: Some(args.claude_root.clone()),
        codex_sessions_root: Some(args.codex_root.clone()),
        opencode_db_path: Some(args.opencode_db.clone()),
        usage_db_path: Some(args.usage_db.clone()),
        commons_db_path: Some(args.commons_db.clone()),
        spans_since: None,
    };

    match run_doctor(archive, &sources, &scrubber).await {
        Ok(report) => {
            emit(json, &report, print_doctor)?;
            if report.secret_violations > 0 {
                eprintln!(
                    "trail doctor: {} stored attribute(s) matched secret patterns",
                    report.secret_violations
                );
                Ok(ExitCode::from(2))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        Err(TrailError::SecretLeak(message)) => {
            eprintln!("trail doctor: secret detected in stored archive: {message}");
            Ok(ExitCode::from(2))
        }
        Err(error) => Err(error.into()),
    }
}

fn parse_source(raw: Option<&str>) -> anyhow::Result<Option<EventSource>> {
    match raw {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) => match EventSource::parse(value) {
            Ok(source) => Ok(Some(source)),
            Err(error) => Err(anyhow!("{error}")),
        },
    }
}

fn parse_outcome(raw: Option<&str>) -> anyhow::Result<Option<Outcome>> {
    match raw {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) => match Outcome::parse(value) {
            Ok(outcome) => Ok(Some(outcome)),
            Err(error) => Err(anyhow!("{error}")),
        },
    }
}

fn parse_attr(raw: Option<&str>) -> anyhow::Result<Option<(String, String)>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Some((key, value)) = raw.split_once('=') else {
        return Err(anyhow!("--attr must be formatted as key=value, got {raw}"));
    };
    if key.trim().is_empty() {
        return Err(anyhow!("--attr key must not be empty"));
    }
    Ok(Some((key.trim().to_owned(), value.to_owned())))
}

fn resolve_since(raw: Option<&str>, now_ms: i64) -> anyhow::Result<Option<i64>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Ok(duration) = parse_since_duration_ms(raw) {
        return Ok(Some(now_ms.saturating_sub(duration)));
    }
    match parse_timestamp_ms(raw) {
        Ok(timestamp) => Ok(Some(timestamp)),
        Err(_) => Err(anyhow!(
            "invalid --since value: {raw} (expected a duration like 24h or an RFC3339 timestamp)"
        )),
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
#[path = "../cli_tests.rs"]
mod tests;
