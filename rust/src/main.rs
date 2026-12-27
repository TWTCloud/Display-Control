// SPDX-License-Identifier: AGPL-3.0-only

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(arguments.as_slice(), [value] if value == "--version") {
        println!("{}", twt_cast::APPLICATION_VERSION);
        return ExitCode::SUCCESS;
    }
    #[cfg(target_os = "linux")]
    if let [command, mode, args @ ..] = arguments.as_slice()
        && command == "update"
        && mode == "fetch"
    {
        return ExitCode::from(twt_cast::operator::channel_fetch::dispatch(args).await);
    }
    if let Some(status) = twt_cast::auth::cli::dispatch(&arguments) {
        return ExitCode::from(u8::try_from(status).unwrap_or(1));
    }
    if let Some(status) = twt_cast::operator::dispatch(&arguments) {
        return ExitCode::from(status);
    }
    #[cfg(all(target_os = "linux", feature = "kiosk"))]
    let result = twt_cast::agent::serve_from_environment().await;
    #[cfg(not(all(target_os = "linux", feature = "kiosk")))]
    let result = twt_cast::web::serve_from_environment().await;
    if let Err(message) = result {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
