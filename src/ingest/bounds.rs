//! Fail-closed bounds for ingest walks: symlinks are never followed below an
//! ingest root, and single lines / whole files are capped so one hostile or
//! corrupt file cannot exhaust memory.

use std::fs::File;
use std::io::{BufRead, Read as _};
use std::path::{Path, PathBuf};

use crate::error::{Result, TrailError};

const MAX_DEPTH: usize = 6;

/// Longest single line accepted from any ingest source (1 MiB of content).
pub(crate) const MAX_INGEST_LINE_BYTES: usize = 1 << 20;
/// Largest whole file read into memory at once (64 MiB).
pub(crate) const MAX_INGEST_FILE_BYTES: u64 = 64 << 20;
/// Most files/events one directory walk may collect.
pub(crate) const MAX_INGEST_BATCH: usize = 100_000;
/// Most lines consumed from one JSONL file in a single run; the cursor is
/// saved so the remainder is picked up by the next run.
pub(crate) const MAX_JSONL_LINES_PER_RUN: usize = 1_000_000;

/// Outcome of [`read_bounded_line`]. `TooLong` lines are fully consumed but
/// not returned, so the next line starts at a clean boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedLineKind {
    Eof,
    Line,
    TooLong,
}

/// A line's outcome and the bytes consumed for it, newline included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundedLine {
    pub kind: BoundedLineKind,
    pub consumed: usize,
}

/// Length of `path` when it is a regular file, `None` for symlinks,
/// non-files, and missing paths. Uses `symlink_metadata`, which never
/// follows the final component.
pub(crate) fn regular_file_len(path: &Path) -> Option<u64> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let kind = metadata.file_type();
    if kind.is_symlink() || !kind.is_file() {
        return None;
    }
    Some(metadata.len())
}

/// Whether `path` itself is a symbolic link (final component not followed).
#[cfg(test)]
pub(crate) fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
}

/// Open `path` as a bounded regular file: symlinks and oversized files are
/// refused before any bytes are read.
pub(crate) fn open_regular_file(path: &Path, max_bytes: u64) -> Result<File> {
    let len = regular_file_len(path).ok_or_else(|| {
        TrailError::Validation(format!(
            "refusing to read {}: not a regular file below the ingest root",
            path.display()
        ))
    })?;
    if len > max_bytes {
        return Err(TrailError::Validation(format!(
            "refusing to read {}: {len} bytes exceeds the {max_bytes}-byte ingest bound",
            path.display()
        )));
    }
    Ok(File::open(path)?)
}

/// Read one line, allowing at most `max_bytes` content bytes. Overlong lines
/// are drained and reported as [`BoundedLineKind::TooLong`] so an oversized
/// line can be skipped without unbounded allocation or desynchronising the
/// caller.
pub(crate) fn read_bounded_line(
    reader: &mut impl BufRead,
    buf: &mut String,
    max_bytes: usize,
) -> Result<BoundedLine> {
    buf.clear();
    let cap = max_bytes
        .checked_add(1)
        .ok_or_else(|| TrailError::Validation("line byte cap overflow".into()))?;
    let cap =
        u64::try_from(cap).map_err(|_| TrailError::Validation("line byte cap overflow".into()))?;
    let mut raw = Vec::new();
    let read = reader.by_ref().take(cap).read_until(b'\n', &mut raw)?;
    if read == 0 {
        return Ok(BoundedLine {
            kind: BoundedLineKind::Eof,
            consumed: 0,
        });
    }
    let content_len = raw.strip_suffix(b"\n").map_or(raw.len(), <[u8]>::len);
    if content_len > max_bytes {
        let discarded = if raw.ends_with(b"\n") {
            0
        } else {
            discard_to_newline(reader)?
        };
        return Ok(BoundedLine {
            kind: BoundedLineKind::TooLong,
            consumed: read.saturating_add(discarded),
        });
    }
    match String::from_utf8(raw) {
        Ok(text) => *buf = text,
        Err(err) => *buf = String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
    Ok(BoundedLine {
        kind: BoundedLineKind::Line,
        consumed: read,
    })
}

fn discard_to_newline(reader: &mut impl BufRead) -> Result<usize> {
    let mut discarded = 0usize;
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        if available.is_empty() {
            return Ok(discarded);
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let ended = available.get(take - 1) == Some(&b'\n');
        reader.consume(take);
        discarded = discarded.saturating_add(take);
        if ended {
            return Ok(discarded);
        }
    }
}

/// Read every line of `reader` under [`read_bounded_line`], dropping
/// overlong lines and preserving blank ones.
pub(crate) fn read_bounded_lines(
    reader: &mut impl BufRead,
    max_bytes: usize,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        match read_bounded_line(reader, &mut line, max_bytes)?.kind {
            BoundedLineKind::Line => lines.push(line.clone()),
            BoundedLineKind::TooLong => {}
            BoundedLineKind::Eof => return Ok(lines),
        }
    }
}

/// Advance a JSONL reader to the next non-empty line within per-run and
/// per-line bounds, updating `lines_read`, `offset`, and `last_offset` as
/// oversized or blank lines are skipped.
pub(crate) fn next_bounded_jsonl_line(
    reader: &mut impl BufRead,
    line: &mut String,
    lines_read: &mut usize,
    offset: &mut i64,
    last_offset: &mut i64,
) -> Result<Option<i64>> {
    while *lines_read < MAX_JSONL_LINES_PER_RUN {
        line.clear();
        let bounded = read_bounded_line(reader, line, MAX_INGEST_LINE_BYTES)?;
        match bounded.kind {
            BoundedLineKind::Eof => return Ok(None),
            BoundedLineKind::TooLong => {
                *lines_read += 1;
                *offset += i64::try_from(bounded.consumed).unwrap_or(i64::MAX);
                *last_offset = *offset;
                continue;
            }
            BoundedLineKind::Line => {}
        }
        *lines_read += 1;
        let line_start = *offset;
        *offset += i64::try_from(bounded.consumed).unwrap_or(i64::MAX);
        if line.trim().is_empty() {
            *last_offset = *offset;
            continue;
        }
        return Ok(Some(line_start));
    }
    Ok(None)
}

/// Walk `dir` up to [`MAX_DEPTH`], collecting regular `.jsonl` paths while
/// ignoring symlinks and stopping once [`MAX_INGEST_BATCH`] paths are queued.
pub(crate) fn collect_jsonl_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_INGEST_BATCH {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_INGEST_BATCH {
            return;
        }
        // `DirEntry::file_type` is `symlink_metadata`: a link is neither a
        // file nor a directory here, so it can never lead outside the root.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if depth < MAX_DEPTH {
                collect_jsonl_files(&path, depth + 1, out);
            }
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::ingest::write_test_file;

    #[test]
    fn line_bound_skips_oversized_lines_and_accepts_at_cap() {
        let exact = format!("{}\nnext\n", "a".repeat(8));
        let mut reader = Cursor::new(exact);
        let mut buf = String::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 8)
                .expect("at cap")
                .kind,
            BoundedLineKind::Line
        );
        assert_eq!(buf, format!("{}\n", "a".repeat(8)));

        let over = format!("{}\nnext\n", "a".repeat(9));
        let mut reader = Cursor::new(over);
        let mut buf = String::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 8)
                .expect("over cap")
                .kind,
            BoundedLineKind::TooLong
        );
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 8)
                .expect("next line")
                .kind,
            BoundedLineKind::Line
        );
        assert_eq!(buf, "next\n");
    }

    #[test]
    fn line_reader_reports_eof_as_none() {
        let mut reader = Cursor::new(String::new());
        let mut buf = String::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 16)
                .expect("eof")
                .kind,
            BoundedLineKind::Eof
        );
        assert!(buf.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_never_a_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target.txt");
        write_test_file(&target, "payload\n");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert!(is_symlink(&link));
        assert_eq!(regular_file_len(&link), None);
        assert!(open_regular_file(&link, MAX_INGEST_FILE_BYTES).is_err());
        assert_eq!(
            regular_file_len(&target),
            Some(u64::try_from("payload\n".len()).expect("len"))
        );
    }

    #[test]
    fn next_bounded_jsonl_line_skips_blank_lines_and_tracks_offsets() {
        let mut reader = Cursor::new("   \n{\"a\":1}\n\n{\"b\":2}\n");
        let mut line = String::new();
        let mut lines_read = 0usize;
        let mut offset = 0i64;
        let mut last_offset = 0i64;

        let first = next_bounded_jsonl_line(
            &mut reader,
            &mut line,
            &mut lines_read,
            &mut offset,
            &mut last_offset,
        )
        .expect("first line");
        assert_eq!(first, Some(4));
        assert_eq!(line, "{\"a\":1}\n");
        assert_eq!(offset, 12);
        assert_eq!(last_offset, 4);
        last_offset = offset;

        let second = next_bounded_jsonl_line(
            &mut reader,
            &mut line,
            &mut lines_read,
            &mut offset,
            &mut last_offset,
        )
        .expect("second line");
        assert_eq!(second, Some(13));
        assert_eq!(line, "{\"b\":2}\n");
        assert_eq!(lines_read, 4);
        assert_eq!(last_offset, 13);
    }
}
