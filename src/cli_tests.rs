use std::path::PathBuf;

use super::*;
use crate::query::CostSummary;

fn parse(args: &[&str]) -> Cli {
    match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => panic!("expected parse success for {args:?}: {error}"),
    }
}

fn parse_err(args: &[&str]) -> clap::Error {
    match Cli::try_parse_from(args) {
        Ok(_) => panic!("expected parse failure for {args:?}"),
        Err(error) => error,
    }
}

#[test]
fn default_tokens_dir_lives_under_commons() {
    assert_eq!(
        default_tokens_dir(),
        home_dir().join(".sage").join("commons").join("tokens")
    );
    let cli = parse(&["trail", "index"]);
    match cli.command {
        Command::Index(args) => assert_eq!(
            args.tokens_dir,
            home_dir().join(".sage").join("commons").join("tokens")
        ),
        other => panic!("expected index command, got {other:?}"),
    }
}

#[test]
fn global_db_defaults_to_sage_data_and_env_is_supported() {
    let cli = parse(&["trail", "list"]);
    assert_eq!(
        cli.db,
        home_dir().join(".sage").join("data").join("trail.sqlite")
    );
    assert!(!cli.json);

    let cli = parse(&[
        "trail",
        "--db",
        ".cache/sage-test/custom.sqlite",
        "list",
        "--json",
    ]);
    assert_eq!(cli.db, PathBuf::from(".cache/sage-test/custom.sqlite"));
    assert!(cli.json);

    let cli = parse(&["trail", "--db", "x.sqlite", "list"]);
    assert_eq!(cli.db, PathBuf::from("x.sqlite"));
}

#[test]
fn index_parses_all_overrides() {
    let cli = parse(&[
        "trail",
        "index",
        "--traces-url",
        "http://localhost:10428",
        "--gate-logs-dir",
        "/g",
        "--workers-dir",
        "/w",
        "--claude-root",
        "/c",
        "--codex-root",
        "/x",
        "--opencode-db",
        "/o.db",
        "--usage-db",
        "/u.db",
        "--commons-db",
        "/m.db",
        "--tokens-dir",
        "/t",
        "--since",
        "7d",
    ]);
    match cli.command {
        Command::Index(args) => {
            assert_eq!(args.traces_url, "http://localhost:10428");
            assert_eq!(args.gate_logs_dir, PathBuf::from("/g"));
            assert_eq!(args.workers_dir, PathBuf::from("/w"));
            assert_eq!(args.claude_root, PathBuf::from("/c"));
            assert_eq!(args.codex_root, PathBuf::from("/x"));
            assert_eq!(args.opencode_db, PathBuf::from("/o.db"));
            assert_eq!(args.usage_db, PathBuf::from("/u.db"));
            assert_eq!(args.commons_db, PathBuf::from("/m.db"));
            assert_eq!(args.tokens_dir, PathBuf::from("/t"));
            assert_eq!(args.since.as_deref(), Some("7d"));
        }
        other => panic!("expected index command, got {other:?}"),
    }
}

#[test]
fn index_defaults_match_adr_paths() {
    let cli = parse(&["trail", "index"]);
    match cli.command {
        Command::Index(args) => {
            assert_eq!(args.traces_url, DEFAULT_TRACES_URL);
            assert_eq!(args.gate_logs_dir, default_gate_logs_dir());
            assert_eq!(args.workers_dir, default_workers_dir());
            assert_eq!(args.claude_root, default_claude_root());
            assert_eq!(args.codex_root, default_codex_root());
            assert_eq!(args.opencode_db, default_opencode_db());
            assert_eq!(args.usage_db, default_usage_db());
            assert_eq!(args.commons_db, default_commons_db());
            assert_eq!(args.tokens_dir, default_tokens_dir());
            assert!(args.since.is_none());
        }
        other => panic!("expected index command, got {other:?}"),
    }
}

#[test]
fn list_parses_filters_and_limit() {
    let cli = parse(&[
        "trail",
        "list",
        "--source",
        "span",
        "--since",
        "1h",
        "--outcome",
        "failed",
        "--agent",
        "agent-1",
        "--limit",
        "9",
    ]);
    match cli.command {
        Command::List(args) => {
            assert_eq!(args.source.as_deref(), Some("span"));
            assert_eq!(args.since.as_deref(), Some("1h"));
            assert_eq!(args.outcome.as_deref(), Some("failed"));
            assert_eq!(args.agent.as_deref(), Some("agent-1"));
            assert_eq!(args.limit, 9);
        }
        other => panic!("expected list command, got {other:?}"),
    }

    match parse(&["trail", "list"]).command {
        Command::List(args) => assert_eq!(args.limit, 100),
        other => panic!("expected list command, got {other:?}"),
    }
}

#[test]
fn show_takes_one_positional_id() {
    let cli = parse(&["trail", "show", "run-42"]);
    match cli.command {
        Command::Show(args) => assert_eq!(args.id, "run-42"),
        other => panic!("expected show command, got {other:?}"),
    }
    let error = parse_err(&["trail", "show"]);
    assert_eq!(
        error.kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn tail_defaults_are_deterministic_and_bounded() {
    let cli = parse(&["trail", "tail", "--source", "wake"]);
    match cli.command {
        Command::Tail(args) => {
            assert_eq!(args.source.as_deref(), Some("wake"));
            assert_eq!(args.interval_ms, 500);
            assert_eq!(args.max_polls, 10);
            assert_eq!(args.limit, 50);
        }
        other => panic!("expected tail command, got {other:?}"),
    }

    let cli = parse(&[
        "trail",
        "tail",
        "--interval-ms",
        "25",
        "--max-polls",
        "3",
        "--limit",
        "8",
    ]);
    match cli.command {
        Command::Tail(args) => {
            assert_eq!(args.interval_ms, 25);
            assert_eq!(args.max_polls, 3);
            assert_eq!(args.limit, 8);
        }
        other => panic!("expected tail command, got {other:?}"),
    }
}

#[test]
fn grep_parses_name_attr_since_and_limit() {
    let cli = parse(&[
        "trail",
        "grep",
        "--name",
        "model_generate",
        "--attr",
        "gen_ai.request.model=claude",
        "--since",
        "30m",
        "--limit",
        "12",
    ]);
    match cli.command {
        Command::Grep(args) => {
            assert_eq!(args.name, "model_generate");
            assert_eq!(args.attr.as_deref(), Some("gen_ai.request.model=claude"));
            assert_eq!(args.since.as_deref(), Some("30m"));
            assert_eq!(args.limit, 12);
        }
        other => panic!("expected grep command, got {other:?}"),
    }
    assert_eq!(
        parse_err(&["trail", "grep"]).kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn stats_parses_dimension_and_defaults_to_name() {
    match parse(&["trail", "stats"]).command {
        Command::Stats(args) => assert_eq!(args.by, "name"),
        other => panic!("expected stats command, got {other:?}"),
    }
    let cli = parse(&["trail", "stats", "--by", "model", "--since", "24h"]);
    match cli.command {
        Command::Stats(args) => {
            assert_eq!(args.by, "model");
            assert_eq!(args.since.as_deref(), Some("24h"));
        }
        other => panic!("expected stats command, got {other:?}"),
    }
}

#[test]
fn diff_takes_two_positional_ids() {
    let cli = parse(&["trail", "diff", "tree-a", "tree-b"]);
    match cli.command {
        Command::Diff(args) => {
            assert_eq!(args.id_a, "tree-a");
            assert_eq!(args.id_b, "tree-b");
        }
        other => panic!("expected diff command, got {other:?}"),
    }
    assert_eq!(
        parse_err(&["trail", "diff", "only-one"]).kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn assert_takes_spec_file_and_optional_traces_url() {
    let cli = parse(&["trail", "assert", ".cache/sage-test/checks.json"]);
    match cli.command {
        Command::Assert(args) => {
            assert_eq!(
                args.spec_file,
                PathBuf::from(".cache/sage-test/checks.json")
            );
            assert!(args.traces_url.is_none());
        }
        other => panic!("expected assert command, got {other:?}"),
    }

    let cli = parse(&[
        "trail",
        "assert",
        "checks.json",
        "--traces-url",
        "http://127.0.0.1:10428",
    ]);
    match cli.command {
        Command::Assert(args) => {
            assert_eq!(args.spec_file, PathBuf::from("checks.json"));
            assert_eq!(args.traces_url.as_deref(), Some("http://127.0.0.1:10428"));
        }
        other => panic!("expected assert command, got {other:?}"),
    }
    assert_eq!(
        parse_err(&["trail", "assert"]).kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn search_takes_query_and_default_limit() {
    match parse(&["trail", "search", "zebra token"]).command {
        Command::Search(args) => {
            assert_eq!(args.query, "zebra token");
            assert_eq!(args.limit, 20);
        }
        other => panic!("expected search command, got {other:?}"),
    }

    let cli = parse(&["trail", "search", "zebra", "--limit", "5"]);
    match cli.command {
        Command::Search(args) => {
            assert_eq!(args.query, "zebra");
            assert_eq!(args.limit, 5);
        }
        other => panic!("expected search command, got {other:?}"),
    }
}

#[test]
fn backup_requires_to_and_defaults_keep_to_seven() {
    let cli = parse(&["trail", "backup", "--to", ".cache/sage-test/backups"]);
    match cli.command {
        Command::Backup(args) => {
            assert_eq!(args.to, PathBuf::from(".cache/sage-test/backups"));
            assert_eq!(args.keep, 7);
        }
        other => panic!("expected backup command, got {other:?}"),
    }

    let cli = parse(&["trail", "backup", "--to", "/b", "--keep", "2"]);
    match cli.command {
        Command::Backup(args) => {
            assert_eq!(args.to, PathBuf::from("/b"));
            assert_eq!(args.keep, 2);
        }
        other => panic!("expected backup command, got {other:?}"),
    }
    assert_eq!(
        parse_err(&["trail", "backup"]).kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn doctor_parses_traces_url_tokens_dir_and_sources() {
    let cli = parse(&[
        "trail",
        "doctor",
        "--traces-url",
        "http://localhost:10428",
        "--tokens-dir",
        "/tokens",
        "--gate-logs-dir",
        "/gates",
    ]);
    match cli.command {
        Command::Doctor(args) => {
            assert_eq!(args.traces_url, "http://localhost:10428");
            assert_eq!(args.tokens_dir, PathBuf::from("/tokens"));
            assert_eq!(args.gate_logs_dir, PathBuf::from("/gates"));
        }
        other => panic!("expected doctor command, got {other:?}"),
    }
    match parse(&["trail", "doctor"]).command {
        Command::Doctor(args) => {
            assert_eq!(args.traces_url, DEFAULT_TRACES_URL);
            assert_eq!(args.tokens_dir, default_tokens_dir());
        }
        other => panic!("expected doctor command, got {other:?}"),
    }
}

#[test]
fn all_subcommands_are_recognised() {
    let cases: [(&str, &[&str]); 11] = [
        ("index", &["trail", "index"]),
        ("list", &["trail", "list"]),
        ("show", &["trail", "show", "id"]),
        ("tail", &["trail", "tail"]),
        ("grep", &["trail", "grep", "--name", "span"]),
        ("stats", &["trail", "stats"]),
        ("diff", &["trail", "diff", "a", "b"]),
        ("assert", &["trail", "assert", "spec.json"]),
        ("search", &["trail", "search", "query"]),
        ("backup", &["trail", "backup", "--to", "/b"]),
        ("doctor", &["trail", "doctor"]),
    ];
    for (name, args) in cases {
        let cli = parse(args);
        let matches = matches!(
            (&cli.command, name),
            (Command::Index(_), "index")
                | (Command::List(_), "list")
                | (Command::Show(_), "show")
                | (Command::Tail(_), "tail")
                | (Command::Grep(_), "grep")
                | (Command::Stats(_), "stats")
                | (Command::Diff(_), "diff")
                | (Command::Assert(_), "assert")
                | (Command::Search(_), "search")
                | (Command::Backup(_), "backup")
                | (Command::Doctor(_), "doctor"),
        );
        assert!(matches, "expected subcommand {name}");
    }
}

#[test]
fn help_lists_all_subcommands() {
    let error = parse_err(&["trail", "--help"]);
    let text = error.to_string();
    for command in [
        "index", "list", "show", "tail", "grep", "stats", "diff", "assert", "search", "backup",
        "doctor",
    ] {
        assert!(text.contains(command), "help omits {command}");
    }
}

#[test]
fn since_durations_and_timestamps_resolve() {
    let now = 1_700_000_000_000_i64;
    assert_eq!(
        resolve_since(Some("1h"), now).ok(),
        Some(Some(now - 3_600_000))
    );
    assert_eq!(
        resolve_since(Some("1704067200"), now).ok(),
        Some(Some(1_704_067_200_000))
    );
    assert!(resolve_since(Some("bogus"), now).is_err());
    assert_eq!(resolve_since(None, now).ok(), Some(None));
}

#[test]
fn attribute_parsing_rejects_malformed_values() {
    assert_eq!(
        parse_attr(Some("k=v")).ok(),
        Some(Some(("k".to_owned(), "v".to_owned())))
    );
    assert!(parse_attr(Some("k")).is_err());
    assert!(parse_attr(Some("=v")).is_err());
    assert_eq!(parse_attr(None).ok(), Some(None));
}

#[test]
fn unknown_cost_never_formats_as_zero() {
    assert_eq!(format_cost(None), "unknown");
    assert_eq!(
        cost_text(&CostSummary {
            known_nano_usd: None,
            unknown_count: 4,
            display: "0".to_owned(),
        }),
        "unknown"
    );
    let mut unknown = CostSummary {
        known_nano_usd: None,
        unknown_count: 2,
        display: "0".to_owned(),
    };
    normalize_cost_summary(&mut unknown);
    assert_eq!(unknown.display, "unknown");
    assert_eq!(format_cost(Some(0)), "$0");
    assert_eq!(format_cost(Some(1_500_000_000)), "$1.500000000");
}

#[test]
fn empty_source_and_outcome_are_none() {
    assert!(parse_source(None).ok().flatten().is_none());
    assert!(parse_source(Some("  ")).ok().flatten().is_none());
    assert_eq!(
        parse_source(Some("span")).ok().flatten(),
        Some(EventSource::Span)
    );
    assert!(parse_source(Some("nope")).is_err());
    assert!(parse_outcome(Some("failed")).is_ok());
    assert!(parse_outcome(Some("nope")).is_err());
}
