// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded transactional mail delivery with verified SMTP TLS.

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::{
    Engine as _, alphabet,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};
use mail_send::{
    Credentials, Error as SmtpError, SmtpClient,
    mail_builder::MessageBuilder,
    smtp::{AssertReply, message::Message},
};
use rustls::{ClientConfig, RootCertStore};
use smtp_proto::{AUTH_CRAM_MD5, AUTH_LOGIN, AUTH_PLAIN, EXT_SIZE, EXT_START_TLS, EhloResponse};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::{TlsConnector, client::TlsStream};

const QUEUE_SIZE: usize = 100;
const SMTP_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_LOGIN_CHALLENGES: usize = 4;
const SMTP_SETTINGS: [&str; 8] = [
    "DISPLAY_SMTP_HOST",
    "DISPLAY_SMTP_PORT",
    "DISPLAY_SMTP_SECURITY",
    "DISPLAY_SMTP_USER",
    "DISPLAY_SMTP_PASSWORD",
    "DISPLAY_SMTP_PASSWORD_B64",
    "DISPLAY_MAIL_FROM",
    "DISPLAY_SMTP_CA_FILE",
];
const LOCAL_ATEXT: &[u8] = b"!#$%&'*+/=?^_`{|}~.-";
const SMTP_PASSWORD_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

#[derive(Debug, Error)]
pub enum MailError {
    #[error("incomplete SMTP configuration: DISPLAY_SMTP_HOST is required")]
    MissingHost,
    #[error("invalid {0}")]
    InvalidSetting(&'static str),
    #[error("DISPLAY_SMTP_SECURITY must be starttls or tls")]
    InvalidSecurity,
    #[error("DISPLAY_MAIL_FROM must be a single e-mail address")]
    InvalidSender,
    #[error("configure only DISPLAY_SMTP_PASSWORD or DISPLAY_SMTP_PASSWORD_B64")]
    PasswordConflict,
    #[error("DISPLAY_SMTP_USER and password must be configured together")]
    IncompleteCredentials,
    #[error("mail queue size must be a positive supported integer")]
    InvalidQueueSize,
    #[error("SMTP timeout must be positive")]
    InvalidTimeout,
    #[error("could not initialize verified SMTP TLS")]
    TlsConfiguration,
    #[error("mail delivery requires an active Tokio runtime")]
    RuntimeUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Security {
    StartTls,
    Tls,
}

pub struct SmtpConfig {
    host: String,
    port: u16,
    security: Security,
    sender: String,
    credentials: Option<Credentials<String>>,
    ca_file: String,
}

impl fmt::Debug for SmtpConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SmtpConfig")
            .field("port", &self.port)
            .field("security", &self.security)
            .finish_non_exhaustive()
    }
}

impl SmtpConfig {
    pub fn from_environment() -> Result<Option<Self>, MailError> {
        let mut settings = HashMap::new();
        for key in SMTP_SETTINGS {
            match env::var(key) {
                Ok(value) => {
                    settings.insert(key.to_owned(), value);
                }
                Err(env::VarError::NotPresent) => {}
                Err(env::VarError::NotUnicode(_)) => return Err(MailError::InvalidSetting(key)),
            }
        }
        parse_smtp_config(&settings)
    }
}

pub fn parse_smtp_config(
    environment: &HashMap<String, String>,
) -> Result<Option<SmtpConfig>, MailError> {
    let get = |name, default| environment.get(name).map_or(default, String::as_str);
    let host = get("DISPLAY_SMTP_HOST", "");
    let port = get("DISPLAY_SMTP_PORT", "587");
    let security = get("DISPLAY_SMTP_SECURITY", "starttls");
    let user = get("DISPLAY_SMTP_USER", "");
    let password = get("DISPLAY_SMTP_PASSWORD", "");
    let encoded = get("DISPLAY_SMTP_PASSWORD_B64", "");
    let sender = get("DISPLAY_MAIL_FROM", "");
    let ca_file = get("DISPLAY_SMTP_CA_FILE", "");
    if host.is_empty() {
        if [user, password, encoded, sender, ca_file]
            .iter()
            .any(|value| !value.is_empty())
            || !matches!(port, "" | "587")
            || !matches!(security, "" | "starttls")
        {
            return Err(MailError::MissingHost);
        }
        return Ok(None);
    }
    if !password.is_empty() && !encoded.is_empty() {
        return Err(MailError::PasswordConflict);
    }
    let password = if encoded.is_empty() {
        password.to_owned()
    } else {
        SMTP_PASSWORD_BASE64
            .decode(encoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(MailError::InvalidSetting("DISPLAY_SMTP_PASSWORD_B64"))?
    };
    let port = smtp_port(port).ok_or(MailError::InvalidSetting("DISPLAY_SMTP_PORT"))?;
    if host.chars().any(|character| {
        character.is_whitespace()
            || character.is_ascii_control()
            || matches!(character, '/' | '@' | '?' | '#')
    }) {
        return Err(MailError::InvalidSetting("DISPLAY_SMTP_HOST"));
    }
    let security = match security {
        "starttls" => Security::StartTls,
        "tls" => Security::Tls,
        _ => return Err(MailError::InvalidSecurity),
    };
    if !valid_mailbox(sender) {
        return Err(MailError::InvalidSender);
    }
    if user.is_empty() != password.is_empty() {
        return Err(MailError::IncompleteCredentials);
    }
    if ca_file.contains('\0') {
        return Err(MailError::InvalidSetting("DISPLAY_SMTP_CA_FILE"));
    }
    let credentials = (!user.is_empty()).then(|| Credentials::new(user.to_owned(), password));
    Ok(Some(SmtpConfig {
        host: host.to_owned(),
        port,
        security,
        sender: sender.to_owned(),
        credentials,
        ca_file: ca_file.to_owned(),
    }))
}

fn smtp_port(value: &str) -> Option<u16> {
    let value = value.trim();
    let digits = value.strip_prefix('+').unwrap_or(value);
    let mut number = 0_u16;
    for group in digits.split('_') {
        if group.is_empty() {
            return None;
        }
        for digit in group.bytes() {
            if !digit.is_ascii_digit() {
                return None;
            }
            number = number
                .checked_mul(10)?
                .checked_add(u16::from(digit - b'0'))?;
        }
    }
    (number != 0).then_some(number)
}

pub(crate) fn valid_mailbox(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    value.len() <= 254
        && (1..=64).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || LOCAL_ATEXT.contains(&byte))
        && domain.split('.').all(|label| {
            let bytes = label.as_bytes();
            bytes.len() <= 63
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        })
}

struct Running {
    queue: mpsc::Sender<Message<'static>>,
    worker: JoinHandle<()>,
}

pub struct MailDispatcher {
    sender: String,
    running: Mutex<Option<Running>>,
    close_timeout: Duration,
}

impl MailDispatcher {
    pub fn new(config: SmtpConfig) -> Result<Self, MailError> {
        Self::with_options(config, QUEUE_SIZE, SMTP_TIMEOUT)
    }

    pub fn with_options(
        config: SmtpConfig,
        max_queue: usize,
        smtp_timeout: Duration,
    ) -> Result<Self, MailError> {
        if !(1..=Semaphore::MAX_PERMITS).contains(&max_queue) {
            return Err(MailError::InvalidQueueSize);
        }
        if smtp_timeout.is_zero() {
            return Err(MailError::InvalidTimeout);
        }
        let runtime = Handle::try_current().map_err(|_| MailError::RuntimeUnavailable)?;
        let delivery = SmtpDelivery::new(&config, smtp_timeout)?;
        let (queue, receiver) = mpsc::channel(max_queue);
        let worker = runtime.spawn(run(receiver, delivery));
        Ok(Self {
            sender: config.sender,
            running: Mutex::new(Some(Running { queue, worker })),
            close_timeout: smtp_timeout.min(CLOSE_TIMEOUT),
        })
    }

    pub fn enqueue(&self, recipient: &str, subject: &str, body: &str) -> bool {
        let queued = build_message(&self.sender, recipient, subject, body).is_some_and(|message| {
            self.running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|running| running.queue.try_send(message).is_ok())
        });
        if !queued {
            eprintln!("auth event=mail_dropped");
        }
        queued
    }

    pub async fn close(&self) {
        if let Some(worker) = self.stop() {
            let _ = timeout(self.close_timeout, worker).await;
        }
    }

    fn stop(&self) -> Option<JoinHandle<()>> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        running.worker.abort();
        Some(running.worker)
    }
}

impl Drop for MailDispatcher {
    fn drop(&mut self) {
        drop(self.stop());
    }
}

fn build_message(
    sender: &str,
    recipient: &str,
    subject: &str,
    body: &str,
) -> Option<Message<'static>> {
    if !valid_mailbox(recipient) || subject.bytes().any(|byte| byte.is_ascii_control()) {
        return None;
    }
    let mut body = body.replace("\r\n", "\n").replace('\r', "\n");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let formatted = MessageBuilder::new()
        .from(sender)
        .to(recipient)
        .subject(subject)
        .text_body(body)
        .write_to_vec()
        .ok()?;
    Some(Message::new(
        sender.to_owned(),
        [recipient.to_owned()],
        formatted,
    ))
}

struct SmtpDelivery {
    host: String,
    port: u16,
    security: Security,
    credentials: Option<Credentials<String>>,
    tls: TlsConnector,
    timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
struct DeliveryError(&'static str);

impl SmtpDelivery {
    fn new(config: &SmtpConfig, timeout: Duration) -> Result<Self, MailError> {
        let host = if config.host.is_ascii() {
            config.host.clone()
        } else {
            url::Host::parse(&config.host)
                .map_err(|_| MailError::InvalidSetting("DISPLAY_SMTP_HOST"))?
                .to_string()
        };
        Ok(Self {
            host,
            port: config.port,
            security: config.security,
            credentials: config.credentials.clone(),
            tls: verified_tls(&config.ca_file)?,
            timeout,
        })
    }

    async fn send(&self, mut message: Message<'static>) -> Result<(), DeliveryError> {
        let mut connection = self.connect().await?;
        let capabilities = self
            .stage(connection.ehlo("localhost"), "SMTPHeloError")
            .await?;
        if capabilities.has_capability(EXT_SIZE) {
            message
                .mail_from
                .parameters
                .add(("size".to_owned(), message.body.len().to_string()));
        }
        if let Some(credentials) = &self.credentials {
            self.authenticate(&mut connection, capabilities, credentials)
                .await?;
        }
        // The SMTP library writes a CRLF before the end-of-data marker.
        if message.body.ends_with(b"\r\n") {
            let body_len = message.body.len() - 2;
            message.body.to_mut().truncate(body_len);
        }
        self.stage(
            connection.mail_from(&message.mail_from.email, &message.mail_from.parameters),
            "SMTPSenderRefused",
        )
        .await?;
        for recipient in &message.rcpt_to {
            self.stage(
                connection.rcpt_to(&recipient.email, &recipient.parameters),
                "SMTPRecipientsRefused",
            )
            .await?;
        }
        self.stage(connection.data(message.body), "SMTPDataError")
            .await?;
        self.stage(connection.cmd(b"QUIT\r\n"), "SMTPServerDisconnected")
            .await?;
        Ok(())
    }

    async fn connect(&self) -> Result<SmtpClient<TlsStream<TcpStream>>, DeliveryError> {
        let stream = self
            .stage(
                async { Ok(TcpStream::connect((self.host.as_str(), self.port)).await?) },
                "SMTPConnectError",
            )
            .await?;
        let mut client = SmtpClient {
            stream,
            timeout: self.timeout,
        };
        if self.security == Security::Tls {
            let mut connection = self
                .stage(client.into_tls(&self.tls, &self.host), "SSLError")
                .await?;
            self.greet(&mut connection).await?;
            return Ok(connection);
        }

        self.require_starttls(&mut client).await?;
        self.stage(client.into_tls(&self.tls, &self.host), "SSLError")
            .await
    }

    async fn require_starttls<T>(&self, client: &mut SmtpClient<T>) -> Result<(), DeliveryError>
    where
        T: AsyncRead + AsyncWrite + Unpin,
    {
        self.greet(client).await?;
        let capabilities = self
            .stage(client.ehlo("localhost"), "SMTPHeloError")
            .await?;
        if !capabilities.has_capability(EXT_START_TLS) {
            return Err(DeliveryError("SMTPNotSupportedError"));
        }
        self.stage(
            async { client.cmd(b"STARTTLS\r\n").await?.assert_code(220) },
            "SMTPResponseException",
        )
        .await
    }

    async fn greet<T>(&self, client: &mut SmtpClient<T>) -> Result<(), DeliveryError>
    where
        T: AsyncRead + AsyncWrite + Unpin,
    {
        self.stage(
            async { client.read().await?.assert_code(220) },
            "SMTPConnectError",
        )
        .await
    }

    async fn authenticate(
        &self,
        connection: &mut SmtpClient<TlsStream<TcpStream>>,
        mut capabilities: EhloResponse<String>,
        credentials: &Credentials<String>,
    ) -> Result<(), DeliveryError> {
        let available = capabilities.auth_mechanisms;
        if available & (AUTH_CRAM_MD5 | AUTH_PLAIN | AUTH_LOGIN) == 0 {
            return Err(DeliveryError(if available == 0 {
                "SMTPNotSupportedError"
            } else {
                "SMTPException"
            }));
        }
        let Credentials::Plain { username, secret } = credentials else {
            return Err(DeliveryError("SMTPNotSupportedError"));
        };
        if !username.is_ascii() || !secret.is_ascii() {
            return Err(DeliveryError("UnicodeEncodeError"));
        }
        for mechanism in [AUTH_CRAM_MD5, AUTH_PLAIN, AUTH_LOGIN] {
            if available & mechanism == 0 {
                continue;
            }
            if mechanism == AUTH_LOGIN {
                return self.authenticate_login(connection, username, secret).await;
            }
            capabilities.auth_mechanisms = mechanism;
            let result = timeout(
                self.timeout,
                connection.authenticate(credentials, &capabilities),
            )
            .await
            .map_err(|_| DeliveryError("TimeoutError"))?;
            match result {
                Ok(_) => return Ok(()),
                Err(SmtpError::AuthenticationFailed(reply)) if reply.code() == 503 => return Ok(()),
                Err(SmtpError::AuthenticationFailed(reply))
                    if (400..600).contains(&reply.code()) && reply.code() != 421 =>
                {
                    // Some relays advertise mechanisms they do not accept.
                }
                Err(error) => return Err(delivery_error(&error, "SMTPAuthenticationError")),
            }
        }
        Err(DeliveryError("SMTPAuthenticationError"))
    }

    async fn authenticate_login(
        &self,
        connection: &mut SmtpClient<TlsStream<TcpStream>>,
        username: &str,
        password: &str,
    ) -> Result<(), DeliveryError> {
        const REASON: &str = "SMTPAuthenticationError";
        let initial = format!("AUTH LOGIN {}\r\n", SMTP_PASSWORD_BASE64.encode(username));
        let mut reply = self.stage(connection.cmd(initial), REASON).await?;
        for _ in 0..MAX_LOGIN_CHALLENGES {
            if reply.code() != 334 {
                break;
            }
            let response = format!("{}\r\n", SMTP_PASSWORD_BASE64.encode(password));
            reply = self.stage(connection.cmd(response), REASON).await?;
        }
        match reply.code() {
            235 | 503 => Ok(()),
            334 => Err(DeliveryError("SMTPException")),
            _ => Err(DeliveryError(REASON)),
        }
    }

    async fn stage<T>(
        &self,
        operation: impl Future<Output = Result<T, SmtpError>>,
        reason: &'static str,
    ) -> Result<T, DeliveryError> {
        timeout(self.timeout, operation)
            .await
            .map_err(|_| DeliveryError("TimeoutError"))?
            .map_err(|error| delivery_error(&error, reason))
    }
}

fn verified_tls(ca_file: &str) -> Result<TlsConnector, MailError> {
    let mut roots = RootCertStore::empty();
    if ca_file.is_empty() {
        let native = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(native.certs);
    } else {
        const INVALID_CA: MailError = MailError::InvalidSetting("DISPLAY_SMTP_CA_FILE");
        let mut file = io::BufReader::new(fs::File::open(ca_file).map_err(|_| INVALID_CA)?);
        for cert in rustls_pemfile::certs(&mut file) {
            roots
                .add(cert.map_err(|_| INVALID_CA)?)
                .map_err(|_| INVALID_CA)?;
        }
        if roots.is_empty() {
            return Err(INVALID_CA);
        }
    }
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| MailError::TlsConfiguration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

fn delivery_error(error: &SmtpError, fallback: &'static str) -> DeliveryError {
    DeliveryError(match error {
        SmtpError::Timeout => "TimeoutError",
        SmtpError::Io(error) if error.kind() == io::ErrorKind::TimedOut => "TimeoutError",
        SmtpError::Tls(error) if matches!(error.as_ref(), rustls::Error::InvalidCertificate(_)) => {
            "SSLCertVerificationError"
        }
        SmtpError::Tls(_) | SmtpError::InvalidTLSName => "SSLError",
        _ => fallback,
    })
}

async fn run(mut queue: mpsc::Receiver<Message<'static>>, delivery: SmtpDelivery) {
    while let Some(message) = queue.recv().await {
        if let Err(DeliveryError(reason)) = delivery.send(message).await {
            // SMTP replies and library error strings may contain message or address data.
            eprintln!("auth event=mail_failed reason={reason}");
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

    use super::*;

    const FIXTURE_TIMEOUT: Duration = Duration::from_secs(5);
    const SENDER: &str = "display@example.test";
    const RECIPIENT: &str = "reader@example.test";

    fn settings() -> HashMap<String, String> {
        HashMap::from([
            ("DISPLAY_SMTP_HOST".to_owned(), "127.0.0.1".to_owned()),
            ("DISPLAY_MAIL_FROM".to_owned(), SENDER.to_owned()),
        ])
    }

    #[test]
    fn smtp_configuration_matches_defaults_and_preserves_password_bytes() {
        assert!(parse_smtp_config(&HashMap::new()).unwrap().is_none());

        let mut environment = settings();
        let default = parse_smtp_config(&environment).unwrap().unwrap();
        assert_eq!((default.security, default.port), (Security::StartTls, 587));

        environment.extend([
            ("DISPLAY_SMTP_SECURITY".to_owned(), "tls".to_owned()),
            ("DISPLAY_SMTP_USER".to_owned(), "smtp-user".to_owned()),
            (
                "DISPLAY_SMTP_PASSWORD_B64".to_owned(),
                "IHBhc3Mg".to_owned(),
            ),
        ]);
        let implicit = parse_smtp_config(&environment).unwrap().unwrap();
        assert_eq!((implicit.security, implicit.port), (Security::Tls, 587));
        assert!(
            implicit.credentials == Some(Credentials::new("smtp-user".into(), " pass ".into()))
        );

        environment.insert(
            "DISPLAY_SMTP_PASSWORD".to_owned(),
            "other-fixture".to_owned(),
        );
        assert!(matches!(
            parse_smtp_config(&environment),
            Err(MailError::PasswordConflict)
        ));
        environment.remove("DISPLAY_SMTP_PASSWORD");
        environment.insert("DISPLAY_SMTP_PASSWORD_B64".to_owned(), "/w==".to_owned());
        assert!(matches!(
            parse_smtp_config(&environment),
            Err(MailError::InvalidSetting("DISPLAY_SMTP_PASSWORD_B64"))
        ));
        environment.remove("DISPLAY_SMTP_HOST");
        assert!(matches!(
            parse_smtp_config(&environment),
            Err(MailError::MissingHost)
        ));
    }

    #[test]
    fn message_requires_one_mailbox_and_sanitized_header() {
        assert!(build_message(SENDER, "Reader <reader@example.test>", "Notice", "Body").is_none());
        assert!(build_message(SENDER, RECIPIENT, "Notice\r\n", "Body").is_none());

        let message = build_message(SENDER, RECIPIENT, "Notice", "First\r.Second").unwrap();
        assert_eq!(message.rcpt_to.len(), 1);
        let formatted = String::from_utf8(message.body.into_owned()).unwrap();
        assert!(formatted.contains("Content-Type: text/plain; charset=\"utf-8\"\r\n"));
        assert!(formatted.ends_with("\r\nFirst\r\n.Second\r\n"));
    }

    #[test]
    fn selected_private_ca_must_exist_and_parse() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("smtp-ca.pem");
        let mut config = parse_smtp_config(&settings()).unwrap().unwrap();
        config.ca_file = path.to_str().unwrap().to_owned();
        assert!(matches!(
            SmtpDelivery::new(&config, FIXTURE_TIMEOUT),
            Err(MailError::InvalidSetting("DISPLAY_SMTP_CA_FILE"))
        ));
        fs::write(&path, "synthetic file without a certificate").unwrap();
        assert!(matches!(
            SmtpDelivery::new(&config, FIXTURE_TIMEOUT),
            Err(MailError::InvalidSetting("DISPLAY_SMTP_CA_FILE"))
        ));
    }

    #[tokio::test]
    async fn starttls_is_required_before_authentication_and_delivery() {
        let cases = [
            (false, "SMTPNotSupportedError"),
            (true, "SMTPResponseException"),
        ];
        for (advertised, expected) in cases {
            let (stream, fixture) = duplex(1024);
            let peer = tokio::spawn(refusing_peer(fixture, advertised));
            let config = parse_smtp_config(&settings()).unwrap().unwrap();
            let delivery = SmtpDelivery::new(&config, FIXTURE_TIMEOUT).unwrap();
            let mut client = SmtpClient {
                stream,
                timeout: FIXTURE_TIMEOUT,
            };
            assert_eq!(
                delivery.require_starttls(&mut client).await,
                Err(DeliveryError(expected))
            );
            drop(client);
            timeout(FIXTURE_TIMEOUT, peer)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }

    async fn refusing_peer(stream: DuplexStream, advertised: bool) -> io::Result<()> {
        let mut peer = BufReader::new(stream);
        let mut command = String::new();
        peer.get_mut()
            .write_all(b"220 localhost fixture\r\n")
            .await?;
        peer.read_line(&mut command).await?;
        assert_eq!(command, "EHLO localhost\r\n");
        peer.get_mut().write_all(b"250-localhost\r\n").await?;
        if advertised {
            peer.get_mut().write_all(b"250-STARTTLS\r\n").await?;
        }
        peer.get_mut().write_all(b"250 AUTH PLAIN\r\n").await?;

        command.clear();
        if advertised {
            peer.read_line(&mut command).await?;
            assert_eq!(command, "STARTTLS\r\n");
            peer.get_mut().write_all(b"454 TLS unavailable\r\n").await?;
            command.clear();
        }
        assert_eq!(peer.read_line(&mut command).await?, 0);
        Ok(())
    }
}
