// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use display_control::storage::{audit, restore, schema};
use serde::Serialize;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, file] if command == "check-workspace-integrity" => audit_file(Path::new(file)),
        [command] if command == "restore-invalidate" => {
            match restore::invalidate(&data_dir(), now()) {
                Ok(report) => print_report(&report, ExitCode::SUCCESS),
                Err(error) => {
                    eprintln!("Restauration non invalidée : {error}");
                    ExitCode::FAILURE
                }
            }
        }
        [command, file] if command == "migrate" => match schema::migrate(Path::new(file), now()) {
            Ok(backup) => print_report(
                &serde_json::json!({
                    "schema_version": schema::LATEST,
                    "backup": backup.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy()),
                }),
                ExitCode::SUCCESS,
            ),
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        [command, ..] if command == "check-workspace-integrity" => audit_unavailable(),
        _ => {
            eprintln!(
                "Usage: display-control-storage (migrate DB | restore-invalidate | check-workspace-integrity DB)"
            );
            ExitCode::from(2)
        }
    }
}

fn data_dir() -> PathBuf {
    env::var_os("DISPLAY_DATA_DIR")
        .map_or_else(|| PathBuf::from("/var/lib/display-control"), PathBuf::from)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

fn audit_file(file: &Path) -> ExitCode {
    match audit::audit(file) {
        Ok(report) => {
            let code = if report.exit_code() == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
            print_report(&report, code)
        }
        Err(_) => audit_unavailable(),
    }
}

fn audit_unavailable() -> ExitCode {
    print_report(
        &serde_json::json!({"status": "audit_impossible"}),
        ExitCode::from(2),
    )
}

fn print_report(report: &impl Serialize, code: ExitCode) -> ExitCode {
    match serde_json::to_string(report) {
        Ok(json) => {
            println!("{json}");
            code
        }
        Err(_) => {
            eprintln!("Impossible d’écrire le rapport de stockage.");
            ExitCode::FAILURE
        }
    }
}
