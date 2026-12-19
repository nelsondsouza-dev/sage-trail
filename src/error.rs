use thiserror::Error;

pub type Result<T> = std::result::Result<T, TrailError>;

#[derive(Debug, Error)]
pub enum TrailError {
    #[error("validation error: {0}")]
    Validation(String),

    #[error("storage error: {0}")]
    Storage(#[from] rusqlite::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("http error: {0}")]
    Http(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("source unreachable: {0}")]
    SourceUnreachable(String),

    #[error("assertion failed: {0}")]
    AssertFailed(String),

    #[error("secret detected in stored archive: {0}")]
    SecretLeak(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("trail archive size {footprint} bytes still exceeds retention_bytes_max ({cap}) after pruning")]
    RetentionCap { footprint: u64, cap: u64 },
}
