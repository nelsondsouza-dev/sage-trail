use std::collections::BTreeMap;

use serde_json::Value;

use crate::scrub::Scrubber;
use crate::types::is_allowed_attr;

pub(super) fn build_span_attrs(
    object: &serde_json::Map<String, Value>,
    scrubber: &Scrubber,
) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    for (raw_key, raw_value) in object {
        let Some(key) = normalize_span_attr_key(raw_key) else {
            continue;
        };
        if !(is_allowed_attr(&key) || is_allowed_attr(raw_key)) {
            continue;
        }
        let Some(text) = value_to_attr_string(raw_value) else {
            continue;
        };
        attrs.insert(key, scrubber.scrub_str(&text));
    }
    attrs
}

fn normalize_span_attr_key(key: &str) -> Option<String> {
    if key == "resource_attr:service.name" {
        return Some(key.to_owned());
    }
    if let Some(rest) = key.strip_prefix("span_attr:") {
        let rest = rest.trim();
        return (!rest.is_empty()).then(|| rest.to_owned());
    }
    if let Some(rest) = key.strip_prefix("resource_attr:") {
        let rest = rest.trim();
        return (!rest.is_empty()).then(|| rest.to_owned());
    }
    (!key.trim().is_empty()).then(|| key.to_owned())
}

pub(super) fn value_to_attr_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value).ok(),
    }
}

pub(super) fn span_service_name(object: &serde_json::Map<String, Value>) -> Option<String> {
    for key in [
        "resource_attr:service.name",
        "service.name",
        "resource_attr:service_name",
        "service_name",
        "service",
    ] {
        if let Some(value) = object.get(key).and_then(value_to_attr_string) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    for container in [
        "resource_attr",
        "resource_attributes",
        "resource",
        "attributes",
    ] {
        if let Some(Value::Object(nested)) = object.get(container) {
            for key in ["service.name", "service_name", "service"] {
                if let Some(value) = nested.get(key).and_then(value_to_attr_string) {
                    if !value.trim().is_empty() {
                        return Some(value);
                    }
                }
            }
        }
    }
    None
}
