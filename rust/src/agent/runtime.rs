// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use axum_server::{Handle, tls_rustls::RustlsConfig};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::remote::agent_link::{AgentLink, AgentLinkConfig};
use crate::remote::connector::RemoteConnector;
use crate::web;

use super::announce::AgentAnnouncement;
use super::config::{Role, Settings, local_origin};
use super::kiosk::{Dashboard, Kiosk};
use super::relay_provider::RelayProvider;
use super::remote::RemoteAgentBackend;
use super::state::{AgentAddresses, AgentState, DisplayEffects};

pub async fn serve_from_environment() -> Result<(), String> {
    let role = Role::from_environment()?;
    if role == Role::Server {
        return web::serve_from_environment().await;
    }
    let settings = Settings::from_environment()?;
    let kiosk = Kiosk::prepare(&settings.selected_outputs, &settings.dashboard_output)?
        .with_pinned_transport(tokio::runtime::Handle::current());
    let (shutdown, stopped) = watch::channel(false);
    let guard = Shutdown(shutdown.clone());
    let (dashboard, controller) = if role == Role::Both {
        let (ready, receipt) = oneshot::channel();
        let controller = spawn_service(
            shutdown.clone(),
            web::serve_for_kiosk(ready, stopped.clone()),
        );
        match receipt.await {
            Ok(ready) => (
                Some(Dashboard {
                    url: ready.url,
                    fingerprint: ready.fingerprint,
                    public_dashboard: ready.public_dashboard,
                }),
                Some(controller),
            ),
            Err(_) => {
                finish(controller).await?;
                return Err(
                    "Le contrôleur intégré s’est arrêté avant le démarrage du kiosque.".into(),
                );
            }
        }
    } else {
        (None, None)
    };
    let agent = match NativeAgent::start(
        settings,
        kiosk.outputs(),
        kiosk.effects(),
        dashboard.as_ref(),
    )
    .await
    {
        Ok(agent) => agent,
        Err(error) => {
            drop(guard);
            if let Some(controller) = controller {
                let _ = finish(controller).await;
            }
            return Err(error);
        }
    };
    let state = Arc::clone(&agent.state);
    let signal = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            let _ = web::wait_for_shutdown().await;
            let _ = shutdown.send(true);
        }
    });
    let public = spawn_service(shutdown, agent.serve(stopped.clone()));
    let render = kiosk.run(state, dashboard, stopped);
    drop(guard);
    signal.abort();
    let agent_result = finish(public).await;
    let controller_result = if let Some(controller) = controller {
        finish(controller).await
    } else {
        Ok(())
    };
    render.and(agent_result).and(controller_result)
}

struct Shutdown(watch::Sender<bool>);

impl Drop for Shutdown {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

fn spawn_service(
    shutdown: watch::Sender<bool>,
    service: impl Future<Output = Result<(), String>> + Send + 'static,
) -> JoinHandle<Result<(), String>> {
    tokio::spawn(async move {
        let _stop = Shutdown(shutdown);
        service.await
    })
}

async fn finish(task: JoinHandle<Result<(), String>>) -> Result<(), String> {
    task.await
        .map_err(|_| "Le service de l’agent s’est interrompu.".to_owned())?
}

struct NativeAgent {
    state: Arc<AgentState>,
    listener: TcpListener,
    metrics: TcpListener,
    tls: RustlsConfig,
    timezone: String,
    low_power: bool,
    remote: Option<AgentLink>,
    announcement: Option<AgentAnnouncement>,
}

impl NativeAgent {
    async fn start(
        settings: Settings,
        outputs: &[String],
        effects: Arc<dyn DisplayEffects>,
        dashboard: Option<&Dashboard>,
    ) -> Result<Self, String> {
        fs::create_dir_all(&settings.directory)
            .map_err(|_| "Le dossier de données de l’agent est inaccessible.".to_owned())?;
        let (certificate, key) = web::local_identity(&settings.directory, "agent", &settings.host)
            .map_err(|_| "Le certificat TLS ou sa clé ne sont pas utilisables.".to_owned())?;
        let fingerprint = web::certificate_fingerprint(&certificate)?;
        let tls = RustlsConfig::from_pem(certificate, key)
            .await
            .map_err(|_| "Le certificat TLS ou sa clé ne sont pas utilisables.".to_owned())?;
        let listener = web::listen(SocketAddr::from((Ipv4Addr::UNSPECIFIED, settings.port)))
            .map_err(|_| "Le port HTTPS de l’agent est indisponible.".to_owned())?;
        let metrics = web::listen(SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            settings.metrics_port,
        )))
        .map_err(|_| "Le port des métriques de l’agent est indisponible.".to_owned())?;
        let port = listener
            .local_addr()
            .map_err(|_| "L’adresse de l’agent est indisponible.".to_owned())?
            .port();
        let addresses = AgentAddresses {
            agent_url: local_origin(&settings.host, port),
            agent_fingerprint: fingerprint,
            controller_url: dashboard
                .map_or(settings.controller_url, |dashboard| dashboard.url.clone()),
            public_url: settings.public_url,
            remote_url: settings.remote_url,
        };
        let state = Arc::new(
            AgentState::open(&settings.directory, outputs, addresses, effects)
                .map_err(|error| error.code().to_owned())?,
        );
        let backend = Arc::new(
            RemoteAgentBackend::new(Arc::clone(&state), &settings.directory)
                .map_err(|error| error.code().to_owned())?,
        );
        let host_name = fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let remote = if state.addresses().remote_url.is_empty() {
            None
        } else {
            let config = AgentLinkConfig {
                origin: state.addresses().remote_url.clone(),
                agent_id: state.agent_id().to_owned(),
                hostname: host_name.clone(),
                application_version: env!("CARGO_PKG_VERSION").into(),
                build_id: env!("CARGO_PKG_VERSION").into(),
                enrolment_token: settings.enrolment_token,
            };
            let connector = RemoteConnector::system().map_err(|error| error.to_string())?;
            let mut agent =
                AgentLink::new(config, connector, backend).map_err(|error| error.to_string())?;
            let relay = crate::relay::config::load_configuration(&settings.directory);
            if !relay.error.is_empty() {
                eprintln!(
                    "relay event=invalid_provider_configuration code={}",
                    relay.error
                );
            }
            if let Some(provider) = RelayProvider::new(relay) {
                agent = agent.with_relay_provider(Arc::new(provider));
            }
            Some(agent)
        };
        let announcement = if settings.discovery_cidr.is_empty() {
            None
        } else {
            match AgentAnnouncement::start(
                &state,
                &settings.host,
                port,
                &settings.agent_name,
                &host_name,
            ) {
                Ok(announcement) => Some(announcement),
                Err(error) => {
                    eprintln!("Display announcement unavailable: {error}");
                    None
                }
            }
        };
        Ok(Self {
            state,
            listener,
            metrics,
            tls,
            timezone: settings.timezone,
            low_power: settings.low_power,
            remote,
            announcement,
        })
    }

    async fn serve(self, shutdown: watch::Receiver<bool>) -> Result<(), String> {
        let agent_handle = Handle::<SocketAddr>::new();
        let metrics_handle = Handle::<SocketAddr>::new();
        let agent = axum_server::from_tcp_rustls(self.listener, self.tls)
            .map_err(|_| "Le port HTTPS de l’agent est indisponible.".to_owned())?
            .handle(agent_handle.clone())
            .serve(
                super::routes::lan(Arc::clone(&self.state), self.timezone, self.low_power)
                    .into_make_service_with_connect_info::<SocketAddr>(),
            );
        let metrics = axum_server::from_tcp(self.metrics)
            .map_err(|_| "Le port des métriques de l’agent est indisponible.".to_owned())?
            .handle(metrics_handle.clone())
            .serve(super::routes::metrics(Arc::clone(&self.state)).into_make_service());
        println!(
            "Agent: {} | TLS SHA-256: {}",
            self.state.addresses().agent_url,
            self.state.addresses().agent_fingerprint
        );
        io::stdout()
            .flush()
            .map_err(|_| "Impossible d’écrire l’état de démarrage de l’agent.".to_owned())?;

        let (stop_background, background) = watch::channel(false);
        let remote = self
            .remote
            .map(|remote| tokio::spawn(remote.run(background.clone())));
        let health = tokio::spawn(health_checks(self.state, self.announcement, background));
        tokio::pin!(agent, metrics);
        let result = tokio::select! {
            result = &mut agent => result,
            result = &mut metrics => result,
            () = web::wait_for_kiosk_shutdown(shutdown) => {
                let grace = Some(Duration::from_secs(5));
                agent_handle.graceful_shutdown(grace);
                metrics_handle.graceful_shutdown(grace);
                tokio::try_join!(agent, metrics).map(|_| ())
            }
        };
        agent_handle.shutdown();
        metrics_handle.shutdown();
        let _ = stop_background.send(true);
        let _ = health.await;
        if let Some(remote) = remote {
            let _ = remote.await;
        }
        result.map_err(|_| "Le service de l’agent s’est interrompu.".to_owned())
    }
}

async fn health_checks(
    state: Arc<AgentState>,
    mut announcement: Option<AgentAnnouncement>,
    shutdown: watch::Receiver<bool>,
) {
    let stop = web::wait_for_kiosk_shutdown(shutdown);
    tokio::pin!(stop);
    let mut ticks = tokio::time::interval(Duration::from_secs(10));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = &mut stop => return,
            _ = ticks.tick() => {
                if let Some(announcement) = &mut announcement && let Err(error) = announcement.refresh(&state) {
                    eprintln!("Display announcement refresh failed: {error}");
                }
                if let Ok(statuses) = state.statuses() {
                    for (output, _) in statuses {
                        if let Err(error) = state.lan_health_check(&output).await {
                            eprintln!("Health check failed for {output}: {}", error.code());
                        }
                    }
                }
            }
        }
    }
}
