use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, Row};

use super::common::{
    column_expr, first_present, has, index_sqlite_by_rowid, insert_attr, open_read_only, scrubbed,
    sql_ms, sql_nano, sql_text, sql_u64, sql_usd, table_columns, token_usage,
};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::scrub::Scrubber;
use crate::types::{Event, EventRef, EventSource, HarnessKind, Outcome};

fn ledger_query(columns: &HashSet<String>, since_rowid: bool) -> String {
    let id_expr = if has(columns, "id") {
        "\"id\"".to_owned()
    } else {
        "rowid".to_owned()
    };
    let time_expr = first_present(columns, &["at_ms", "created_at"])
        .map(|name| format!("\"{name}\""))
        .unwrap_or_else(|| "NULL".to_owned());
    let cache_column = first_present(columns, &["cache_read_tokens", "cached_tokens"]);
    let where_clause = if since_rowid { " WHERE rowid > ?1" } else { "" };
    let order_clause = if since_rowid {
        "rowid ASC"
    } else {
        id_expr.as_str()
    };
    format!(
        "SELECT {id_expr} AS c_id, {} AS c_trace, {} AS c_agent, {} AS c_model, \
         {} AS c_provider, {} AS c_in, {} AS c_out, {} AS c_cache, {} AS c_nano, \
         {} AS c_usd, {} AS c_time FROM usage_calls{where_clause} ORDER BY {order_clause}",
        column_expr(columns, "trace_id"),
        column_expr(columns, "agent_id"),
        column_expr(columns, "model"),
        column_expr(columns, "provider"),
        column_expr(columns, "input_tokens"),
        column_expr(columns, "output_tokens"),
        cache_column.map_or_else(|| "NULL".to_owned(), |name| format!("\"{name}\"")),
        column_expr(columns, "cost_nano_usd"),
        column_expr(columns, "cost_usd"),
        time_expr,
    )
}

fn ledger_attrs(
    trace_id: Option<&str>,
    agent_id: Option<&str>,
    model: Option<&str>,
    provider: Option<&str>,
) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    if let Some(trace) = trace_id {
        insert_attr(&mut attrs, "trace_id", trace);
    }
    if let Some(agent) = agent_id {
        insert_attr(&mut attrs, "agent_id", agent);
    }
    if let Some(model) = model {
        insert_attr(&mut attrs, "gen_ai.request.model", model);
    }
    if let Some(provider) = provider {
        insert_attr(&mut attrs, "gen_ai.provider.name", provider);
    }
    attrs
}

fn ledger_row_event(row: &Row<'_>, db_path: &Path, scrubber: &Scrubber) -> Result<Option<Event>> {
    let Some(id) = sql_text(row.get_ref(0)?) else {
        return Ok(None);
    };
    let trace_id = scrubbed(scrubber, sql_text(row.get_ref(1)?));
    let agent_id = scrubbed(scrubber, sql_text(row.get_ref(2)?));
    let model = scrubbed(scrubber, sql_text(row.get_ref(3)?));
    let provider = scrubbed(scrubber, sql_text(row.get_ref(4)?));
    let input = sql_u64(row.get_ref(5)?);
    let output = sql_u64(row.get_ref(6)?);
    let cached = sql_u64(row.get_ref(7)?);
    let cost_nano_usd = match sql_nano(row.get_ref(8)?) {
        Some(value) => Some(value),
        None => sql_usd(row.get_ref(9)?),
    };
    let at_ms = sql_ms(row.get_ref(10)?).unwrap_or(0);
    let name = model.clone().unwrap_or_else(|| "ledger_row".to_owned());
    let attrs = ledger_attrs(
        trace_id.as_deref(),
        agent_id.as_deref(),
        model.as_deref(),
        provider.as_deref(),
    );
    Ok(Some(Event {
        id: format!("ledger:{id}"),
        source: EventSource::LedgerRow,
        at_ms,
        end_ms: None,
        name,
        trace_id,
        parent_id: None,
        session_id: None,
        run_id: None,
        tree: None,
        thread: None,
        agent_id,
        harness: HarnessKind::Other,
        outcome: Outcome::Unknown,
        cost_nano_usd,
        tokens: token_usage(input, output, cached),
        attrs,
        ref_locator: EventRef {
            store: "usage_ledger".to_owned(),
            locator: format!("{}:{}", db_path.display(), id),
        },
    }))
}

/// Parse all rows of `usage.sqlite`'s `usage_calls` table.
pub fn parse_ledger_db(usage_db_path: &Path, scrubber: &Scrubber) -> Result<Vec<Event>> {
    if !usage_db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = open_read_only(usage_db_path)?;
    parse_ledger_conn(&conn, usage_db_path, scrubber, None)
}

fn parse_ledger_conn(
    conn: &Connection,
    usage_db_path: &Path,
    scrubber: &Scrubber,
    since_rowid: Option<i64>,
) -> Result<Vec<Event>> {
    let columns = table_columns(conn, "usage_calls")?;
    if columns.is_empty() {
        return Err(TrailError::SourceUnreachable(format!(
            "no usage_calls table in {}",
            usage_db_path.display()
        )));
    }
    let sql = ledger_query(&columns, since_rowid.is_some());
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = match since_rowid {
        Some(rowid) => stmt.query(params![rowid])?,
        None => stmt.query([])?,
    };
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(event) = ledger_row_event(row, usage_db_path, scrubber)? {
            events.push(event);
        }
    }
    Ok(events)
}

pub fn index_ledger(archive: &TrailArchive, usage_db_path: &Path) -> Result<usize> {
    let scrubber = Scrubber::default();
    index_sqlite_by_rowid(
        archive,
        usage_db_path,
        "usage_calls",
        "usage_ledger",
        |conn, since| parse_ledger_conn(conn, usage_db_path, &scrubber, since),
    )
}
