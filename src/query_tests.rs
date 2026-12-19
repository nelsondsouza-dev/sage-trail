use std::collections::BTreeMap;

use super::*;
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::ingest::IndexSources;
use crate::scrub::Scrubber;
use crate::types::{Event, EventFilter, EventRef, EventSource, HarnessKind, Outcome};

fn event(id: &str, at_ms: i64, end_ms: Option<i64>) -> Event {
    Event {
        id: id.to_owned(),
        source: EventSource::Span,
        at_ms,
        end_ms,
        name: "sample".to_owned(),
        trace_id: None,
        parent_id: None,
        session_id: None,
        run_id: None,
        tree: None,
        thread: None,
        agent_id: None,
        harness: HarnessKind::Other,
        outcome: Outcome::Succeeded,
        cost_nano_usd: None,
        tokens: None,
        attrs: BTreeMap::new(),
        ref_locator: EventRef {
            store: "test".to_owned(),
            locator: id.to_owned(),
        },
    }
}

fn archive_with(events: &[Event]) -> Result<TrailArchive> {
    let archive = TrailArchive::open_in_memory()?;
    for event in events {
        archive.insert_event(event)?;
    }
    Ok(archive)
}

#[test]
fn list_events_delegates_to_archive() -> Result<()> {
    let archive = archive_with(&[event("b", 2, Some(3)), event("a", 1, Some(2))])?;
    let filter = EventFilter::default();
    let listed = list_events(&archive, &filter)?;
    let direct = archive.query_events(&filter)?;
    assert_eq!(
        listed
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        direct
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn show_run_keeps_primary_and_related_distinct() -> Result<()> {
    let mut primary_event = event("run:run-1", 100, Some(120));
    primary_event.run_id = Some("run-1".to_owned());
    primary_event.trace_id = Some("trace-1".to_owned());
    primary_event.session_id = Some("sess-1".to_owned());

    let mut sibling = event("span:2", 200, Some(230));
    sibling.run_id = Some("run-1".to_owned());

    let mut related_event = event("span:3", 150, Some(170));
    related_event.trace_id = Some("trace-1".to_owned());
    related_event.session_id = Some("sess-1".to_owned());

    let mut unrelated = event("span:4", 300, Some(310));
    unrelated.trace_id = Some("trace-other".to_owned());

    let archive = archive_with(&[primary_event, sibling, related_event, unrelated])?;
    let report = show_run(&archive, "run-1")?;

    assert_eq!(report.query_id, "run-1");
    assert_eq!(
        report
            .primary
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        vec!["run:run-1", "span:2"]
    );
    assert_eq!(
        report
            .related
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        vec!["span:3"]
    );
    assert!(!report
        .primary
        .iter()
        .any(|event| event.id == "span:3" || event.id == "span:4"));
    Ok(())
}

#[test]
fn grep_spans_filters_name_attr_and_since() -> Result<()> {
    let mut sqlite_query = event("span:1", 1_000, Some(1_010));
    sqlite_query.name = "db query".to_owned();
    sqlite_query
        .attrs
        .insert("db.system".to_owned(), "sqlite".to_owned());

    let mut postgres_query = event("span:2", 2_000, Some(2_010));
    postgres_query.name = "db query".to_owned();
    postgres_query
        .attrs
        .insert("db.system".to_owned(), "postgres".to_owned());

    let mut old_sqlite = event("span:3", 100, Some(110));
    old_sqlite.name = "db insert".to_owned();
    old_sqlite
        .attrs
        .insert("db.system".to_owned(), "sqlite".to_owned());

    let mut session_event = event("sess:1", 3_000, Some(3_010));
    session_event.name = "db query".to_owned();
    session_event.source = EventSource::SessionEvent;
    session_event
        .attrs
        .insert("db.system".to_owned(), "sqlite".to_owned());

    let archive = archive_with(&[sqlite_query, postgres_query, old_sqlite, session_event])?;

    let matched = grep_spans(&archive, "db", Some(("db.system", "sqlite")), Some(500), 10)?;
    assert_eq!(
        matched
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        vec!["span:1"]
    );

    let limited = grep_spans(&archive, "db", None, None, 0)?;
    assert_eq!(limited.len(), 1);

    let all_queries = grep_spans(&archive, "query", None, None, 10)?;
    assert_eq!(all_queries.len(), 2);
    assert!(all_queries
        .iter()
        .all(|event| event.source == EventSource::Span));
    assert!(all_queries.iter().any(|event| event.id == "span:2"));

    assert!(grep_spans(&archive, "db", Some(("missing", "x")), None, 10)?.is_empty());
    Ok(())
}

#[test]
fn compute_stats_uses_exact_percentiles_and_unknown_cost() -> Result<()> {
    let mut events = Vec::new();
    for index in 0..10_i64 {
        let mut sample = event(
            &format!("span:{index}"),
            index * 1_000,
            Some(index * 1_000 + (index + 1) * 10),
        );
        sample.name = "job".to_owned();
        sample.cost_nano_usd = if index < 6 { None } else { Some(1_000) };
        events.push(sample);
    }

    let mut unknown_cost = event("span:unknown", 20_000, Some(20_040));
    unknown_cost.name = "unknown-job".to_owned();
    unknown_cost.cost_nano_usd = None;
    events.push(unknown_cost);

    let archive = archive_with(&events)?;
    let buckets = compute_stats(&archive, "name", None)?;

    let job = buckets
        .iter()
        .find(|bucket| bucket.key == "job")
        .expect("job bucket");
    assert_eq!(job.count, 10);
    assert_eq!(job.latency_ms_p50, Some(50));
    assert_eq!(job.latency_ms_p90, Some(90));
    assert_eq!(job.latency_ms_p99, Some(100));
    assert_eq!(job.latency_ms_max, Some(100));
    assert_eq!(job.cost.known_nano_usd, Some(4_000));
    assert_eq!(job.cost.unknown_count, 6);
    assert!(job.cost.display.starts_with('$'));
    assert!(job.cost.display.contains("+6 unknown"));

    let unknown = buckets
        .iter()
        .find(|bucket| bucket.key == "unknown-job")
        .expect("unknown bucket");
    assert_eq!(unknown.cost.known_nano_usd, None);
    assert_eq!(unknown.cost.unknown_count, 1);
    assert_eq!(unknown.cost.display, "unknown");
    Ok(())
}

#[test]
fn compute_stats_groups_model_and_step_and_rejects_unknown_dimension() -> Result<()> {
    let mut model_a = event("span:a", 1_000, Some(1_010));
    model_a
        .attrs
        .insert("gen_ai.request.model".to_owned(), "model-a".to_owned());
    let mut model_missing = event("span:b", 2_000, Some(2_020));
    model_missing.name = "other".to_owned();

    let mut gate = event("gate:1", 3_000, Some(3_050));
    gate.source = EventSource::GateStep;
    gate.name = "clippy".to_owned();

    let mut span_named_clippy = event("span:c", 4_000, Some(4_010));
    span_named_clippy.name = "clippy".to_owned();

    let archive = archive_with(&[model_a, model_missing, gate, span_named_clippy])?;

    let by_model = compute_stats(&archive, "model", None)?;
    assert!(by_model.iter().any(|bucket| bucket.key == "model-a"));
    assert!(by_model.iter().any(|bucket| bucket.key == "<none>"));

    let by_step = compute_stats(&archive, "step", None)?;
    assert_eq!(by_step.len(), 1);
    assert_eq!(by_step[0].key, "clippy");
    assert_eq!(by_step[0].count, 1);
    assert_eq!(by_step[0].latency_ms_max, Some(50));

    assert!(matches!(
        compute_stats(&archive, "bogus", None),
        Err(TrailError::Validation(_))
    ));
    Ok(())
}

#[test]
fn compute_stats_with_no_durations_returns_none_latency() -> Result<()> {
    let mut sample = event("span:no-duration", 1_000, None);
    sample.name = "open".to_owned();
    sample.cost_nano_usd = Some(0);
    let archive = archive_with(&[sample])?;

    let buckets = compute_stats(&archive, "name", None)?;
    let bucket = buckets
        .iter()
        .find(|bucket| bucket.key == "open")
        .expect("open");
    assert_eq!(bucket.latency_ms_p50, None);
    assert_eq!(bucket.latency_ms_p90, None);
    assert_eq!(bucket.latency_ms_p99, None);
    assert_eq!(bucket.latency_ms_max, None);
    assert_eq!(bucket.cost.known_nano_usd, Some(0));
    assert_ne!(bucket.cost.display, "unknown");
    assert_eq!(bucket.cost.display, "$0");
    Ok(())
}

#[test]
fn diff_runs_pairs_rows_and_computes_deltas() -> Result<()> {
    let mut a1 = event("span:a1", 1_000, Some(1_100));
    a1.name = "step1".to_owned();
    a1.run_id = Some("run-a".to_owned());
    a1.cost_nano_usd = Some(1_000);

    let mut a2 = event("span:a2", 2_000, Some(2_200));
    a2.name = "step1".to_owned();
    a2.run_id = Some("run-a".to_owned());

    let mut a3 = event("span:a3", 3_000, Some(3_050));
    a3.name = "step2".to_owned();
    a3.run_id = Some("run-a".to_owned());
    a3.cost_nano_usd = Some(500);

    let mut b1 = event("span:b1", 1_000, Some(1_150));
    b1.name = "step1".to_owned();
    b1.run_id = Some("run-b".to_owned());
    b1.cost_nano_usd = Some(2_000);

    let mut b2 = event("span:b2", 3_000, Some(3_070));
    b2.name = "step2".to_owned();
    b2.run_id = Some("run-b".to_owned());

    let archive = archive_with(&[a1, a2, a3, b1, b2])?;
    let report = diff_runs(&archive, "run-a", "run-b")?;

    assert_eq!(report.id_a, "run-a");
    assert_eq!(report.id_b, "run-b");
    assert_eq!(report.rows.len(), 3);

    let first = &report.rows[0];
    assert_eq!(first.key, "span:step1#0");
    assert_eq!(first.duration_delta_ms, Some(50));
    assert_eq!(first.cost_delta_nano_usd, Some(1_000));
    assert_eq!(first.outcome_a, Some(Outcome::Succeeded));
    assert_eq!(first.outcome_b, Some(Outcome::Succeeded));

    let second = &report.rows[1];
    assert_eq!(second.key, "span:step1#1");
    assert_eq!(second.duration_delta_ms, None);
    assert_eq!(second.outcome_b, None);

    let third = &report.rows[2];
    assert_eq!(third.key, "span:step2");
    assert_eq!(third.duration_delta_ms, Some(20));
    assert_eq!(third.cost_a_nano_usd, Some(500));
    assert_eq!(third.cost_b_nano_usd, None);
    assert_eq!(third.cost_delta_nano_usd, None);
    Ok(())
}

#[test]
fn search_archive_delegates_to_archive() -> Result<()> {
    use crate::archive::SessionBlob;
    let archive = archive_with(&[event("e1", 1_000, Some(1_010))])?;
    archive.insert_session_blob(&SessionBlob {
        event_id: "e1",
        harness: "opencode",
        session_id: "sess-1",
        file_path: "session.jsonl",
        byte_offset: 0,
        redacted_payload: "needle in payload",
        fts_text: "needle in payload",
    })?;
    let hits = search_archive(&archive, "needle", 10)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].event_id, "e1");
    assert!(matches!(
        search_archive(&archive, "   ", 10),
        Err(TrailError::Validation(_))
    ));
    Ok(())
}

#[tokio::test]
async fn doctor_collects_counts_and_flags_secret_leaks() -> Result<()> {
    let mut clean = event("span:clean", 1_000, Some(1_010));
    clean
        .attrs
        .insert("agent_id".to_owned(), "agent-a".to_owned());
    let archive = archive_with(&[clean])?;

    let report =
        collect_doctor_report(&archive, &IndexSources::default(), &Scrubber::default()).await?;
    assert_eq!(report.counts.events, 1);
    assert!(report.file_size_bytes > 0);
    assert!(report.reachable_sources.is_empty());
    assert_eq!(report.secret_violations, 0);
    assert!(
        run_doctor(&archive, &IndexSources::default(), &Scrubber::default())
            .await
            .is_ok()
    );

    let mut leaky = event("span:leaky", 2_000, Some(2_010));
    leaky.attrs.insert(
        "agent_id".to_owned(),
        "sk-ant-api03-abcdefghijklmnop".to_owned(),
    );
    assert!(archive.insert_event(&leaky)?);

    let report =
        collect_doctor_report(&archive, &IndexSources::default(), &Scrubber::default()).await?;
    assert_eq!(report.secret_violations, 1);
    assert!(matches!(
        run_doctor(&archive, &IndexSources::default(), &Scrubber::default()).await,
        Err(TrailError::SecretLeak(_))
    ));
    Ok(())
}

#[tokio::test]
async fn doctor_reports_configured_source_existence() -> Result<()> {
    let archive = archive_with(&[])?;
    let dir = tempfile::tempdir()?;
    let existing = dir.path().to_path_buf();
    let missing = dir.path().join("missing");
    let sources = IndexSources {
        gate_logs_dir: Some(existing),
        workers_dir: Some(missing),
        traces_url: Some("http://example.com:9428".to_owned()),
        ..IndexSources::default()
    };

    let report = collect_doctor_report(&archive, &sources, &Scrubber::default()).await?;
    assert_eq!(report.reachable_sources.get("gate_logs"), Some(&true));
    assert_eq!(report.reachable_sources.get("workers"), Some(&false));
    assert_eq!(report.reachable_sources.get("traces"), Some(&false));
    assert_eq!(report.secret_violations, 0);
    Ok(())
}

#[test]
fn query_all_events_returns_all_ties_past_5000() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    for idx in 0..5_005_usize {
        archive.insert_event(&event(&format!("span:{idx:04}"), 1_000, Some(1_010)))?;
    }
    let all = scan::query_all_events(&archive, &EventFilter::default())?;
    assert_eq!(all.len(), 5_005);
    assert_eq!(all.first().map(|e| e.id.as_str()), Some("span:0000"));
    assert_eq!(all.last().map(|e| e.id.as_str()), Some("span:5004"));
    Ok(())
}
