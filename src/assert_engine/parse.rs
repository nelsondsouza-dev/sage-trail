use serde_json::Value;

use super::AssertRule;
use crate::error::{Result, TrailError};
use crate::types::{parse_since_duration_ms, EventSource};

/// Parse and validate a JSON assert spec.
///
/// Accepted shapes are a single rule object, a bare array of rules, or a
/// `{ "checks": [ ... ] }` wrapper.
pub fn parse_assert_rules(text: &str) -> Result<Vec<AssertRule>> {
    let value: Value = serde_json::from_str(text)?;
    let mut rules = match value {
        Value::Array(values) => values
            .into_iter()
            .map(|item| serde_json::from_value::<AssertRule>(item).map_err(TrailError::from))
            .collect::<Result<Vec<_>>>()?,
        Value::Object(mut object) => match object.remove("checks") {
            Some(checks) => {
                if let Some((unknown, _)) = object.iter().next() {
                    return Err(TrailError::Validation(format!(
                        "unknown field `{unknown}` in assert suite wrapper"
                    )));
                }
                serde_json::from_value::<Vec<AssertRule>>(checks)?
            }
            None => vec![serde_json::from_value::<AssertRule>(Value::Object(object))?],
        },
        _ => {
            return Err(TrailError::Validation(
                "assert spec must be a JSON object or array".to_owned(),
            ))
        }
    };

    if rules.is_empty() {
        return Err(TrailError::Validation(
            "assert spec must declare at least one check".to_owned(),
        ));
    }

    for rule in &mut rules {
        rule.name = rule.name.trim().to_owned();
        rule.why = rule.why.trim().to_owned();
        rule.source = normalize_optional_string(rule.source.take());
        rule.since = normalize_optional_string(rule.since.take());
        rule.group_by = normalize_optional_string(rule.group_by.take());
        validate_rule(rule)?;
    }

    Ok(rules)
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn validate_rule(rule: &AssertRule) -> Result<()> {
    if rule.name.is_empty() {
        return Err(TrailError::Validation(
            "assert rule requires a non-empty name".to_owned(),
        ));
    }
    if rule.why.is_empty() {
        return Err(TrailError::Validation(format!(
            "assert rule '{}' must cite its origin in a non-empty `why`",
            rule.name
        )));
    }
    if let Some(source) = &rule.source {
        validate_source_name(source)?;
    }
    if let Some(since) = &rule.since {
        parse_since_duration_ms(since)?;
    }
    if let Some(expect) = &rule.expect {
        if let Some(distinct) = &expect.distinct {
            if distinct.trim().is_empty() {
                return Err(TrailError::Validation(format!(
                    "assert rule '{}' has an empty `expect.distinct` field",
                    rule.name
                )));
            }
        }
        if let Some(gte) = expect.count_gte {
            if let Some(lte) = expect.count_lte {
                if gte > lte {
                    return Err(TrailError::Validation(format!(
                        "assert rule '{}' has count_gte {gte} greater than count_lte {lte}",
                        rule.name
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_source_name(source: &str) -> Result<()> {
    if is_traces_source(source) {
        return Ok(());
    }
    EventSource::parse(source).map(|_| ())
}

pub(crate) fn is_traces_source(source: &str) -> bool {
    matches!(
        source.trim(),
        "victoriatraces" | "victoria_traces" | "victoria-traces"
    )
}

pub(crate) fn rule_requires_traces(rule: &AssertRule) -> bool {
    rule.require_live_traces == Some(true)
        || rule
            .source
            .as_deref()
            .map(is_traces_source)
            .unwrap_or(false)
}

pub(crate) fn source_event_source(rule: &AssertRule) -> Result<Option<EventSource>> {
    match rule.source.as_deref() {
        None => Ok(None),
        Some(source) if is_traces_source(source) => Ok(Some(EventSource::Span)),
        Some(source) => EventSource::parse(source).map(Some),
    }
}
