// SPDX-License-Identifier: AGPL-3.0-only

//! Linux kiosk windows and Chromium process supervision.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::{gdk, glib};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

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
    locale: Locale,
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
            locale: Locale::from_accept_language(
                &std::env::var("DISPLAY_LANGUAGE").unwrap_or_default(),
            ),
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
            locale,
            low_power,
            pinned_runtime,
            ..
        } = self;

        let initial_screen = screen(&timezone, locale, low_power);
        let mut dashboard = match (dashboard_output, dashboard) {
            (Some(output), Some(dashboard)) => {
                let mut window = KioskWindow::new(output, &display, true, initial_screen);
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
        for output in monitors {
            let name = output.name.clone();
            let effect = state
                .startup_effect(&name)
                .map_err(|error| error.code().to_owned())?;
            let mut view = KioskWindow::new(output, &display, false, initial_screen);
            if effect != DisplayEffect::Power(Power::Off) {
                view.show()?;
            }
            apply(
                &mut view,
                effect,
                &state,
                initial_screen,
                pinned_runtime.as_ref(),
            )?;
            windows.insert(name, view);
        }

        let mut next_pairing = Instant::now() + PAIRING_INTERVAL;
        glib::timeout_add_local(GTK_TICK, move || {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                gtk::main_quit();
                return glib::ControlFlow::Break;
            }
            let screen = screen(&timezone, locale, low_power);
            for _ in 0..MAX_EFFECTS_PER_TICK {
                let Ok(event) = events.try_recv() else {
                    break;
                };
                if let Some(window) = windows.get_mut(&event.output)
                    && let Err(error) = apply(
                        window,
                        event.effect,
                        &state,
                        screen,
                        pinned_runtime.as_ref(),
                    )
                {
                    eprintln!("{error}");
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

fn apply(
    window: &mut KioskWindow,
    effect: DisplayEffect,
    state: &AgentState,
    screen: Screen<'_>,
    runtime: Option<&Handle>,
) -> Result<(), String> {
    let shown = match effect {
        DisplayEffect::Pairing => return window.pairing(screen, state),
        DisplayEffect::Offline => return window.offline(screen),
        DisplayEffect::Refresh => return window.refresh(),
        DisplayEffect::Power(power) => return window.power(power),
        DisplayEffect::Navigate(url) => window.navigate(state, &url, runtime),
        DisplayEffect::Keep { url, online } => window.keep(state, &url, online, runtime),
    };
    shown.or_else(|error| {
        eprintln!("{error}");
        window.offline(screen)
    })
}

fn screen(timezone: &str, locale: Locale, low_power: bool) -> Screen<'_> {
    Screen {
        locale,
        nonce: "",
        timezone,
        version: None,
        low_power,
    }
}
