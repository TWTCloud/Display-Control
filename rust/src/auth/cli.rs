// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::storage::DATABASE_NAME;
use crate::storage::account_commands::{self, AccountCommandError};
use crate::storage::accounts::{AccountError, Accounts, normalize_email, password_problem};

const INVALID_ARGUMENTS: &str =
    "Arguments invalides : utilisez --help pour la syntaxe de la commande.";
const INVALID_EMAIL: &str = "Adresse e-mail invalide.";
const PASSWORD_READ_ERROR: &str = "Impossible de lire le mot de passe.";
const UNKNOWN_TOTP_ACCOUNT: &str = "Compte introuvable : aucun TOTP réinitialisé.";

/// Dispatch only local account commands. The slice starts at the command name.
pub fn dispatch(args: &[OsString]) -> Option<i32> {
    let (command, arguments) = args.split_first()?;
    let command = command.to_str()?;
    match command {
        "create-account" | "reset-totp" => {
            let [email] = arguments else {
                eprintln!("usage: python3 -m display_control {command} <e-mail>");
                return Some(1);
            };
            if command == "create-account" {
                Some(create_account(email))
            } else {
                Some(reset_totp(email))
            }
        }
        "reset-password" | "delete-account" => {
            let email = match parse_address(arguments) {
                Address::Email(email) => email,
                Address::Help => {
                    print_help(command);
                    return Some(0);
                }
                Address::Invalid => {
                    eprintln!("usage: python3 -m display_control {command} [-h] <e-mail>");
                    eprintln!("{INVALID_ARGUMENTS}");
                    return Some(2);
                }
            };
            if command == "reset-password" {
                Some(reset_password(email))
            } else {
                Some(delete_account(email))
            }
        }
        _ => None,
    }
}

enum Address<'a> {
    Email(&'a OsStr),
    Help,
    Invalid,
}

fn parse_address(arguments: &[OsString]) -> Address<'_> {
    let mut options = true;
    let mut email = None;
    let mut invalid = false;
    for argument in arguments {
        if options {
            if argument == "--" {
                options = false;
                continue;
            }
            if argument == "-h" || argument == "--help" {
                return Address::Help;
            }
            if looks_like_option(argument) {
                invalid = true;
                continue;
            }
        }
        if email.replace(argument.as_os_str()).is_some() {
            invalid = true;
        }
    }
    match (email, invalid) {
        (Some(email), false) => Address::Email(email),
        _ => Address::Invalid,
    }
}

fn looks_like_option(argument: &OsStr) -> bool {
    let bytes = argument.as_encoded_bytes();
    if bytes.len() < 2 || bytes[0] != b'-' || bytes.contains(&b' ') {
        return false;
    }
    let Some(number) = argument.to_str().and_then(|text| text.strip_prefix('-')) else {
        return true;
    };
    // argparse treats a negative number as a positional argument.
    let numeric = match number.split_once('.') {
        Some((integer, fraction)) => {
            !fraction.is_empty()
                && integer.chars().all(char::is_numeric)
                && fraction.chars().all(char::is_numeric)
        }
        None => !number.is_empty() && number.chars().all(char::is_numeric),
    };
    !numeric
}

fn print_help(command: &str) {
    let description = if command == "reset-password" {
        "Réinitialiser un mot de passe dans une instance existante, en conservant son\nsecond facteur."
    } else {
        "Supprimer un compte local et son espace. Un redémarrage du contrôleur ferme\nles liens ouverts dans son autre processus."
    };
    println!(
        "usage: python3 -m display_control {command} [-h] <e-mail>\n\n{description}\n\n\
         positional arguments:\n  <e-mail>\n\noptions:\n  -h, --help  show this help message and exit"
    );
}

fn create_account(email: &OsStr) -> i32 {
    if shared_password_mode() {
        println!(
            "Mode mot de passe partagé : ce contrôleur n’a qu’un compte. Les comptes par \
             adresse e-mail demandent DISPLAY_ADMIN_EMAIL ou la première installation."
        );
        return 1;
    }
    let password = match operator_password("Mot de passe : ") {
        Ok(password) => password,
        Err(problem) => return create_failure(problem),
    };
    let directory = data_directory();
    if std::fs::create_dir_all(&directory).is_err() {
        return create_failure(AccountError::Database);
    }
    let Some(email) = email.to_str() else {
        return create_failure(INVALID_EMAIL);
    };
    let accounts = Accounts::new(directory.join(DATABASE_NAME));
    match accounts.create_account(email, &password, now()) {
        Ok(Some(_)) => {
            println!("Compte créé : il se connecte avec cette adresse et ce mot de passe.");
            if directory.join("setup.code").exists() {
                println!(
                    "Le contrôleur attendait sa première installation : redémarrez-le pour qu’il \
                     propose la connexion."
                );
            }
            0
        }
        Ok(None) => create_failure("cette adresse a déjà un compte."),
        Err(error) => create_failure(error),
    }
}

fn reset_password(email: &OsStr) -> i32 {
    let password = match operator_password("Nouveau mot de passe : ") {
        Ok(password) => password,
        Err(problem) => return reset_password_failure(problem),
    };
    let Some(email) = email.to_str() else {
        return reset_password_failure(INVALID_EMAIL);
    };
    match account_commands::reset_password(&data_directory(), email, &password) {
        Ok(true) => {
            println!(
                "Mot de passe réinitialisé. Les sessions sont fermées ; le second facteur est conservé."
            );
            0
        }
        Ok(false) => {
            eprintln!("Compte introuvable : aucun mot de passe modifié.");
            1
        }
        Err(error) => reset_password_failure(error),
    }
}

fn reset_totp(email: &OsStr) -> i32 {
    let directory = data_directory();
    if std::fs::create_dir_all(&directory).is_err() {
        eprintln!(
            "Aucun TOTP réinitialisé : {}",
            AccountCommandError::Database
        );
        return 1;
    }
    let Some(email) = email.to_str() else {
        println!("{UNKNOWN_TOTP_ACCOUNT}");
        return 1;
    };
    match account_commands::reset_totp(&directory, email) {
        Ok(true) => {
            println!("TOTP réinitialisé : la connexion ne demande plus que le mot de passe.");
            0
        }
        Ok(false) => {
            println!("{UNKNOWN_TOTP_ACCOUNT}");
            1
        }
        Err(error) => {
            eprintln!("Aucun TOTP réinitialisé : {error}");
            1
        }
    }
}

fn delete_account(email: &OsStr) -> i32 {
    let Some(email) = email.to_str() else {
        eprintln!("Aucun compte supprimé : {INVALID_EMAIL}");
        return 1;
    };
    match account_commands::delete_account(&data_directory(), email, now()) {
        Ok(true) => {
            println!(
                "Compte supprimé. Un redémarrage du contrôleur ferme les liens encore ouverts \
                 dans son autre processus."
            );
            0
        }
        Ok(false) => {
            eprintln!("Compte introuvable : aucun compte supprimé.");
            1
        }
        Err(error) => {
            eprintln!("Aucun compte supprimé : {error}");
            1
        }
    }
}

fn operator_password(prompt: &str) -> Result<String, &'static str> {
    let stdin = io::stdin();
    let (password, confirmation) = if stdin.is_terminal() {
        let password = rpassword::prompt_password(prompt).map_err(|_| PASSWORD_READ_ERROR)?;
        let confirmation = rpassword::prompt_password("Confirmez le mot de passe : ")
            .map_err(|_| PASSWORD_READ_ERROR)?;
        (password, Some(confirmation))
    } else {
        let mut password = String::new();
        stdin
            .read_line(&mut password)
            .map_err(|_| PASSWORD_READ_ERROR)?;
        if password.ends_with('\n') {
            password.pop();
        }
        (password, None)
    };
    if let Some(problem) = password_problem(&password, confirmation.as_deref().unwrap_or(&password))
    {
        return Err(problem);
    }
    Ok(password)
}

fn shared_password_mode() -> bool {
    let has_password = ["DISPLAY_ADMIN_PASSWORD", "DISPLAY_ADMIN_PASSWORD_B64"]
        .iter()
        .any(|name| env::var_os(name).is_some_and(|value| !value.is_empty()));
    let has_email = env::var_os("DISPLAY_ADMIN_EMAIL")
        .is_some_and(|value| !normalize_email(&value.to_string_lossy()).is_empty());
    has_password && !has_email
}

fn create_failure(message: impl Display) -> i32 {
    println!("Aucun compte créé : {message}");
    1
}

fn reset_password_failure(message: impl Display) -> i32 {
    eprintln!("Mot de passe inchangé : {message}");
    1
}

fn data_directory() -> PathBuf {
    env::var_os("DISPLAY_DATA_DIR")
        .map_or_else(|| PathBuf::from("/var/lib/display-control"), PathBuf::from)
}

fn now() -> i64 {
    let seconds =
        |duration: std::time::Duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => seconds(duration),
        Err(error) => -seconds(error.duration()),
    }
}
