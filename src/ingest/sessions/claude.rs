use std::path::Path;

use super::jsonl::index_jsonl_root;
use super::SessionIndexReport;
use crate::archive::TrailArchive;
use crate::error::Result;
use crate::scrub::Scrubber;
use crate::types::HarnessKind;

pub(super) fn index_claude(
    root: &Path,
    archive: &TrailArchive,
    scrubber: &Scrubber,
    now_ms: i64,
    report: &mut SessionIndexReport,
) -> Result<()> {
    index_jsonl_root(
        HarnessKind::ClaudeCode,
        root,
        archive,
        scrubber,
        now_ms,
        report,
    )
}
