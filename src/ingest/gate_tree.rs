use std::path::Path;

pub(crate) fn filename_key(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("unknown")
        .to_owned()
}

pub(crate) fn tree_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem().and_then(|stem| stem.to_str())?;
    let mut candidates: Vec<&str> = stem
        .split('-')
        .skip(1)
        .filter(|segment| is_hex_token(segment))
        .collect();
    candidates.sort_by_key(|segment| std::cmp::Reverse(segment.len()));
    candidates
        .into_iter()
        .find(|segment| {
            segment
                .chars()
                .any(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_digit())
        })
        .map(str::to_owned)
}

pub(crate) fn is_hex_token(token: &str) -> bool {
    (6..=64).contains(&token.len())
        && token
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && ch.is_ascii())
}
