// SPDX-License-Identifier: AGPL-3.0-only

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(status) = display_control::auth::cli::dispatch(&arguments) {
        return ExitCode::from(u8::try_from(status).unwrap_or(1));
    }
    if let Some(status) = display_control::operator::dispatch(&arguments) {
        return ExitCode::from(status);
    }
    if let Err(message) = display_control::web::serve_from_environment().await {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
