// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::state::Power;

pub(super) fn select(
    available: &[String],
    clients: &[String],
    dashboard: &str,
) -> Result<(Vec<String>, Option<String>), String> {
    let panel = if dashboard.is_empty() {
        None
    } else {
        resolve(available, dashboard, false)?
    };
    if panel.is_some() && clients.is_empty() {
        return Err(
            "DISPLAY_OUTPUTS doit sélectionner les sorties agent séparément du dashboard".into(),
        );
    }
    let selected = if clients.is_empty() {
        available.to_vec()
    } else {
        clients
            .iter()
            .map(|name| resolve(available, name, panel.is_some()))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect()
    };
    let distinct = selected.iter().collect::<BTreeSet<_>>();
    if selected.len() != distinct.len() {
        return Err("DISPLAY_OUTPUTS sélectionne plusieurs fois la même sortie".into());
    }
    if panel.as_ref().is_some_and(|name| distinct.contains(name)) {
        return Err("La sortie du dashboard ne peut pas être une sortie agent".into());
    }
    if selected.is_empty() && panel.is_none() {
        return Err("Aucune sortie X11 disponible pour l'agent".into());
    }
    // Keep the display manager’s enumeration order, including when selectors are reordered.
    Ok((
        available
            .iter()
            .filter(|name| distinct.contains(name))
            .cloned()
            .collect(),
        panel,
    ))
}

fn resolve(
    available: &[String],
    name: &str,
    allow_missing: bool,
) -> Result<Option<String>, String> {
    let mut matched: Vec<_> = available
        .iter()
        .filter(|output| output.eq_ignore_ascii_case(name))
        .collect();
    if matched.is_empty() {
        let aliases: &[&str] = match name.to_ascii_lowercase().as_str() {
            "internal" => &["edp", "lvds", "dsi"],
            "vga" => &["vga"],
            _ => &[],
        };
        matched = available
            .iter()
            .filter(|output| {
                let output = output.to_ascii_lowercase();
                aliases.iter().any(|prefix| output.starts_with(prefix))
            })
            .collect();
    }
    match matched.as_slice() {
        [output] => Ok(Some((*output).clone())),
        [] if allow_missing => Ok(None),
        _ => {
            let outputs = if available.is_empty() {
                "aucune".into()
            } else {
                available.join(", ")
            };
            Err(format!(
                "Sortie '{name}' : {} correspondance(s) ; sorties X11 : {outputs}",
                matched.len()
            ))
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum PowerBackend {
    Xrandr,
    Wlopm,
}

impl PowerBackend {
    pub fn from_environment() -> Result<Self, String> {
        let source = std::env::var("DISPLAY_POWER_BACKEND").unwrap_or_default();
        match source.trim().to_ascii_lowercase().as_str() {
            "" | "xrandr" => Ok(Self::Xrandr),
            "wlopm" => Ok(Self::Wlopm),
            value => Err(format!(
                "DISPLAY_POWER_BACKEND doit valoir xrandr ou wlopm, pas '{value}'"
            )),
        }
    }

    fn command(
        self,
        output: &str,
        power: Power,
        position: Option<(i32, i32)>,
    ) -> (&'static str, Vec<String>) {
        let off = power == Power::Off;
        match self {
            Self::Xrandr => {
                let mut args = vec![
                    "--output".into(),
                    output.into(),
                    if off { "--off" } else { "--auto" }.into(),
                ];
                if !off && let Some((x, y)) = position {
                    args.extend(["--pos".into(), format!("{x}x{y}")]);
                }
                ("xrandr", args)
            }
            Self::Wlopm => (
                "wlopm",
                vec![
                    "--json".into(),
                    if off { "--off" } else { "--on" }.into(),
                    output.into(),
                ],
            ),
        }
    }

    pub fn apply(self, output: &str, power: Power, position: Option<(i32, i32)>) -> io::Result<()> {
        let (program, args) = self.command(output, power, position);
        let report = run_output(program, &args)?;
        if matches!(self, Self::Wlopm) {
            let report: Value = serde_json::from_slice(&report)
                .map_err(|_| io::Error::other("Résultat d’alimentation invalide."))?;
            if !report["errors"].as_array().is_some_and(Vec::is_empty) {
                return Err(io::Error::other(
                    "La commande d’alimentation a été refusée.",
                ));
            }
        }
        Ok(())
    }
}

pub(super) fn run_output(program: &str, args: &[String]) -> io::Result<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Sortie de commande indisponible."))?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(64 * 1024).read_to_end(&mut bytes)?;
        Ok::<_, io::Error>(bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(_)) => {
                break Err(io::Error::other(
                    "La commande d’alimentation a été refusée.",
                ));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Délai de commande d’alimentation expiré.",
                ));
            }
            Err(error) => break Err(error),
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result?;
    reader
        .join()
        .map_err(|_| io::Error::other("Sortie de commande indisponible."))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_dashboard_and_preserves_monitor_order() {
        let available = ["eDP-1".into(), "VGA-0".into(), "HDMI-1".into()];
        let selected = ["hdmi-1".into(), "vga".into(), "DP-1".into()];
        assert_eq!(
            select(&available, &selected, "internal").unwrap(),
            (vec!["VGA-0".into(), "HDMI-1".into()], Some("eDP-1".into()))
        );
        assert!(select(&available, &["vga".into()], "VGA-0").is_err());
        assert!(select(&available, &["vga".into(), "VGA-0".into()], "").is_err());
    }

    #[test]
    fn recovers_xrandr_position_and_keeps_wlopm_local_to_its_output() {
        let (program, command) = PowerBackend::Xrandr.command("VGA-0", Power::On, Some((-10, 480)));
        assert_eq!(program, "xrandr");
        assert_eq!(command, ["--output", "VGA-0", "--auto", "--pos", "-10x480"]);
        let (program, command) = PowerBackend::Wlopm.command("eDP-1", Power::Off, Some((-10, 480)));
        assert_eq!(program, "wlopm");
        assert_eq!(command, ["--json", "--off", "eDP-1"]);
    }
}
