// SPDX-License-Identifier: AGPL-3.0-only

//! Linux kiosk windows and Chromium process supervision.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::{gdk, glib};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

use crate::RELEASE_LABEL;
use crate::auth::ui::{Locale, Screen};

use super::outputs::{PowerBackend, select};
use super::state::{AgentState, DisplayEffect, DisplayEffects, EffectError, Power};

mod chromium;
mod monitors;
mod pin;
mod window;

use monitors::Output;
use window::KioskWindow;

const EFFECT_QUEUE: usize = 128;
const MAX_EFFECTS_PER_TICK: usize = 32;
const GTK_TICK: Duration = Duration::from_millis(16);
const PAIRING_INTERVAL: Duration = Duration::from_secs(30);

pub(super) struct Dashboard {
    pub url: String,
    pub fingerprint: String,
    pub public_url: Option<String>,
}

struct Event {
    output: String,
    effect: DisplayEffect,
}

struct KioskEffects {
    sender: mpsc::Sender<Event>,
    backend: PowerBackend,
    positions: HashMap<String, (i32, i32)>,
}

impl DisplayEffects for KioskEffects {
    fn apply(&self, output: &str, effect: DisplayEffect) -> Result<(), EffectError> {
        let position = self.positions.get(output).copied().ok_or(EffectError)?;
        let slot = self.sender.try_reserve().map_err(|_| EffectError)?;
        if let DisplayEffect::Power(power) = &effect {
            // The state backend needs the result of the actual power operation.
            // GTK sees only the subsequent window event and never acquires the state here.
            self.backend
                .apply(output, *power, Some(position))
                .map_err(|_| EffectError)?;
        }
        slot.send(Event {
            output: output.to_owned(),
            effect,
        });
        Ok(())
    }
}

pub(super) struct Kiosk {
    display: gdk::Display,
    outputs: Vec<String>,
    monitors: Vec<Output>,
    dashboard: Option<Output>,
    effects: Arc<KioskEffects>,
    events: mpsc::Receiver<Event>,
    timezone: String,
    low_power: bool,
    pinned_runtime: Option<Handle>,
}

impl Kiosk {
    pub fn prepare(selected: &[String], dashboard_output: &str) -> Result<Self, String> {
        gtk::init().map_err(|_| "Impossible d’initialiser GTK pour le kiosque.".to_owned())?;
        let display = gdk::Display::default()
            .ok_or_else(|| "Aucun affichage GTK n’est disponible pour le kiosque.".to_owned())?;
        let available = monitors::available(&display);
        let names = available
            .iter()
            .map(|output| output.name.clone())
            .collect::<Vec<_>>();
        let (outputs, dashboard_name) = select(&names, selected, dashboard_output)?;
        let mut dashboard = None;
        let mut monitors = Vec::new();
        for output in available {
            if dashboard_name.as_deref() == Some(&output.name) {
                dashboard = Some(output);
            } else if outputs.contains(&output.name) {
                monitors.push(output);
            }
        }
        window::configure_style(&display)?;
        let (sender, events) = mpsc::channel(EFFECT_QUEUE);
        let effects = Arc::new(KioskEffects {
            sender,
            backend: PowerBackend::from_environment()?,
            positions: monitors
                .iter()
                .map(|output| (output.name.clone(), output.power_position))
                .collect(),
        });
        Ok(Self {
            display,
            outputs,
            monitors,
            dashboard,
            effects,
            events,
            timezone: std::env::var("DISPLAY_TIMEZONE")
                .unwrap_or_else(|_| "Europe/Paris".to_owned()),
            low_power: std::env::var("DISPLAY_LOW_POWER").as_deref() == Ok("1"),
            pinned_runtime: None,
        })
    }

    pub fn outputs(&self) -> &[String] {
        &self.outputs
    }

    pub fn effects(&self) -> Arc<dyn DisplayEffects> {
        self.effects.clone()
    }

    /// The launcher enables the per-view TLS transport on the agent runtime.
    pub fn with_pinned_transport(mut self, runtime: Handle) -> Self {
        self.pinned_runtime = Some(runtime);
        self
    }

    pub fn run(
        self,
        state: Arc<AgentState>,
        dashboard: Option<Dashboard>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), String> {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return Ok(());
        }
        let Self {
            display,
            monitors,
            dashboard: dashboard_output,
            mut events,
            timezone,
            low_power,
            pinned_runtime,
            ..
        } = self;

        let mut dashboard = match (dashboard_output, dashboard) {
            (Some(output), Some(dashboard)) => {
                let mut window = KioskWindow::new(output, &display, true, low_power);
                window.show()?;
                window.dashboard(
                    &dashboard.url,
                    &dashboard.fingerprint,
                    dashboard.public_url.as_deref(),
                    pinned_runtime.as_ref(),
                )?;
                Some(window)
            }
            (None, None) => None,
            _ => {
                return Err(
                    "Le dashboard local exige sa sortie, son URL et son empreinte TLS.".into(),
                );
            }
        };

        let mut windows = BTreeMap::new();
        let statuses = state.statuses().map_err(|error| error.code().to_owned())?;
        let initial_screen = screen(&timezone, low_power);
        for output in monitors {
            let name = output.name.clone();
            let status = statuses
                .get(&name)
                .ok_or_else(|| "L’état d’une sortie du kiosque est indisponible.".to_owned())?;
            let mut view = KioskWindow::new(output, &display, false, low_power);
            if status.power == Power::Off {
                view.power(Power::Off)?;
            } else {
                view.show()?;
                if status.paired {
                    view.offline(initial_screen)?;
                } else {
                    view.pairing(initial_screen, &state)?;
                }
            }
            windows.insert(name, view);
        }

        let mut next_pairing = Instant::now() + PAIRING_INTERVAL;
        glib::timeout_add_local(GTK_TICK, move || {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                gtk::main_quit();
                return glib::ControlFlow::Break;
            }
            let screen = screen(&timezone, low_power);
            for _ in 0..MAX_EFFECTS_PER_TICK {
                let Ok(event) = events.try_recv() else {
                    break;
                };
                if let Some(window) = windows.get_mut(&event.output) {
                    let result = match event.effect {
                        DisplayEffect::Pairing => window.pairing(screen, &state),
                        DisplayEffect::Offline => window.offline(screen),
                        DisplayEffect::Navigate(url) => {
                            let result = window.navigate(&state, &url, pinned_runtime.as_ref());
                            if result.is_err() {
                                let _ = window.offline(screen);
                            }
                            result
                        }
                        DisplayEffect::Refresh => window.refresh(),
                        DisplayEffect::Power(power) => window.power(power),
                    };
                    if let Err(error) = result {
                        eprintln!("{error}");
                    }
                }
            }
            let now = Instant::now();
            let mut restore_dashboard_focus = false;
            for window in windows.values_mut() {
                if let Err(error) = window.tick(now) {
                    eprintln!("{error}");
                }
                restore_dashboard_focus |= window.take_browser_opened();
            }
            if let Some(window) = &mut dashboard {
                if let Err(error) = window.tick(now) {
                    eprintln!("{error}");
                }
                if restore_dashboard_focus && let Err(error) = window.focus() {
                    eprintln!("{error}");
                }
            }
            if now >= next_pairing {
                next_pairing = now + PAIRING_INTERVAL;
                if let Ok(statuses) = state.statuses() {
                    for (output, window) in &mut windows {
                        if statuses.get(output).is_some_and(|status| !status.paired)
                            && let Err(error) = window.pairing(screen, &state)
                        {
                            eprintln!("{error}");
                        }
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        gtk::main();
        Ok(())
    }
}

fn screen(timezone: &str, low_power: bool) -> Screen<'_> {
    Screen {
        locale: Locale::French,
        nonce: "",
        timezone,
        release: RELEASE_LABEL,
        low_power,
    }
}
