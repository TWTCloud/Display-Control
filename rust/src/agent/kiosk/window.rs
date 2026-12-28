// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use tokio::runtime::Handle;

use crate::agent::state::{AgentState, Power};
use crate::agent::ui::{self, PairingImage};
use crate::auth::ui::{Locale, Screen};

use super::chromium::{Chromium, Options};
use super::monitors::Output;
use super::pin::{Pin, Tunnel};

const LOAD_DELAY: Duration = Duration::from_millis(250);
const LOAD_PULSE: Duration = Duration::from_millis(100);
const RESTORE_DELAY: Duration = Duration::from_secs(1);
const NOTICE_HEIGHT: i32 = 36;
const NOTICE_MARGIN: i32 = 24;
const BROWSER_RETRY: Duration = Duration::from_secs(5);
const VIEW_ERROR: &str = "Impossible d’afficher la page du kiosque.";

pub(super) fn configure_style(display: &gdk::Display) -> Result<(), String> {
    let css = gtk::CssProvider::new();
    css.load_from_data(
        b"#twt-cast-kiosk { background-color: #0b1018; }
        #twt-cast-loading { background: #141f31; border: 1px solid #30405a;
            border-radius: 12px; padding: 12px 18px; }
        #twt-cast-loading label { color: #e4edff; font-size: 14px; }
        #twt-cast-loading trough { background: #283448; min-height: 4px;
            border-radius: 2px; border: 0; }
        #twt-cast-loading progress { background: #91b6ff; min-height: 4px;
            border-radius: 2px; border: 0; }
        #twt-cast-connection { background: #141f31; border: 1px solid #30405a;
            border-radius: 8px; padding: 6px 12px; }
        #twt-cast-connection label { color: #e4edff; font-size: 14px; }",
    )
    .map_err(|_| VIEW_ERROR.to_owned())?;
    gtk::StyleContext::add_provider_for_screen(
        &display.default_screen(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    Ok(())
}

#[derive(Eq, PartialEq)]
enum PageMode {
    Local,
    Ordinary,
    Pinned(Pin),
}

enum Page {
    Html(String),
    Remote {
        url: String,
        pin: Option<Pin>,
        runtime: Option<Handle>,
    },
}

impl Page {
    fn mode(&self) -> PageMode {
        match self {
            Self::Html(_) => PageMode::Local,
            Self::Remote { pin: Some(pin), .. } => PageMode::Pinned(pin.clone()),
            Self::Remote { .. } => PageMode::Ordinary,
        }
    }

    fn runtime(&self) -> Option<Handle> {
        match self {
            Self::Html(_) => None,
            Self::Remote { runtime, .. } => runtime.clone(),
        }
    }

    fn is_at(&self, address: &str) -> bool {
        matches!(self, Self::Remote { url, .. } if url == address)
    }
}

/// A small window above the page that never takes the focus.
fn overlay(display: &gdk::Display) -> gtk::Window {
    let window = gtk::Window::new(gtk::WindowType::Popup);
    let screen = display.default_screen();
    window.set_screen(&screen);
    if let Some(visual) = screen.rgba_visual() {
        window.set_visual(Some(&visual));
        window.set_app_paintable(true);
    }
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_keep_above(true);
    window.set_resizable(false);
    window
}

fn connection_notice(output: &Output, display: &gdk::Display, locale: Locale) -> gtk::Window {
    let window = overlay(display);
    let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    frame.set_widget_name("twt-cast-connection");
    frame.set_size_request(-1, NOTICE_HEIGHT);
    let (french, english) = ui::CONNECTION_NOTICE;
    let label = gtk::Label::new(Some(locale.text(french, english)));
    frame.pack_start(&label, true, true, 0);
    window.add(&frame);
    let (x, y, _, height) = output.logical_bounds();
    window.move_(
        x.saturating_add(NOTICE_MARGIN),
        y.saturating_add((height - NOTICE_HEIGHT - NOTICE_MARGIN).max(0)),
    );
    window
}

struct Loading {
    window: gtk::Window,
    progress: gtk::ProgressBar,
    serial: Cell<u64>,
    low_power: bool,
}

impl Loading {
    fn new(output: &Output, display: &gdk::Display, screen: Screen<'_>) -> Rc<Self> {
        let window = overlay(display);
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 8);
        frame.set_widget_name("twt-cast-loading");
        frame.set_size_request(260, 72);
        let label = gtk::Label::new(Some(screen.locale.text("Chargement en cours…", "Loading…")));
        label.set_halign(gtk::Align::Start);
        let progress = gtk::ProgressBar::new();
        progress.set_size_request(-1, 4);
        progress.set_show_text(false);
        progress.set_fraction(0.35);
        frame.pack_start(&label, false, false, 0);
        frame.pack_start(&progress, false, false, 0);
        window.add(&frame);
        let (x, y, width, _) = output.logical_bounds();
        window.move_(
            x.saturating_add((width - 260).max(0) / 2),
            y.saturating_add(24),
        );
        Rc::new(Self {
            window,
            progress,
            serial: Cell::new(0),
            low_power: screen.low_power,
        })
    }

    fn start(self: &Rc<Self>) {
        self.finish();
        let serial = self.serial.get();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(LOAD_DELAY, move || {
            let Some(loading) = weak
                .upgrade()
                .filter(|loading| loading.serial.get() == serial)
            else {
                return;
            };
            loading.window.show_all();
            if !loading.low_power {
                loading.progress.pulse();
                glib::timeout_add_local(LOAD_PULSE, move || {
                    let Some(loading) = weak
                        .upgrade()
                        .filter(|loading| loading.serial.get() == serial)
                    else {
                        return glib::ControlFlow::Break;
                    };
                    loading.progress.pulse();
                    glib::ControlFlow::Continue
                });
            }
        });
    }

    fn finish(&self) {
        self.serial.set(self.serial.get().wrapping_add(1));
        self.window.hide();
    }
}

struct Browser {
    view: Chromium,
    mode: PageMode,
    _tunnel: Option<Tunnel>,
}

pub(super) struct KioskWindow {
    output: Output,
    display: gdk::Display,
    backdrop: gtk::Window,
    loading: Rc<Loading>,
    notice: gtk::Window,
    browser: Option<Browser>,
    page: Option<Page>,
    pairing_code: Option<String>,
    restore_at: Option<Instant>,
    retry_at: Option<Instant>,
    interactive: bool,
    visible: bool,
    pending: bool,
    was_loading: bool,
    disconnected: bool,
    covered: bool,
    browser_opened: bool,
}

impl KioskWindow {
    pub fn new(
        output: Output,
        display: &gdk::Display,
        interactive: bool,
        screen: Screen<'_>,
    ) -> Self {
        let backdrop = gtk::Window::new(gtk::WindowType::Toplevel);
        let title = if interactive {
            screen
                .locale
                .text("TWT Cast · Contrôleur", "TWT Cast · Controller")
                .to_owned()
        } else {
            format!("TWT Cast · {}", output.name)
        };
        backdrop.set_title(&title);
        backdrop.set_widget_name("twt-cast-kiosk");
        backdrop.set_decorated(false);
        backdrop.set_focus_on_map(interactive);

        Self {
            loading: Loading::new(&output, display, screen),
            notice: connection_notice(&output, display, screen.locale),
            output,
            display: display.clone(),
            backdrop,
            browser: None,
            page: None,
            pairing_code: None,
            restore_at: None,
            retry_at: None,
            interactive,
            visible: false,
            pending: false,
            was_loading: false,
            disconnected: false,
            covered: false,
            browser_opened: false,
        }
    }

    pub fn show(&mut self) -> Result<(), String> {
        self.visible = true;
        self.render_pending()?;
        if let Some(browser) = self.browser.as_ref().filter(|_| !self.covered) {
            browser.view.show(self.output.chromium_bounds())?;
            self.backdrop.hide();
        } else {
            self.show_backdrop();
        }
        self.update_notice();
        Ok(())
    }

    pub fn power(&mut self, power: Power) -> Result<(), String> {
        match power {
            Power::Off => {
                self.restore_at = None;
                self.visible = false;
                self.finish_loading();
                self.update_notice();
                self.backdrop.hide();
                if let Some(browser) = &self.browser {
                    browser.view.hide()?;
                }
            }
            Power::On => self.restore_at = Some(Instant::now() + RESTORE_DELAY),
        }
        Ok(())
    }

    pub fn tick(&mut self, now: Instant) -> Result<(), String> {
        if self.restore_at.is_some_and(|when| now >= when) {
            self.restore_at = None;
            self.show()?;
        }
        if self
            .browser
            .as_ref()
            .is_some_and(|browser| browser.view.is_exited())
        {
            drop(self.browser.take());
            self.finish_loading();
            self.pending = self.page.is_some();
            if self.visible {
                self.show_backdrop();
                self.retry_at = Some(now + BROWSER_RETRY);
            }
        }
        if !self.visible {
            return Ok(());
        }

        let mut failed = false;
        if let Some(browser) = &self.browser {
            let loading = browser.view.is_loading();
            failed = browser.view.has_failed();
            if failed && !loading && (self.interactive || self.disconnected) {
                self.retry_at.get_or_insert(now + BROWSER_RETRY);
            }
            // Without the controller, nothing else will replace the browser's
            // error page: hide it until an attempt succeeds.
            let covered = failed && self.disconnected;
            if covered != self.covered {
                if covered {
                    self.show_backdrop();
                    browser.view.hide()?;
                } else {
                    browser.view.show(self.output.chromium_bounds())?;
                    self.backdrop.hide();
                }
                self.covered = covered;
                self.update_notice();
            }
            if loading && !self.was_loading && !covered {
                self.loading.start();
            } else if !loading && self.was_loading {
                self.loading.finish();
            }
            self.was_loading = loading;
        }

        if self.retry_at.is_some_and(|when| now >= when) {
            self.retry_at = None;
            if (self.pending || failed)
                && let Err(error) = self.render_page()
            {
                self.retry_at = Some(now + BROWSER_RETRY);
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn dashboard(
        &mut self,
        url: &str,
        fingerprint: &str,
        public_url: Option<&str>,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        if let Some(public_url) = public_url {
            return self.update(Page::Remote {
                url: public_url.to_owned(),
                pin: None,
                runtime: None,
            });
        }
        self.update(Page::Remote {
            url: url.to_owned(),
            pin: Some(Pin::new(url, fingerprint)?),
            runtime: runtime.cloned(),
        })
    }

    pub fn navigate(
        &mut self,
        state: &AgentState,
        url: &str,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        self.disconnected = false;
        self.open(state, url, runtime)
    }

    /// Loading the page again would lose what it shows, and could fail while
    /// the network is still down.
    pub fn keep(
        &mut self,
        state: &AgentState,
        url: &str,
        online: bool,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        self.disconnected = !online;
        let shown = !self.pending && self.page.as_ref().is_some_and(|page| page.is_at(url));
        let failed = self
            .browser
            .as_ref()
            .is_some_and(|browser| browser.view.has_failed());
        if shown && !(online && failed) {
            self.update_notice();
            return Ok(());
        }
        self.open(state, url, runtime)
    }

    fn open(
        &mut self,
        state: &AgentState,
        url: &str,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        let pin = state
            .display_pin(&self.output.name)
            .map_err(|_| VIEW_ERROR.to_owned())?
            .map(|pin| Pin::new(&pin.origin, &pin.fingerprint))
            .transpose()?
            .filter(|pin| pin.permits_url(url));
        self.pairing_code = None;
        self.update(Page::Remote {
            url: url.to_owned(),
            pin,
            runtime: runtime.cloned(),
        })
    }

    pub fn refresh(&self) -> Result<(), String> {
        if let Some(browser) = &self.browser {
            match &self.page {
                Some(Page::Html(html)) => browser.view.load_html(html)?,
                _ => browser.view.reload()?,
            }
        }
        Ok(())
    }

    pub fn take_browser_opened(&mut self) -> bool {
        std::mem::take(&mut self.browser_opened)
    }

    pub fn focus(&self) -> Result<(), String> {
        if let Some(browser) = &self.browser {
            browser.view.focus()?;
        }
        Ok(())
    }

    pub fn offline(&mut self, screen: Screen<'_>) -> Result<(), String> {
        let html =
            ui::status(screen, &self.output.name, false).map_err(|_| VIEW_ERROR.to_owned())?;
        self.disconnected = false;
        self.pairing_code = None;
        self.update(Page::Html(html))
    }

    pub fn pairing(&mut self, screen: Screen<'_>, state: &AgentState) -> Result<(), String> {
        let snapshot = state
            .pairing_snapshot(&self.output.name)
            .map_err(|_| VIEW_ERROR.to_owned())?;
        self.disconnected = false;
        let live_pairing = self.browser.as_ref().filter(|browser| {
            self.visible
                && browser.mode == PageMode::Local
                && !browser.view.is_loading()
                && !browser.view.is_exited()
                && !snapshot.code.is_empty()
                && self
                    .pairing_code
                    .as_ref()
                    .is_some_and(|code| !code.is_empty())
        });
        if let Some(browser) = live_pairing {
            if self.pairing_code.as_deref() == Some(snapshot.code.as_str()) {
                return Ok(());
            }
            let image = PairingImage::new(&snapshot).map_err(|_| VIEW_ERROR.to_owned())?;
            let payload = serde_json::to_string(&image).map_err(|_| VIEW_ERROR.to_owned())?;
            let html = ui::pairing(screen, &snapshot).map_err(|_| VIEW_ERROR.to_owned())?;
            browser
                .view
                .evaluate(&format!("window.updatePairing({payload});"))?;
            self.page = Some(Page::Html(html));
        } else {
            let html = ui::pairing(screen, &snapshot).map_err(|_| VIEW_ERROR.to_owned())?;
            self.update(Page::Html(html))?;
        }
        self.pairing_code = Some(snapshot.code);
        Ok(())
    }

    fn update(&mut self, page: Page) -> Result<(), String> {
        if !self.visible
            && self
                .browser
                .as_ref()
                .is_some_and(|browser| browser.mode != page.mode())
        {
            // Powering the screen off only defers the new view. A pairing or
            // authority change must still close the old view and its tunnel.
            drop(self.browser.take());
        }
        self.page = Some(page);
        self.pending = true;
        self.retry_at = None;
        self.render_pending()?;
        self.update_notice();
        Ok(())
    }

    fn render_pending(&mut self) -> Result<(), String> {
        if self.pending && self.visible {
            self.render_page()?;
        }
        Ok(())
    }

    fn render_page(&mut self) -> Result<(), String> {
        let Some(page) = &self.page else {
            return Ok(());
        };
        self.pending = true;
        let mode = page.mode();
        if self
            .browser
            .as_ref()
            .is_none_or(|browser| browser.mode != mode || browser.view.is_exited())
        {
            let runtime = page.runtime();
            self.open_browser(mode, runtime.as_ref())?;
        }
        let browser = self.browser.as_ref().ok_or_else(|| VIEW_ERROR.to_owned())?;
        match self.page.as_ref().ok_or_else(|| VIEW_ERROR.to_owned())? {
            Page::Html(html) => browser.view.load_html(html)?,
            Page::Remote { url, .. } => browser.view.navigate(url)?,
        }
        self.pending = false;
        Ok(())
    }

    fn open_browser(&mut self, mode: PageMode, runtime: Option<&Handle>) -> Result<(), String> {
        self.finish_loading();
        self.show_backdrop();
        drop(self.browser.take());

        let (tunnel, origin) = match &mode {
            PageMode::Pinned(pin) => {
                let runtime = runtime.ok_or_else(|| {
                    "Le transport TLS épinglé du kiosque est indisponible.".to_owned()
                })?;
                (
                    Some(Tunnel::start(runtime, pin.clone())?),
                    Some(pin.origin_url()),
                )
            }
            _ => (None, None),
        };
        let view = Chromium::launch(Options {
            bounds: self.output.chromium_bounds(),
            interactive: self.interactive,
            proxy: tunnel.as_ref().map(Tunnel::address),
            certificate_pem: tunnel.as_ref().map(Tunnel::certificate_pem),
            allowed_origin: origin.as_deref(),
            local: mode == PageMode::Local,
        })?;
        self.browser = Some(Browser {
            view,
            mode,
            _tunnel: tunnel,
        });
        self.browser_opened = true;
        self.covered = false;
        self.backdrop.hide();
        self.update_notice();
        Ok(())
    }

    fn show_backdrop(&self) {
        self.output.fullscreen(&self.backdrop, &self.display);
    }

    fn update_notice(&self) {
        if self.visible && self.disconnected {
            self.notice.show_all();
            if let Some(window) = self.notice.window() {
                window.raise();
            }
        } else {
            self.notice.hide();
        }
    }

    fn finish_loading(&mut self) {
        self.loading.finish();
        self.was_loading = false;
    }
}

impl Drop for KioskWindow {
    fn drop(&mut self) {
        self.finish_loading();
        drop(self.browser.take());
        self.backdrop.close();
    }
}
