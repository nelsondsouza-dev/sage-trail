use std::collections::BTreeMap;

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, Row};

use super::{counts_from_conn, ArchiveCounts, SearchHit, TrailArchive, EVENT_COLS, EVENT_COLS_E};
use crate::error::{Result, TrailError};
use crate::types::{Event, EventFilter, EventSource, HarnessKind, Outcome, TokenUsage};

impl TrailArchive {
    /// Parameterized event query honoring every [`EventFilter`] field.
    pub fn query_events(&self, filter: &EventFilter) -> Result<Vec<Event>> {
        self.query_events_with_cursor(filter, None)
    }

    pub(crate) fn query_events_after(
        &self,
        filter: &EventFilter,
        after_at_ms: i64,
        after_id: &str,
    ) -> Result<Vec<Event>> {
        self.query_events_with_cursor(filter, Some((after_at_ms, after_id)))
    }

    fn query_events_with_cursor(
        &self,
        filter: &EventFilter,
        cursor: Option<(i64, &str)>,
    ) -> Result<Vec<Event>> {
        let limit = filter.limit.unwrap_or(500).min(5000);
        let limit_i64 = i64::try_from(limit)
            .map_err(|_| TrailError::Validation("event filter limit out of range".into()))?;

        let (mut clauses, mut params) = build_filter_clauses(filter);
        if let Some((at_ms, id)) = cursor {
            clauses.push("(at_ms < ? OR (at_ms = ? AND id > ?))");
            params.push(Value::Integer(at_ms));
            params.push(Value::Integer(at_ms));
            params.push(Value::Text(id.to_string()));
        }

        let mut sql = format!("SELECT {EVENT_COLS} FROM events");
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY at_ms DESC, id ASC LIMIT ?");
        params.push(Value::Integer(limit_i64));

        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let mapped = stmt.query_map(params_from_iter(params.iter()), row_to_event)?;
        let mut events = Vec::new();
        for event in mapped {
            events.push(event?);
        }
        Ok(events)
    }

    /// Alias for [`TrailArchive::query_events`], kept for query-layer callers.
    pub fn list_events(&self, filter: &EventFilter) -> Result<Vec<Event>> {
        self.query_events(filter)
    }

    /// Fetch a single event by primary key, if present.
    pub fn get_event(&self, id: &str) -> Result<Option<Event>> {
        let conn = self.lock_conn()?;
        let sql = format!("SELECT {EVENT_COLS} FROM events WHERE id = ?1");
        match conn.query_row(&sql, params![id], row_to_event) {
            Ok(event) => Ok(Some(event)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Filter events by an exact `attrs` key/value pair via SQLite `json_each`.
    pub fn query_events_by_attr(
        &self,
        key: &str,
        value: &str,
        limit: Option<usize>,
    ) -> Result<Vec<Event>> {
        if key.is_empty() {
            return Err(TrailError::Validation(
                "attribute key must not be empty".into(),
            ));
        }
        let bounded = limit.unwrap_or(500).min(5000);
        let limit_i64 = i64::try_from(bounded)
            .map_err(|_| TrailError::Validation("attribute query limit out of range".into()))?;
        let sql = format!(
            "SELECT {EVENT_COLS} FROM events \
             WHERE EXISTS (SELECT 1 FROM json_each(events.attrs_json) \
             WHERE key = ?1 AND value = ?2 AND type = 'text') \
             ORDER BY at_ms DESC, id ASC LIMIT ?3"
        );
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let mapped = stmt.query_map(params![key, value, limit_i64], row_to_event)?;
        let mut events = Vec::new();
        for event in mapped {
            events.push(event?);
        }
        Ok(events)
    }

    pub(crate) fn last_session_hints(
        &self,
        file_path: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        let conn = self.lock_conn()?;
        let sql = "SELECT sb.session_id, e.tree \
                   FROM session_blobs sb \
                   JOIN events e ON e.id = sb.event_id \
                   WHERE sb.file_path = ?1 \
                   ORDER BY sb.byte_offset DESC LIMIT 1";
        match conn.query_row(sql, params![file_path], |row| {
            let session_id: String = row.get(0)?;
            let tree: Option<String> = row.get(1)?;
            Ok((Some(session_id), tree))
        }) {
            Ok(hints) => Ok(hints),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok((None, None)),
            Err(error) => Err(error.into()),
        }
    }

    /// Every event whose `id`, `trace_id`, `session_id`, `run_id`, `tree`, or
    /// `thread` equals `id`, oldest first.
    pub fn events_matching_any_id(&self, id: &str) -> Result<Vec<Event>> {
        if id.trim().is_empty() {
            return Err(TrailError::Validation("id must not be empty".into()));
        }
        let sql = format!(
            "SELECT {EVENT_COLS} FROM events WHERE id = ?1 OR trace_id = ?1 OR \
             session_id = ?1 OR run_id = ?1 OR tree = ?1 OR thread = ?1 \
             ORDER BY at_ms ASC, id ASC"
        );
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let mapped = stmt.query_map(params![id], row_to_event)?;
        let mut events = Vec::new();
        for event in mapped {
            events.push(event?);
        }
        Ok(events)
    }

    /// Full-text search over stored session payloads.
    ///
    /// The user query is wrapped in double quotes (embedded quotes doubled)
    /// so FTS5 operators in the input are treated as literal phrase text. If
    /// the FTS5 query still fails to parse, a `LIKE` fallback over the FTS
    /// content is used instead of surfacing the parse error.
    pub fn search_sessions(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(TrailError::Validation(
                "search query must not be empty".into(),
            ));
        }
        let bounded = i64::try_from(limit.clamp(1, 500))
            .map_err(|_| TrailError::Validation("search limit out of range".into()))?;
        let fts_query = format!("\"{}\"", trimmed.replace('"', "\"\""));

        let conn = self.lock_conn()?;
        match run_fts_search(&conn, &fts_query, bounded) {
            Ok(hits) => Ok(hits),
            Err(fts_error) => match run_like_search(&conn, trimmed, bounded) {
                Ok(hits) => Ok(hits),
                Err(_) => Err(fts_error),
            },
        }
    }

    pub fn table_counts(&self) -> Result<ArchiveCounts> {
        let conn = self.lock_conn()?;
        counts_from_conn(&conn)
    }

    pub fn file_size_bytes(&self) -> Result<u64> {
        if self.file_backed {
            return Ok(std::fs::metadata(&self.path)?.len());
        }
        let conn = self.lock_conn()?;
        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let pages = u64::try_from(page_count)
            .map_err(|_| TrailError::Validation("negative page_count".into()))?;
        let size = u64::try_from(page_size)
            .map_err(|_| TrailError::Validation("negative page_size".into()))?;
        pages
            .checked_mul(size)
            .ok_or_else(|| TrailError::Validation("archive size overflow".into()))
    }

    /// Stream minimal `(group_key, duration_ms, cost_nano_usd)` samples for
    /// statistics without loading `attrs_json` into Rust for every row.
    pub(crate) fn for_each_stats_sample<F>(
        &self,
        dimension: &str,
        since_ms: Option<i64>,
        mut f: F,
    ) -> Result<()>
    where
        F: FnMut(String, Option<i64>, Option<i64>),
    {
        let (key_expr, step_only) = match dimension {
            "name" => ("name", false),
            "step" => ("name", true),
            "harness" => ("harness", false),
            "source" => ("source", false),
            "agent" => (
                "CAST(COALESCE(agent_id, json_extract(attrs_json, '$.agent_id'), \
                 json_extract(attrs_json, '$.agent'), '<none>') AS TEXT)",
                false,
            ),
            "model" => (
                "CAST(COALESCE(\
                 NULLIF(TRIM(CAST(json_extract(attrs_json, '$.\"gen_ai.request.model\"') AS TEXT)), ''), \
                 NULLIF(TRIM(CAST(json_extract(attrs_json, '$.\"gen_ai.model\"') AS TEXT)), ''), \
                 NULLIF(TRIM(CAST(json_extract(attrs_json, '$.model') AS TEXT)), ''), \
                 '<none>') AS TEXT)",
                false,
            ),
            other => {
                return Err(TrailError::Validation(format!(
                    "unknown stats group_by: {other}"
                )));
            }
        };

        let sql = match (step_only, since_ms.is_some()) {
            (true, true) => format!(
                "SELECT {key_expr}, at_ms, end_ms, cost_nano_usd FROM events \
                 WHERE source = 'gate_step' AND at_ms >= ?1"
            ),
            (true, false) => format!(
                "SELECT {key_expr}, at_ms, end_ms, cost_nano_usd FROM events \
                 WHERE source = 'gate_step'"
            ),
            (false, true) => format!(
                "SELECT {key_expr}, at_ms, end_ms, cost_nano_usd FROM events \
                 WHERE at_ms >= ?1"
            ),
            (false, false) => {
                format!("SELECT {key_expr}, at_ms, end_ms, cost_nano_usd FROM events")
            }
        };

        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = match since_ms {
            Some(since) => stmt.query(params![since])?,
            None => stmt.query([])?,
        };
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let at_ms: i64 = row.get(1)?;
            let end_ms: Option<i64> = row.get(2)?;
            let cost_nano_usd: Option<i64> = row.get(3)?;
            let duration_ms = end_ms.and_then(|end| end.checked_sub(at_ms));
            f(key, duration_ms, cost_nano_usd);
        }
        Ok(())
    }
}

fn build_filter_clauses(filter: &EventFilter) -> (Vec<&'static str>, Vec<Value>) {
    let mut clauses: Vec<&'static str> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    if let Some(source) = filter.source {
        clauses.push("source = ?");
        params.push(Value::Text(source.as_str().to_string()));
    }
    if let Some(since_ms) = filter.since_ms {
        clauses.push("at_ms >= ?");
        params.push(Value::Integer(since_ms));
    }
    if let Some(until_ms) = filter.until_ms {
        clauses.push("at_ms <= ?");
        params.push(Value::Integer(until_ms));
    }
    if let Some(outcome) = filter.outcome {
        clauses.push("outcome = ?");
        params.push(Value::Text(outcome.as_str().to_string()));
    }
    if let Some(agent_id) = &filter.agent_id {
        clauses.push("agent_id = ?");
        params.push(Value::Text(agent_id.clone()));
    }
    if let Some(name_contains) = &filter.name_contains {
        clauses.push("name LIKE ? ESCAPE '\\'");
        params.push(Value::Text(format!("%{}%", escape_like(name_contains))));
    }
    (clauses, params)
}

fn conversion_error(index: usize, message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(TrailError::Validation(message)),
    )
}

fn non_negative_u64(value: i64, index: usize) -> rusqlite::Result<u64> {
    u64::try_from(value)
        .map_err(|_| conversion_error(index, format!("negative token count at column {index}")))
}

fn row_to_event(row: &Row<'_>) -> rusqlite::Result<Event> {
    let source_str: String = row.get(1)?;
    let source =
        EventSource::parse(&source_str).map_err(|error| conversion_error(1, error.to_string()))?;
    let harness_str: String = row.get(12)?;
    let harness = HarnessKind::parse(&harness_str)
        .map_err(|error| conversion_error(12, error.to_string()))?;
    let outcome_str: String = row.get(13)?;
    let outcome =
        Outcome::parse(&outcome_str).map_err(|error| conversion_error(13, error.to_string()))?;

    let tokens_in: Option<i64> = row.get(15)?;
    let tokens_out: Option<i64> = row.get(16)?;
    let tokens_cached: Option<i64> = row.get(17)?;
    let tokens = match (tokens_in, tokens_out) {
        (Some(input), Some(output)) => Some(TokenUsage {
            input: non_negative_u64(input, 15)?,
            output: non_negative_u64(output, 16)?,
            cached: match tokens_cached {
                Some(cached) => Some(non_negative_u64(cached, 17)?),
                None => None,
            },
        }),
        _ => None,
    };

    let attrs_json: String = row.get(18)?;
    let attrs: BTreeMap<String, String> = serde_json::from_str(&attrs_json)
        .map_err(|error| conversion_error(18, error.to_string()))?;

    Ok(Event {
        id: row.get(0)?,
        source,
        at_ms: row.get(2)?,
        end_ms: row.get(3)?,
        name: row.get(4)?,
        trace_id: row.get(5)?,
        parent_id: row.get(6)?,
        session_id: row.get(7)?,
        run_id: row.get(8)?,
        tree: row.get(9)?,
        thread: row.get(10)?,
        agent_id: row.get(11)?,
        harness,
        outcome,
        cost_nano_usd: row.get(14)?,
        tokens,
        attrs,
        ref_locator: crate::types::EventRef {
            store: row.get(19)?,
            locator: row.get(20)?,
        },
    })
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Short excerpt of `content` around the first match of `query`, used as the
/// snippet for the `LIKE` fallback path.
fn make_excerpt(content: &str, query: &str) -> String {
    const WINDOW: usize = 40;
    let lower = content.to_ascii_lowercase();
    let needle = query.trim().to_ascii_lowercase();
    let found = if needle.is_empty() {
        None
    } else {
        lower.find(&needle).or_else(|| {
            query
                .split_whitespace()
                .find_map(|token| lower.find(&token.to_ascii_lowercase()))
        })
    };
    match found {
        Some(pos) => {
            let mut start = pos.saturating_sub(WINDOW);
            while start > 0 && !content.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = (pos + WINDOW).min(content.len());
            while end < content.len() && !content.is_char_boundary(end) {
                end += 1;
            }
            let mut excerpt = String::new();
            if start > 0 {
                excerpt.push_str("...");
            }
            excerpt.push_str(content[start..end].trim());
            if end < content.len() {
                excerpt.push_str("...");
            }
            excerpt
        }
        None => content.chars().take(120).collect(),
    }
}

fn run_fts_search(conn: &Connection, fts_query: &str, limit: i64) -> Result<Vec<SearchHit>> {
    let sql = format!(
        "SELECT {EVENT_COLS_E}, snippet(session_fts, 1, '[', ']', '...', 8) \
         FROM session_fts JOIN events ON events.id = session_fts.event_id \
         WHERE session_fts MATCH ?1 ORDER BY events.at_ms DESC, events.id ASC LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(params![fts_query, limit], |row| {
        let event = row_to_event(row)?;
        let snippet: String = row.get(21)?;
        Ok(SearchHit {
            event_id: event.id.clone(),
            snippet,
            event,
        })
    })?;
    let mut hits = Vec::new();
    for hit in mapped {
        hits.push(hit?);
    }
    Ok(hits)
}

pub(super) fn run_like_search(
    conn: &Connection,
    query: &str,
    limit: i64,
) -> Result<Vec<SearchHit>> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(TrailError::Validation(
            "search query must not be empty".into(),
        ));
    }
    let mut clauses: Vec<&str> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    for token in &tokens {
        clauses.push("session_fts.content LIKE ? ESCAPE '\\'");
        params.push(Value::Text(format!("%{}%", escape_like(token))));
    }
    let sql = format!(
        "SELECT {EVENT_COLS_E}, session_fts.content \
         FROM session_fts JOIN events ON events.id = session_fts.event_id \
         WHERE ({}) ORDER BY events.at_ms DESC, events.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    params.push(Value::Integer(limit));
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(params_from_iter(params.iter()), |row| {
        let event = row_to_event(row)?;
        let content: String = row.get(21)?;
        Ok(SearchHit {
            event_id: event.id.clone(),
            snippet: make_excerpt(&content, query),
            event,
        })
    })?;
    let mut hits = Vec::new();
    for hit in mapped {
        hits.push(hit?);
    }
    Ok(hits)
}
