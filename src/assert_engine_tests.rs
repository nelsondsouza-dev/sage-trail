use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{evaluate_assert_file, AssertStatus};
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

const NOW_MS: i64 = 1_705_314_600_000;

fn span_event(
    id: &str,
    trace_id: &str,
    service: &str,
    outcome: Outcome,
    duration_ms: i64,
) -> Event {
    Event {
        id: id.to_owned(),
        source: EventSource::Span,
        at_ms: NOW_MS - 1_000,
        end_ms: Some(NOW_MS - 1_000 + duration_ms),
        name: format!("span-{id}"),
        trace_id: Some(trace_id.to_owned()),
        parent_id: None,
        session_id: Some("session-1".to_owned()),
        run_id: Some("run-1".to_owned()),
        tree: None,
        thread: None,
        agent_id: Some("agent-1".to_owned()),
        harness: HarnessKind::Other,
        outcome,
        cost_nano_usd: None,
        tokens: None,
        attrs: BTreeMap::from([("resource_attr:service.name".to_owned(), service.to_owned())]),
        ref_locator: EventRef {
            store: "victoriatraces".to_owned(),
            locator: format!("http://127.0.0.1:9428/span/{id}"),
        },
    }
}

fn archive_with_three_services() -> Result<TrailArchive> {
    let archive = TrailArchive::open_in_memory()?;
    archive.insert_event(&span_event(
        "s1",
        "trace-1",
        "sage-gateway",
        Outcome::Succeeded,
        10,
    ))?;
    archive.insert_event(&span_event(
        "s2",
        "trace-1",
        "commons",
        Outcome::Succeeded,
        20,
    ))?;
    archive.insert_event(&span_event(
        "s3",
        "trace-1",
        "claude-code",
        Outcome::Succeeded,
        30,
    ))?;
    Ok(archive)
}

fn write_spec(dir: &Path, file_name: &str, content: &str) -> Result<PathBuf> {
    let path = dir.join(file_name);
    std::fs::write(&path, content)?;
    Ok(path)
}

fn distinct_spec(gte: i64) -> String {
    format!(
        r#"{{
                "name": "three services per trace",
                "source": "span",
                "group_by": "trace_id",
                "expect": {{
                    "distinct": "resource_attr:service.name",
                    "gte": {gte}
                }},
                "why": "requires three harness services per traced run"
            }}"#
    )
}

#[test]
fn pass_case_with_grouped_distinct() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(dir.path(), "pass.json", &distinct_spec(3))?;

    let report = evaluate_assert_file(&archive, &spec, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Pass);
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].status, AssertStatus::Pass);
    assert!(report.results[0].detail.contains("why:"));
    Ok(())
}

#[test]
fn changing_gte_bound_flips_pass_and_fail() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;

    let failing = write_spec(dir.path(), "fail.json", &distinct_spec(4))?;
    let report = evaluate_assert_file(&archive, &failing, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Failed);
    assert_eq!(report.results[0].status, AssertStatus::Failed);

    let passing = write_spec(dir.path(), "pass.json", &distinct_spec(3))?;
    let report = evaluate_assert_file(&archive, &passing, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Pass);
    Ok(())
}

#[test]
fn unreachable_traces_is_never_a_pass() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(
        dir.path(),
        "traces.json",
        r#"{
                "name": "live traces reachable",
                "source": "victoriatraces",
                "expect": { "count_gte": 1 },
                "why": "asserts the local VictoriaTraces endpoint is up"
            }"#,
    )?;

    let report = evaluate_assert_file(&archive, &spec, Some("http://127.0.0.1:1"), NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::SourceUnreachable);
    assert_eq!(report.results[0].status, AssertStatus::SourceUnreachable);

    let report = evaluate_assert_file(&archive, &spec, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::SourceUnreachable);
    Ok(())
}

#[test]
fn missing_why_is_a_validation_error() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;

    for content in [
        r#"{ "name": "no origin", "source": "span" }"#,
        r#"{ "name": "blank origin", "source": "span", "why": "   " }"#,
    ] {
        let spec = write_spec(dir.path(), "invalid.json", content)?;
        match evaluate_assert_file(&archive, &spec, None, NOW_MS) {
            Err(crate::error::TrailError::Validation(_)) => {}
            other => panic!("expected validation error, got {other:?}"),
        }
    }
    Ok(())
}

#[test]
fn array_of_checks_suite_is_evaluated_in_order() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(
        dir.path(),
        "suite.json",
        r#"[
                {
                    "name": "service diversity",
                    "source": "span",
                    "group_by": "trace_id",
                    "expect": { "distinct": "resource_attr:service.name", "gte": 3 },
                    "why": "three services observed"
                },
                {
                    "name": "no failures",
                    "source": "span",
                    "expect": { "zero_failures": true, "count_gte": 3 },
                    "why": "all three spans succeeded"
                }
            ]"#,
    )?;

    let report = evaluate_assert_file(&archive, &spec, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Pass);
    assert_eq!(report.results.len(), 2);
    assert_eq!(report.results[0].name, "service diversity");
    assert_eq!(report.results[1].name, "no failures");
    Ok(())
}

#[test]
fn checks_wrapper_and_zero_failures_detects_failed_span() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    archive.insert_event(&span_event(
        "f1",
        "trace-9",
        "sage-gateway",
        Outcome::Failed,
        15,
    ))?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(
        dir.path(),
        "wrapper.json",
        r#"{
                "checks": [
                    {
                        "name": "failed span must trip zero_failures",
                        "source": "span",
                        "expect": { "zero_failures": true, "count_gte": 1 },
                        "why": "a failed span must never be treated as a pass"
                    }
                ]
            }"#,
    )?;

    let report = evaluate_assert_file(&archive, &spec, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Failed);
    assert_eq!(report.results.len(), 1);
    Ok(())
}

#[test]
fn max_p99_ms_fails_without_latency_samples() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(
        dir.path(),
        "latency.json",
        r#"{
                "name": "p99 latency bound",
                "source": "span",
                "expect": { "max_p99_ms": 100 },
                "why": "latency budget must have observed samples"
            }"#,
    )?;

    let report = evaluate_assert_file(&archive, &spec, None, NOW_MS)?;
    assert_eq!(report.overall, AssertStatus::Failed);
    Ok(())
}

#[test]
fn unknown_expect_field_is_rejected() -> Result<()> {
    let archive = archive_with_three_services()?;
    let dir = tempfile::tempdir()?;
    let spec = write_spec(
        dir.path(),
        "typo.json",
        r#"{
                "name": "misspelled bound",
                "source": "span",
                "expect": { "count_gtee": 100 },
                "why": "unknown expect fields must fail closed"
            }"#,
    )?;

    match evaluate_assert_file(&archive, &spec, None, NOW_MS) {
        Err(crate::error::TrailError::Json(err)) => {
            assert!(err.to_string().contains("count_gtee"), "{err}");
        }
        other => panic!("expected json unknown-field error, got {other:?}"),
    }
    Ok(())
}
