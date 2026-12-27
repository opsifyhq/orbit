//! SMTP output: validate the non-secret settings and send one plain-text message.
//!
//! Credentials live in the encrypted secret store. The SMTP client always validates the
//! server certificate; custom roots come from the same CA bundle variables as the HTTP
//! clients (`SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`).

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use lettre::message::{header::ContentType, Mailbox};
use lettre::transport::smtp::authentication::{Credentials, DEFAULT_MECHANISMS};
use lettre::transport::smtp::client::{Certificate, SmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::{ClientId, Extension, MailParameter};
use lettre::{address::Envelope, Message};
use orbit_security::{OutboundError, OutboundPolicy};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// Plain SMTP with mandatory STARTTLS.
    Starttls,
    /// SMTPS: TLS from the first byte.
    Tls,
    /// Plaintext. Only for an explicitly trusted local relay.
    None,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    pub from: String,
    pub to: OneOrMany,
    #[serde(default)]
    pub cc: Option<OneOrMany>,
    #[serde(default)]
    pub bcc: Option<OneOrMany>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default = "default_security")]
    pub security: Security,
}

fn default_security() -> Security {
    Security::Starttls
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub from: Mailbox,
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
    pub bcc: Vec<Mailbox>,
    pub reply_to: Option<Mailbox>,
    pub subject: String,
    pub security: Security,
}

impl Settings {
    pub fn parse(config: &serde_json::Value) -> Result<Self, String> {
        let raw: Config = serde_json::from_value(config.clone())
            .map_err(|error| format!("invalid SMTP config: {error}"))?;
        let host = raw.host.trim().to_string();
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return Err("host must be a hostname without spaces".into());
        }
        let from = parse_mailbox(&raw.from, "from")?;
        let to = parse_mailboxes(raw.to, "to")?;
        if to.is_empty() {
            return Err("at least one recipient is required".into());
        }
        let cc = raw
            .cc
            .map(|v| parse_mailboxes(v, "cc"))
            .transpose()?
            .unwrap_or_default();
        let bcc = raw
            .bcc
            .map(|v| parse_mailboxes(v, "bcc"))
            .transpose()?
            .unwrap_or_default();
        let reply_to = raw
            .reply_to
            .as_deref()
            .map(|value| parse_mailbox(value, "replyTo"))
            .transpose()?;
        let port = raw.port.unwrap_or(match raw.security {
            Security::Tls => 465,
            Security::Starttls => 587,
            Security::None => 25,
        });
        if port == 0 {
            return Err("port must be between 1 and 65535".into());
        }
        let subject = raw
            .subject
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("ORBIT notification")
            .to_string();
        if subject.contains(['\r', '\n']) {
            return Err("subject must not contain line breaks".into());
        }
        Ok(Self {
            host,
            port,
            from,
            to,
            cc,
            bcc,
            reply_to,
            subject,
            security: raw.security,
        })
    }
}

fn parse_mailbox(value: &str, field: &str) -> Result<Mailbox, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("{field} must be a valid email address"))
}

fn parse_mailboxes(value: OneOrMany, field: &str) -> Result<Vec<Mailbox>, String> {
    value
        .into_vec()
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .map(|value| parse_mailbox(&value, field))
        .collect()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    pub username: String,
    pub password: String,
}

impl Credential {
    pub fn parse(secret: &str) -> Result<Self, String> {
        let credential: Self = serde_json::from_str(secret)
            .map_err(|_| "SMTP credential must be JSON with username and password".to_string())?;
        if credential.username.trim().is_empty() || credential.password.is_empty() {
            return Err("SMTP username and password must not be empty".into());
        }
        Ok(credential)
    }
}

#[derive(Debug)]
pub struct SendError {
    pub message: String,
    pub retryable: bool,
}

/// Resolve the SMTP host once and vet every address with the outbound policy, as the
/// HTTP clients' resolver does. [`send`] connects to these addresses and never looks
/// the name up again, so it cannot resolve to another address between the check and
/// the connection (DNS rebinding).
pub async fn vetted_addresses(
    host: &str,
    port: u16,
    policy: &OutboundPolicy,
) -> Result<Vec<SocketAddr>, OutboundError> {
    let url = reqwest::Url::parse(&format!("https://{host}:{port}/"))
        .map_err(|_| OutboundError::Invalid)?;
    let name = url.host_str().ok_or(OutboundError::Invalid)?;
    let literal = name.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = literal.parse::<IpAddr>() {
        policy.check_ip(ip, false)?;
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    // A host listed by name may resolve anywhere, as for the HTTP clients.
    let listed = policy.lists_url(url.as_str());
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((name, port))
        .await
        .map_err(|_| OutboundError::Dns)?
        .collect();
    if addresses.is_empty() {
        return Err(OutboundError::Dns);
    }
    for address in &addresses {
        policy.check_ip(address.ip(), listed)?;
    }
    Ok(addresses)
}

/// How long the server may take for one command.
const SMTP_TIMEOUT: Duration = Duration::from_secs(15);

/// After this the message itself is not sent any more. With what may follow, a send ends
/// within the lease of its delivery (`DELIVERY_LEASE`): one that takes longer would be
/// claimed again and mailed twice.
const SMTP_DEADLINE: Duration = Duration::from_secs(60);

/// Send `text` to the server at `addresses` (from [`vetted_addresses`], tried in
/// order), with TLS checked against the configured host name. This is the flow of
/// lettre's `SmtpTransport` without its name lookup and with a deadline: connect,
/// STARTTLS when required, authenticate, send.
pub fn send(
    settings: &Settings,
    credential: &Credential,
    text: &str,
    addresses: &[SocketAddr],
) -> Result<(), SendError> {
    send_within(
        settings,
        credential,
        text,
        addresses,
        SMTP_TIMEOUT,
        SMTP_DEADLINE,
    )
}

fn send_within(
    settings: &Settings,
    credential: &Credential,
    text: &str,
    addresses: &[SocketAddr],
    timeout: Duration,
    deadline: Duration,
) -> Result<(), SendError> {
    let started = Instant::now();
    let on_time = || {
        if started.elapsed() < deadline {
            return Ok(());
        }
        Err(SendError {
            message: "SMTP delivery failed: the server answers too slowly".into(),
            retryable: true,
        })
    };
    let mut builder = Message::builder()
        .from(settings.from.clone())
        .subject(settings.subject.clone());
    for mailbox in &settings.to {
        builder = builder.to(mailbox.clone());
    }
    for mailbox in &settings.cc {
        builder = builder.cc(mailbox.clone());
    }
    for mailbox in &settings.bcc {
        builder = builder.bcc(mailbox.clone());
    }
    if let Some(reply_to) = &settings.reply_to {
        builder = builder.reply_to(reply_to.clone());
    }
    let email = builder
        .header(ContentType::TEXT_PLAIN)
        .body(text.to_string())
        .map_err(|error| SendError {
            message: format!("could not build the email: {error}"),
            retryable: false,
        })?;

    let parameters = match settings.security {
        Security::None => None,
        Security::Starttls | Security::Tls => {
            Some(tls_parameters(&settings.host).map_err(|message| SendError {
                message,
                retryable: false,
            })?)
        }
    };
    let wrapper = parameters
        .as_ref()
        .filter(|_| settings.security == Security::Tls);
    let hello = ClientId::default();
    let credentials = Credentials::new(credential.username.clone(), credential.password.clone());
    let mut opened = Err(SendError {
        message: "SMTP delivery failed: no address to connect to".into(),
        retryable: true,
    });
    for address in addresses {
        on_time()?;
        opened = SmtpConnection::connect(address, Some(timeout), &hello, wrapper, None)
            .map_err(smtp_error);
        if opened.is_ok() {
            break;
        }
    }
    let mut connection = opened?;
    if let (Security::Starttls, Some(parameters)) = (settings.security, &parameters) {
        connection
            .starttls(parameters, &hello)
            .map_err(smtp_error)?;
    }
    connection
        .auth(DEFAULT_MECHANISMS, &credentials)
        .map_err(smtp_error)?;
    let sent = transmit(
        &mut connection,
        email.envelope(),
        &email.formatted(),
        on_time,
    );
    connection.abort();
    sent
}

/// `SmtpConnection::send`, but the message is only handed over while `on_time` holds.
fn transmit(
    connection: &mut SmtpConnection,
    envelope: &Envelope,
    email: &[u8],
    on_time: impl Fn() -> Result<(), SendError>,
) -> Result<(), SendError> {
    let mut options = vec![];
    // The body is 7-bit whatever the text is; only an address can need more.
    if envelope
        .to()
        .iter()
        .chain(envelope.from())
        .any(|address| !AsRef::<str>::as_ref(address).is_ascii())
    {
        if !connection
            .server_info()
            .supports_feature(Extension::SmtpUtfEight)
        {
            return Err(SendError {
                message: "SMTP delivery failed: the server does not accept addresses outside ASCII"
                    .into(),
                retryable: false,
            });
        }
        options.push(MailParameter::SmtpUtfEight);
    }
    connection
        .command(Mail::new(envelope.from().cloned(), options))
        .map_err(smtp_error)?;
    for to in envelope.to() {
        on_time()?;
        connection
            .command(Rcpt::new(to.clone(), vec![]))
            .map_err(smtp_error)?;
    }
    on_time()?;
    connection.command(Data).map_err(smtp_error)?;
    connection.message(email).map_err(smtp_error)?;
    Ok(())
}

fn smtp_error(error: lettre::transport::smtp::Error) -> SendError {
    let retryable = !(error.is_permanent() || error.is_client() || error.is_tls());
    let status = error
        .status()
        .map(|code| format!(" (SMTP {})", code))
        .unwrap_or_default();
    SendError {
        message: format!("SMTP delivery failed{status}: {error}"),
        retryable,
    }
}

fn tls_parameters(host: &str) -> Result<TlsParameters, String> {
    let mut builder = TlsParameters::builder(host.to_string());
    for block in orbit_security::custom_ca_certificates() {
        if let Ok(certificate) = Certificate::from_pem(&block) {
            builder = builder.add_root_certificate(certificate);
        }
    }
    builder
        .build()
        .map_err(|error| format!("could not build SMTP TLS parameters: {error}"))
}

/// Validate an SMTP config at save time without connecting.
pub fn validate_config(config: &serde_json::Value) -> Result<(), String> {
    Settings::parse(config).map(|_| ())
}

/// Validate a write-only SMTP credential at save time.
pub fn validate_credential(secret: &str) -> Result<(), String> {
    Credential::parse(secret).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn settings(port: u16) -> Settings {
        Settings::parse(&serde_json::json!({
            "host": "127.0.0.1",
            "port": port,
            "security": "none",
            "from": "orbit@example.test",
            "to": ["ops@example.test"],
            "cc": ["lead@example.test"],
            "bcc": ["audit@example.test"],
            "subject": "Run finished"
        }))
        .unwrap()
    }

    #[test]
    fn config_requires_recipients_and_valid_mailboxes() {
        let missing = Settings::parse(&serde_json::json!({
            "host": "mail.example.test",
            "from": "orbit@example.test",
            "to": []
        }));
        assert!(missing.unwrap_err().contains("recipient"));
        let bad = Settings::parse(&serde_json::json!({
            "host": "mail.example.test",
            "from": "not-an-address",
            "to": ["ops@example.test"]
        }));
        assert!(bad.unwrap_err().contains("from"));
        let ok = Settings::parse(&serde_json::json!({
            "host": "mail.example.test",
            "from": "orbit@example.test",
            "to": "ops@example.test",
            "security": "starttls"
        }))
        .unwrap();
        assert_eq!(ok.port, 587);
        assert_eq!(ok.to.len(), 1);
    }

    #[test]
    fn credential_is_json_and_requires_both_fields() {
        assert!(Credential::parse(r#"{"username":"u","password":"p"}"#).is_ok());
        assert!(Credential::parse(r#"{"username":"","password":"p"}"#).is_err());
        assert!(Credential::parse("u:p").is_err());
    }

    #[test]
    fn sends_one_plain_text_message() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let received_for_thread = received.clone();
        let recipients = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recipients_for_thread = recipients.clone();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"220 test ESMTP\r\n").unwrap();
            let mut body = String::new();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                if in_data {
                    if line == ".\r\n" {
                        in_data = false;
                        *received_for_thread.lock().unwrap() = body.clone();
                        stream.write_all(b"250 queued\r\n").unwrap();
                    } else {
                        body.push_str(&line);
                    }
                    continue;
                }
                let command = line.trim_end().to_ascii_uppercase();
                if command.starts_with("EHLO") || command.starts_with("HELO") {
                    stream
                        .write_all(b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n")
                        .unwrap();
                } else if command.starts_with("AUTH") {
                    stream
                        .write_all(b"235 authentication successful\r\n")
                        .unwrap();
                } else if command.starts_with("MAIL FROM") || command.starts_with("RCPT TO") {
                    if command.starts_with("RCPT TO") {
                        recipients_for_thread
                            .lock()
                            .unwrap()
                            .push(line.trim_end().to_ascii_lowercase());
                    }
                    stream.write_all(b"250 OK\r\n").unwrap();
                } else if command.starts_with("DATA") {
                    in_data = true;
                    stream.write_all(b"354 send data\r\n").unwrap();
                } else if command.starts_with("QUIT") {
                    stream.write_all(b"221 bye\r\n").unwrap();
                    break;
                } else {
                    stream.write_all(b"250 OK\r\n").unwrap();
                }
            }
            *received_for_thread.lock().unwrap() = body;
        });

        let credential = Credential {
            username: "orbit".into(),
            password: "secret".into(),
        };
        // The connection goes to the vetted address. The configured name is used for
        // TLS only and never looked up: `.invalid` does not resolve.
        let mut settings = settings(port);
        settings.host = "smtp.invalid".into();
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        send(&settings, &credential, "result text", &[address]).unwrap();
        let message = received.lock().unwrap().clone();
        assert!(message.contains("Subject: Run finished"));
        assert!(message.contains("result text"));
        // Each address in its own header, once; the Bcc address in no header at all.
        let headers = message.split("\r\n\r\n").next().unwrap();
        assert!(headers.contains("To: ops@example.test\r\n"), "{headers}");
        assert!(headers.contains("Cc: lead@example.test\r\n"), "{headers}");
        assert_eq!(headers.matches("lead@example.test").count(), 1, "{headers}");
        assert!(!headers.contains("audit@example.test"), "{headers}");
        // Every address, the Bcc one included, is still a recipient of the envelope.
        let mut envelope = recipients.lock().unwrap().clone();
        envelope.sort();
        assert_eq!(
            envelope,
            [
                "rcpt to:<audit@example.test>",
                "rcpt to:<lead@example.test>",
                "rcpt to:<ops@example.test>"
            ]
        );
    }

    /// A server that accepts the connection and says nothing, or little, is given up in
    /// time, without the message.
    #[test]
    fn a_slow_server_is_given_up_without_sending() {
        let credential = Credential {
            username: "orbit".into(),
            password: "secret".into(),
        };
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = silent.local_addr().unwrap();
        let short = Duration::from_millis(100);
        let error = send_within(
            &settings(address.port()),
            &credential,
            "text",
            &[address],
            short,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(error.retryable, "{}", error.message);

        // Every command is answered in time, but together they take too long.
        let slow = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = slow.local_addr().unwrap();
        let seen = std::thread::spawn(move || {
            let (mut stream, _) = slow.accept().unwrap();
            let reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"220 test ESMTP\r\n").unwrap();
            let mut seen = Vec::new();
            for line in reader.lines().map_while(Result::ok) {
                std::thread::sleep(Duration::from_millis(60));
                let reply: &[u8] = match line.get(..4) {
                    Some("EHLO") => b"250-test\r\n250 AUTH PLAIN\r\n",
                    Some("AUTH") => b"235 ok\r\n",
                    _ => b"250 ok\r\n",
                };
                seen.push(line);
                if stream.write_all(reply).is_err() {
                    break;
                }
            }
            seen
        });
        let error = send_within(
            &settings(address.port()),
            &credential,
            "text",
            &[address],
            Duration::from_secs(5),
            Duration::from_millis(150),
        )
        .unwrap_err();
        assert!(error.message.contains("too slowly"), "{}", error.message);
        assert!(error.retryable);
        let seen = seen.join().unwrap();
        assert!(!seen.iter().any(|line| line == "DATA"), "{seen:?}");
    }

    /// The SMTP host is resolved once, through the outbound policy, and the addresses
    /// it returns are the ones `send` connects to.
    #[tokio::test]
    async fn the_host_is_resolved_once_through_the_outbound_policy() {
        let strict = OutboundPolicy::new(false, "");
        let loopback = OutboundPolicy::new(false, "127.0.0.1");
        assert!(matches!(
            vetted_addresses("127.0.0.1", 25, &strict).await,
            Err(OutboundError::Blocked)
        ));
        assert_eq!(
            vetted_addresses("127.0.0.1", 2525, &loopback)
                .await
                .unwrap(),
            [SocketAddr::from(([127, 0, 0, 1], 2525))]
        );
        assert!(matches!(
            vetted_addresses("169.254.169.254", 25, &loopback).await,
            Err(OutboundError::Blocked)
        ));
        // A name is resolved here, and each of its addresses is checked.
        assert!(matches!(
            vetted_addresses("localhost", 25, &strict).await,
            Err(OutboundError::Blocked)
        ));
        let listed = OutboundPolicy::new(false, "localhost");
        let addresses = vetted_addresses("localhost", 2525, &listed).await.unwrap();
        assert!(!addresses.is_empty());
        assert!(
            addresses
                .iter()
                .all(|address| address.ip().is_loopback() && address.port() == 2525),
            "{addresses:?}"
        );
    }
}
