use super::MAX_QUERY_LIMIT;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::types::{Event, EventFilter};

/// Fetch every matching event, paging past the archive's per-query cap.
pub(super) fn query_all_events(archive: &TrailArchive, filter: &EventFilter) -> Result<Vec<Event>> {
    let mut collected: Vec<Event> = Vec::new();
    let mut cursor: Option<(i64, String)> = None;

    loop {
        let page_filter = EventFilter {
            source: filter.source,
            since_ms: filter.since_ms,
            until_ms: filter.until_ms,
            outcome: filter.outcome,
            agent_id: filter.agent_id.clone(),
            name_contains: filter.name_contains.clone(),
            limit: Some(MAX_QUERY_LIMIT),
        };
        let page = match cursor.as_ref() {
            Some((at_ms, id)) => archive.query_events_after(&page_filter, *at_ms, id)?,
            None => archive.query_events(&page_filter)?,
        };
        let page_len = page.len();
        cursor = page.last().map(|event| (event.at_ms, event.id.clone()));
        collected.extend(page);
        if page_len < MAX_QUERY_LIMIT {
            break;
        }
    }

    Ok(collected)
}
