use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags};

use super::{counts_from_conn, set_private_permissions, ArchiveCounts, BackupReport, TrailArchive};
use crate::error::{Result, TrailError};

impl TrailArchive {
    /// Verified online backup via `VACUUM INTO`, reopened read-only and
    /// checked against live row counts, then pruned to `keep_max` files
    /// (oldest first).
    pub fn backup_to(&self, dest_dir: &Path, keep_max: usize, now_ms: i64) -> Result<BackupReport> {
        if keep_max == 0 {
            return Err(TrailError::Validation(
                "backup keep_max must be at least 1".into(),
            ));
        }
        if !self.file_backed {
            return Err(TrailError::Validation(
                "cannot back up an in-memory archive".into(),
            ));
        }
        std::fs::create_dir_all(dest_dir)?;

        // Hold the connection lock across path allocation, snapshot, vacuum,
        // verification, and pruning so concurrent callers never collide, drift
        // counts, or delete an in-flight snapshot.
        let (backup_path, verified_counts, pruned_count) = {
            let conn = self.lock_conn()?;
            let expected = counts_from_conn(&conn)?;
            let backup_path = allocate_backup_path(dest_dir, now_ms)?;
            let verified = match vacuum_and_verify(&conn, &backup_path, &expected) {
                Ok(counts) => counts,
                Err(error) => {
                    let _ = std::fs::remove_file(&backup_path);
                    return Err(error);
                }
            };
            let pruned_count = prune_old_backups(dest_dir, keep_max)?;
            (backup_path, verified, pruned_count)
        };

        Ok(BackupReport {
            backup_path,
            verified_counts,
            pruned_count,
        })
    }
}

fn allocate_backup_path(dest_dir: &Path, now_ms: i64) -> Result<PathBuf> {
    let mut max_suffix: Option<usize> = None;
    for entry in std::fs::read_dir(dest_dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some((stamp, suffix)) = parse_backup_key(&name) {
            if stamp == now_ms {
                max_suffix = Some(max_suffix.map_or(suffix, |cur| cur.max(suffix)));
            }
        }
    }
    match max_suffix {
        None => Ok(dest_dir.join(format!("trail-{now_ms}.sqlite"))),
        Some(suffix) => {
            let next_suffix = suffix.checked_add(1).ok_or_else(|| {
                TrailError::Validation("could not allocate a unique backup filename".into())
            })?;
            Ok(dest_dir.join(format!("trail-{now_ms}-{next_suffix}.sqlite")))
        }
    }
}

fn vacuum_and_verify(
    conn: &Connection,
    backup_path: &Path,
    expected: &ArchiveCounts,
) -> Result<ArchiveCounts> {
    let dest_text = backup_path.to_string_lossy().into_owned();
    conn.execute("VACUUM INTO ?1", params![dest_text])?;
    set_private_permissions(backup_path)?;

    let verify_conn = Connection::open_with_flags(backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let verified = counts_from_conn(&verify_conn)?;
    if verified != *expected {
        return Err(TrailError::Validation(format!(
            "backup verification mismatch: expected {expected:?}, got {verified:?}"
        )));
    }
    Ok(verified)
}

fn parse_strict_i64(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

/// Strict `(timestamp, suffix)` key for `trail-<i64>[-<usize>].sqlite`.
pub(super) fn parse_backup_key(name: &str) -> Option<(i64, usize)> {
    let stem = name.strip_prefix("trail-")?.strip_suffix(".sqlite")?;
    if let Some(stamp) = parse_strict_i64(stem) {
        return Some((stamp, 0));
    }
    let (stamp_str, suffix_str) = stem.rsplit_once('-')?;
    let stamp = parse_strict_i64(stamp_str)?;
    if suffix_str.is_empty() || !suffix_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let suffix = suffix_str.parse::<usize>().ok()?;
    Some((stamp, suffix))
}

fn prune_old_backups(dest_dir: &Path, keep_max: usize) -> Result<usize> {
    let mut backups: Vec<(i64, usize, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dest_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((stamp, suffix)) = parse_backup_key(&name) else {
            continue;
        };
        // `DirEntry::file_type` is link metadata: never prune through a
        // symlink that points outside the backup directory.
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !file_type.is_file() {
            continue;
        }
        backups.push((stamp, suffix, entry.path()));
    }
    backups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let excess = backups.len().saturating_sub(keep_max);
    let mut pruned = 0usize;
    for (_, _, path) in backups.iter().take(excess) {
        match std::fs::remove_file(path) {
            Ok(()) => pruned += 1,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(pruned)
}
