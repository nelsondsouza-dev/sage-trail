use std::collections::{BTreeSet, HashSet};

use super::scan::query_all_events;
use super::MAX_QUERY_LIMIT;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::types::{Event, EventFilter, EventSource};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShowReport {
    pub query_id: String,
    pub primary: Vec<Event>,
    pub related: Vec<Event>,
}

/// Show every event directly tied to `id`, plus one hop of related events.
///
/// `primary` contains the direct archive matches (the event id itself, or a
/// matching trace/session/run/tree/thread identifier). `related` contains
/// events reached by following identifiers of the primary rows exactly one
/// hop; unrelated identifiers are never merged into `primary`.
pub fn show_run(archive: &TrailArchive, id: &str) -> Result<ShowReport> {
    let primary = archive.events_matching_any_id(id)?;
    let mut seen: HashSet<String> = primary.iter().map(|event| event.id.clone()).collect();
    let mut secondary_ids: BTreeSet<String> = BTreeSet::new();

    for event in &primary {
        for value in [
            event.trace_id.as_deref(),
            event.session_id.as_deref(),
            event.run_id.as_deref(),
            event.tree.as_deref(),
            event.thread.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if value != id {
                secondary_ids.insert(value.to_owned());
            }
        }
        for key in ["trace_id", "session_id", "run_id", "tree", "thread"] {
            if let Some(value) = event.attrs.get(key) {
                if value != id {
                    secondary_ids.insert(value.clone());
                }
            }
        }
    }

    let mut related: Vec<Event> = Vec::new();
    for secondary in secondary_ids {
        for event in archive.events_matching_any_id(&secondary)? {
            if seen.insert(event.id.clone()) {
                related.push(event);
            }
        }
    }
    related.sort_by(|left, right| {
        left.at_ms
            .cmp(&right.at_ms)
            .then_with(|| left.id.cmp(&right.id))
    });

    Ok(ShowReport {
        query_id: id.to_owned(),
        primary,
        related,
    })
}

/// Filter span events by a name substring and an optional exact attribute.
pub fn grep_spans(
    archive: &TrailArchive,
    name: &str,
    attr: Option<(&str, &str)>,
    since_ms: Option<i64>,
    limit: usize,
) -> Result<Vec<Event>> {
    let filter = EventFilter {
        source: Some(EventSource::Span),
        since_ms,
        name_contains: if name.is_empty() {
            None
        } else {
            Some(name.to_owned())
        },
        limit: Some(MAX_QUERY_LIMIT),
        ..EventFilter::default()
    };

    let mut matched: Vec<Event> = query_all_events(archive, &filter)?
        .into_iter()
        .filter(|event| match attr {
            Some((key, value)) => matches!(event.attrs.get(key), Some(found) if found == value),
            None => true,
        })
        .collect();
    matched.truncate(limit.clamp(1, MAX_QUERY_LIMIT));
    Ok(matched)
}
