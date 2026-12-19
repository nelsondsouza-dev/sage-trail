use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::common::{
    insert_attr, json_first, json_id_text, json_str, json_value_to_ms, json_value_to_u64, scrubbed,
    sorted_subdirs, token_usage, trace_id_from_traceparent, usd_to_nano,
};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome, TokenUsage};

struct WorkerMeta {
    trace_id: Option<String>,
    agent_id: Option<String>,
    thread: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    head_sha: Option<String>,
    tree: Option<String>,
}

/// Parse one `workers/<id>/result.json` file into an [`Event`].
pub fn parse_worker_result(result_path: &Path, scrubber: &Scrubber) -> Result<Event> {
    let file = crate::ingest::bounds::open_regular_file(
        result_path,
        crate::ingest::bounds::MAX_INGEST_FILE_BYTES,
    )?;
    let value: Value = serde_json::from_reader(file)?;
    parse_worker_value(&value, result_path, scrubber)
}

fn worker_run_id(value: &Value, result_path: &Path) -> Result<String> {
    json_first(value, &["id", "run_id"])
        .and_then(json_id_text)
        .or_else(|| {
            result_path
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .ok_or_else(|| {
            TrailError::Validation(format!(
                "worker result {} has no id/run_id",
                result_path.display()
            ))
        })
}

fn worker_meta(value: &Value, scrubber: &Scrubber) -> WorkerMeta {
    let traceparent = json_str(value, &["traceparent"]);
    WorkerMeta {
        trace_id: scrubbed(
            scrubber,
            json_str(value, &["trace_id"])
                .or_else(|| traceparent.as_deref().and_then(trace_id_from_traceparent)),
        ),
        agent_id: scrubbed(scrubber, json_str(value, &["agent_id"])),
        thread: scrubbed(scrubber, json_str(value, &["thread"])),
        model: scrubbed(scrubber, json_str(value, &["model"])),
        mode: scrubbed(scrubber, json_str(value, &["mode"])),
        head_sha: scrubbed(scrubber, json_str(value, &["head_sha"])),
        tree: scrubbed(scrubber, json_str(value, &["tree_sha", "tree"])),
    }
}

fn worker_attrs(run_id: &str, meta: &WorkerMeta) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    insert_attr(&mut attrs, "run_id", run_id);
    if let Some(agent) = meta.agent_id.as_deref() {
        insert_attr(&mut attrs, "agent_id", agent);
    }
    if let Some(model) = meta.model.as_deref() {
        insert_attr(&mut attrs, "gen_ai.request.model", model);
    }
    if let Some(trace) = meta.trace_id.as_deref() {
        insert_attr(&mut attrs, "trace_id", trace);
    }
    if let Some(thread) = meta.thread.as_deref() {
        insert_attr(&mut attrs, "thread", thread);
    }
    if let Some(head) = meta.head_sha.as_deref() {
        insert_attr(&mut attrs, "vcs.ref.head.revision", head);
    }
    if let Some(mode) = meta.mode.as_deref() {
        insert_attr(&mut attrs, "sage.mode", mode);
    }
    attrs
}

fn worker_wall_ms(value: &Value) -> Option<i64> {
    value
        .get("wall_s")
        .and_then(Value::as_f64)
        .filter(|wall| wall.is_finite() && *wall >= 0.0)
        .map(|wall| (wall * 1000.0).round() as i64)
}

fn parse_worker_value(value: &Value, result_path: &Path, scrubber: &Scrubber) -> Result<Event> {
    let run_id = worker_run_id(value, result_path)?;
    let meta = worker_meta(value, scrubber);
    let at_ms = json_first(value, &["started_at", "at", "created_at"])
        .and_then(json_value_to_ms)
        .unwrap_or(0);
    let wall_ms = worker_wall_ms(value);
    let outcome = match value.get("exit_code").and_then(Value::as_i64) {
        Some(0) => Outcome::Succeeded,
        Some(_) => Outcome::Failed,
        None => Outcome::Unknown,
    };
    let name = meta.mode.clone().unwrap_or_else(|| "worker_run".to_owned());
    let attrs = worker_attrs(&run_id, &meta);
    Ok(Event {
        id: format!("run:{run_id}"),
        source: EventSource::WorkerRun,
        at_ms,
        end_ms: wall_ms.map(|wall| at_ms + wall),
        name,
        trace_id: meta.trace_id,
        parent_id: None,
        session_id: None,
        run_id: Some(run_id.clone()),
        tree: meta.tree,
        thread: meta.thread,
        agent_id: meta.agent_id,
        harness: HarnessKind::Other,
        outcome,
        cost_nano_usd: value
            .get("est_cost_usd")
            .and_then(Value::as_f64)
            .filter(|usd| usd.is_finite())
            .map(usd_to_nano),
        tokens: worker_tokens(value),
        attrs,
        ref_locator: EventRef {
            store: "worker_result".to_owned(),
            locator: result_path.display().to_string(),
        },
    })
}

fn worker_tokens(value: &Value) -> Option<TokenUsage> {
    let object = value.get("tokens").and_then(Value::as_object);
    let from_object = |keys: &[&str]| {
        object
            .and_then(|map| keys.iter().find_map(|key| map.get(*key)))
            .and_then(json_value_to_u64)
    };
    let input = from_object(&["input", "input_tokens", "prompt_tokens"]).or_else(|| {
        json_first(value, &["input_tokens", "prompt_tokens"]).and_then(json_value_to_u64)
    });
    let output = from_object(&["output", "output_tokens", "completion_tokens"]).or_else(|| {
        json_first(value, &["output_tokens", "completion_tokens"]).and_then(json_value_to_u64)
    });
    let cached = from_object(&["cached", "cache_read_tokens", "cached_tokens"]).or_else(|| {
        json_first(value, &["cache_read_tokens", "cached_tokens"]).and_then(json_value_to_u64)
    });
    token_usage(input, output, cached)
}

/// Parse every `workers/*/result.json` below `workers_dir`.
pub fn parse_worker_dir(workers_dir: &Path, scrubber: &Scrubber) -> Result<Vec<Event>> {
    if !workers_dir.exists() {
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    for dir in sorted_subdirs(workers_dir)? {
        let result_path = dir.join("result.json");
        if crate::ingest::bounds::regular_file_len(&result_path).is_none() {
            // Missing, a directory, or a symlink: never follow it.
            continue;
        }
        events.push(parse_worker_result(&result_path, scrubber)?);
    }
    Ok(events)
}

pub fn index_workers(
    archive: &TrailArchive,
    workers_dir: &Path,
    scrubber: &Scrubber,
) -> Result<usize> {
    let events = parse_worker_dir(workers_dir, scrubber)?;
    let mut added = 0;
    for event in &events {
        if archive.insert_event(event)? {
            added += 1;
        }
    }
    Ok(added)
}
