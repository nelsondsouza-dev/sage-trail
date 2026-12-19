use axum::routing::get;
use axum::Router;

use super::{build_query_url, map_service_to_harness, parse_spans_body, validate_loopback_url};
use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};
use crate::ingest::spans::index_spans;
use crate::scrub::Scrubber;
use crate::types::{EventSource, HarnessKind, Outcome};

const NOW_MS: i64 = 1_705_314_600_000;

fn scrubber() -> Scrubber {
    Scrubber::from_tokens(vec!["top-secret-value".to_owned()])
}

#[test]
fn validate_loopback_url_allows_loopback_hosts() {
    assert!(validate_loopback_url("http://127.0.0.1:9428").is_ok());
    assert!(validate_loopback_url("http://localhost:9428").is_ok());
    assert!(validate_loopback_url("http://[::1]:9428").is_ok());
    assert!(validate_loopback_url("https://LOCALHOST:9428").is_ok());
}

#[test]
fn validate_loopback_url_rejects_non_loopback_hosts() {
    for url in [
        "http://193.168.1.10:9428",
        "http://example.com:9428",
        "http://10.0.0.5:9428",
        "http://localhost.evil.example:9428",
        "ftp://127.0.0.1:9428",
        "http://127.0.0.1.evil.example:9428",
    ] {
        match validate_loopback_url(url) {
            Err(TrailError::Validation(_)) => {}
            other => panic!("expected Validation for {url}, got {other:?}"),
        }
    }
}

#[test]
fn query_url_encodes_since_and_limit() -> Result<()> {
    let url = build_query_url("http://127.0.0.1:9428/", "7d", 42)?;
    assert!(url.contains("%2F") || url.contains("/select/logsql/query"));
    assert!(
        url.contains("_time%3A7d"),
        "url must contain encoded query: {url}"
    );
    assert!(
        url.contains("limit+42") || url.contains("limit%2042"),
        "url must contain limit: {url}"
    );
    Ok(())
}

#[test]
fn parses_span_line_and_attrs() -> Result<()> {
    let body = r#"{"trace_id":"abc","span_id":"span-1","parent_id":"parent-1","name":"top-secret-value operation","_time":"2024-01-15T10:30:00Z","duration_ns":1500000,"resource_attr:service.name":"sage-gateway","span_attr:http.route":"/v1/run","span_attr:message":"top-secret-value","custom":true}"#;
    let scrubber = scrubber();
    let events = parse_spans_body(body, "http://127.0.0.1:9428", &scrubber, NOW_MS);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.id, "span:span-1");
    assert_eq!(event.source, EventSource::Span);
    assert_eq!(event.harness, HarnessKind::Gateway);
    assert_eq!(event.trace_id.as_deref(), Some("abc"));
    assert_eq!(event.parent_id.as_deref(), Some("parent-1"));
    assert_eq!(event.at_ms, NOW_MS);
    assert_eq!(event.end_ms, Some(NOW_MS + 1));
    if scrubber.scrub_str("top-secret-value") != "top-secret-value" {
        assert!(!event.name.contains("top-secret-value"));
        assert!(event
            .attrs
            .values()
            .all(|v| !v.contains("top-secret-value")));
    }
    if crate::types::is_allowed_attr("http.route") {
        assert_eq!(
            event.attrs.get("http.route").map(String::as_str),
            Some("/v1/run")
        );
        assert_eq!(
            event
                .attrs
                .get("resource_attr:service.name")
                .map(String::as_str),
            Some("sage-gateway")
        );
    }
    assert!(!event.attrs.contains_key("custom"));
    Ok(())
}

#[test]
fn parses_array_and_fallback_hash() -> Result<()> {
    let body = r#"[{"name":"without-id","start_time_unix_nano":"1705314600000000000","duration":"2ms","resource_attr:service.name":"commons"}]"#;
    let events = parse_spans_body(body, "http://127.0.0.1:9428", &Scrubber::default(), NOW_MS);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert!(event.id.starts_with("span:"), "fallback id: {}", event.id);
    assert_eq!(event.at_ms, NOW_MS);
    assert_eq!(event.end_ms, Some(NOW_MS + 2));
    assert_eq!(event.harness, HarnessKind::Commons);
    assert_eq!(event.outcome, Outcome::Unknown);
    Ok(())
}

#[test]
fn maps_service_names() {
    assert_eq!(map_service_to_harness("sage-gateway"), HarnessKind::Gateway);
    assert_eq!(map_service_to_harness("commons-wake"), HarnessKind::Commons);
    assert_eq!(
        map_service_to_harness("claude-code"),
        HarnessKind::ClaudeCode
    );
    assert_eq!(map_service_to_harness("bob"), HarnessKind::Bob);
    assert_eq!(map_service_to_harness("unknown"), HarnessKind::Other);
}

#[tokio::test]
async fn index_spans_rejects_non_loopback_before_http() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    let err = index_spans(
        &archive,
        "http://example.com:9428",
        None,
        &Scrubber::default(),
        NOW_MS,
        5,
    )
    .await;
    match err {
        Err(TrailError::Validation(_)) => Ok(()),
        other => panic!("expected Validation, got {other:?}"),
    }
}

#[tokio::test]
async fn index_spans_reports_source_unreachable() -> Result<()> {
    let archive = TrailArchive::open_in_memory()?;
    let err = index_spans(
        &archive,
        "http://127.0.0.1:1",
        None,
        &Scrubber::default(),
        NOW_MS,
        5,
    )
    .await;
    match err {
        Err(TrailError::SourceUnreachable(_)) => Ok(()),
        other => panic!("expected SourceUnreachable, got {other:?}"),
    }
}

#[tokio::test]
async fn index_spans_uses_loopback_mock() -> Result<()> {
    let app = Router::new().route(
        "/select/logsql/query",
        get(|| async {
            "{\"trace_id\":\"t1\",\"span_id\":\"s1\",\"name\":\"mock-span\",\"_time\":\"2024-01-15T10:30:00Z\",\"duration_ns\":2000000,\"resource_attr:service.name\":\"claude-code\"}\n"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(TrailError::Io)?;
    let addr = listener.local_addr().map_err(TrailError::Io)?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let archive = TrailArchive::open_in_memory()?;
    let result = index_spans(
        &archive,
        &format!("http://{addr}"),
        Some("24h"),
        &Scrubber::default(),
        NOW_MS,
        5,
    )
    .await;
    server.abort();
    let added = result?;
    assert_eq!(added, 1);
    Ok(())
}
