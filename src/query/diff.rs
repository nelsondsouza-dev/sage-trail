use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::archive::TrailArchive;
use crate::error::Result;
use crate::types::{Event, Outcome};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffRow {
    pub key: String,
    pub outcome_a: Option<Outcome>,
    pub outcome_b: Option<Outcome>,
    pub duration_ms_a: Option<i64>,
    pub duration_ms_b: Option<i64>,
    pub duration_delta_ms: Option<i64>,
    pub cost_a_nano_usd: Option<i64>,
    pub cost_b_nano_usd: Option<i64>,
    pub cost_delta_nano_usd: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub id_a: String,
    pub id_b: String,
    pub rows: Vec<DiffRow>,
}

/// Compare events tied to two archive identifiers, pairing rows by
/// `(source, name)` and ordinal for duplicates.
pub fn diff_runs(archive: &TrailArchive, id_a: &str, id_b: &str) -> Result<DiffReport> {
    let events_a = archive.events_matching_any_id(id_a)?;
    let events_b = archive.events_matching_any_id(id_b)?;
    let grouped_a = group_for_diff(events_a);
    let grouped_b = group_for_diff(events_b);

    let keys: BTreeSet<(String, String)> =
        grouped_a.keys().chain(grouped_b.keys()).cloned().collect();

    let mut rows: Vec<DiffRow> = Vec::new();
    for key in keys {
        let rows_a = grouped_a.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let rows_b = grouped_b.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let pair_count = rows_a.len().max(rows_b.len());
        let duplicated = pair_count > 1;
        let base = format!("{}:{}", key.0, key.1);

        for ordinal in 0..pair_count {
            let event_a = rows_a.get(ordinal);
            let event_b = rows_b.get(ordinal);
            let duration_a = event_a.and_then(Event::duration_ms);
            let duration_b = event_b.and_then(Event::duration_ms);
            let cost_a = event_a.and_then(|event| event.cost_nano_usd);
            let cost_b = event_b.and_then(|event| event.cost_nano_usd);

            rows.push(DiffRow {
                key: if duplicated {
                    format!("{base}#{ordinal}")
                } else {
                    base.clone()
                },
                outcome_a: event_a.map(|event| event.outcome),
                outcome_b: event_b.map(|event| event.outcome),
                duration_ms_a: duration_a,
                duration_ms_b: duration_b,
                duration_delta_ms: match (duration_a, duration_b) {
                    (Some(a), Some(b)) => b.checked_sub(a),
                    _ => None,
                },
                cost_a_nano_usd: cost_a,
                cost_b_nano_usd: cost_b,
                cost_delta_nano_usd: match (cost_a, cost_b) {
                    (Some(a), Some(b)) => b.checked_sub(a),
                    _ => None,
                },
            });
        }
    }

    Ok(DiffReport {
        id_a: id_a.to_owned(),
        id_b: id_b.to_owned(),
        rows,
    })
}

fn group_for_diff(events: Vec<Event>) -> BTreeMap<(String, String), Vec<Event>> {
    let mut grouped: BTreeMap<(String, String), Vec<Event>> = BTreeMap::new();
    for event in events {
        grouped
            .entry((event.source.as_str().to_owned(), event.name.clone()))
            .or_default()
            .push(event);
    }
    grouped
}
