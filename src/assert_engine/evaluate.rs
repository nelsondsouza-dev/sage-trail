use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::filters::{field_value, filter_event_matches};
use super::parse::{parse_assert_rules, rule_requires_traces, source_event_source};
use super::probe::probe_traces;
use super::{
    AssertOutcome, AssertRule, AssertStatus, AssertSuiteReport, ExpectSpec, MAX_ASSERT_EVENTS,
};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::types::{parse_since_duration_ms, Event, EventFilter, Outcome};

/// Evaluate an assert spec file against the archive.
///
/// This function is synchronous on purpose: live traces are probed with
/// [`TcpStream::connect_timeout`] instead of a nested async runtime, so it can
/// be called from the CLI without any tokio runtime-in-runtime hazard.
pub fn evaluate_assert_file(
    archive: &TrailArchive,
    spec_path: &Path,
    traces_url: Option<&str>,
    now_ms: i64,
) -> Result<AssertSuiteReport> {
    let text = std::fs::read_to_string(spec_path)?;
    let rules = parse_assert_rules(&text)?;
    evaluate_assert_rules(archive, &rules, traces_url, now_ms)
}

/// Evaluate an already-parsed rule list. Exposed so callers can reuse a spec
/// without touching the filesystem.
pub fn evaluate_assert_rules(
    archive: &TrailArchive,
    rules: &[AssertRule],
    traces_url: Option<&str>,
    now_ms: i64,
) -> Result<AssertSuiteReport> {
    if rules.is_empty() {
        return Err(TrailError::Validation(
            "assert suite must contain at least one check".to_owned(),
        ));
    }

    let needs_traces = rules.iter().any(rule_requires_traces);
    let probe = if needs_traces {
        Some(probe_traces(traces_url))
    } else {
        None
    };

    let mut results = Vec::with_capacity(rules.len());
    for rule in rules {
        results.push(evaluate_rule(archive, rule, probe.as_ref(), now_ms)?);
    }

    let overall = suite_status(&results);
    Ok(AssertSuiteReport { overall, results })
}

fn suite_status(results: &[AssertOutcome]) -> AssertStatus {
    if results
        .iter()
        .any(|result| result.status == AssertStatus::SourceUnreachable)
    {
        AssertStatus::SourceUnreachable
    } else if results
        .iter()
        .any(|result| result.status == AssertStatus::Failed)
    {
        AssertStatus::Failed
    } else {
        AssertStatus::Pass
    }
}

fn traces_gate(
    rule: &AssertRule,
    requires_traces: bool,
    probe: Option<&std::result::Result<(), String>>,
) -> Option<AssertOutcome> {
    if !requires_traces {
        return None;
    }
    match probe {
        Some(Ok(())) => None,
        Some(Err(message)) => Some(unreachable_outcome(rule, message)),
        None => Some(unreachable_outcome(
            rule,
            "traces reachability was not probed",
        )),
    }
}

fn evaluate_rule(
    archive: &TrailArchive,
    rule: &AssertRule,
    probe: Option<&std::result::Result<(), String>>,
    now_ms: i64,
) -> Result<AssertOutcome> {
    let requires_traces = rule_requires_traces(rule);
    if let Some(outcome) = traces_gate(rule, requires_traces, probe) {
        return Ok(outcome);
    }

    let source = source_event_source(rule)?;
    let since_ms = match rule.since.as_deref() {
        Some(spec) => Some(now_ms.saturating_sub(parse_since_duration_ms(spec)?)),
        None => None,
    };

    let mut events = archive.query_events(&EventFilter {
        source,
        since_ms,
        limit: Some(MAX_ASSERT_EVENTS),
        ..EventFilter::default()
    })?;
    if let Some(filter) = &rule.filter {
        events.retain(|event| filter_event_matches(event, filter));
    }

    let failures = evaluate_expectations(rule, &events);
    let status = if failures.is_empty() {
        AssertStatus::Pass
    } else {
        AssertStatus::Failed
    };

    let mut detail_parts = Vec::new();
    if requires_traces {
        detail_parts.push("traces reachable".to_owned());
    }
    detail_parts.push(format!("matched {} event(s)", events.len()));
    if let Some(group_by) = &rule.group_by {
        detail_parts.push(format!("grouped by {group_by}"));
    }
    if let Some(expect) = &rule.expect {
        if let Some(distinct) = &expect.distinct {
            detail_parts.push(format!("distinct {distinct}"));
        }
    }

    let detail = if failures.is_empty() {
        format!(
            "{}; bounds satisfied; why: {}",
            detail_parts.join("; "),
            rule.why
        )
    } else {
        format!("{}; why: {}", failures.join("; "), rule.why)
    };

    Ok(AssertOutcome {
        name: rule.name.clone(),
        status,
        detail,
    })
}

fn unreachable_outcome(rule: &AssertRule, message: &str) -> AssertOutcome {
    AssertOutcome {
        name: rule.name.clone(),
        status: AssertStatus::SourceUnreachable,
        detail: format!("{message}; why: {}", rule.why),
    }
}

fn evaluate_expectations(rule: &AssertRule, events: &[Event]) -> Vec<String> {
    let Some(expect) = &rule.expect else {
        return Vec::new();
    };

    let mut failures = Vec::new();

    match &expect.distinct {
        Some(distinct) => {
            let failure = match &rule.group_by {
                Some(group_by) => grouped_distinct_failure(events, group_by, distinct, expect),
                None => flat_distinct_failure(events, distinct, expect),
            };
            if let Some(message) = failure {
                failures.push(message);
            }
        }
        None => {
            if expect.has_value_bounds() {
                let metric = count_i64(events.len());
                if let Some(message) = bounds_failure(metric, expect) {
                    failures.push(format!("event count: {message}"));
                }
            }
        }
    }

    if let Some(count_gte) = expect.count_gte {
        if events.len() < count_gte {
            failures.push(format!(
                "count_gte: matched {} event(s), required at least {count_gte}",
                events.len()
            ));
        }
    }
    if let Some(count_lte) = expect.count_lte {
        if events.len() > count_lte {
            failures.push(format!(
                "count_lte: matched {} event(s), allowed at most {count_lte}",
                events.len()
            ));
        }
    }

    if expect.zero_failures {
        let failed = events
            .iter()
            .filter(|event| event.outcome == Outcome::Failed)
            .count();
        if failed > 0 {
            failures.push(format!(
                "zero_failures: {failed} matched event(s) have outcome failed"
            ));
        }
    }

    if let Some(bound) = expect.max_p99_ms {
        if let Some(message) = p99_failure(events, bound) {
            failures.push(message);
        }
    }

    failures
}

fn flat_distinct_failure(events: &[Event], distinct: &str, expect: &ExpectSpec) -> Option<String> {
    let mut values = BTreeSet::new();
    for event in events {
        if let Some(value) = field_value(event, distinct) {
            values.insert(value);
        }
    }

    let metric = count_i64(values.len());
    if expect.has_value_bounds() {
        bounds_failure(metric, expect).map(|message| format!("distinct {distinct}: {message}"))
    } else if values.is_empty() {
        Some(format!("distinct {distinct}: no non-empty values matched"))
    } else {
        None
    }
}

fn grouped_distinct_failure(
    events: &[Event],
    group_by: &str,
    distinct: &str,
    expect: &ExpectSpec,
) -> Option<String> {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for event in events {
        let Some(group_value) = field_value(event, group_by) else {
            continue;
        };
        let Some(distinct_value) = field_value(event, distinct) else {
            continue;
        };
        groups
            .entry(group_value)
            .or_default()
            .insert(distinct_value);
    }

    if groups.is_empty() {
        return Some(format!(
            "group_by {group_by}: no groups with non-empty {distinct} values matched"
        ));
    }

    let mut best_group: Option<(&str, i64)> = None;
    for (group, values) in &groups {
        let metric = count_i64(values.len());
        if best_group
            .as_ref()
            .map(|(_, best)| metric > *best)
            .unwrap_or(true)
        {
            best_group = Some((group.as_str(), metric));
        }
        bounds_failure(metric, expect)?;
    }

    let (group, metric) = best_group.unwrap_or(("<none>", 0));
    Some(format!(
        "group_by {group_by}: best group {group} has {metric} distinct {distinct} value(s); \
         required {}",
        expect.value_bounds_text()
    ))
}

fn bounds_failure(metric: i64, expect: &ExpectSpec) -> Option<String> {
    if let Some(gte) = expect.gte {
        if metric < gte {
            return Some(format!("value {metric} is below gte {gte}"));
        }
    }
    if let Some(lte) = expect.lte {
        if metric > lte {
            return Some(format!("value {metric} exceeds lte {lte}"));
        }
    }
    if let Some(eq) = expect.eq {
        if metric != eq {
            return Some(format!("value {metric} does not equal eq {eq}"));
        }
    }
    None
}

fn p99_failure(events: &[Event], bound: i64) -> Option<String> {
    let mut durations: Vec<i64> = events.iter().filter_map(Event::duration_ms).collect();
    if durations.is_empty() {
        return Some("max_p99_ms: no latency samples matched".to_owned());
    }
    durations.sort_unstable();

    let count = durations.len();
    let rank = 99usize
        .saturating_mul(count)
        .saturating_add(99)
        .saturating_div(100);
    let index = rank.saturating_sub(1).min(count.saturating_sub(1));

    match durations.get(index) {
        Some(p99) if *p99 > bound => Some(format!(
            "max_p99_ms: observed p99 {p99} ms exceeds bound {bound} ms"
        )),
        Some(_) => None,
        None => Some("max_p99_ms: no latency samples matched".to_owned()),
    }
}

fn count_i64(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}
