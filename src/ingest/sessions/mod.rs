//! Streaming ingestion of coding-agent session logs.
//!
//! JSONL files are read line-by-line with a byte-offset cursor so a large
//! session file is never loaded wholly into memory. When a file shrinks
//! below the saved cursor the file is re-read from the beginning and the
//! path is reported through [`SessionIndexReport::shrunk_files`].

mod claude;
mod codex;
mod jsonl;
mod opencode;
mod text;

use std::path::Path;

use crate::archive::TrailArchive;
use crate::error::Result;
use crate::scrub::Scrubber;

#[derive(Debug, Clone, Default)]
pub struct SessionIndexReport {
    pub events_added: usize,
    pub shrunk_files: Vec<String>,
}

/// Index claude/codex JSONL roots and the opencode SQLite database.
pub fn index_sessions(
    archive: &TrailArchive,
    claude_root: Option<&Path>,
    codex_root: Option<&Path>,
    opencode_db: Option<&Path>,
    scrubber: &Scrubber,
    now_ms: i64,
) -> Result<SessionIndexReport> {
    let mut report = SessionIndexReport::default();
    if let Some(root) = claude_root {
        claude::index_claude(root, archive, scrubber, now_ms, &mut report)?;
    }
    if let Some(root) = codex_root {
        codex::index_codex(root, archive, scrubber, now_ms, &mut report)?;
    }
    if let Some(db) = opencode_db {
        opencode::index_opencode_db(db, archive, scrubber, now_ms, &mut report)?;
    }
    Ok(report)
}

#[cfg(test)]
#[path = "../sessions_tests.rs"]
mod tests;
