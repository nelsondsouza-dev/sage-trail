use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Result;

/// Built-in credential patterns. Literal token files are applied before these,
/// so a configured token always wins over heuristic matching.
static CREDENTIAL_PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();

fn credential_patterns() -> &'static [Regex] {
    CREDENTIAL_PATTERNS
        .get_or_init(|| {
            [
                r"sk-ant-[A-Za-z0-9_-]{10,}",
                r"sk-or-[A-Za-z0-9_-]{10,}",
                r"sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{16,}",
                r"gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,}",
                r"xox[baprs]-[A-Za-z0-9-]{10,}",
                r"AKIA[0-9A-Z]{16}",
                r"\b\d{6,}:[A-Za-z0-9_-]{20,}\b",
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
                r"(?i)\bbearer\s+[A-Za-z0-9._~+/-]{8,}=*",
            ]
            .iter()
            .map(|pattern| Regex::new(pattern).expect("built-in credential regex must compile"))
            .collect()
        })
        .as_slice()
}

fn normalize_tokens<I>(tokens: I, min_len: usize) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    let mut tokens: Vec<String> = tokens
        .into_iter()
        .map(|token| token.trim().to_owned())
        .filter(|token| token.len() >= min_len)
        .collect();
    // Greedy replacement needs the longest token first. Lexicographic order
    // breaks ties so the result is deterministic.
    tokens.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    tokens.dedup();
    tokens
}

fn short_hash(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize()).chars().take(8).collect()
}

fn redaction_marker(secret: &str) -> String {
    format!("[REDACTED:{}]", short_hash(secret))
}

/// Replace a regex match, keeping the `Bearer` scheme readable but hashing
/// only the credential portion.
fn redact_match(matched: &str) -> String {
    const BEARER: &str = "bearer";
    let prefix_is_bearer = matched
        .get(..BEARER.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(BEARER));

    if prefix_is_bearer {
        let token = matched
            .get(BEARER.len()..)
            .map(str::trim_start)
            .unwrap_or(matched);
        let prefix = matched.get(..BEARER.len()).unwrap_or(BEARER);
        return format!("{prefix} {}", redaction_marker(token));
    }

    redaction_marker(matched)
}

#[derive(Debug, Clone, Default)]
pub struct Scrubber {
    literal_tokens: Vec<String>,
}

impl Scrubber {
    /// Load literal secret tokens from `dir`.
    ///
    /// A missing directory means "no tokens configured". If the directory
    /// exists, however, any failure to enumerate it or read a visible regular
    /// file is propagated: silently ignoring an unreadable token file would
    /// risk leaking its contents later during ingestion.
    pub fn from_tokens_dir(dir: &Path) -> Result<Self> {
        if !dir.exists() {
            return Ok(Self::default());
        }

        let mut tokens = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let contents = fs::read_to_string(entry.path())?;
            tokens.extend(contents.split_whitespace().map(str::to_owned));
        }

        Ok(Self {
            literal_tokens: normalize_tokens(tokens, 6),
        })
    }

    pub fn from_tokens(tokens: Vec<String>) -> Self {
        Self {
            literal_tokens: normalize_tokens(tokens, 4),
        }
    }

    pub fn scrub_str(&self, input: &str) -> String {
        let mut result = input.to_owned();

        for token in &self.literal_tokens {
            if !token.is_empty() && result.contains(token.as_str()) {
                result = result.replace(token.as_str(), &redaction_marker(token));
            }
        }

        for pattern in credential_patterns() {
            result = pattern
                .replace_all(&result, |captures: &regex::Captures<'_>| {
                    let matched = captures.get(0).map_or("", |m| m.as_str());
                    redact_match(matched)
                })
                .into_owned();
        }

        result
    }

    /// Scrub every string in a JSON tree, including object keys.
    ///
    /// Implemented with an explicit work stack so arbitrarily deep values (for
    /// example synthesized rather than parsed JSON) cannot overflow the call
    /// stack.
    pub fn scrub_json(&self, value: &Value) -> Value {
        let mut tasks = vec![JsonTask::Value(value.clone())];
        let mut results: Vec<Value> = Vec::new();

        while let Some(task) = tasks.pop() {
            match task {
                JsonTask::Value(Value::String(text)) => {
                    results.push(Value::String(self.scrub_str(&text)));
                }
                JsonTask::Value(Value::Array(items)) => {
                    tasks.push(JsonTask::Array(items.len()));
                    for item in items.into_iter().rev() {
                        tasks.push(JsonTask::Value(item));
                    }
                }
                JsonTask::Value(Value::Object(map)) => {
                    let mut keys = Vec::with_capacity(map.len());
                    let mut values = Vec::with_capacity(map.len());
                    for (key, value) in map {
                        keys.push(self.scrub_str(&key));
                        values.push(value);
                    }
                    tasks.push(JsonTask::Object(keys));
                    for value in values.into_iter().rev() {
                        tasks.push(JsonTask::Value(value));
                    }
                }
                JsonTask::Value(other) => results.push(other),
                JsonTask::Array(len) => {
                    let start = results.len().saturating_sub(len);
                    let items: Vec<Value> = results.drain(start..).collect();
                    results.push(Value::Array(items));
                }
                JsonTask::Object(keys) => {
                    let len = keys.len();
                    let start = results.len().saturating_sub(len);
                    let values: Vec<Value> = results.drain(start..).collect();
                    let mut map = serde_json::Map::with_capacity(len);
                    for (key, value) in keys.into_iter().zip(values) {
                        map.insert(key, value);
                    }
                    results.push(Value::Object(map));
                }
            }
        }

        results.pop().unwrap_or(Value::Null)
    }

    pub fn contains_secret(&self, input: &str) -> bool {
        self.literal_tokens
            .iter()
            .any(|token| !token.is_empty() && input.contains(token.as_str()))
            || credential_patterns()
                .iter()
                .any(|pattern| pattern.is_match(input))
    }
}

enum JsonTask {
    Value(Value),
    Array(usize),
    Object(Vec<String>),
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    fn marker(secret: &str) -> String {
        format!("[REDACTED:{}]", short_hash(secret))
    }

    #[test]
    fn literal_tokens_use_stable_sha256_marker() {
        let scrubber = Scrubber::from_tokens(vec!["correct horse battery staple".into()]);
        let input = "before correct horse battery staple after";

        let scrubbed = scrubber.scrub_str(input);
        assert_eq!(
            scrubbed,
            format!("before {} after", marker("correct horse battery staple"))
        );
        assert!(scrubber.contains_secret(input));
        assert!(!scrubber.contains_secret(&scrubbed));
        assert_eq!(scrubber.scrub_str(&scrubbed), scrubbed);
    }

    #[test]
    fn tokens_are_trimmed_filtered_and_sorted_longest_first() {
        let scrubber = Scrubber::from_tokens(vec![
            "  abcdefgh  ".into(),
            "abc".into(),
            "abcd".into(),
            String::new(),
        ]);

        assert_eq!(scrubber.scrub_str("abcdefgh"), marker("abcdefgh"));
        assert_eq!(scrubber.scrub_str("abcd"), marker("abcd"));
        assert!(!scrubber.contains_secret("abc"));
        assert!(!scrubber.contains_secret("  "));
    }

    #[test]
    fn built_in_credential_patterns_are_redacted() {
        let scrubber = Scrubber::default();
        let xoxa = ["xoxa-", "1234567890abcdef"].concat();
        let xoxr = ["xoxr-", "1234567890abcdef"].concat();
        let secrets = [
            "sk-ant-api03-abcdefghijklmnop",
            "sk-or-v1-abcdefghijklmnop",
            "sk-proj-abcdefghijklmnopqrstuvwxyz",
            "sk-svcacct-abcdefghijklmnopqrstuvwxyz",
            "sk-abcdefghijklmnopqrstuvwxyz",
            "ghp_1234567890abcdef",
            "gho_1234567890abcdef",
            "ghu_1234567890abcdef",
            "ghs_1234567890abcdef",
            "ghr_1234567890abcdef",
            "github_pat_1234567890abcdefghij",
            "xoxb-1234567890abcdef",
            "xoxp-1234567890abcdef",
            xoxa.as_str(),
            xoxr.as_str(),
            "xoxs-1234567890abcdef",
            "AKIAIOSFODNN7EXAMPLE",
            "123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----",
        ];

        for secret in secrets {
            let scrubbed = scrubber.scrub_str(secret);
            assert_eq!(
                scrubbed,
                marker(secret),
                "unexpected replacement for {secret}"
            );
            assert!(
                !scrubber.contains_secret(&scrubbed),
                "redaction still contains a secret for {secret}"
            );
            assert_eq!(
                scrubber.scrub_str(&scrubbed),
                scrubbed,
                "scrubbing is not idempotent for {secret}"
            );
        }
    }

    #[test]
    fn bearer_keeps_scheme_and_hashes_only_the_token() {
        let scrubber = Scrubber::default();
        let input = "Authorization: Bearer abcdefghijklmnop";

        let scrubbed = scrubber.scrub_str(input);
        assert_eq!(
            scrubbed,
            format!("Authorization: Bearer {}", marker("abcdefghijklmnop"))
        );
        assert!(!scrubber.contains_secret(&scrubbed));
        assert_eq!(scrubber.scrub_str(&scrubbed), scrubbed);
    }

    #[test]
    fn scrub_is_idempotent_for_mixed_literals_and_patterns() {
        let scrubber = Scrubber::from_tokens(vec!["my-literal-token".into()]);
        let input = concat!(
            "token=my-literal-token; anthropic=sk-ant-api03-abcdefghijklmnop; ",
            "github=ghp_1234567890abcdef; header=Bearer abcdefghijklmnop"
        );

        let once = scrubber.scrub_str(input);
        let twice = scrubber.scrub_str(&once);
        assert_eq!(once, twice);
        assert!(!scrubber.contains_secret(&once));
        assert!(!once.contains("my-literal-token"));
        assert!(!once.contains("sk-ant-api03"));
        assert!(!once.contains("ghp_1234567890abcdef"));
    }

    #[test]
    fn missing_token_directory_is_empty() {
        let temp = tempdir().expect("temporary directory");
        let missing = temp.path().join("does-not-exist");

        let scrubber = Scrubber::from_tokens_dir(&missing).expect("missing dir is allowed");
        assert!(!scrubber.contains_secret("plain-token-not-a-pattern"));
        assert_eq!(
            scrubber.scrub_str("plain-token-not-a-pattern"),
            "plain-token-not-a-pattern"
        );
        assert_eq!(
            scrubber.scrub_str("sk-ant-api03-abcdefghijklmnop"),
            marker("sk-ant-api03-abcdefghijklmnop")
        );
    }

    #[test]
    fn token_directory_reads_visible_files_and_skips_hidden_ones() {
        let temp = tempdir().expect("temporary directory");
        let tokens = temp.path().join("tokens");
        fs::create_dir(&tokens).expect("create token dir");
        fs::write(tokens.join("main.txt"), "supersecret-token\nshort\n").expect("write token file");
        fs::write(tokens.join(".hidden"), "hidden-secret-token\n")
            .expect("write hidden token file");

        let scrubber = Scrubber::from_tokens_dir(&tokens).expect("readable token dir");
        assert!(scrubber.contains_secret("supersecret-token"));
        assert_eq!(
            scrubber.scrub_str("supersecret-token"),
            marker("supersecret-token")
        );
        // Five-character tokens are below the directory threshold.
        assert!(!scrubber.contains_secret("short"));
        // Hidden files are intentionally ignored.
        assert!(!scrubber.contains_secret("hidden-secret-token"));
    }

    #[test]
    fn unreadable_token_directory_fails_closed() {
        let temp = tempdir().expect("temporary directory");
        let tokens = temp.path().join("locked-tokens");
        fs::create_dir(&tokens).expect("create token dir");
        fs::write(tokens.join("token.txt"), "locked-secret-token\n").expect("write token file");

        let mut permissions = fs::metadata(&tokens)
            .expect("token dir metadata")
            .permissions();
        permissions.set_mode(0o000);
        fs::set_permissions(&tokens, permissions).expect("lock token dir");

        let is_readable = fs::read_dir(&tokens).is_ok();
        let result = Scrubber::from_tokens_dir(&tokens);

        let mut restore = fs::metadata(&tokens)
            .expect("token dir metadata")
            .permissions();
        restore.set_mode(0o700);
        fs::set_permissions(&tokens, restore).expect("restore token dir permissions");

        // Root can read through mode 000, so only assert the fail-closed
        // behavior when the OS actually enforces the permissions.
        if !is_readable {
            assert!(result.is_err(), "unreadable token dir must fail closed");
        }
    }

    #[test]
    fn unreadable_token_file_fails_closed() {
        let temp = tempdir().expect("temporary directory");
        let tokens = temp.path().join("tokens");
        fs::create_dir(&tokens).expect("create token dir");
        let token_file = tokens.join("token.txt");
        fs::write(&token_file, "locked-secret-token\n").expect("write token file");

        let mut permissions = fs::metadata(&token_file)
            .expect("token file metadata")
            .permissions();
        permissions.set_mode(0o000);
        fs::set_permissions(&token_file, permissions).expect("lock token file");

        let is_readable = fs::read_to_string(&token_file).is_ok();
        let result = Scrubber::from_tokens_dir(&tokens);

        let mut restore = fs::metadata(&token_file)
            .expect("token file metadata")
            .permissions();
        restore.set_mode(0o600);
        fs::set_permissions(&token_file, restore).expect("restore token file permissions");

        if !is_readable {
            assert!(result.is_err(), "unreadable token file must fail closed");
        }
    }

    #[test]
    fn nested_json_strings_and_keys_are_scrubbed() {
        let scrubber = Scrubber::from_tokens(vec!["literal-secret".into()]);
        let value = json!({
            "outer": {
                "sk-ant-api03-abcdefghijklmnop": [
                    "literal-secret",
                    {"nested": "Bearer abcdefghijklmnop"},
                    "safe"
                ],
                "number": 42,
                "flag": true,
                "nothing": null
            }
        });

        let scrubbed = scrubber.scrub_json(&value);
        let rendered = serde_json::to_string(&scrubbed).expect("serialize scrubbed json");

        assert!(!scrubbed.to_string().contains("literal-secret"));
        assert!(!rendered.contains("sk-ant-api03"));
        assert!(!rendered.contains("Bearer abcdefghijklmnop"));
        assert!(!scrubber.contains_secret(&rendered));
        assert_eq!(
            scrubbed.get("outer").and_then(|outer| outer.get("number")),
            Some(&json!(42))
        );
        assert_eq!(
            scrubbed.get("outer").and_then(|outer| outer.get("flag")),
            Some(&json!(true))
        );
        assert_eq!(
            scrubbed.get("outer").and_then(|outer| outer.get("nothing")),
            Some(&Value::Null)
        );

        let inner = scrubbed
            .get("outer")
            .and_then(|outer| outer.get(marker("sk-ant-api03-abcdefghijklmnop")))
            .and_then(|entries| entries.get(2));
        assert_eq!(inner, Some(&json!("safe")));
    }

    #[test]
    fn json_scrubbing_handles_deep_trees_without_recursion() {
        let scrubber = Scrubber::default();
        let secret = "sk-ant-api03-abcdefghijklmnop";
        let mut value = json!(secret);
        for _ in 0..512 {
            value = Value::Array(vec![value]);
        }

        let scrubbed = scrubber.scrub_json(&value);
        let mut current = &scrubbed;
        let mut depth = 0;
        while let Value::Array(items) = current {
            current = items.first().expect("single nested item");
            depth += 1;
        }

        assert_eq!(depth, 512);
        assert_eq!(current, &json!(marker(secret)));
    }
}
