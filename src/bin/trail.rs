#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    match sage_trail::cli::run().await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("trail: {error:#}");
            ExitCode::FAILURE
        }
    }
}
