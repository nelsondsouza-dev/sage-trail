use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

pub(crate) const DEFAULT_TRACES_URL: &str = "http://127.0.0.1:10428";

/// `trail`: one local history CLI over traces, sessions, gates, workers,
/// ledger rows, and Commons wakes (ADR-0056).
#[derive(Debug, Parser)]
#[command(
    name = "trail",
    version,
    about = "Local history archive, query, diff, assert, and backup CLI",
    long_about = None,
)]
pub struct Cli {
    /// Permanent SQLite archive.
    #[arg(
        long,
        global = true,
        env = "TRAIL_DB",
        value_name = "PATH",
        default_value_os_t = default_db_path(),
    )]
    pub db: PathBuf,

    /// Emit JSON on stdout instead of a human table.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Refresh the archive from every configured source (idempotent).
    Index(IndexArgs),
    /// List recent events.
    List(ListArgs),
    /// Show one run, trace, session, tree, or thread and its related events.
    Show(ShowArgs),
    /// Poll the archive for newly arrived events.
    Tail(TailArgs),
    /// Grep span events by name and optional attribute.
    Grep(GrepArgs),
    /// Latency and cost statistics grouped by a dimension.
    Stats(StatsArgs),
    /// Compare two archive identifiers.
    Diff(DiffArgs),
    /// Evaluate a declarative assert spec file.
    Assert(AssertArgs),
    /// Search indexed session payloads.
    Search(SearchArgs),
    /// Write and verify an online archive backup.
    Backup(BackupArgs),
    /// Report archive health and fail on stored secrets.
    Doctor(DoctorArgs),
}

#[derive(Debug, Args)]
pub struct IndexArgs {
    /// VictoriaTraces base URL (loopback only).
    #[arg(long, value_name = "URL", default_value = DEFAULT_TRACES_URL)]
    pub traces_url: String,
    /// Directory holding ship-gate logs and `index.jsonl`.
    #[arg(long, value_name = "DIR", default_value_os_t = default_gate_logs_dir())]
    pub gate_logs_dir: PathBuf,
    /// Directory holding `<run-id>/result.json` worker records.
    #[arg(long, value_name = "DIR", default_value_os_t = default_workers_dir())]
    pub workers_dir: PathBuf,
    /// Root holding Claude Code profile sessions.
    #[arg(long, value_name = "DIR", default_value_os_t = default_claude_root())]
    pub claude_root: PathBuf,
    /// Root holding Codex session JSONL files.
    #[arg(long, value_name = "DIR", default_value_os_t = default_codex_root())]
    pub codex_root: PathBuf,
    /// opencode SQLite database.
    #[arg(long, value_name = "PATH", default_value_os_t = default_opencode_db())]
    pub opencode_db: PathBuf,
    /// Usage ledger SQLite database (read only).
    #[arg(long, value_name = "PATH", default_value_os_t = default_usage_db())]
    pub usage_db: PathBuf,
    /// Commons SQLite database (read only).
    #[arg(long, value_name = "PATH", default_value_os_t = default_commons_db())]
    pub commons_db: PathBuf,
    /// Directory of literal secret token files used for scrubbing.
    #[arg(long, value_name = "DIR", default_value_os_t = default_tokens_dir())]
    pub tokens_dir: PathBuf,
    /// Span lookback duration, such as `24h`, `7d`, or `90m`.
    #[arg(long, value_name = "DURATION")]
    pub since: Option<String>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Event source (`span`, `session_event`, `gate_step`, `worker_run`, `wake`, `ledger_row`).
    #[arg(long, value_name = "SOURCE")]
    pub source: Option<String>,
    /// Only events at or after this duration or timestamp.
    #[arg(long, value_name = "SINCE")]
    pub since: Option<String>,
    /// Event outcome (`succeeded`, `failed`, `cancelled`, `refused`, `degraded`, `unknown`).
    #[arg(long, value_name = "OUTCOME")]
    pub outcome: Option<String>,
    /// Exact agent id.
    #[arg(long, value_name = "AGENT")]
    pub agent: Option<String>,
    /// Maximum rows to return.
    #[arg(long, value_name = "N", default_value_t = 100)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    /// Event id, trace id, session id, run id, tree hash, or thread id.
    #[arg(value_name = "ID")]
    pub id: String,
}

#[derive(Debug, Args)]
pub struct TailArgs {
    /// Event source (`span`, `session_event`, `gate_step`, `worker_run`, `wake`, `ledger_row`).
    #[arg(long, value_name = "SOURCE")]
    pub source: Option<String>,
    /// Poll interval in milliseconds.
    #[arg(long, value_name = "MS", default_value_t = 500)]
    pub interval_ms: u64,
    /// Stop after this many polls.
    #[arg(long, value_name = "N", default_value_t = 10)]
    pub max_polls: usize,
    /// Maximum rows per poll.
    #[arg(long, value_name = "N", default_value_t = 50)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct GrepArgs {
    /// Span name substring.
    #[arg(long, value_name = "NAME")]
    pub name: String,
    /// Exact attribute match written as `key=value`.
    #[arg(long, value_name = "K=V")]
    pub attr: Option<String>,
    /// Only events at or after this duration or timestamp.
    #[arg(long, value_name = "SINCE")]
    pub since: Option<String>,
    /// Maximum rows to return.
    #[arg(long, value_name = "N", default_value_t = 100)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct StatsArgs {
    /// Grouping dimension: name, agent, model, step, harness, or source.
    #[arg(long, value_name = "FIELD", default_value = "name")]
    pub by: String,
    /// Only events at or after this duration or timestamp.
    #[arg(long, value_name = "SINCE")]
    pub since: Option<String>,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// First identifier.
    #[arg(value_name = "ID_A")]
    pub id_a: String,
    /// Second identifier.
    #[arg(value_name = "ID_B")]
    pub id_b: String,
}

#[derive(Debug, Args)]
pub struct AssertArgs {
    /// JSON assert spec file.
    #[arg(value_name = "SPEC_FILE")]
    pub spec_file: PathBuf,
    /// Loopback VictoriaTraces URL used by live-traces checks.
    #[arg(long, value_name = "URL")]
    pub traces_url: Option<String>,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Session text query.
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// Maximum hits to return.
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Directory that receives `trail-<ts_ms>.sqlite` backups.
    #[arg(long, value_name = "DIR")]
    pub to: PathBuf,
    /// Keep at most this many verified backups.
    #[arg(long, value_name = "N", default_value_t = 7)]
    pub keep: usize,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// VictoriaTraces base URL (loopback only).
    #[arg(long, value_name = "URL", default_value = DEFAULT_TRACES_URL)]
    pub traces_url: String,
    /// Directory holding ship-gate logs and `index.jsonl`.
    #[arg(long, value_name = "DIR", default_value_os_t = default_gate_logs_dir())]
    pub gate_logs_dir: PathBuf,
    /// Directory holding `<run-id>/result.json` worker records.
    #[arg(long, value_name = "DIR", default_value_os_t = default_workers_dir())]
    pub workers_dir: PathBuf,
    /// Root holding Claude Code profile sessions.
    #[arg(long, value_name = "DIR", default_value_os_t = default_claude_root())]
    pub claude_root: PathBuf,
    /// Root holding Codex session JSONL files.
    #[arg(long, value_name = "DIR", default_value_os_t = default_codex_root())]
    pub codex_root: PathBuf,
    /// opencode SQLite database.
    #[arg(long, value_name = "PATH", default_value_os_t = default_opencode_db())]
    pub opencode_db: PathBuf,
    /// Usage ledger SQLite database (read only).
    #[arg(long, value_name = "PATH", default_value_os_t = default_usage_db())]
    pub usage_db: PathBuf,
    /// Commons SQLite database (read only).
    #[arg(long, value_name = "PATH", default_value_os_t = default_commons_db())]
    pub commons_db: PathBuf,
    /// Directory of literal secret token files used for scrubbing.
    #[arg(long, value_name = "DIR", default_value_os_t = default_tokens_dir())]
    pub tokens_dir: PathBuf,
}

pub(crate) fn home_dir() -> PathBuf {
    match dirs::home_dir() {
        Some(home) => home,
        None => PathBuf::from("."),
    }
}

pub(crate) fn default_db_path() -> PathBuf {
    home_dir().join(".sage").join("data").join("trail.sqlite")
}

pub(crate) fn default_gate_logs_dir() -> PathBuf {
    home_dir().join(".cache").join("ship-gate").join("logs")
}

pub(crate) fn default_workers_dir() -> PathBuf {
    home_dir().join(".cache").join("sage-workers")
}

pub(crate) fn default_claude_root() -> PathBuf {
    home_dir().join(".claude-profiles")
}

pub(crate) fn default_codex_root() -> PathBuf {
    home_dir().join(".codex").join("sessions")
}

pub(crate) fn default_opencode_db() -> PathBuf {
    home_dir()
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db")
}

pub(crate) fn default_usage_db() -> PathBuf {
    home_dir().join(".sage").join("data").join("usage.sqlite")
}

pub(crate) fn default_commons_db() -> PathBuf {
    home_dir().join(".sage").join("commons").join("commons.db")
}

pub(crate) fn default_tokens_dir() -> PathBuf {
    home_dir().join(".sage").join("commons").join("tokens")
}
