// SPDX-License-Identifier: AGPL-3.0-only

//! Outbound control of displays for the portable agent backend.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, sleep};
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use crate::reader::protocol as v2;
use crate::relay::protocol as relay;
use crate::remote::connector::{
    ConnectError, HANDSHAKE_TIMEOUT, RemoteConnector, RemoteSocket, websocket_url,
};
use crate::remote::protocol as v1;
use crate::updates::{ScopedUpdatePreference, UPDATE_PREFERENCE_CAPABILITY};

mod socket;

use self::socket::{CloseReason, Mode, Outbound, Outcome, Session, Step, stopped, stopping};

const FALLBACK: Duration = Duration::from_secs(3600);
const NO_OUTPUT_WAIT: Duration = Duration::from_secs(30);
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const DISPLAY_CAPABILITIES: &[&str] = &[
    "content.navigate",
    "content.reload",
    "display.power.on",
    "display.power.off",
    UPDATE_PREFERENCE_CAPABILITY,
];

pub struct AgentLinkConfig {
    pub origin: String,
    pub agent_id: String,
    pub hostname: String,
    pub application_version: String,
    pub build_id: String,
    pub enrolment_token: String,
}

pub struct AgentOutput {
    pub output: String,
    pub revision: i64,
}

#[derive(Default)]
pub struct AgentSnapshot {
    /// Connected remote or unpaired outputs in the backend's stable order.
    pub outputs: Vec<AgentOutput>,
    /// All enrolled remote tokens, including those for disconnected outputs.
    pub screen_tokens: BTreeMap<String, String>,
}

impl AgentSnapshot {
    fn needs_enrolment(&self) -> bool {
        self.outputs
            .iter()
            .any(|output| !self.screen_tokens.contains_key(&output.output))
    }
}

pub struct BoundOutput {
    pub output: String,
    pub surface_id: String,
    pub generation: i64,
    pub capabilities: BTreeSet<String>,
}

pub struct RemoteStateUpdate {
    pub revision: i64,
    pub url: String,
    pub power: Option<String>,
}

impl RemoteStateUpdate {
    /// Check the change against the live display while holding its backend lock.
    pub fn authorized_power<'a>(
        &'a self,
        binding: &BoundOutput,
        current_revision: i64,
        current_url: &str,
        current_power: &'a str,
    ) -> Result<&'a str, &'static str> {
        let power = self.power.as_deref().unwrap_or(current_power);
        let power_capability = match power {
            "on" => "display.power.on",
            "off" => "display.power.off",
            _ => return Err("invalid_power"),
        };
        let url_changed = self.url != current_url;
        let power_changed = power != current_power;
        if (url_changed && !binding.capabilities.contains("content.navigate"))
            || (power_changed && !binding.capabilities.contains(power_capability))
        {
            return Err("capability_missing");
        }
        if self.revision == current_revision && (url_changed || power_changed) {
            return Err("stale_revision");
        }
        Ok(power)
    }
}

pub enum RemoteStateResult {
    Missing,
    Applied,
    Failed(&'static str),
}

pub struct LegacyRefreshResult {
    pub revision: i64,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RemoteCommandAction {
    ReloadContent,
    ReloadPlayer,
}

pub struct RemoteCommand {
    pub identity: v2::CommandIdentity,
    pub action: RemoteCommandAction,
    pub target_revision: i64,
    pub expires_at: f64,
}

pub enum RemoteCommandResult {
    Applied,
    Failed(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("remote agent backend operation failed")]
pub struct BackendError;

/// State and effects belong to the agent backend. A fake backend can operate without a display.
pub trait AgentBackend: Send + Sync + 'static {
    fn snapshot(&self) -> AgentSnapshot;
    fn link_seen(&self, seen_at: std::time::Instant);

    /// Refresh the health of an enrolled remote output using the last link timestamp.
    fn health_check(&self, output: &str) -> Result<(), BackendError>;
    fn set_admin_origin(&self, origin: Option<&str>) -> Result<(), BackendError>;

    /// Record the code and show pairing if the output still exists and is unpaired. In v2,
    /// use the difference between the timestamps as a monotonic lifetime.
    fn show_pairing_code(
        &self,
        output: &str,
        code: &str,
        expires_at: f64,
        server_time: Option<f64>,
    ) -> Result<(), BackendError>;

    /// Enrol an existing connected and unpaired output, then navigate to the success page.
    fn enrol(
        &self,
        output: &str,
        screen_token: &str,
        success_url: &str,
    ) -> Result<(), BackendError>;
    fn revoke(&self, output: &str) -> Result<(), BackendError>;

    fn apply_legacy_state(
        &self,
        output: &str,
        revision: i64,
        url: &str,
        power: &str,
    ) -> Result<Option<&'static str>, BackendError>;
    fn refresh_legacy(&self, output: &str) -> Result<LegacyRefreshResult, BackendError>;

    /// Check capabilities and current state with authorized_power, update health and apply
    /// the change under the same backend lock. Missing or local outputs produce no ACK.
    fn apply_state(
        &self,
        binding: &BoundOutput,
        update: &RemoteStateUpdate,
    ) -> Result<RemoteStateResult, BackendError>;

    /// Save a batch of preferences for authenticated, negotiated surfaces.
    fn apply_update_preferences(
        &self,
        updates: &[(&BoundOutput, ScopedUpdatePreference)],
        authenticated_welcome: bool,
    ) -> Result<(), BackendError>;

    fn refresh_update_channel(&self) -> Result<(), BackendError>;
    fn invalidate_update_channel(&self) -> Result<(), BackendError>;

    /// Drop socket-local grants while preserving the durable command journal.
    fn clear_pending_commands(&self);

    /// Check the current output, expiry and command identity. Return true only after a new
    /// receipt is recorded durably in the journal keyed by surface UUID and command UUID.
    fn record_command(
        &self,
        binding: &BoundOutput,
        command: &RemoteCommand,
        server_now: f64,
    ) -> Result<bool, BackendError>;

    /// Consume the matching pending grant and persist executing before any display effect.
    /// A replay, expired grant or grant that never received a durable receipt has no effect.
    fn execute_grant(
        &self,
        binding: &BoundOutput,
        identity: &v2::CommandIdentity,
        server_now: f64,
    ) -> Result<Option<RemoteCommandResult>, BackendError>;
}

pub trait AgentRelayProvider: Send + Sync + 'static {
    fn attach(&self, emitter: RelayEmitter) -> Result<Box<dyn AgentRelaySession>, BackendError>;
    fn shutdown(&self) {}
}

pub trait AgentRelaySession: Send {
    fn announce(&mut self) -> Result<(), BackendError>;
    fn handle(&mut self, message: relay::RelayMessage) -> Result<(), BackendError>;
    fn refuse(&mut self, rid: &str) -> Result<(), BackendError>;
    fn cancel_all(&mut self);
}

#[derive(Clone)]
pub struct RelayEmitter {
    outbound: Outbound,
    stop: watch::Receiver<bool>,
    open: Arc<Mutex<bool>>,
}

impl RelayEmitter {
    pub fn send(&self, frame: Value) -> bool {
        if stopping(&self.stop)
            || !frame
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| relay::RELAY_AGENT_MESSAGES.contains(&kind))
            || relay::validate_frame(&frame).is_err()
        {
            return false;
        }
        let Ok(raw) = serde_json::to_string(&frame) else {
            return false;
        };
        if raw.len() > v2::MAX_FRAME_BYTES {
            return false;
        }
        let Ok(open) = self.open.lock() else {
            return false;
        };
        *open && self.outbound.send(raw).is_ok()
    }

    pub fn flow_violation(&self) {
        if let Ok(mut open) = self.open.lock()
            && *open
        {
            *open = false;
            self.outbound.close(CloseReason::RelayViolation);
        }
    }

    fn close(&self) {
        if let Ok(mut open) = self.open.lock() {
            *open = false;
        }
    }
}

struct RelayAttachment {
    emitter: RelayEmitter,
    session: Box<dyn AgentRelaySession>,
    incoming: &'static [&'static str],
}

impl Drop for RelayAttachment {
    fn drop(&mut self) {
        self.emitter.close();
        self.session.cancel_all();
    }
}

#[derive(Debug, thiserror::Error)]
enum LinkError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("invalid remote protocol message")]
    Protocol,
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error("remote socket writer closed")]
    Writer,
}

impl From<v1::ProtocolError> for LinkError {
    fn from(_: v1::ProtocolError) -> Self {
        Self::Protocol
    }
}

impl From<v2::ProtocolError> for LinkError {
    fn from(_: v2::ProtocolError) -> Self {
        Self::Protocol
    }
}

pub struct AgentLink {
    config: AgentLinkConfig,
    connector: RemoteConnector,
    backend: Arc<dyn AgentBackend>,
    provider: Option<Arc<dyn AgentRelayProvider>>,
    v1_url: String,
    v2_url: String,
    instance: Uuid,
    fallback_until: Option<Instant>,
    legacy_token_refused: bool,
    token_refused: bool,
}

impl AgentLink {
    pub fn new(
        mut config: AgentLinkConfig,
        connector: RemoteConnector,
        backend: Arc<dyn AgentBackend>,
    ) -> Result<Self, ConnectError> {
        let v1_url = websocket_url(&config.origin, v1::WS_PATH)?;
        let v2_url = websocket_url(&config.origin, v2::WS_PATH)?;
        let authority = v1_url
            .strip_prefix("wss://")
            .and_then(|target| target.strip_suffix(v1::WS_PATH))
            .ok_or(ConnectError::InvalidUrl)?;
        config.origin = format!("https://{authority}");
        Ok(Self {
            config,
            connector,
            backend,
            provider: None,
            v1_url,
            v2_url,
            instance: Uuid::new_v4(),
            fallback_until: None,
            legacy_token_refused: false,
            token_refused: false,
        })
    }

    pub fn with_relay_provider(mut self, provider: Arc<dyn AgentRelayProvider>) -> Self {
        self.provider = Some(provider);
        self
    }

    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let mut delay = MIN_BACKOFF;
        while !stopping(&stop) {
            if self.backend.snapshot().outputs.is_empty() {
                sleep_or_stop(NO_OUTPUT_WAIT, &mut stop).await;
                continue;
            }

            let result = if self
                .fallback_until
                .is_some_and(|until| Instant::now() < until)
            {
                self.run_legacy(&mut stop).await
            } else {
                self.run_current(&mut stop).await
            };
            let useful = match result {
                Ok(useful) => useful,
                Err(error) => {
                    eprintln!("remote agent link lost: {error}");
                    false
                }
            };
            delay = if useful {
                MIN_BACKOFF
            } else {
                delay.saturating_mul(2).min(MAX_BACKOFF)
            };
            sleep_or_stop(jitter(delay), &mut stop).await;
        }
        if let Some(provider) = self.provider {
            provider.shutdown();
        }
    }

    async fn run_legacy(&mut self, stop: &mut watch::Receiver<bool>) -> Result<bool, LinkError> {
        self.backend.set_admin_origin(None)?;
        let heartbeat = v1::encode("heartbeat", v1::Fields::new())?;
        let Some(socket) =
            connect(&self.connector, &self.v1_url, v1::MAX_FRAME_BYTES, stop).await?
        else {
            return Ok(false);
        };
        let hello = legacy_hello(
            &self.config,
            &self.backend.snapshot(),
            self.legacy_token_refused,
        )?;
        let mut socket = Session::new(socket);
        let result = socket
            .run(
                Mode::Legacy,
                hello,
                &heartbeat,
                stop,
                |raw, seen, outbox| {
                    self.backend.link_seen(seen.into_std());
                    let Some(message) = v1::decode_controller(raw)? else {
                        return Ok(Step::Continue);
                    };
                    handle_legacy(
                        self.backend.as_ref(),
                        &self.config.origin,
                        &mut self.legacy_token_refused,
                        outbox,
                        message,
                    )
                },
            )
            .await;
        socket.finish(CloseReason::Normal, None).await;
        result.map(|outcome| outcome.useful)
    }

    async fn run_current(&mut self, stop: &mut watch::Receiver<bool>) -> Result<bool, LinkError> {
        let backend = self.backend.as_ref();
        let pending = PendingCommands::new(backend);
        let heartbeat = v2::encode("heartbeat", v2::Fields::new())?;
        let release = v2::encode("release", v2::Fields::new())?;
        let socket = connect(&self.connector, &self.v2_url, v2::MAX_FRAME_BYTES, stop).await;
        let socket = match socket {
            Ok(Some(socket)) => socket,
            Ok(None) => return Ok(false),
            Err(error) if permits_fallback(error) => {
                self.fallback_until = Some(Instant::now() + FALLBACK);
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        };
        let snapshot = backend.snapshot();
        let hello = current_hello(
            &self.config,
            &snapshot,
            self.instance,
            self.token_refused,
            self.provider.is_some(),
        )?;
        let mut socket = Session::new(socket);
        let advertised = snapshot
            .outputs
            .into_iter()
            .map(|entry| entry.output)
            .collect();
        let mut handler = CurrentSession {
            backend,
            origin: &self.config.origin,
            provider: self.provider.as_deref(),
            stop: stop.clone(),
            token_refused: &mut self.token_refused,
            relay: None,
            advertised,
            bindings: BTreeMap::new(),
            synced: BTreeSet::new(),
            server_anchor: None,
        };
        let result = socket
            .run(
                Mode::Current,
                hello,
                &heartbeat,
                stop,
                |raw, seen, outbox| handler.handle(raw, seen, outbox),
            )
            .await;
        drop(handler);
        drop(pending);
        let invalidated = backend.invalidate_update_channel();
        let reason = if matches!(result, Err(LinkError::Protocol)) {
            CloseReason::Protocol
        } else {
            CloseReason::Normal
        };
        socket
            .finish(
                reason,
                (stopping(stop) && result.is_ok()).then_some(release),
            )
            .await;
        invalidated?;
        let Outcome {
            useful,
            downgrade_at,
        } = result?;
        if let Some(refused_at) = downgrade_at {
            self.fallback_until = Some(refused_at + FALLBACK);
        }
        Ok(useful)
    }
}

struct PendingCommands<'a>(&'a dyn AgentBackend);

impl<'a> PendingCommands<'a> {
    fn new(backend: &'a dyn AgentBackend) -> Self {
        backend.clear_pending_commands();
        Self(backend)
    }
}

impl Drop for PendingCommands<'_> {
    fn drop(&mut self) {
        self.0.clear_pending_commands();
    }
}

async fn connect(
    connector: &RemoteConnector,
    url: &str,
    limit: usize,
    stop: &mut watch::Receiver<bool>,
) -> Result<Option<RemoteSocket>, ConnectError> {
    tokio::select! {
        biased;
        () = stopped(stop) => Ok(None),
        result = connector.connect(url, limit, HANDSHAKE_TIMEOUT) => result.map(Some),
    }
}

fn permits_fallback(error: ConnectError) -> bool {
    error.status() == Some(404)
}

async fn sleep_or_stop(delay: Duration, stop: &mut watch::Receiver<bool>) {
    tokio::select! {
        () = stopped(stop) => {},
        () = sleep(delay) => {},
    }
}

fn jitter(delay: Duration) -> Duration {
    let mut random = [0; 2];
    if getrandom::fill(&mut random).is_err() {
        return delay;
    }
    let fraction = f64::from(u16::from_ne_bytes(random)) / f64::from(u16::MAX);
    delay.mul_f64(0.5 + fraction / 2.0)
}

fn fields(value: Value) -> Result<v2::Fields, LinkError> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(LinkError::Protocol),
    }
}

fn legacy_hello(
    config: &AgentLinkConfig,
    snapshot: &AgentSnapshot,
    refused: bool,
) -> Result<String, LinkError> {
    let mut fields = fields(json!({
        "v": v1::PROTOCOL_VERSION,
        "agent_id": config.agent_id,
        "hostname": config.hostname.chars().take(100).collect::<String>(),
        "outputs": snapshot.outputs.iter().map(|output| &output.output).collect::<Vec<_>>(),
        "screen_tokens": snapshot.screen_tokens,
    }))?;
    if snapshot.needs_enrolment() && !refused && !config.enrolment_token.is_empty() {
        fields.insert(
            "enrolment_token".into(),
            config.enrolment_token.as_str().into(),
        );
    }
    Ok(v1::encode("hello", fields)?)
}

fn current_hello(
    config: &AgentLinkConfig,
    snapshot: &AgentSnapshot,
    instance: Uuid,
    refused: bool,
    has_provider: bool,
) -> Result<String, LinkError> {
    let surfaces = snapshot
        .outputs
        .iter()
        .map(|output| {
            let mut surface = json!({
                "output": output.output,
                "capabilities": DISPLAY_CAPABILITIES,
                "applied_revision": output.revision,
            });
            if let Some(token) = snapshot.screen_tokens.get(&output.output) {
                surface["screen_token"] = json!(token);
            }
            surface
        })
        .collect::<Vec<_>>();
    let hostname: String = config
        .hostname
        .char_indices()
        .take_while(|(offset, character)| offset + character.len_utf8() <= v2::MAX_VERSION_BYTES)
        .map(|(_, character)| character)
        .filter(|&character| printable(character))
        .collect();
    let mut fields = fields(json!({
        "protocol_minor": v2::PROTOCOL_MINOR,
        "client_kind": "docker",
        "application_version": config.application_version,
        "build_id": config.build_id,
        "instance": instance.to_string(),
        "agent_id": config.agent_id,
        "hostname": hostname,
        "surfaces": surfaces,
    }))?;
    if has_provider {
        fields.insert("capabilities".into(), json!([relay::PROVIDE_CAPABILITY]));
    }
    if snapshot.needs_enrolment() && !refused && !config.enrolment_token.is_empty() {
        fields.insert(
            "enrolment_token".into(),
            config.enrolment_token.as_str().into(),
        );
    }
    Ok(v2::encode("hello", fields)?)
}

fn printable(character: char) -> bool {
    character == ' '
        || !matches!(
            get_general_category(character),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

fn handle_legacy(
    backend: &dyn AgentBackend,
    origin: &str,
    token_refused: &mut bool,
    outbox: &Outbound,
    message: v1::ControllerMessage,
) -> Result<Step, LinkError> {
    use v1::ControllerMessage::*;
    match message {
        Welcome => {
            check_health(backend)?;
            return Ok(Step::Welcome);
        }
        HeartbeatAck => return Ok(Step::HeartbeatAck),
        Code {
            output,
            code,
            expires_at,
        } => {
            backend.show_pairing_code(&output, &code, expires_at, None)?;
        }
        Enrolled(screens) => {
            for screen in screens {
                enrol(
                    backend,
                    origin,
                    &screen.output,
                    &screen.screen_token,
                    &screen.success_url,
                )?;
            }
        }
        State {
            output,
            revision,
            url,
            power,
        } => {
            let error = backend.apply_legacy_state(&output, revision, &url, &power)?;
            send_legacy_ack(outbox, &output, revision, None, error)?;
            backend.health_check(&output)?;
        }
        Command { output, command_id } => {
            let result = backend.refresh_legacy(&output)?;
            send_legacy_ack(
                outbox,
                &output,
                result.revision,
                Some(&command_id),
                result.error,
            )?;
        }
        Revoked { output } => {
            if let Some(output) = output {
                backend.revoke(&output)?;
            }
            return Ok(Step::Restart);
        }
        Error { code } => {
            if code.as_deref() == Some("enrolment_token_invalid") {
                *token_refused = true;
            }
            eprintln!("controller refused a remote agent request");
        }
    }
    Ok(Step::Continue)
}

fn send_legacy_ack(
    outbox: &Outbound,
    output: &str,
    revision: i64,
    command_id: Option<&str>,
    error: Option<&str>,
) -> Result<(), LinkError> {
    let status = if error.is_some() { "failed" } else { "applied" };
    outbox.send(v1::encode(
        "ack",
        fields(json!({
            "output": output,
            "revision": revision,
            "command_id": command_id,
            "status": status,
            "error": error.unwrap_or_default(),
        }))?,
    )?)
}

fn check_health(backend: &dyn AgentBackend) -> Result<(), LinkError> {
    for output in backend.snapshot().screen_tokens.keys() {
        backend.health_check(output)?;
    }
    Ok(())
}

fn enrol(
    backend: &dyn AgentBackend,
    origin: &str,
    output: &str,
    token: &str,
    advertised_success_url: &str,
) -> Result<(), LinkError> {
    if advertised_success_url.chars().count() <= 2048
        && let Some(url) = success_url(origin, advertised_success_url)
    {
        backend.enrol(output, token, &url)?;
    }
    Ok(())
}

fn success_url(origin: &str, advertised: &str) -> Option<String> {
    let (scheme, rest) = advertised.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let path = if let Some(authority_and_path) = rest.strip_prefix("//") {
        let delimiter = authority_and_path.find(['/', '?', '#'])?;
        &authority_and_path[delimiter..]
    } else {
        rest
    };
    let ticket = path.strip_prefix("/pairing/success/")?;
    if ticket.is_empty()
        || !ticket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(format!("{origin}{path}"))
}

fn admin_origin(value: &str) -> Result<&str, LinkError> {
    let (_, authority) = value.split_once("://").ok_or(LinkError::Protocol)?;
    if !value.bytes().all(|byte| (33..=126).contains(&byte)) || authority.contains(['/', '?', '#'])
    {
        return Err(LinkError::Protocol);
    }
    websocket_url(value, v2::WS_PATH).map_err(|_| LinkError::Protocol)?;
    let parsed = url::Url::parse(value).map_err(|_| LinkError::Protocol)?;
    if parsed.port() == Some(0) {
        return Err(LinkError::Protocol);
    }
    Ok(value)
}

fn text<'a>(message: &'a Value, name: &str) -> Result<&'a str, LinkError> {
    message
        .get(name)
        .and_then(Value::as_str)
        .ok_or(LinkError::Protocol)
}

fn integer(message: &Value, name: &str) -> Result<i64, LinkError> {
    message
        .get(name)
        .and_then(Value::as_i64)
        .ok_or(LinkError::Protocol)
}

fn records<'a>(message: &'a Value, name: &str) -> Result<&'a [Value], LinkError> {
    message
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(LinkError::Protocol)
}

fn timestamp(message: &Value, name: &str) -> Option<f64> {
    message
        .get(name)
        .and_then(Value::as_f64)
        .filter(|timestamp| (0.0..=v2::MAX_SAFE_INTEGER as f64).contains(timestamp))
}

fn message_preference(message: &Value) -> Result<Option<ScopedUpdatePreference>, LinkError> {
    let fields = message.as_object().ok_or(LinkError::Protocol)?;
    Ok(v2::update_preference(fields)?)
}

fn state_binding<'a>(
    bindings: &'a BTreeMap<String, BoundOutput>,
    message: &Value,
) -> Result<Option<&'a BoundOutput>, LinkError> {
    let output = text(message, "output")?;
    let generation = integer(message, "generation")?;
    let Some(binding) = bindings
        .get(output)
        .filter(|binding| binding.generation == generation)
    else {
        return Ok(None);
    };
    if binding.capabilities.contains(UPDATE_PREFERENCE_CAPABILITY)
        && message.get("update_preference").is_some()
        && text(message, "surface_id")? != binding.surface_id
    {
        return Ok(None);
    }
    Ok(Some(binding))
}

struct CurrentSession<'a> {
    backend: &'a dyn AgentBackend,
    origin: &'a str,
    provider: Option<&'a dyn AgentRelayProvider>,
    stop: watch::Receiver<bool>,
    token_refused: &'a mut bool,
    relay: Option<RelayAttachment>,
    advertised: BTreeSet<String>,
    bindings: BTreeMap<String, BoundOutput>,
    synced: BTreeSet<String>,
    server_anchor: Option<(f64, Instant)>,
}

impl CurrentSession<'_> {
    fn handle(&mut self, raw: &str, seen: Instant, outbox: &Outbound) -> Result<Step, LinkError> {
        let message = match v2::decode(raw, v2::CONTROLLER_MESSAGES) {
            Ok(message) => message,
            Err(error) if self.relay.is_some() => return self.handle_relay(raw, seen, error),
            Err(error) => return Err(error.into()),
        };
        self.backend.link_seen(seen.into_std());
        match text(&message, "type")? {
            "welcome" => {
                self.welcome(&message, seen, outbox)?;
                return Ok(Step::Welcome);
            }
            "heartbeat_ack" => {
                self.update_anchor(&message, seen)?;
                if self
                    .bindings
                    .values()
                    .any(|binding| binding.capabilities.contains(UPDATE_PREFERENCE_CAPABILITY))
                {
                    self.backend.refresh_update_channel()?;
                }
                check_health(self.backend)?;
                return Ok(Step::HeartbeatAck);
            }
            "code" => self.code(&message)?,
            "enrolled" => {
                for screen in records(&message, "screens")? {
                    enrol(
                        self.backend,
                        self.origin,
                        text(screen, "output")?,
                        text(screen, "screen_token")?,
                        text(screen, "success_url")?,
                    )?;
                }
            }
            "revoked" => {
                self.relay = None;
                self.backend.revoke(text(&message, "output")?)?;
                return Ok(Step::Restart);
            }
            "snapshot" => {
                let states = records(&message, "surfaces")?;
                self.apply_update_preferences(states)?;
                for state in states {
                    self.apply_state(outbox, state)?;
                }
            }
            "state" => {
                self.apply_update_preferences(std::slice::from_ref(&message))?;
                self.apply_state(outbox, &message)?;
            }
            "command" => self.record_command(outbox, &message)?,
            "execute_grant" => self.execute_grant(outbox, &message)?,
            "error" => {
                match text(&message, "code")? {
                    "unsupported_version" => return Ok(Step::Downgrade),
                    "enrolment_token_invalid" => *self.token_refused = true,
                    _ => {}
                }
                eprintln!("controller refused a remote agent v2 request");
            }
            _ => return Err(LinkError::Protocol),
        }
        Ok(Step::Continue)
    }

    fn welcome(
        &mut self,
        message: &Value,
        seen: Instant,
        outbox: &Outbound,
    ) -> Result<(), LinkError> {
        self.backend
            .set_admin_origin(Some(admin_origin(text(message, "admin_origin")?)?))?;
        let tokens = self.backend.snapshot().screen_tokens;
        let mut bindings = BTreeMap::new();
        let mut preferences = Vec::new();
        for surface in records(message, "surfaces")? {
            let output = text(surface, "output")?;
            if !tokens.contains_key(output) || !self.advertised.contains(output) {
                return Err(LinkError::Protocol);
            }
            let mut capabilities = BTreeSet::new();
            for value in records(surface, "capabilities")? {
                let name = value.as_str().ok_or(LinkError::Protocol)?;
                if !DISPLAY_CAPABILITIES.contains(&name) {
                    return Err(LinkError::Protocol);
                }
                capabilities.insert(name.to_owned());
            }
            let surface_id = text(surface, "surface_id")?;
            let generation = integer(surface, "generation")?;
            if let Some(preference) = message_preference(surface)? {
                if self.bindings.get(output).is_some_and(|previous| {
                    previous.surface_id != surface_id || previous.generation > generation
                }) {
                    return Err(LinkError::Protocol);
                }
                preferences.push((output, preference));
            }
            bindings.insert(
                output.to_owned(),
                BoundOutput {
                    output: output.to_owned(),
                    surface_id: surface_id.to_owned(),
                    generation,
                    capabilities,
                },
            );
        }
        let updates: Vec<_> = preferences
            .into_iter()
            .filter_map(|(output, preference)| bindings.get(output).map(|row| (row, preference)))
            .collect();
        self.backend.apply_update_preferences(&updates, true)?;
        self.bindings = bindings;
        self.synced.clear();
        self.backend.clear_pending_commands();
        self.negotiate_relay(message, outbox)?;
        self.update_anchor(message, seen)?;
        check_health(self.backend)
    }

    fn update_anchor(&mut self, message: &Value, seen: Instant) -> Result<(), LinkError> {
        let server_time = timestamp(message, "server_time").ok_or(LinkError::Protocol)?;
        self.server_anchor = Some((server_time, seen));
        Ok(())
    }

    fn server_now(&self) -> Option<f64> {
        self.server_anchor
            .map(|(server_time, seen)| server_time + seen.elapsed().as_secs_f64())
    }

    fn code(&self, message: &Value) -> Result<(), LinkError> {
        if message.get("admin_origin").is_some() {
            self.backend
                .set_admin_origin(Some(admin_origin(text(message, "admin_origin")?)?))?;
        }
        let expires_at = timestamp(message, "expires_at").ok_or(LinkError::Protocol)?;
        let server_time = if message.get("server_time").is_some() {
            let Some(server_time) = timestamp(message, "server_time") else {
                return Ok(());
            };
            let remaining = expires_at - server_time;
            if remaining <= 0.0 || remaining > v1::PENDING_SECONDS as f64 {
                return Ok(());
            }
            Some(server_time)
        } else {
            if !(0.0 < expires_at && expires_at < (1_u64 << 40) as f64) {
                return Ok(());
            }
            None
        };
        self.backend.show_pairing_code(
            text(message, "output")?,
            text(message, "code")?,
            expires_at,
            server_time,
        )?;
        Ok(())
    }

    fn apply_state(&mut self, outbox: &Outbound, message: &Value) -> Result<(), LinkError> {
        let output = text(message, "output")?;
        let Some(binding) = state_binding(&self.bindings, message)? else {
            return Ok(());
        };
        let generation = binding.generation;
        self.synced.remove(output);
        let content = message.get("content").ok_or(LinkError::Protocol)?;
        let update = RemoteStateUpdate {
            revision: integer(message, "revision")?,
            url: if content.is_null() {
                String::new()
            } else {
                text(content, "url")?.to_owned()
            },
            power: message
                .get("power")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let error = match self.backend.apply_state(binding, &update)? {
            RemoteStateResult::Missing => return Ok(()),
            RemoteStateResult::Applied => None,
            RemoteStateResult::Failed(error) => Some(error),
        };
        let status = if error.is_some() {
            v2::AckStatus::Failed
        } else {
            v2::AckStatus::Applied
        };
        let mut fields = fields(json!({
            "output": output,
            "generation": generation,
            "revision": update.revision,
            "status": status.as_str(),
            "render": v2::RenderStatus::Unknown.as_str(),
        }))?;
        if let Some(error) = error {
            fields.insert("error".into(), error.into());
        }
        outbox.send(v2::encode("state_ack", fields)?)?;
        if error.is_none() {
            self.synced.insert(output.to_owned());
        }
        Ok(())
    }

    fn apply_update_preferences(&self, states: &[Value]) -> Result<(), LinkError> {
        let mut updates = Vec::new();
        for state in states {
            if let Some(binding) = state_binding(&self.bindings, state)?
                && binding.capabilities.contains(UPDATE_PREFERENCE_CAPABILITY)
                && let Some(preference) = message_preference(state)?
            {
                updates.push((binding, preference));
            }
        }
        if !updates.is_empty() {
            self.backend.apply_update_preferences(&updates, false)?;
        }
        Ok(())
    }

    fn command_binding(&self, message: &Value) -> Result<Option<&BoundOutput>, LinkError> {
        let output = text(message, "output")?;
        let generation = integer(message, "generation")?;
        Ok(self
            .bindings
            .get(output)
            .filter(|binding| binding.generation == generation && self.synced.contains(output)))
    }

    fn record_command(&self, outbox: &Outbound, message: &Value) -> Result<(), LinkError> {
        let (Some(binding), Some(server_now)) = (self.command_binding(message)?, self.server_now())
        else {
            return Ok(());
        };
        let action = match text(message, "action")? {
            "reload_content" => RemoteCommandAction::ReloadContent,
            "reload_player" => RemoteCommandAction::ReloadPlayer,
            _ => return Err(LinkError::Protocol),
        };
        if action != RemoteCommandAction::ReloadContent
            || !binding.capabilities.contains("content.reload")
        {
            return Ok(());
        }
        let command = RemoteCommand {
            identity: command_identity(binding, message)?,
            action,
            target_revision: integer(message, "target_revision")?,
            expires_at: timestamp(message, "expires_at").ok_or(LinkError::Protocol)?,
        };
        if self.backend.record_command(binding, &command, server_now)? {
            outbox.send(v2::encode(
                "command_received",
                command_fields(&command.identity)?,
            )?)?;
        }
        Ok(())
    }

    fn execute_grant(&self, outbox: &Outbound, message: &Value) -> Result<(), LinkError> {
        let (Some(binding), Some(server_now)) = (self.command_binding(message)?, self.server_now())
        else {
            return Ok(());
        };
        if !binding.capabilities.contains("content.reload") {
            return Ok(());
        }
        let identity = command_identity(binding, message)?;
        let Some(result) = self.backend.execute_grant(binding, &identity, server_now)? else {
            return Ok(());
        };
        let mut fields = command_fields(&identity)?;
        let status = match result {
            RemoteCommandResult::Applied => v2::CommandStatus::Applied,
            RemoteCommandResult::Failed(error) => {
                fields.insert("error".into(), error.into());
                v2::CommandStatus::Failed
            }
        };
        fields.insert("status".into(), status.as_str().into());
        outbox.send(v2::encode("command_result", fields)?)
    }

    fn negotiate_relay(&mut self, message: &Value, outbox: &Outbound) -> Result<(), LinkError> {
        self.relay = None;
        let Some(provider) = self.provider else {
            return Ok(());
        };
        if stopping(&self.stop) {
            return Ok(());
        }
        let outputs = self.bindings.keys().map(String::as_str).collect::<Vec<_>>();
        let capabilities = v2::welcome_connection_capabilities(message)?;
        let capabilities = capabilities.iter().map(String::as_str).collect::<Vec<_>>();
        let incoming = relay::relay_allowlist(
            relay::Direction::Controller,
            v2::ClientKind::Docker.as_str(),
            true,
            &outputs,
            &[relay::PROVIDE_CAPABILITY],
            &capabilities,
        );
        if incoming.is_empty() {
            return Ok(());
        }

        let emitter = RelayEmitter {
            outbound: outbox.clone(),
            stop: self.stop.clone(),
            open: Arc::new(Mutex::new(true)),
        };
        let result = provider.attach(emitter.clone());
        let session = result.inspect_err(|_| emitter.close())?;
        let mut attachment = RelayAttachment {
            emitter,
            session,
            incoming,
        };
        attachment.session.announce()?;
        self.relay = Some(attachment);
        Ok(())
    }

    fn handle_relay(
        &mut self,
        raw: &str,
        seen: Instant,
        decode_error: v2::ProtocolError,
    ) -> Result<Step, LinkError> {
        let attachment = self.relay.as_mut().ok_or(LinkError::Protocol)?;
        let frame = v2::parse_frame(raw)?;
        if !attachment.incoming.contains(&text(&frame, "type")?) {
            return Err(decode_error.into());
        }
        match relay::validate_frame(&frame) {
            Ok(message) => {
                self.backend.link_seen(seen.into_std());
                attachment.session.handle(message)?;
            }
            Err(relay::WireError::BadRequest { rid: Some(rid) }) => {
                self.backend.link_seen(seen.into_std());
                attachment.session.refuse(&rid)?;
            }
            Err(_) => return Err(LinkError::Protocol),
        }
        Ok(Step::Continue)
    }
}

fn command_identity(
    binding: &BoundOutput,
    message: &Value,
) -> Result<v2::CommandIdentity, LinkError> {
    Ok(v2::CommandIdentity {
        output: binding.output.clone(),
        generation: binding.generation,
        command_id: text(message, "command_id")?.to_owned(),
    })
}

fn command_fields(identity: &v2::CommandIdentity) -> Result<v2::Fields, LinkError> {
    fields(json!({
        "output": identity.output,
        "generation": identity.generation,
        "command_id": identity.command_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::displays::UpdateChannel;

    const OUTPUT: &str = "HDMI-1";
    const SURFACE: &str = "a39fa495-7eca-413e-9329-a04a84be60f8";
    const COMMAND: &str = "28566674-6003-495a-b132-a0204b766fa2";

    #[derive(Default)]
    struct FakeBackend {
        recorded: Mutex<BTreeSet<String>>,
        executed: Mutex<Vec<String>>,
        preferences: Mutex<Vec<ScopedUpdatePreference>>,
    }

    impl AgentBackend for FakeBackend {
        fn snapshot(&self) -> AgentSnapshot {
            AgentSnapshot {
                outputs: vec![AgentOutput {
                    output: OUTPUT.into(),
                    revision: 0,
                }],
                screen_tokens: BTreeMap::from([(OUTPUT.into(), "fixture-screen-token".into())]),
            }
        }

        fn link_seen(&self, _: std::time::Instant) {}

        fn health_check(&self, _: &str) -> Result<(), BackendError> {
            Ok(())
        }

        fn set_admin_origin(&self, _: Option<&str>) -> Result<(), BackendError> {
            Ok(())
        }

        fn show_pairing_code(
            &self,
            _: &str,
            _: &str,
            _: f64,
            _: Option<f64>,
        ) -> Result<(), BackendError> {
            Ok(())
        }

        fn enrol(&self, _: &str, _: &str, _: &str) -> Result<(), BackendError> {
            Ok(())
        }

        fn revoke(&self, _: &str) -> Result<(), BackendError> {
            Ok(())
        }

        fn apply_legacy_state(
            &self,
            _: &str,
            _: i64,
            _: &str,
            _: &str,
        ) -> Result<Option<&'static str>, BackendError> {
            unreachable!("legacy state in the v2 fixture")
        }

        fn refresh_legacy(&self, _: &str) -> Result<LegacyRefreshResult, BackendError> {
            unreachable!("legacy refresh in the v2 fixture")
        }

        fn apply_state(
            &self,
            binding: &BoundOutput,
            update: &RemoteStateUpdate,
        ) -> Result<RemoteStateResult, BackendError> {
            Ok(match update.authorized_power(binding, 0, "", "on") {
                Ok(_) => RemoteStateResult::Applied,
                Err(error) => RemoteStateResult::Failed(error),
            })
        }

        fn apply_update_preferences(
            &self,
            updates: &[(&BoundOutput, ScopedUpdatePreference)],
            _: bool,
        ) -> Result<(), BackendError> {
            self.preferences
                .lock()
                .unwrap()
                .extend(updates.iter().map(|(_, preference)| *preference));
            Ok(())
        }

        fn refresh_update_channel(&self) -> Result<(), BackendError> {
            Ok(())
        }

        fn invalidate_update_channel(&self) -> Result<(), BackendError> {
            Ok(())
        }

        fn clear_pending_commands(&self) {
            self.recorded.lock().unwrap().clear();
        }

        fn record_command(
            &self,
            binding: &BoundOutput,
            command: &RemoteCommand,
            _: f64,
        ) -> Result<bool, BackendError> {
            assert_eq!(binding.surface_id, SURFACE);
            Ok(self
                .recorded
                .lock()
                .unwrap()
                .insert(command.identity.command_id.clone()))
        }

        fn execute_grant(
            &self,
            binding: &BoundOutput,
            identity: &v2::CommandIdentity,
            _: f64,
        ) -> Result<Option<RemoteCommandResult>, BackendError> {
            assert_eq!(binding.surface_id, SURFACE);
            if !self.recorded.lock().unwrap().remove(&identity.command_id) {
                return Ok(None);
            }
            self.executed
                .lock()
                .unwrap()
                .push(identity.command_id.clone());
            Ok(Some(RemoteCommandResult::Applied))
        }
    }

    fn frame(kind: &str, payload: Value) -> String {
        v2::encode(kind, fields(payload).unwrap()).unwrap()
    }

    #[test]
    fn update_preferences_require_a_negotiated_current_surface_even_at_equal_content_revision() {
        let backend = FakeBackend::default();
        let (_stop_signal, stop) = watch::channel(false);
        let mut token_refused = false;
        let mut session = CurrentSession {
            backend: &backend,
            origin: "https://controller.example.test",
            provider: None,
            stop,
            token_refused: &mut token_refused,
            relay: None,
            advertised: BTreeSet::from([OUTPUT.into()]),
            bindings: BTreeMap::new(),
            synced: BTreeSet::new(),
            server_anchor: None,
        };
        let (outbound, mut frames) = socket::test_outbound();
        let now = Instant::now();
        let epoch = Uuid::new_v4();
        let welcome = |surface| {
            frame(
                "welcome",
                json!({
                    "protocol_minor": 0,
                    "server_time": 1000,
                    "heartbeat_seconds": 20,
                    "silence_seconds": 45,
                    "admin_origin": "https://controller.example.test",
                    "surfaces": [surface],
                }),
            )
        };
        let mut surface = json!({
            "output": OUTPUT,
            "generation": 3,
            "surface_id": SURFACE,
            "capabilities": ["content.navigate"],
        });
        session
            .handle(&welcome(surface.clone()), now, &outbound)
            .unwrap();
        let state = |surface_id, generation| {
            json!({
                "output": OUTPUT,
                "generation": generation,
                "surface_id": surface_id,
                "revision": 0,
                "content": null,
                "update_preference": {"epoch":epoch,"channel":"test","revision":1},
            })
        };
        session
            .handle(&frame("state", state(SURFACE, 3)), now, &outbound)
            .unwrap();
        assert!(backend.preferences.lock().unwrap().is_empty());
        assert!(frames.try_recv().is_ok());

        surface["capabilities"] = json!(["content.navigate", UPDATE_PREFERENCE_CAPABILITY]);
        surface["update_preference"] = json!({"epoch":epoch,"channel":"stable","revision":0});
        session.handle(&welcome(surface), now, &outbound).unwrap();
        session
            .handle(&frame("state", state(SURFACE, 2)), now, &outbound)
            .unwrap();
        session
            .handle(
                &frame("state", state("8454f7bd-6a45-4f4f-b37a-7fd0975d3d4d", 3)),
                now,
                &outbound,
            )
            .unwrap();
        assert!(frames.try_recv().is_err());
        assert_eq!(
            *backend.preferences.lock().unwrap(),
            [ScopedUpdatePreference {
                epoch,
                channel: UpdateChannel::Stable,
                revision: 0
            }],
        );

        session
            .handle(
                &frame("snapshot", json!({"surfaces":[state(SURFACE,3)]})),
                now,
                &outbound,
            )
            .unwrap();
        assert_eq!(
            *backend.preferences.lock().unwrap(),
            [
                ScopedUpdatePreference {
                    epoch,
                    channel: UpdateChannel::Stable,
                    revision: 0
                },
                ScopedUpdatePreference {
                    epoch,
                    channel: UpdateChannel::Test,
                    revision: 1
                },
            ],
        );
        assert!(matches!(
            v2::decode_client(&frames.try_recv().unwrap()).unwrap(),
            v2::ClientMessage::StateAck(ack)
                if ack.status == v2::AckStatus::Applied && ack.revision == 0
        ));
    }

    #[test]
    fn v2_commands_use_the_welcome_identity_and_wait_for_state_ack() {
        let backend = FakeBackend::default();
        let (_stop_signal, stop) = watch::channel(false);
        let mut token_refused = false;
        let mut session = CurrentSession {
            backend: &backend,
            origin: "https://controller.example.test:8443",
            provider: None,
            stop,
            token_refused: &mut token_refused,
            relay: None,
            advertised: BTreeSet::from([OUTPUT.into()]),
            bindings: BTreeMap::new(),
            synced: BTreeSet::new(),
            server_anchor: None,
        };
        let (outbound, mut frames) = socket::test_outbound();
        let now = Instant::now();
        let hello = frame(
            "welcome",
            json!({
                "protocol_minor": 0,
                "server_time": 1000,
                "heartbeat_seconds": 20,
                "silence_seconds": 45,
                "admin_origin": "https://admin.example.test",
                "surfaces": [{
                    "output": OUTPUT,
                    "generation": 3,
                    "surface_id": SURFACE,
                    "capabilities": ["content.navigate", "content.reload"],
                }],
            }),
        );
        let command = |generation| {
            frame(
                "command",
                json!({
                    "output": OUTPUT,
                    "generation": generation,
                    "command_id": COMMAND,
                    "surface_id": "8454f7bd-6a45-4f4f-b37a-7fd0975d3d4d",
                    "action": "reload_content",
                    "target_revision": 1,
                    "expires_at": 1020,
                }),
            )
        };
        let grant = frame(
            "execute_grant",
            json!({
                "output": OUTPUT,
                "generation": 3,
                "command_id": COMMAND,
            }),
        );

        session.handle(&hello, now, &outbound).unwrap();
        session.handle(&command(3), now, &outbound).unwrap();
        assert!(frames.try_recv().is_err());

        let state = frame(
            "state",
            json!({
                "output": OUTPUT,
                "generation": 3,
                "revision": 1,
                "content": {"kind": "web_url", "url": "https://screen.example.test"},
            }),
        );
        session.handle(&state, now, &outbound).unwrap();
        assert!(matches!(
            v2::decode_client(&frames.try_recv().unwrap()).unwrap(),
            v2::ClientMessage::StateAck(ack) if ack.status == v2::AckStatus::Applied
        ));

        session.handle(&command(2), now, &outbound).unwrap();
        session.handle(&grant, now, &outbound).unwrap();
        assert!(frames.try_recv().is_err());
        assert!(backend.executed.lock().unwrap().is_empty());

        session.handle(&command(3), now, &outbound).unwrap();
        assert!(matches!(
            v2::decode_client(&frames.try_recv().unwrap()).unwrap(),
            v2::ClientMessage::CommandReceived(receipt) if receipt.command_id == COMMAND
        ));
        session.handle(&grant, now, &outbound).unwrap();
        assert!(matches!(
            v2::decode_client(&frames.try_recv().unwrap()).unwrap(),
            v2::ClientMessage::CommandResult(result) if result.status == v2::CommandStatus::Applied
        ));
        session.handle(&grant, now, &outbound).unwrap();
        assert!(frames.try_recv().is_err());
        assert_eq!(*backend.executed.lock().unwrap(), [COMMAND.to_owned()]);
    }

    #[test]
    fn fallback_requires_the_legacy_upgrade_status_or_a_valid_v2_refusal() {
        assert!(permits_fallback(ConnectError::HttpStatus(404)));
        assert!(!permits_fallback(ConnectError::HttpStatus(426)));
        assert!(!permits_fallback(ConnectError::Tls));

        let backend = FakeBackend::default();
        let (_stop_signal, stop) = watch::channel(false);
        let mut token_refused = false;
        let mut session = CurrentSession {
            backend: &backend,
            origin: "https://controller.example.test",
            provider: None,
            stop,
            token_refused: &mut token_refused,
            relay: None,
            advertised: BTreeSet::new(),
            bindings: BTreeMap::new(),
            synced: BTreeSet::new(),
            server_anchor: None,
        };
        let (outbound, _frames) = socket::test_outbound();
        let now = Instant::now();
        assert!(matches!(
            session.handle(
                r#"{"type":"error","protocol_version":3,"code":"unsupported_version"}"#,
                now,
                &outbound
            ),
            Err(LinkError::Protocol)
        ));
        let refusal = frame("error", json!({"code": "unsupported_version"}));
        assert!(matches!(
            session.handle(&refusal, now, &outbound),
            Ok(Step::Downgrade)
        ));
    }

    #[test]
    fn pairing_uses_the_admin_origin_for_the_code_and_the_configured_origin_for_success() {
        let origin = "https://controller.example.test:8443";
        assert_eq!(
            admin_origin("https://admin.example.test").unwrap(),
            "https://admin.example.test"
        );
        assert!(admin_origin("https://admin.example.test/login").is_err());
        assert_eq!(
            success_url(
                origin,
                "https://admin.example.test/pairing/success/fake_ticket"
            )
            .as_deref(),
            Some("https://controller.example.test:8443/pairing/success/fake_ticket")
        );
        assert_eq!(
            success_url(
                origin,
                "https://admin.example.test/pairing/success/fake?next=1"
            ),
            None
        );
    }
}
