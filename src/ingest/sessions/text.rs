use serde_json::Value;

use crate::scrub::Scrubber;
use crate::types::parse_timestamp_ms;

pub(super) fn searchable_text(value: &Value, scrubber: &Scrubber) -> String {
    let mut parts: Vec<String> = Vec::new();
    collect_text(value, &mut parts);
    let joined = parts.join("\n");
    scrubber.scrub_str(&joined)
}

pub(super) fn collect_text(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if !text.is_empty() {
                out.push(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_text(item, out);
            }
        }
        Value::Object(map) => {
            for (key, nested) in map {
                match key.as_str() {
                    // Identifiers are already tracked structurally; including
                    // them helps search without leaking anything secret.
                    "text" | "content" | "message" | "prompt" | "summary" | "result" | "output"
                    | "cwd" => collect_text(nested, out),
                    _ => {
                        if matches!(nested, Value::Array(_) | Value::Object(_)) {
                            collect_text(nested, out);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn parse_timestamp_ms_safe(text: &str) -> Option<i64> {
    parse_timestamp_ms(text).ok().or_else(|| {
        let numeric: i128 = text.trim().replace('_', "").parse().ok()?;
        let millis = if numeric.unsigned_abs() >= 100_000_000_000_000 {
            numeric / 1_000
        } else if numeric.unsigned_abs() >= 100_000_000_000 {
            numeric
        } else {
            numeric.saturating_mul(1_000)
        };
        i64::try_from(millis).ok()
    })
}
