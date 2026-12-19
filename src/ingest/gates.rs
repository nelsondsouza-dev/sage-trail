use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::archive::TrailArchive;
use crate::error::Result;
use crate::ingest::gate_tree::{filename_key, tree_from_filename};
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

pub(crate) use crate::ingest::epoch::{normalize_epoch, parse_time_ms};

/// Metadata lifted from an optional `index.jsonl` companion file.
#[derive(Debug, Clone, Default)]
struct GateIndexEntry {
    tree: Option<String>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    wall_s: Option<f64>,
    verdict: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingGate {
    category: String,
    ordinal: usize,
    line_no: usize,
    start_ms: Option<i64>,
    tree: Option<String>,
}

/// Parse every `*.log` below `logs_dir`, using `index.jsonl` when present.
pub fn parse_gate_dir(logs_dir: &Path) -> Result<Vec<Event>> {
    if !logs_dir.exists() {
        return Ok(Vec::new());
    }
    let index = load_gate_index(logs_dir)?;

    let mut log_paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(logs_dir)? {
        let entry = entry?;
        // `DirEntry::file_type` never follows links: a symlinked log (or a
        // symlink masquerading as one) is skipped, never read through.
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("log") {
            log_paths.push(path);
        }
    }
    log_paths.sort();

    let mut events = Vec::new();
    for path in log_paths {
        if events.len() >= super::bounds::MAX_INGEST_BATCH {
            return Err(crate::error::TrailError::Validation(format!(
                "gate ingest batch exceeds {} events below {}",
                super::bounds::MAX_INGEST_BATCH,
                logs_dir.display()
            )));
        }
        let entry = lookup_index(&index, &path);
        let mut parsed = parse_gate_log_with_entry(&path, entry.as_ref())?;
        events.append(&mut parsed);
    }
    Ok(events)
}

/// Parse a single gate log without consulting `index.jsonl`.
pub fn parse_gate_log(path: &Path) -> Result<Vec<Event>> {
    parse_gate_log_with_entry(path, None)
}

fn parse_gate_log_with_entry(
    path: &Path,
    index_entry: Option<&GateIndexEntry>,
) -> Result<Vec<Event>> {
    let file = super::bounds::open_regular_file(path, super::bounds::MAX_INGEST_FILE_BYTES)?;
    let mut reader = BufReader::new(file);
    let lines =
        super::bounds::read_bounded_lines(&mut reader, super::bounds::MAX_INGEST_LINE_BYTES)?;
    let defaults = GateDefaults::from_entry(path, index_entry);
    let mut state = GateState::default();
    for (idx, line) in lines.iter().enumerate() {
        let Some(parsed) = parse_marker_line(line) else {
            continue;
        };
        state.apply_marker(path, &defaults, parsed, idx + 1);
    }
    Ok(state.finish(path, &defaults))
}

struct GateDefaults {
    tree: Option<String>,
    at: Option<i64>,
    end: Option<i64>,
    wall: Option<f64>,
    verdict: Option<String>,
}

impl GateDefaults {
    fn from_entry(path: &Path, entry: Option<&GateIndexEntry>) -> Self {
        Self {
            tree: tree_from_filename(path).or_else(|| entry.and_then(|item| item.tree.clone())),
            at: entry.and_then(|item| item.start_ms),
            end: entry.and_then(|item| item.end_ms),
            wall: entry.and_then(|item| item.wall_s),
            verdict: entry.and_then(|item| item.verdict.clone()),
        }
    }
}

#[derive(Default)]
struct GateState {
    ordinals: HashMap<String, usize>,
    pending: Vec<PendingGate>,
    completed: Vec<(usize, Event)>,
}

impl GateState {
    fn apply_marker(
        &mut self,
        path: &Path,
        defaults: &GateDefaults,
        parsed: ParsedMarker,
        line_no: usize,
    ) {
        match parsed.kind {
            MarkerKind::Start => self.start(defaults, parsed, line_no),
            MarkerKind::End => self.end(path, defaults, parsed),
        }
    }

    fn start(&mut self, defaults: &GateDefaults, parsed: ParsedMarker, line_no: usize) {
        let Some(category) = parsed.category else {
            return;
        };
        let ordinal = self.ordinals.entry(category.clone()).or_insert(0);
        let current = *ordinal;
        *ordinal += 1;
        let tree = parsed.tree.or_else(|| defaults.tree.clone());
        self.pending.push(PendingGate {
            category,
            ordinal: current,
            line_no,
            start_ms: parsed.timestamp_ms.or(defaults.at),
            tree,
        });
    }

    fn end(&mut self, path: &Path, defaults: &GateDefaults, parsed: ParsedMarker) {
        let match_idx = match parsed.category.as_ref() {
            Some(category) => self
                .pending
                .iter()
                .position(|gate| gate.category == *category),
            None if self.pending.len() == 1 => Some(0),
            None => None,
        };
        let Some(match_idx) = match_idx else {
            return;
        };
        let gate = self.pending.remove(match_idx);
        let tree = parsed
            .tree
            .or_else(|| gate.tree.clone())
            .or_else(|| defaults.tree.clone());
        let (at_ms, end_ms) = resolve_span(
            gate.start_ms,
            parsed.timestamp_ms,
            parsed.wall_s.or(defaults.wall),
            defaults.at,
            defaults.end,
        );
        let outcome = parsed
            .verdict
            .as_deref()
            .or(defaults.verdict.as_deref())
            .and_then(|verdict| Outcome::parse(verdict).ok())
            .unwrap_or(Outcome::Unknown);
        let event = build_gate_event(GateEventSpec {
            path,
            line_no: gate.line_no,
            category: &gate.category,
            ordinal: gate.ordinal,
            tree,
            at_ms,
            end_ms,
            outcome,
        });
        self.completed.push((gate.line_no, event));
    }

    fn finish(mut self, path: &Path, defaults: &GateDefaults) -> Vec<Event> {
        for gate in self.pending {
            let at_ms = gate.start_ms.or(defaults.at).unwrap_or(0);
            let event = build_gate_event(GateEventSpec {
                path,
                line_no: gate.line_no,
                category: &gate.category,
                ordinal: gate.ordinal,
                tree: gate.tree.or_else(|| defaults.tree.clone()),
                at_ms,
                end_ms: None,
                outcome: Outcome::Unknown,
            });
            self.completed.push((gate.line_no, event));
        }
        self.completed.sort_by_key(|(line_no, _)| *line_no);
        self.completed.into_iter().map(|(_, event)| event).collect()
    }
}

fn resolve_span(
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    wall_s: Option<f64>,
    default_at: Option<i64>,
    default_end: Option<i64>,
) -> (i64, Option<i64>) {
    let wall_ms = wall_s
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| (value * 1000.0).round() as i64);

    let at_ms = start_ms
        .or_else(|| end_ms.zip(wall_ms).map(|(end, wall)| end - wall))
        .or(default_at)
        .unwrap_or(0);
    let resolved_end = wall_ms.map(|wall| at_ms + wall).or(end_ms).or(default_end);
    (at_ms, resolved_end)
}

struct GateEventSpec<'a> {
    path: &'a Path,
    line_no: usize,
    category: &'a str,
    ordinal: usize,
    tree: Option<String>,
    at_ms: i64,
    end_ms: Option<i64>,
    outcome: Outcome,
}

fn build_gate_event(spec: GateEventSpec<'_>) -> Event {
    let tree_key = spec.tree.clone().unwrap_or_else(|| filename_key(spec.path));
    let mut attrs = BTreeMap::new();
    if let Some(tree) = spec.tree.as_deref() {
        insert_attr(&mut attrs, "tree", tree);
    }

    Event {
        id: format!("gate:{tree_key}:{}:{}", spec.category, spec.ordinal),
        source: EventSource::GateStep,
        at_ms: spec.at_ms,
        end_ms: spec.end_ms,
        name: spec.category.to_owned(),
        trace_id: None,
        parent_id: None,
        session_id: None,
        run_id: None,
        tree: spec.tree,
        thread: None,
        agent_id: None,
        harness: HarnessKind::Other,
        outcome: spec.outcome,
        cost_nano_usd: None,
        tokens: None,
        attrs,
        ref_locator: EventRef {
            store: "gate_log".to_owned(),
            locator: format!("{}:line:{}", spec.path.display(), spec.line_no),
        },
    }
}

fn insert_attr(attrs: &mut BTreeMap<String, String>, key: &str, value: &str) {
    if crate::types::is_allowed_attr(key) && !value.is_empty() {
        attrs.insert(key.to_owned(), value.to_owned());
    }
}

fn load_gate_index(logs_dir: &Path) -> Result<HashMap<String, GateIndexEntry>> {
    let index_path = logs_dir.join("index.jsonl");
    let mut map = HashMap::new();
    if !index_path.exists() {
        return Ok(map);
    }
    if super::bounds::regular_file_len(&index_path).is_none() {
        // A symlinked companion cannot point outside the log root.
        return Ok(map);
    }

    let file = super::bounds::open_regular_file(&index_path, super::bounds::MAX_INGEST_FILE_BYTES)?;
    let mut reader = BufReader::new(file);
    let lines =
        super::bounds::read_bounded_lines(&mut reader, super::bounds::MAX_INGEST_LINE_BYTES)?;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(log) = value.get("log").and_then(Value::as_str) else {
            continue;
        };
        let entry = GateIndexEntry {
            tree: json_str(&value, "tree"),
            start_ms: json_time(&value, "start"),
            end_ms: json_time(&value, "end"),
            wall_s: value.get("wall_s").and_then(Value::as_f64),
            verdict: json_str(&value, "verdict"),
        };
        register_index_key(&mut map, log, &entry);
    }
    Ok(map)
}

fn register_index_key(
    map: &mut HashMap<String, GateIndexEntry>,
    log: &str,
    entry: &GateIndexEntry,
) {
    map.insert(log.to_owned(), entry.clone());
    let path = Path::new(log);
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        map.insert(name.to_owned(), entry.clone());
    }
    if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
        map.insert(stem.to_owned(), entry.clone());
    }
}

fn lookup_index(index: &HashMap<String, GateIndexEntry>, path: &Path) -> Option<GateIndexEntry> {
    let name = path.file_name().and_then(|name| name.to_str())?;
    index.get(name).cloned().or_else(|| {
        let stem = path.file_stem().and_then(|stem| stem.to_str())?;
        index.get(stem).cloned()
    })
}

fn json_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn json_time(value: &Value, key: &str) -> Option<i64> {
    let raw = value.get(key)?;
    if let Some(text) = raw.as_str() {
        return parse_time_ms(text);
    }
    raw.as_f64().map(normalize_epoch)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum MarkerKind {
    #[default]
    Start,
    End,
}

#[derive(Debug, Clone, Default)]
struct ParsedMarker {
    kind: MarkerKind,
    timestamp_ms: Option<i64>,
    category: Option<String>,
    verdict: Option<String>,
    wall_s: Option<f64>,
    tree: Option<String>,
}

fn parse_marker_line(line: &str) -> Option<ParsedMarker> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let marker_idx = tokens
        .iter()
        .position(|token| *token == "START" || *token == "END")?;
    let kind = if tokens.get(marker_idx) == Some(&"START") {
        MarkerKind::Start
    } else {
        MarkerKind::End
    };

    let mut parsed = ParsedMarker {
        kind,
        ..ParsedMarker::default()
    };
    for token in &tokens[..marker_idx] {
        absorb_prefix_token(token, &mut parsed);
    }

    let rest = &tokens[marker_idx + 1..];
    let positional: Vec<&str> = rest
        .iter()
        .copied()
        .filter(|token| !token.contains('='))
        .collect();
    for token in rest {
        if let Some((key, value)) = token.split_once('=') {
            absorb_field(key, value, &mut parsed);
        } else if parse_time_ms(token).is_some() {
            parsed.timestamp_ms = parsed.timestamp_ms.or_else(|| parse_time_ms(token));
        }
    }

    match kind {
        MarkerKind::Start => {
            parsed.category = positional.first().map(|value| (*value).to_owned());
        }
        MarkerKind::End => {
            parsed.verdict = positional.first().map(|value| (*value).to_owned());
            let mut idx = 1;
            if let Some(token) = positional.get(idx) {
                if let Some(wall) = parse_wall_s(token) {
                    parsed.wall_s = Some(wall);
                    idx += 1;
                }
            }
            parsed.category = positional.get(idx).map(|value| (*value).to_owned());
        }
    }

    Some(parsed)
}

fn absorb_prefix_token(token: &str, parsed: &mut ParsedMarker) {
    if let Some((key, value)) = token.split_once('=') {
        absorb_field(key, value, parsed);
    } else if parsed.timestamp_ms.is_none() {
        parsed.timestamp_ms = parse_time_ms(token);
    }
}

fn absorb_field(key: &str, value: &str, parsed: &mut ParsedMarker) {
    let key = key.trim();
    let value = value.trim().trim_matches('"');
    match key {
        "ts" | "time" | "timestamp" | "at" | "start" | "started_at" => {
            if parsed.timestamp_ms.is_none() {
                parsed.timestamp_ms = parse_time_ms(value);
            }
        }
        "tree" | "tree_sha" | "head" => {
            if parsed.tree.is_none() && !value.is_empty() {
                parsed.tree = Some(value.to_owned());
            }
        }
        "wall_s" | "wall" => {
            if parsed.wall_s.is_none() {
                parsed.wall_s = parse_wall_s(value);
            }
        }
        "category" | "step" | "name" => {
            if parsed.category.is_none() && !value.is_empty() {
                parsed.category = Some(value.to_owned());
            }
        }
        "verdict" | "outcome" | "result" if parsed.verdict.is_none() && !value.is_empty() => {
            parsed.verdict = Some(value.to_owned());
        }
        _ => {}
    }
}

fn parse_wall_s(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_end_matches('s');
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

pub fn index_gates(archive: &TrailArchive, logs_dir: &Path) -> Result<usize> {
    let events = parse_gate_dir(logs_dir)?;
    let mut added = 0;
    for event in &events {
        if archive.insert_event(event)? {
            added += 1;
        }
    }
    Ok(added)
}

#[cfg(test)]
#[path = "gates_tests.rs"]
mod tests;
