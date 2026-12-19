use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, Row};

use super::common::{
    column_expr, first_present, index_sqlite_by_rowid, insert_attr, open_read_only, scrubbed,
    sql_ms, sql_text, table_columns,
};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

fn commons_query(columns: &HashSet<String>, since_rowid: bool) -> Result<String> {
    let key_column = first_present(columns, &["mention", "id"]).ok_or_else(|| {
        TrailError::SourceUnreachable("wakes has neither mention nor id column".to_owned())
    })?;
    let agent_column = first_present(columns, &["target", "agent_id"]);
    let time_column = first_present(columns, &["born_at", "created_at"]);
    let where_clause = if since_rowid { " WHERE rowid > ?1" } else { "" };
    let order_clause = if since_rowid {
        "rowid ASC".to_owned()
    } else {
        format!("\"{key_column}\"")
    };
    Ok(format!(
        "SELECT \"{key_column}\" AS c_key, {} AS c_agent, {} AS c_thread, \
         {} AS c_state, {} AS c_time FROM wakes{where_clause} ORDER BY {order_clause}",
        agent_column.map_or_else(|| "NULL".to_owned(), |name| format!("\"{name}\"")),
        column_expr(columns, "thread"),
        column_expr(columns, "state"),
        time_column.map_or_else(|| "NULL".to_owned(), |name| format!("\"{name}\"")),
    ))
}

fn commons_attrs(
    agent_id: Option<&str>,
    thread: Option<&str>,
    state: Option<&str>,
) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    if let Some(agent) = agent_id {
        insert_attr(&mut attrs, "agent_id", agent);
    }
    if let Some(thread) = thread {
        insert_attr(&mut attrs, "thread", thread);
    }
    if let Some(state) = state {
        insert_attr(&mut attrs, "commons.state", state);
    }
    attrs
}

fn commons_row_event(row: &Row<'_>, db_path: &Path, scrubber: &Scrubber) -> Result<Option<Event>> {
    let Some(wake_key) = sql_text(row.get_ref(0)?) else {
        return Ok(None);
    };
    let agent_id = scrubbed(scrubber, sql_text(row.get_ref(1)?));
    let thread = scrubbed(scrubber, sql_text(row.get_ref(2)?));
    let state = scrubbed(scrubber, sql_text(row.get_ref(3)?));
    let at_ms = sql_ms(row.get_ref(4)?).unwrap_or(0);
    let outcome = state
        .as_deref()
        .and_then(|text| Outcome::parse(text).ok())
        .unwrap_or(Outcome::Unknown);
    let name = state.clone().unwrap_or_else(|| "wake".to_owned());
    let attrs = commons_attrs(agent_id.as_deref(), thread.as_deref(), state.as_deref());
    Ok(Some(Event {
        id: format!("wake:{wake_key}"),
        source: EventSource::Wake,
        at_ms,
        end_ms: None,
        name,
        trace_id: None,
        parent_id: None,
        session_id: None,
        run_id: None,
        tree: None,
        thread,
        agent_id,
        harness: HarnessKind::Commons,
        outcome,
        cost_nano_usd: None,
        tokens: None,
        attrs,
        ref_locator: EventRef {
            store: "commons_wakes".to_owned(),
            locator: format!("{}:{}", db_path.display(), wake_key),
        },
    }))
}

/// Parse all rows of `commons.db`'s `wakes` table (read-only, no body text).
pub fn parse_commons_db(commons_db_path: &Path, scrubber: &Scrubber) -> Result<Vec<Event>> {
    if !commons_db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = open_read_only(commons_db_path)?;
    parse_commons_conn(&conn, commons_db_path, scrubber, None)
}

fn parse_commons_conn(
    conn: &Connection,
    commons_db_path: &Path,
    scrubber: &Scrubber,
    since_rowid: Option<i64>,
) -> Result<Vec<Event>> {
    let columns = table_columns(conn, "wakes")?;
    if columns.is_empty() {
        return Err(TrailError::SourceUnreachable(format!(
            "no wakes table in {}",
            commons_db_path.display()
        )));
    }
    let sql = commons_query(&columns, since_rowid.is_some())?;
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = match since_rowid {
        Some(rowid) => stmt.query(params![rowid])?,
        None => stmt.query([])?,
    };
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(event) = commons_row_event(row, commons_db_path, scrubber)? {
            events.push(event);
        }
    }
    Ok(events)
}

pub fn index_commons(archive: &TrailArchive, commons_db_path: &Path) -> Result<usize> {
    let scrubber = Scrubber::default();
    index_sqlite_by_rowid(
        archive,
        commons_db_path,
        "wakes",
        "commons_wakes",
        |conn, since| parse_commons_conn(conn, commons_db_path, &scrubber, since),
    )
}
