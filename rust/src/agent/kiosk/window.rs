// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tokio::runtime::Handle;
use webkit2gtk::{LoadEvent, TLSErrorsPolicy, WebContextExt, WebViewExt, WebsiteDataManagerExt};
use wry::{
    NewWindowResponse, ProxyConfig, ProxyEndpoint, WebView, WebViewBuilder, WebViewBuilderExtUnix,
    WebViewExtUnix,
};

use crate::agent::state::{AgentState, Power};
use crate::agent::ui::{self, PairingImage};
use crate::auth::ui::Screen;

use super::monitors::Output;
use super::pin::{Pin, Tunnel};

const LOAD_DELAY: Duration = Duration::from_millis(250);
const LOAD_PULSE: Duration = Duration::from_millis(100);
const RESTORE_DELAY: Duration = Duration::from_secs(1);
const DASHBOARD_RETRY: Duration = Duration::from_secs(5);
const VIEW_ERROR: &str = "Impossible d’afficher la page du kiosque.";

pub(super) fn configure_style(display: &gdk::Display) -> Result<(), String> {
    let css = gtk::CssProvider::new();
    css.load_from_data(
        b"#display-control-kiosk { background-color: #0b1018; }
        #display-control-loading { background: #141f31; border: 1px solid #30405a;
            border-radius: 12px; padding: 12px 18px; }
        #display-control-loading label { color: #e4edff; font-size: 14px; }
        #display-control-loading trough { background: #283448; min-height: 4px;
            border-radius: 2px; border: 0; }
        #display-control-loading progress { background: #91b6ff; min-height: 4px;
            border-radius: 2px; border: 0; }",
    )
    .map_err(|_| VIEW_ERROR.to_owned())?;
    gtk::StyleContext::add_provider_for_screen(
        &display.default_screen(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    Ok(())
}

#[derive(Clone, Eq, PartialEq)]
enum PageMode {
    Local,
    Ordinary,
    Pinned(Pin),
}

struct Loading {
    frame: gtk::Box,
    progress: gtk::ProgressBar,
    serial: Cell<u64>,
    low_power: bool,
}

impl Loading {
    fn new(container: &gtk::Overlay, low_power: bool) -> Rc<Self> {
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 8);
        frame.set_widget_name("display-control-loading");
        frame.set_halign(gtk::Align::Center);
        frame.set_valign(gtk::Align::Start);
        frame.set_margin_top(24);
        frame.set_size_request(260, 72);
        frame.set_no_show_all(true);
        let label = gtk::Label::new(Some("Chargement en cours…"));
        label.set_halign(gtk::Align::Start);
        let progress = gtk::ProgressBar::new();
        progress.set_size_request(-1, 4);
        progress.set_show_text(false);
        progress.set_fraction(0.35);
        frame.pack_start(&label, false, false, 0);
        frame.pack_start(&progress, false, false, 0);
        label.show();
        progress.show();
        container.add_overlay(&frame);
        container.set_overlay_pass_through(&frame, true);
        Rc::new(Self {
            frame,
            progress,
            serial: Cell::new(0),
            low_power,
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
            loading.frame.show();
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
        self.frame.hide();
    }
}

struct Browser {
    view: WebView,
    mode: PageMode,
    _tunnel: Option<Tunnel>,
}

impl Browser {
    fn new(
        container: &gtk::Box,
        loading: &Rc<Loading>,
        window: &gtk::Window,
        mapped: &Rc<Cell<bool>>,
        mode: PageMode,
        dashboard_url: Option<&str>,
        runtime: Option<&Handle>,
    ) -> Result<Self, String> {
        let interactive = dashboard_url.is_some();
        let mut builder = WebViewBuilder::new()
            .with_incognito(true)
            .with_focused(interactive)
            .with_background_color((11, 16, 24, 255))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny);
        let tunnel = match &mode {
            PageMode::Local => {
                builder = builder.with_navigation_handler(|url| url == "about:blank");
                None
            }
            PageMode::Ordinary => None,
            PageMode::Pinned(pin) => {
                let runtime = runtime.ok_or_else(|| {
                    "Le transport TLS épinglé du kiosque est indisponible.".to_owned()
                })?;
                let tunnel = Tunnel::start(runtime, pin.clone())?;
                builder = builder.with_proxy_config(ProxyConfig::Http(ProxyEndpoint {
                    host: tunnel.address().ip().to_string(),
                    port: tunnel.address().port().to_string(),
                }));
                let authority = pin.clone();
                builder = builder.with_navigation_handler(move |url| authority.permits_url(&url));
                Some(tunnel)
            }
        };

        // No URI is loaded until the profile below has been checked and configured.
        let view = builder
            .build_gtk(container)
            .map_err(|_| VIEW_ERROR.to_owned())?;
        let native = view.webview();
        let context = native.context().ok_or_else(|| VIEW_ERROR.to_owned())?;
        let manager = context
            .website_data_manager()
            .filter(WebsiteDataManagerExt::is_ephemeral)
            .ok_or_else(|| VIEW_ERROR.to_owned())?;
        manager.set_tls_errors_policy(TLSErrorsPolicy::Fail);
        if let (PageMode::Pinned(pin), Some(tunnel)) = (&mode, &tunnel) {
            // The exception only names the new key held by this local tunnel. The
            // real controller certificate is never added to WebKit's exception list.
            let certificate = gio::TlsCertificate::from_pem(tunnel.certificate_pem())
                .map_err(|_| VIEW_ERROR.to_owned())?;
            context.allow_tls_certificate_for_host(&certificate, &pin.host());
        }
        let load = Rc::downgrade(loading);
        let window = window.downgrade();
        let mapped = Rc::clone(mapped);
        let committed = Cell::new(false);
        native.connect_load_changed(move |_, event| {
            if event == LoadEvent::Committed
                && !committed.replace(true)
                && !mapped.get()
                && let Some(surface) = window
                    .upgrade()
                    .filter(|window| window.is_visible())
                    .and_then(|window| window.window())
            {
                // A window manager may still have the initial map request queued at
                // startup. Reassert fullscreen once the web view has committed a page.
                surface.fullscreen();
            }
            if let Some(loading) = load.upgrade() {
                match event {
                    LoadEvent::Started => loading.start(),
                    LoadEvent::Finished => loading.finish(),
                    _ => {}
                }
            }
        });
        native.connect_context_menu(|_, _, _, _| true);
        if let Some(url) = dashboard_url {
            retry_dashboard(&native, url.to_owned());
        }
        container.show_all();
        Ok(Self {
            view,
            mode,
            _tunnel: tunnel,
        })
    }
}

fn retry_dashboard(view: &webkit2gtk::WebView, url: String) {
    let pending = Rc::new(Cell::new(false));
    view.connect_load_failed(move |view, _, _, error| {
        if error.matches(webkit2gtk::NetworkError::Cancelled) || pending.replace(true) {
            return false;
        }
        let pending = Rc::clone(&pending);
        let view = view.downgrade();
        let url = url.clone();
        glib::timeout_add_local_once(DASHBOARD_RETRY, move || {
            pending.set(false);
            if let Some(view) = view.upgrade() {
                view.load_uri(&url);
            }
        });
        false
    });
}

pub(super) struct KioskWindow {
    output: Output,
    window: gtk::Window,
    content: gtk::Box,
    loading: Rc<Loading>,
    browser: Option<Browser>,
    pairing_code: Option<String>,
    restore_at: Option<Instant>,
    mapped: Rc<Cell<bool>>,
}

impl KioskWindow {
    pub fn new(output: Output, interactive: bool, low_power: bool) -> Self {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        let title = if interactive {
            "Display Control · Contrôleur".to_owned()
        } else {
            format!("Display Control · {}", output.name)
        };
        window.set_title(&title);
        window.set_widget_name("display-control-kiosk");
        window.set_decorated(false);
        window.set_focus_on_map(interactive);
        let mapped = Rc::new(Cell::new(false));
        window.connect_map_event({
            let mapped = Rc::clone(&mapped);
            move |_, _| {
                mapped.set(true);
                glib::Propagation::Proceed
            }
        });
        window.connect_unmap_event({
            let mapped = Rc::clone(&mapped);
            move |_, _| {
                mapped.set(false);
                glib::Propagation::Proceed
            }
        });

        let overlay = gtk::Overlay::new();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        overlay.add(&content);
        let loading = Loading::new(&overlay, low_power);
        window.add(&overlay);
        Self {
            output,
            window,
            content,
            loading,
            browser: None,
            pairing_code: None,
            restore_at: None,
            mapped,
        }
    }

    pub fn show(&self, display: &gdk::Display) {
        self.output.fullscreen(&self.window, display);
    }

    pub fn power(&mut self, power: Power) {
        match power {
            Power::Off => {
                self.restore_at = None;
                self.window.hide();
            }
            Power::On => self.restore_at = Some(Instant::now() + RESTORE_DELAY),
        }
    }

    pub fn restore_if_ready(&mut self, now: Instant, display: &gdk::Display) {
        if self.restore_at.is_some_and(|when| now >= when) {
            self.restore_at = None;
            self.show(display);
        }
    }

    pub fn dashboard(
        &mut self,
        url: &str,
        fingerprint: &str,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        let pin = Pin::new(url, fingerprint)?;
        self.browser(PageMode::Pinned(pin), Some(url), runtime)?
            .load_url(url)
            .map_err(|_| VIEW_ERROR.to_owned())
    }

    pub fn navigate(
        &mut self,
        state: &AgentState,
        url: &str,
        runtime: Option<&Handle>,
    ) -> Result<(), String> {
        let mode = if let Some(pin) = state
            .display_pin(&self.output.name)
            .map_err(|_| VIEW_ERROR.to_owned())?
        {
            let pin = Pin::new(&pin.origin, &pin.fingerprint)?;
            if pin.permits_url(url) {
                PageMode::Pinned(pin)
            } else {
                PageMode::Ordinary
            }
        } else {
            PageMode::Ordinary
        };
        self.browser(mode, None, runtime)?
            .load_url(url)
            .map_err(|_| VIEW_ERROR.to_owned())
    }

    pub fn refresh(&self) -> Result<(), String> {
        if let Some(browser) = &self.browser {
            browser.view.reload().map_err(|_| VIEW_ERROR.to_owned())?;
        }
        Ok(())
    }

    pub fn offline(&mut self, screen: Screen<'_>) -> Result<(), String> {
        let html =
            ui::status(screen, &self.output.name, false).map_err(|_| VIEW_ERROR.to_owned())?;
        self.pairing_code = None;
        self.browser(PageMode::Local, None, None)?
            .load_html(&html)
            .map_err(|_| VIEW_ERROR.to_owned())
    }

    pub fn pairing(&mut self, screen: Screen<'_>, state: &AgentState) -> Result<(), String> {
        let snapshot = state
            .pairing_snapshot(&self.output.name)
            .map_err(|_| VIEW_ERROR.to_owned())?;
        let previous = self.pairing_code.clone().filter(|code| !code.is_empty());
        let view = self.browser(PageMode::Local, None, None)?;
        if previous.is_none() || snapshot.code.is_empty() || view.webview().is_loading() {
            let html = ui::pairing(screen, &snapshot).map_err(|_| VIEW_ERROR.to_owned())?;
            view.load_html(&html).map_err(|_| VIEW_ERROR.to_owned())?;
        } else if previous.as_deref() != Some(snapshot.code.as_str()) {
            let image = PairingImage::new(&snapshot).map_err(|_| VIEW_ERROR.to_owned())?;
            let payload = serde_json::to_string(&image).map_err(|_| VIEW_ERROR.to_owned())?;
            view.evaluate_script(&format!("window.updatePairing({payload});"))
                .map_err(|_| VIEW_ERROR.to_owned())?;
        }
        self.pairing_code = Some(snapshot.code);
        Ok(())
    }

    fn browser(
        &mut self,
        mode: PageMode,
        dashboard_url: Option<&str>,
        runtime: Option<&Handle>,
    ) -> Result<&WebView, String> {
        if self
            .browser
            .as_ref()
            .is_none_or(|browser| browser.mode != mode)
        {
            self.loading.finish();
            drop(self.browser.take());
            self.pairing_code = None;
            self.browser = Some(Browser::new(
                &self.content,
                &self.loading,
                &self.window,
                &self.mapped,
                mode,
                dashboard_url,
                runtime,
            )?);
        }
        self.browser
            .as_ref()
            .map(|browser| &browser.view)
            .ok_or_else(|| VIEW_ERROR.to_owned())
    }
}

impl Drop for KioskWindow {
    fn drop(&mut self) {
        self.loading.finish();
        drop(self.browser.take());
        self.window.close();
    }
}
