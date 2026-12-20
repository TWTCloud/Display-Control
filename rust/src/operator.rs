// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{NaiveDateTime, Timelike};
use serde::Serialize;
use serde_json::ser::Formatter;
use uuid::Uuid;

use crate::entitlements::{self, Mode, Plan, PlanState, Settings, Snapshot, nonnegative_integer};
use crate::storage::{DATABASE_NAME, restore};
use crate::usage;

#[cfg(target_os = "linux")]
pub mod channel_fetch;
mod update;

const INVALID_ARGUMENTS: &str =
    "Arguments invalides : utilisez --help pour la syntaxe de la commande.";
const INVALID_WORKSPACE: &str =
    "L'espace de travail doit être un UUID valide, sans adresse e-mail.";
const PERIOD_FORMAT: &str = " Format ISO accepté : YYYY-MM-DDTHH:MM:SSZ.";

pub fn dispatch(args: &[OsString]) -> Option<u8> {
    let (command, args) = args.split_first()?;
    let command = command.to_str()?;
    if command == "check-workspace-integrity" {
        return Some(audit_arguments(args));
    }
    if command == "update" {
        return Some(update::dispatch(args));
    }
    let kind = Command::from_name(command)?;
    let Some(arguments) = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return Some(kind.invalid_usage());
    };
    Some(match kind.parse(&arguments) {
        Arguments::Help => {
            println!("{}", kind.help());
            0
        }
        Arguments::Invalid => kind.invalid_usage(),
        Arguments::Ready(options) => execute(kind, options),
    })
}

pub fn audit_arguments(args: &[std::ffi::OsString]) -> u8 {
    if let [file] = args
        && let Ok(report) = crate::storage::audit::audit(std::path::Path::new(file))
        && let Ok(output) = serde_json::to_string(&report)
    {
        println!("{output}");
        return u8::try_from(report.exit_code()).unwrap_or(2);
    }
    println!("{{\"status\":\"audit_impossible\"}}");
    2
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    ShowPlan,
    SetPlan,
    Usage,
    Restore,
}

impl Command {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "show-plan" => Some(Self::ShowPlan),
            "set-plan" => Some(Self::SetPlan),
            "usage-report" => Some(Self::Usage),
            "restore-invalidate" => Some(Self::Restore),
            _ => None,
        }
    }

    fn usage(self) -> &'static str {
        match self {
            Self::ShowPlan => "usage: python3 -m display_control show-plan [-h] <workspace-uuid>",
            Self::SetPlan => concat!(
                "usage: python3 -m display_control set-plan [-h] --max-screens <n|unlimited>\n",
                "                                           [--source <nom>]\n",
                "                                           [--period-end <epoch|YYYY-MM-DDTHH:MM:SSZ|none>]\n",
                "                                           <workspace-uuid>",
            ),
            Self::Usage => "usage: python3 -m display_control usage-report [-h]",
            Self::Restore => "usage: python3 -m display_control restore-invalidate [-h]",
        }
    }

    fn help(self) -> String {
        let details = match self {
            Self::ShowPlan | Self::SetPlan => concat!(
                "Gérer le plafond d'un espace existant, sans démarrer le contrôleur ni activer\n",
                "le mode limits.\n\npositional arguments:\n",
                "  <workspace-uuid>      UUID de l'espace de travail, sans adresse e-mail",
            ),
            Self::Usage => {
                "Photographie actuelle de l'usage et des plans par espace, sans données de\ncompte ni historique mensuel."
            }
            Self::Restore => {
                "Contrôleur arrêté uniquement : après restauration de la base, invalider les\nsessions avant de redémarrer le service."
            }
        };
        let mut help = format!(
            "{}\n\n{details}\n\noptions:\n  -h, --help            show this help message and exit",
            self.usage()
        );
        if self == Self::SetPlan {
            help.push_str(concat!(
                "\n  --max-screens <n|unlimited>\n",
                "                        entier ASCII supérieur ou égal à zéro, ou unlimited\n",
                "  --source <nom>        clé ASCII de 64 caractères maximum : lettres, chiffres, _ . -\n",
                "  --period-end <epoch|YYYY-MM-DDTHH:MM:SSZ|none>\n",
                "                        secondes UTC entières ; sans cette option ou avec none,\n",
                "                        le plan remplace et enlève toute échéance existante",
            ));
        }
        help
    }

    fn invalid_usage(self) -> u8 {
        eprintln!("{}\n{INVALID_ARGUMENTS}", self.usage());
        2
    }

    fn parse<'a>(self, args: &[&'a str]) -> Arguments<'a> {
        let mut result = Options::default();
        let mut parsing_flags = true;
        let mut args = args.iter().copied().peekable();
        while let Some(argument) = args.next() {
            if parsing_flags && argument == "--" {
                parsing_flags = false;
                continue;
            }
            if parsing_flags && matches!(argument, "-h" | "--help") {
                return Arguments::Help;
            }
            if parsing_flags && argument.starts_with("--") {
                let (name, value) = argument
                    .split_once('=')
                    .map_or((argument, None), |(name, value)| (name, Some(value)));
                if self != Self::SetPlan {
                    return Arguments::Invalid;
                }
                let slot = match name {
                    "--max-screens" => &mut result.maximum,
                    "--source" => &mut result.source,
                    "--period-end" => &mut result.period_end,
                    _ => return Arguments::Invalid,
                };
                let value = value.or_else(|| args.next_if(|next| !looks_like_option(next)));
                if value.is_none() || slot.is_some() {
                    return Arguments::Invalid;
                }
                *slot = value;
            } else if (parsing_flags && looks_like_option(argument))
                || !matches!(self, Self::ShowPlan | Self::SetPlan)
                || result.workspace.replace(argument).is_some()
            {
                return Arguments::Invalid;
            }
        }
        if self == Self::SetPlan && result.maximum.is_none()
            || matches!(self, Self::ShowPlan | Self::SetPlan) && result.workspace.is_none()
        {
            return Arguments::Invalid;
        }
        Arguments::Ready(result)
    }
}

fn looks_like_option(value: &str) -> bool {
    let Some(negative) = value.strip_prefix('-') else {
        return false;
    };
    !negative.is_empty() && negative.parse::<f64>().is_err()
}

#[derive(Default)]
struct Options<'a> {
    workspace: Option<&'a str>,
    maximum: Option<&'a str>,
    source: Option<&'a str>,
    period_end: Option<&'a str>,
}

enum Arguments<'a> {
    Help,
    Invalid,
    Ready(Options<'a>),
}

#[derive(Serialize)]
struct PlanReport {
    workspace_id: String,
    mode: Mode,
    max_screens: Option<i64>,
    effective_max_screens: Option<i64>,
    used: i64,
    state: PlanState,
    period_end: Option<i64>,
    code: &'static str,
}

fn execute(command: Command, arguments: Options<'_>) -> u8 {
    let directory = std::env::var_os("DISPLAY_DATA_DIR")
        .map_or_else(|| PathBuf::from("/var/lib/display-control"), PathBuf::from);
    if command == Command::Restore {
        return match restore::invalidate(&directory, epoch_seconds()) {
            Ok(report) => print_json(&report),
            Err(error) => {
                eprintln!("Restauration non invalidée : {error}");
                1
            }
        };
    }

    let workspace = match arguments.workspace {
        Some(workspace) => match Uuid::parse_str(workspace) {
            Ok(workspace) => Some(workspace),
            Err(_) => {
                eprintln!("{INVALID_WORKSPACE}");
                return 2;
            }
        },
        None => None,
    };
    let settings = match Settings::from_environment() {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("{message}");
            return 1;
        }
    };
    let path = directory.join(DATABASE_NAME);
    if command == Command::Usage {
        return match usage::report(&path, settings, epoch_seconds) {
            Ok(report) => print_json(&report),
            Err(error) => {
                eprintln!("Rapport indisponible : {error}");
                1
            }
        };
    }
    let Some(workspace) = workspace else {
        return command.invalid_usage();
    };
    let now = epoch_seconds();
    let snapshot: Result<Snapshot, String> = if command == Command::SetPlan {
        parse_plan(arguments).and_then(|plan| {
            entitlements::set_plan(&path, workspace, &plan, settings, now)
                .map_err(|error| error.to_string())
        })
    } else {
        entitlements::show_plan(&path, workspace, settings, now).map_err(|error| error.to_string())
    };
    match snapshot {
        Ok(snapshot) => print_json(&PlanReport {
            workspace_id: workspace.to_string(),
            mode: settings.mode,
            max_screens: snapshot.limit,
            effective_max_screens: settings.effective_limit(snapshot.limit),
            used: snapshot.used,
            state: snapshot.state,
            period_end: snapshot.period_end,
            code: "",
        }),
        Err(error) => {
            eprintln!("Plan inchangé ou indisponible : {error}");
            1
        }
    }
}

fn parse_plan(args: Options<'_>) -> Result<Plan, String> {
    let maximum = match args.maximum {
        Some("unlimited") => None,
        Some(value) => Some(nonnegative_integer(value).ok_or(entitlements::ASCII_LIMIT_ERROR)?),
        None => return Err(entitlements::ASCII_LIMIT_ERROR.to_owned()),
    };
    let source = args.source.unwrap_or("manual").to_owned();
    let period_end = match args.period_end {
        Some("none") | None => None,
        Some(value) => Some(
            parse_period_end(value)
                .ok_or_else(|| format!("{}{PERIOD_FORMAT}", entitlements::PERIOD_ERROR))?,
        ),
    };
    Plan::new(maximum, source, period_end).map_err(|error| error.to_string())
}

fn parse_period_end(value: &str) -> Option<i64> {
    let timestamp = if let Some(epoch) = nonnegative_integer(value) {
        epoch
    } else {
        let shape = b"0000-00-00T00:00:00Z";
        if value.len() != shape.len()
            || !value.bytes().zip(shape).all(|(byte, pattern)| {
                if *pattern == b'0' {
                    byte.is_ascii_digit()
                } else {
                    byte == *pattern
                }
            })
        {
            return None;
        }
        let timestamp = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%SZ").ok()?;
        if timestamp.nanosecond() != 0 {
            return None;
        }
        timestamp.and_utc().timestamp()
    };
    entitlements::current_time(timestamp).ok()
}

fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default()
}

struct OperatorJson;

impl Formatter for OperatorJson {
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_object_key(writer, first)
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if !first {
            writer.write_all(b", ")?;
        }
        Ok(())
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

fn print_json(value: &impl Serialize) -> u8 {
    let mut buffer = Vec::new();
    if value
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut buffer,
            OperatorJson,
        ))
        .is_err()
    {
        eprintln!("Impossible de préparer le résultat.");
        return 1;
    }
    buffer.push(b'\n');
    u8::from(io::stdout().write_all(&buffer).is_err())
}
