use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

use reqwest::Url;

use crate::ingest::spans::validate_loopback_url;

const TRACES_PROBE_TIMEOUT: Duration = Duration::from_millis(750);

pub(crate) fn probe_traces(traces_url: Option<&str>) -> std::result::Result<(), String> {
    let url = traces_url
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "traces URL is not configured while a check requires live traces".to_owned()
        })?;

    validate_loopback_url(url).map_err(|error| error.to_string())?;
    let addr = loopback_socket_addr(url)?;
    TcpStream::connect_timeout(&addr, TRACES_PROBE_TIMEOUT)
        .map(|_| ())
        .map_err(|error| format!("cannot connect to traces endpoint {url}: {error}"))
}

fn loopback_socket_addr(url: &str) -> std::result::Result<SocketAddr, String> {
    let parsed = Url::parse(url.trim()).map_err(|error| format!("invalid traces URL: {error}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "traces URL has no host".to_owned())?;
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let ip = match normalized.as_str() {
        "127.0.0.1" | "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        "::1" => IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)),
        other => {
            return Err(format!(
                "traces URL host must be loopback (127.0.0.1, localhost, [::1]), got {other}"
            ))
        }
    };
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| format!("traces URL has no usable port: {url}"))?;
    Ok(SocketAddr::new(ip, port))
}
