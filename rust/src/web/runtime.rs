// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::error::Error;
use std::fs::{self, File, Permissions};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderName;
use axum_server::{Handle, tls_rustls::RustlsConfig};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_encoding::HEXLOWER;
use ipnet::IpNet;
use jiff::tz::TimeZone;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::sync::{Semaphore, oneshot, watch};

use crate::auth::email_accounts::EmailAccounts;
use crate::auth::federation::Federation;
use crate::auth::federation_config::FederationConfig;
use crate::auth::password::{hash_password, verify_password};
use crate::auth::secrets::Secrets;
use crate::controller::agent_http::DEFAULT_AGENT_PORT;
use crate::controller::calendar::Calendar;
use crate::controller::displays::DisplayService;
use crate::discovery::DisplayDiscovery;
use crate::mail::{MailDispatcher, SmtpConfig};
use crate::mqtt::{MqttBridge, MqttConfig};
use crate::relay::{
    self,
    front::{RelayFront, validate_relay_domain},
    policy::control_ports,
    service::RelayService,
};
use crate::remote::{hub::RemoteHub, store::RemoteStore};
use crate::storage::accounts::{Accounts, normalize_email};
use crate::storage::schedules::ScheduleStore;
use crate::storage::sessions::{SHARED_PASSWORD_ACCOUNT, SessionStore};
use crate::storage::{DATABASE_NAME, schema};

use super::{App, console, epoch_seconds, metrics, reader::ReaderSettings, routes, token};

const SETUP_CODE_NAME: &str = "setup.code";
const SHARED_PASSWORD_NAME: &str = "shared-password.hash";
const SHARED_PASSWORD_SECONDS: i64 = 31 * 24 * 3_600;
/// One check of a password takes about 32 MiB.
const CREDENTIAL_CHECKS: usize = 2;
const TLS_ERROR: &str = "Le certificat TLS ou sa clé ne sont pas utilisables.";
const SETUP_CODE_ERROR: &str = "Impossible de préparer le code d’installation.";
const SHARED_PASSWORD_ERROR: &str = "Impossible de préparer le mot de passe partagé.";
const SESSION_HOURS_ERROR: &str =
    "DISPLAY_SESSION_HOURS must be a whole number of hours between 1 and 168";
const PUBLIC_URL_ERROR: &str = "DISPLAY_PUBLIC_URL must be an https origin without path, \
    credentials, query or fragment (e.g. https://display.example.org)";
const TRUSTED_PROXIES_ERROR: &str =
    "DISPLAY_TRUSTED_PROXIES must list IP addresses or CIDR networks separated by commas";

/// Start the controller HTTPS interface and its loopback metrics listener.
pub async fn serve_from_environment() -> Result<(), String> {
    serve_controller(None, None).await
}

pub(crate) struct ControllerReady {
    pub url: String,
    pub fingerprint: String,
    pub dashboard_url: Option<String>,
}

pub(crate) async fn serve_for_kiosk(
    ready: oneshot::Sender<ControllerReady>,
    shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    serve_controller(Some(ready), Some(shutdown)).await
}

async fn serve_controller(
    ready: Option<oneshot::Sender<ControllerReady>>,
    shutdown: Option<watch::Receiver<bool>>,
) -> Result<(), String> {
    let mut settings = Settings::from_environment(ready.is_some())?;
    fs::create_dir_all(&settings.directory)
        .map_err(|_| "Le dossier de données du contrôleur est inaccessible.".to_owned())?;
    let (certificate, key) = local_identity(&settings.directory, "server", &settings.host)
        .map_err(|_| TLS_ERROR.to_owned())?;
    let fingerprint = certificate_fingerprint(&certificate)?;
    let tls = RustlsConfig::from_pem(certificate, key)
        .await
        .map_err(|_| TLS_ERROR.to_owned())?;

    let public = listen(SocketAddr::from((Ipv4Addr::UNSPECIFIED, settings.port)))
        .map_err(|_| "Le port HTTPS du contrôleur est indisponible.".to_owned())?;
    let local = listen(SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        settings.metrics_port,
    )))
    .map_err(|_| "Le port des métriques du contrôleur est indisponible.".to_owned())?;
    let local_port = public
        .local_addr()
        .map_err(|_| "L’adresse du contrôleur est indisponible.".to_owned())?
        .port();
    let local_url = controller_url(&settings.host, local_port);
    let relay_port = settings.relay_port;
    let mailer = settings
        .smtp
        .take()
        .map(MailDispatcher::new)
        .transpose()
        .map_err(|error| error.to_string())?
        .map(Arc::new);
    let app =
        Arc::new(settings.into_app(local_url.clone(), fingerprint.clone(), mailer.as_ref())?);
    let relay_listener = if let Some(front) = &app.relay {
        let relay_address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, relay_port));
        let socket = listen(relay_address)
            .and_then(tokio::net::TcpListener::from_std)
            .map_err(|_| "Le port HTTPS du relais est indisponible.".to_owned())?;
        let mut relay_tls = (*tls.get_inner()).clone();
        relay_tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Some((socket, Arc::new(relay_tls), Arc::clone(front)))
    } else {
        None
    };

    let https_handle = Handle::<SocketAddr>::new();
    let metrics_handle = Handle::<SocketAddr>::new();
    let https_server =
        axum_server::from_tcp_rustls(public, tls).map_err(|_| TLS_ERROR.to_owned())?;
    let metrics_server = axum_server::from_tcp(local)
        .map_err(|_| "Le port des métriques du contrôleur est indisponible.".to_owned())?;
    let https = https_server
        .handle(https_handle.clone())
        .serve(routes(app.clone()).into_make_service_with_connect_info::<SocketAddr>());
    let http = metrics_server
        .handle(metrics_handle.clone())
        .serve(metrics(Arc::clone(&app)).into_make_service());

    println!("Controller: {local_url} | TLS SHA-256: {fingerprint}");
    io::stdout()
        .flush()
        .map_err(|_| "Impossible d’écrire l’état de démarrage du contrôleur.".to_owned())?;
    if let Some(ready) = ready {
        let dashboard_url = external_dashboard_url(
            &app.public_url,
            app.federation.providers().next().is_some() || app.federation.proxy_enabled(),
        );
        ready
            .send(ControllerReady {
                url: local_url,
                fingerprint,
                dashboard_url,
            })
            .map_err(|_| "Le kiosque s’est interrompu au démarrage.".to_owned())?;
    }

    let mqtt = MqttConfig::from_environment()
        .map_err(|error| error.to_string())?
        .map(|config| MqttBridge::start(config, &app.directory, &app.accounts, app.orders()))
        .transpose()
        .map_err(|error| error.to_string())?;
    let calendar = Calendar::start(app.orders(), Arc::clone(&app.schedule_changed));

    let relay = async move {
        if let Some((listener, tls, front)) = relay_listener {
            relay::http::serve(listener, tls, front).await
        } else {
            std::future::pending().await
        }
    };
    tokio::pin!(https, http, relay);
    let result = tokio::select! {
        result = &mut https => result,
        result = &mut http => result,
        result = &mut relay => result,
        signal = controller_shutdown(shutdown) => {
            if signal.is_ok() {
                let grace = Some(Duration::from_secs(5));
                https_handle.graceful_shutdown(grace);
                metrics_handle.graceful_shutdown(grace);
                tokio::try_join!(https, http).map(|_| ())
            } else {
                signal
            }
        }
    };
    https_handle.shutdown();
    metrics_handle.shutdown();
    calendar.shutdown().await;
    if let Some(mqtt) = mqtt {
        mqtt.shutdown().await;
    }
    if let Some(mailer) = mailer {
        mailer.close().await;
    }
    result.map_err(|_| "Le service du contrôleur s’est interrompu.".to_owned())
}

fn external_dashboard_url(public: &str, federation_enabled: bool) -> Option<String> {
    if !federation_enabled {
        return None;
    }
    let public = url::Url::parse(public).ok()?;
    (public.scheme() == "https" && public.host().is_some())
        .then(|| public.origin().ascii_serialization())
}

struct Settings {
    directory: PathBuf,
    host: String,
    port: u16,
    metrics_port: u16,
    public_url: String,
    federation: FederationConfig,
    reader: Option<ReaderSettings>,
    relay_domain: String,
    relay_port: u16,
    entitlements: crate::entitlements::Settings,
    admin_email: String,
    admin_password: String,
    signup_enabled: bool,
    smtp: Option<SmtpConfig>,
    session_hours: i64,
    trusted_proxies: Vec<IpNet>,
    client_ip_header: HeaderName,
    timezone: String,
    low_power: bool,
    console: bool,
}

impl Settings {
    fn from_environment(kiosk: bool) -> Result<Self, String> {
        let entitlements = crate::entitlements::Settings::from_environment()?;
        controller_role(kiosk)?;
        let signup_enabled = match env_setting("DISPLAY_SIGNUP_ENABLED", "")?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" | "false" => false,
            "true" => true,
            _ => return Err("DISPLAY_SIGNUP_ENABLED must be true or false".to_owned()),
        };
        let public_url = public_origin(&env_setting("DISPLAY_PUBLIC_URL", "")?)?;
        let federation =
            FederationConfig::from_environment(&public_url).map_err(|error| error.to_string())?;
        let signup_enabled = signup_enabled && federation.local_enabled();
        let reader = ReaderSettings::from_environment(&public_url)?;
        let relay_port = relay_port()?;
        let admin_email = normalize_email(&env_setting("DISPLAY_ADMIN_EMAIL", "")?);
        let admin_password = admin_password()?;
        let smtp = SmtpConfig::from_environment().map_err(|error| error.to_string())?;
        if signup_enabled {
            if public_url.is_empty() || smtp.is_none() {
                return Err(
                    "DISPLAY_SIGNUP_ENABLED requires DISPLAY_PUBLIC_URL and SMTP".to_owned(),
                );
            }
            if admin_email.is_empty() && !admin_password.is_empty() {
                return Err(
                    "DISPLAY_SIGNUP_ENABLED cannot be combined with a shared password".to_owned(),
                );
            }
        }
        if !admin_email.is_empty() && admin_password.is_empty() {
            return Err("DISPLAY_ADMIN_PASSWORD is required with DISPLAY_ADMIN_EMAIL".to_owned());
        }

        let host = env_setting("DISPLAY_PUBLIC_HOST", "127.0.0.1")?;
        validate_host(&host)?;
        let server_port = port("DISPLAY_SERVER_PORT", "8780")?;
        let administrative_origin = if public_url.is_empty() {
            controller_url(&host, server_port)
        } else {
            public_url.clone()
        };
        let relay_domain = validate_relay_domain(
            &env_setting("DISPLAY_RELAY_DOMAIN", "")?,
            &administrative_origin,
            &env_setting("DISPLAY_READER_URL", "")?,
        )?;
        let header = env_setting("DISPLAY_CLIENT_IP_HEADER", "")?;
        let header = match header.trim() {
            "" => "CF-Connecting-IP",
            header => header,
        };
        let client_ip_header = HeaderName::from_bytes(header.as_bytes())
            .map_err(|_| "DISPLAY_CLIENT_IP_HEADER must be a valid HTTP header name".to_owned())?;
        let directory = match env::var_os("DISPLAY_DATA_DIR") {
            Some(value) if value.is_empty() => PathBuf::from("."),
            Some(value) => PathBuf::from(value),
            None => PathBuf::from("/var/lib/twt-cast"),
        };
        Ok(Self {
            directory,
            host,
            port: server_port,
            metrics_port: port("DISPLAY_SERVER_METRICS_PORT", "8782")?,
            public_url,
            federation,
            reader,
            relay_domain,
            relay_port,
            entitlements,
            admin_email,
            admin_password,
            signup_enabled,
            smtp,
            session_hours: session_hours(&env_setting("DISPLAY_SESSION_HOURS", "")?)?,
            trusted_proxies: trusted_proxies(&env_setting("DISPLAY_TRUSTED_PROXIES", "")?)?,
            client_ip_header,
            timezone: env_setting("DISPLAY_TIMEZONE", "Europe/Paris")?,
            low_power: env_setting("DISPLAY_LOW_POWER", "")? == "1",
            console: env_setting("TWT_CAST_CONSOLE_APP", "")? != "0",
        })
    }

    fn into_app(
        self,
        local_url: String,
        local_fingerprint: String,
        mailer: Option<&Arc<MailDispatcher>>,
    ) -> Result<App, String> {
        let now = epoch_seconds();
        let path = self.directory.join(DATABASE_NAME);
        let secrets = Secrets::load(&self.directory).map_err(|error| error.to_string())?;
        schema::migrate(&path, now).map_err(migration_error)?;
        let relay_key = ensure_relay_secret(&self.directory)?;
        let accounts = Accounts::new(path.clone());
        let sessions = SessionStore::new(path.clone());
        let federation = Federation::new(self.federation, sessions.clone())
            .map_err(|error| error.to_string())?;
        let agent_port = env_setting("DISPLAY_AGENT_PORT", "8781")?;
        let displays = DisplayService::new(
            path.clone(),
            local_url.clone(),
            local_fingerprint.clone(),
            agent_port.trim().parse().unwrap_or(DEFAULT_AGENT_PORT),
        );
        let network = env_setting("DISPLAY_DISCOVERY_CIDR", "")?;
        let discovery = match DisplayDiscovery::start(&network, &self.host, &agent_port) {
            Ok(discovery) => discovery,
            Err(error) => {
                eprintln!("Display discovery unavailable: {error}");
                None
            }
        };
        sessions
            .purge_expired(now)
            .map_err(|error| error.to_string())?;

        let configured_account = if !self.admin_email.is_empty() {
            let sync = accounts
                .sync_admin(&self.admin_email, &self.admin_password, now)
                .map_err(|error| error.to_string())?;
            for email in sync.removed_emails {
                eprintln!(
                    "auth event=account_removed user={}",
                    secrets.account_key(&email)
                );
            }
            if sync.created {
                eprintln!(
                    "auth event=account_created user={}",
                    secrets.account_key(&self.admin_email),
                );
            }
            Some(sync.account_id)
        } else {
            None
        };
        let onboarding = federation.local_enabled()
            && self.admin_password.is_empty()
            && self.admin_email.is_empty()
            && !self.signup_enabled;
        let shared_password = (!self.admin_password.is_empty() && self.admin_email.is_empty())
            .then_some(self.admin_password);
        if shared_password.is_some()
            && (federation.providers().next().is_some() || federation.proxy_enabled())
        {
            return Err("L’authentification fédérée exige le mode comptes du contrôleur.".into());
        }
        if let Some(password) = &shared_password {
            sync_shared_password(&self.directory, &sessions, password)
                .map_err(|_| SHARED_PASSWORD_ERROR.to_owned())?;
        }
        let email_accounts = mailer
            .filter(|_| {
                federation.local_enabled()
                    && shared_password.is_none()
                    && !self.public_url.is_empty()
            })
            .map(|mailer| {
                EmailAccounts::new(
                    path.clone(),
                    &self.public_url,
                    Arc::clone(mailer),
                    secrets.session_key(),
                )
                .map(Arc::new)
            })
            .transpose()
            .map_err(|error| error.to_string())?;
        let (dummy_hash, session_seconds) = if shared_password.is_some() {
            (String::new(), SHARED_PASSWORD_SECONDS)
        } else {
            let dummy = token::<32>().map_err(|_| {
                "Impossible de préparer l’authentification du contrôleur.".to_owned()
            })?;
            let hash = hash_password(&dummy).map_err(|_| {
                "Impossible de préparer l’authentification du contrôleur.".to_owned()
            })?;
            (hash, self.session_hours * 3_600)
        };
        let setup_code = if onboarding {
            prepare_setup_code_file(&self.directory, &accounts)?
        } else {
            None
        };
        let mut local_addresses = vec![
            IpAddr::from(Ipv4Addr::LOCALHOST),
            IpAddr::from(Ipv6Addr::LOCALHOST),
        ];
        if let Ok(address) = self.host.parse() {
            local_addresses.push(address);
        }
        let relay = if self.relay_domain.is_empty() {
            None
        } else {
            let ports = control_ports(|name| {
                if name == "DISPLAY_RELAY_PORT" {
                    Some(self.relay_port.to_string().into())
                } else {
                    env::var_os(name)
                }
            })
            .map_err(|_| "La configuration des ports du relais est invalide.".to_owned())?;
            let service = RelayService::new(path.clone(), relay_key, ports.clone());
            Some(Arc::new(RelayFront::new(
                service,
                relay_key,
                self.relay_domain,
                ports,
                self.trusted_proxies.clone(),
                self.client_ip_header.clone(),
            )))
        };
        let schedules = ScheduleStore::new(path.clone(), controller_time_zone(&self.timezone));
        let remote_origin = if self.public_url.is_empty() {
            local_url.clone()
        } else {
            self.public_url.clone()
        };
        let remote = Arc::new(RemoteHub::new(
            RemoteStore::new(path.clone(), remote_origin.clone(), self.entitlements),
            remote_origin,
            relay.as_ref().map(|front| Arc::clone(&front.service)),
        ));
        let reader = self
            .reader
            .map(|settings| {
                settings.create(
                    path,
                    secrets.session_key(),
                    &local_url,
                    &local_addresses,
                    self.entitlements,
                    Arc::clone(&remote),
                )
            })
            .transpose()?;
        Ok(App {
            directory: self.directory,
            accounts,
            federation,
            sessions,
            secrets: Arc::new(secrets),
            displays: Arc::new(displays),
            schedules,
            schedule_changed: Default::default(),
            turns: Default::default(),
            discovery,
            reader,
            relay,
            remote,
            limiter: Default::default(),
            credential_checks: Arc::new(Semaphore::new(CREDENTIAL_CHECKS)),
            disclosures: Default::default(),
            setup_code: Mutex::new(setup_code),
            onboarding,
            signup_enabled: self.signup_enabled,
            email_accounts,
            session_seconds,
            shared_password,
            configured_account,
            dummy_hash,
            local_url,
            local_fingerprint,
            public_url: self.public_url,
            local_addresses,
            trusted_proxies: self.trusted_proxies,
            client_ip_header: self.client_ip_header,
            timezone: self.timezone,
            low_power: self.low_power,
            console: self.console.then(console::embedded).flatten(),
        })
    }
}

/// A controller with a shared password and its own data directory, which listens on no port.
#[cfg(test)]
pub(super) fn test_app(directory: &std::path::Path) -> App {
    let settings = Settings {
        directory: directory.to_owned(),
        host: "127.0.0.1".into(),
        port: 8780,
        metrics_port: 8782,
        public_url: String::new(),
        federation: FederationConfig::from_environment("").unwrap(),
        reader: None,
        relay_domain: String::new(),
        relay_port: 8784,
        entitlements: crate::entitlements::Settings::from_environment().unwrap(),
        admin_email: String::new(),
        admin_password: "fixture-shared-password".into(),
        signup_enabled: false,
        smtp: None,
        session_hours: 12,
        trusted_proxies: Vec::new(),
        client_ip_header: HeaderName::from_static("cf-connecting-ip"),
        timezone: "UTC".into(),
        low_power: false,
        console: false,
    };
    settings
        .into_app(
            "https://192.0.2.10:8780".into(),
            "FIXTURE-FINGERPRINT".into(),
            None,
        )
        .unwrap()
}

/// A name that was only displayed until now must not prevent a start.
fn controller_time_zone(name: &str) -> TimeZone {
    TimeZone::get(name.trim()).unwrap_or_else(|_| {
        eprintln!("DISPLAY_TIMEZONE is not a known time zone: schedules follow UTC.");
        TimeZone::UTC
    })
}

fn env_setting(name: &str, default: &str) -> Result<String, String> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{name} must be valid UTF-8")),
    }
}

fn controller_role(kiosk: bool) -> Result<(), String> {
    let role = env_setting("DISPLAY_ROLE", "client")?.to_ascii_lowercase();
    if !matches!(role.as_str(), "client" | "server" | "both") {
        return Err("DISPLAY_ROLE must be client, server, or both".to_owned());
    }
    let dashboard_output = env_setting("DISPLAY_DASHBOARD_OUTPUT", "")?;
    if role == "both" {
        let outputs = env_setting("DISPLAY_OUTPUTS", "")?;
        if dashboard_output.trim().is_empty()
            || !outputs.split(',').any(|value| !value.trim().is_empty())
        {
            return Err(
                "DISPLAY_ROLE=both requires DISPLAY_DASHBOARD_OUTPUT and DISPLAY_OUTPUTS"
                    .to_owned(),
            );
        }
    } else if !dashboard_output.trim().is_empty() {
        return Err("DISPLAY_DASHBOARD_OUTPUT is only available with DISPLAY_ROLE=both".to_owned());
    }
    if !(role == "server" || kiosk && role == "both") {
        return Err(format!("DISPLAY_ROLE={role} requires the Rust kiosk agent"));
    }
    Ok(())
}

fn port(name: &str, default: &str) -> Result<u16, String> {
    env_setting(name, default)?
        .trim()
        .parse()
        .map_err(|_| format!("{name} must be an integer port between 0 and 65535"))
}

fn relay_port() -> Result<u16, String> {
    let value = env_setting("DISPLAY_RELAY_PORT", "")?;
    let value = value.trim();
    if value.is_empty() {
        return Ok(8784);
    }
    crate::entitlements::nonnegative_integer(value)
        .filter(|port| *port > 0)
        .ok_or_else(|| "DISPLAY_RELAY_PORT doit être un entier ASCII entre 1 et 65535.".to_owned())
}

fn session_hours(value: &str) -> Result<i64, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(12);
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SESSION_HOURS_ERROR.to_owned());
    }
    let hours = value
        .parse::<i64>()
        .map_err(|_| SESSION_HOURS_ERROR.to_owned())?;
    if !(1..=168).contains(&hours) {
        return Err(SESSION_HOURS_ERROR.to_owned());
    }
    Ok(hours)
}

fn public_origin(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    let (scheme, address) = value
        .split_once("://")
        .ok_or_else(|| PUBLIC_URL_ERROR.to_owned())?;
    let authority = address.strip_suffix('/').unwrap_or(address);
    if !scheme.eq_ignore_ascii_case("https")
        || authority.chars().any(|character| {
            matches!(character, '/' | '\\' | '@' | '?' | '#')
                || character.is_whitespace()
                || character.is_control()
        })
        || url::Url::parse(value).is_err()
    {
        return Err(PUBLIC_URL_ERROR.to_owned());
    }
    Ok(format!("https://{authority}"))
}

fn trusted_proxies(value: &str) -> Result<Vec<IpNet>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .parse::<IpNet>()
                .ok()
                .or_else(|| value.parse::<IpAddr>().ok().map(IpNet::from))
                .or_else(|| dotted_network(value))
                .map(|network| network.trunc())
                .ok_or_else(|| TRUSTED_PROXIES_ERROR.to_owned())
        })
        .collect()
}

fn dotted_network(value: &str) -> Option<IpNet> {
    let (address, mask) = value.split_once('/')?;
    let address = address.parse::<Ipv4Addr>().ok()?;
    let mask = mask.parse::<Ipv4Addr>().ok()?;
    IpNet::with_netmask(address.into(), mask.into())
        .or_else(|_| IpNet::with_netmask(address.into(), Ipv4Addr::from(!u32::from(mask)).into()))
        .ok()
}

fn admin_password() -> Result<String, String> {
    let encoded = env_setting("DISPLAY_ADMIN_PASSWORD_B64", "")?;
    if encoded.is_empty() {
        return env_setting("DISPLAY_ADMIN_PASSWORD", "");
    }
    const ERROR: &str = "DISPLAY_ADMIN_PASSWORD_B64 must contain a Base64-encoded UTF-8 password";
    if !encoded.is_ascii() {
        return Err(ERROR.to_owned());
    }
    let encoded: Vec<_> = encoded
        .bytes()
        .filter(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        .collect();
    let bytes = STANDARD.decode(encoded).map_err(|_| ERROR.to_owned())?;
    String::from_utf8(bytes).map_err(|_| ERROR.to_owned())
}

fn validate_host(host: &str) -> Result<(), String> {
    if host.parse::<IpAddr>().is_ok()
        || (!host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')))
    {
        Ok(())
    } else {
        Err("DISPLAY_PUBLIC_HOST must be an IP address or a hostname".to_owned())
    }
}

fn controller_url(host: &str, port: u16) -> String {
    if host.parse::<Ipv6Addr>().is_ok() {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    }
}

pub(crate) fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    let listener = TcpListener::bind(address)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub(crate) async fn wait_for_shutdown() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = interrupt.recv() => Ok(()),
        _ = terminate.recv() => Ok(()),
    }
}

async fn controller_shutdown(shutdown: Option<watch::Receiver<bool>>) -> io::Result<()> {
    if let Some(shutdown) = shutdown {
        wait_for_kiosk_shutdown(shutdown).await;
        Ok(())
    } else {
        wait_for_shutdown().await
    }
}

pub(crate) async fn wait_for_kiosk_shutdown(mut shutdown: watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            break;
        }
    }
}

fn migration_error(error: schema::SchemaError) -> String {
    match error {
        schema::SchemaError::Backup(_) => "cannot write the copy taken before migrating".to_owned(),
        schema::SchemaError::CreateDatabase(_) | schema::SchemaError::Sqlite(_) => {
            "La base du contrôleur est absente, inaccessible ou incompatible avec cette version."
                .to_owned()
        }
        error => error.to_string(),
    }
}

pub(crate) fn local_identity(
    directory: &Path,
    name: &str,
    host: &str,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    // Serialize generation and reading of the pair without adding a persistent lock file.
    let lock = File::open(directory)?;
    lock.lock()?;
    let certificate = directory.join(format!("{name}.pem"));
    let key = directory.join(format!("{name}.key"));
    let has_certificate = certificate.try_exists()?;
    let has_key = key.try_exists()?;
    if !has_certificate || !has_key {
        let staged = tempfile::tempdir_in(directory)?;
        fs::set_permissions(staged.path(), Permissions::from_mode(0o700))?;
        let staged_certificate = staged.path().join(format!("{name}.pem"));
        let staged_key = staged.path().join(format!("{name}.key"));
        let san = if host.parse::<IpAddr>().is_ok() {
            format!("subjectAltName=IP:{host}")
        } else {
            format!("subjectAltName=DNS:{host}")
        };
        let status = Command::new("openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3650", "-keyout",
            ])
            .arg(&staged_key)
            .arg("-out")
            .arg(&staged_certificate)
            .arg("-subj")
            .arg(format!("/CN={host}"))
            .arg("-addext")
            .arg(san)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other(
                "OpenSSL could not generate the controller certificate",
            ));
        }
        fs::set_permissions(&staged_key, Permissions::from_mode(0o600))?;
        fs::set_permissions(&staged_certificate, Permissions::from_mode(0o644))?;
        // Replace an existing half first so an interrupted installation is retryable.
        if has_certificate {
            fs::rename(staged_certificate, &certificate)?;
            fs::rename(staged_key, &key)?;
        } else {
            fs::rename(staged_key, &key)?;
            fs::rename(staged_certificate, &certificate)?;
        }
    }
    Ok((fs::read(certificate)?, fs::read(key)?))
}

pub(crate) fn certificate_fingerprint(mut certificate: &[u8]) -> Result<String, String> {
    let leaf = rustls_pemfile::certs(&mut certificate)
        .next()
        .transpose()
        .map_err(|_| TLS_ERROR.to_owned())?
        .ok_or_else(|| TLS_ERROR.to_owned())?;
    Ok(HEXLOWER.encode(&Sha256::digest(leaf.as_ref())))
}

pub(super) fn clear_setup_code_file(directory: &Path) -> io::Result<()> {
    match fs::remove_file(directory.join(SETUP_CODE_NAME)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn prepare_setup_code_file(
    directory: &Path,
    accounts: &Accounts,
) -> Result<Option<String>, String> {
    clear_setup_code_file(directory).map_err(|_| SETUP_CODE_ERROR.to_owned())?;
    if accounts.user_count().map_err(|error| error.to_string())? != 0 {
        return Ok(None);
    }
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|_| SETUP_CODE_ERROR.to_owned())?;
    let code = random
        .as_chunks::<2>()
        .0
        .iter()
        .map(|group| HEXLOWER.encode(group))
        .collect::<Vec<_>>()
        .join("-");
    let file = private_file(directory, format!("{code}\n").as_bytes())
        .map_err(|_| SETUP_CODE_ERROR.to_owned())?;
    file.persist(directory.join(SETUP_CODE_NAME))
        .map_err(|_| SETUP_CODE_ERROR.to_owned())?;
    eprintln!("auth event=setup_pending");
    Ok(Some(code))
}

/// A session lasts as long as the shared password that opened it.
fn sync_shared_password(
    directory: &Path,
    sessions: &SessionStore,
    password: &str,
) -> Result<(), Box<dyn Error>> {
    let path = directory.join(SHARED_PASSWORD_NAME);
    let previous = match fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        result => result?,
    };
    if verify_password(&String::from_utf8_lossy(&previous), password) {
        return Ok(());
    }
    sessions.end_account_sessions(SHARED_PASSWORD_ACCOUNT)?;
    private_file(directory, hash_password(password)?.as_bytes())?.persist(path)?;
    Ok(())
}

fn ensure_relay_secret(directory: &Path) -> Result<[u8; 32], String> {
    const ERROR: &str = "Clé relais invalide.";
    let path = directory.join("relay.secret");
    let secret = match fs::read(&path) {
        Ok(secret) => secret,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret).map_err(|_| ERROR.to_owned())?;
            let file = private_file(directory, &secret).map_err(|_| ERROR.to_owned())?;
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(secret),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    fs::read(&path).map_err(|_| ERROR.to_owned())?
                }
                Err(_) => return Err(ERROR.to_owned()),
            }
        }
        Err(_) => return Err(ERROR.to_owned()),
    };
    secret.try_into().map_err(|_| ERROR.to_owned())
}

fn private_file(directory: &Path, contents: &[u8]) -> io::Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(directory)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(0o600))?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use rusqlite::OpenFlags;

    use super::*;
    use crate::storage::connect;

    #[test]
    fn a_new_shared_password_starts_without_the_previous_sessions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, 1_000).unwrap();
        connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap()
            .execute_batch("INSERT INTO auth_sessions VALUES ('fixture','other',1000,9000);")
            .unwrap();
        let sessions = SessionStore::new(path.clone());
        let start = |password| sync_shared_password(directory.path(), &sessions, password).unwrap();
        let open = || {
            sessions
                .create_session(SHARED_PASSWORD_ACCOUNT, 8_000, 1_000)
                .unwrap()
        };
        let account = |sid: &str| sessions.session_account_in_background(sid, 1_001).unwrap();

        let migrated = open();
        start("first-shared-password");
        assert_eq!(account(&migrated), None);
        let session = open();
        start("first-shared-password");
        assert_eq!(account(&session).as_deref(), Some(SHARED_PASSWORD_ACCOUNT));

        start("second-shared-password");
        assert_eq!(account(&session), None);
        let session = open();
        start("second-shared-password");
        assert_eq!(account(&session).as_deref(), Some(SHARED_PASSWORD_ACCOUNT));

        let others: i64 = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM auth_sessions WHERE account = 'other'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(others, 1);
        let file = fs::metadata(directory.path().join(SHARED_PASSWORD_NAME)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn federated_auth_opens_the_configured_public_https_origin() {
        let public = "https://dashboard.test";
        assert_eq!(external_dashboard_url(public, false), None);
        assert_eq!(
            external_dashboard_url(public, true).as_deref(),
            Some(public)
        );
        assert_eq!(external_dashboard_url("", true), None);
        assert_eq!(external_dashboard_url("http://dashboard.test", true), None);
    }
}
