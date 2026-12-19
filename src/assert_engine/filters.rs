use std::collections::BTreeMap;

use crate::types::{Event, HarnessKind, Outcome};

pub(crate) fn filter_event_matches(event: &Event, filter: &BTreeMap<String, String>) -> bool {
    filter.iter().all(|(key, expected)| {
        let expected = expected.trim();
        match key.trim() {
            "name" => event.name == expected,
            "outcome" => outcome_matches(event.outcome, expected),
            "harness" => harness_matches(event.harness, expected),
            "trace_id" => event.trace_id.as_deref() == Some(expected),
            "session_id" => event.session_id.as_deref() == Some(expected),
            "agent_id" => event.agent_id.as_deref() == Some(expected),
            "run_id" => event.run_id.as_deref() == Some(expected),
            "tree" => event.tree.as_deref() == Some(expected),
            "thread" => event.thread.as_deref() == Some(expected),
            "id" => event.id == expected,
            "source" => event.source.as_str() == expected,
            attr => attr_value(event, attr) == Some(expected),
        }
    })
}

fn outcome_matches(outcome: Outcome, expected: &str) -> bool {
    match Outcome::parse(expected) {
        Ok(parsed) => outcome == parsed,
        Err(_) => outcome.as_str() == expected,
    }
}

fn harness_matches(harness: HarnessKind, expected: &str) -> bool {
    match HarnessKind::parse(expected) {
        Ok(parsed) => harness == parsed,
        Err(_) => harness.as_str() == expected,
    }
}

pub(crate) fn field_value(event: &Event, field: &str) -> Option<String> {
    let field = field.trim();
    let value = match field {
        "id" => Some(event.id.clone()),
        "name" => Some(event.name.clone()),
        "outcome" => Some(event.outcome.as_str().to_owned()),
        "harness" => Some(event.harness.as_str().to_owned()),
        "source" => Some(event.source.as_str().to_owned()),
        "trace_id" => event.trace_id.clone(),
        "session_id" => event.session_id.clone(),
        "agent_id" => event.agent_id.clone(),
        "run_id" => event.run_id.clone(),
        "tree" => event.tree.clone(),
        "thread" => event.thread.clone(),
        other => attr_value(event, other).map(str::to_owned),
    };
    value.filter(|text| !text.trim().is_empty())
}

fn attr_value<'a>(event: &'a Event, field: &str) -> Option<&'a str> {
    let field = field.trim();
    if field.is_empty() {
        return None;
    }

    let rest = field
        .strip_prefix("attrs:")
        .or_else(|| field.strip_prefix("attrs."))
        .or_else(|| field.strip_prefix("attr:"));
    if let Some(rest) = rest {
        return attr_value(event, rest);
    }

    if let Some(value) = event.attrs.get(field) {
        if !value.trim().is_empty() {
            return Some(value.as_str());
        }
    }

    if field == "service.name" {
        return event
            .attrs
            .get("resource_attr:service.name")
            .map(String::as_str);
    }

    let alias = field
        .strip_prefix("resource_attr:")
        .or_else(|| field.strip_prefix("span_attr:"));
    match alias {
        Some(key) => event
            .attrs
            .get(key)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty()),
        None => None,
    }
}
