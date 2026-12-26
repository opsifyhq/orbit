//! On-prem Exchange EWS client for ORBIT connectors: searches and reads mail and
//! attachments, and sends, replies to, forwards, marks read and moves messages.
//!
//! Supports the common on-prem credential shape: EWS URL plus domain, username and
//! password over HTTPS. Basic, NTLM and explicit ExchangeImpersonation are supported;
//! Kerberos/SPNEGO is not implemented.

use base64::Engine;
use orbit_contracts::CallError;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::Deserialize;
use serde_json::{json, Value};

const TYPES_NS: &str = "http://schemas.microsoft.com/exchange/services/2006/types";
const MESSAGES_NS: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";
const SOAP_NS: &str = "http://schemas.xmlsoap.org/soap/envelope/";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub ews_url: String,
    pub mailbox: String,
    #[serde(default)]
    pub allowed_folders: Vec<String>,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    #[serde(default = "default_max_attachment_bytes")]
    pub max_attachment_bytes: usize,
    /// Exact addresses, `*@domain` and `*` (explicitly any recipient). Empty denies sends.
    #[serde(default)]
    pub allowed_recipients: Vec<String>,
    /// `basic` (default) or `ntlm` for Exchange servers that reject Basic auth.
    #[serde(default)]
    pub auth_mode: AuthMode,
    /// `delegate` (default), `impersonation` or `own`.
    #[serde(default)]
    pub access_type: AccessType,
}

impl Config {
    /// The non-secret part of a connection.
    pub fn parse(config: &Value) -> Result<Self, String> {
        let config: Self = serde_json::from_value(config.clone())
            .map_err(|error| format!("invalid Exchange config: {error}"))?;
        let parsed_url = reqwest::Url::parse(config.ews_url.trim())
            .map_err(|_| "ewsUrl must be a valid HTTPS URL".to_string())?;
        if parsed_url.scheme() != "https" {
            return Err("ewsUrl must use HTTPS".into());
        }
        if config.mailbox.trim().is_empty() {
            return Err("mailbox is required".into());
        }
        Ok(config)
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    #[default]
    Basic,
    Ntlm,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AccessType {
    #[default]
    Delegate,
    Impersonation,
    Own,
}

fn default_max_results() -> usize {
    25
}
fn default_max_attachment_bytes() -> usize {
    10 * 1024 * 1024
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub domain: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .field("domain", &self.domain)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Auth(String),
    /// The call may have reached the server and got no usable answer.
    #[error("{0}")]
    Transport(String),
    /// The call did not leave, or was answered with a 4xx or a fault that says that
    /// Exchange did nothing ([`REFUSED_FAULTS`]).
    #[error("{0}")]
    Refused(String),
    /// A write that was sent and is not confirmed. Only [`ExchangeClient::submit`] and
    /// the reading of its answer make it, so a read before the write never does.
    #[error("{0}")]
    Unconfirmed(String),
    #[error("{0}")]
    Ews(String),
    /// The answer was larger than the limit, in bytes, set for the call.
    #[error("EWS response is larger than {0} bytes")]
    TooLarge(usize),
}

impl From<ExchangeError> for CallError {
    fn from(error: ExchangeError) -> Self {
        let message = error.to_string();
        match error {
            ExchangeError::Unconfirmed(_) => Self::unknown(message),
            ExchangeError::Auth(_) => Self::answered(401, message),
            _ => message.into(),
        }
    }
}

/// Largest EWS answer read for a call other than an attachment download.
const MAX_EWS_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Largest answer read for one attachment: its base64 at `max_attachment_bytes`, plus
/// room for the envelope and the attachment's other fields.
fn attachment_response_limit(max_attachment_bytes: usize) -> usize {
    max_attachment_bytes
        .div_ceil(3)
        .saturating_mul(4)
        .saturating_add(64 * 1024)
}

#[derive(Clone)]
pub struct ExchangeClient {
    config: Config,
    base64_auth: String,
    ntlm_user: String,
    ntlm_domain: String,
    ntlm_password: String,
    http: reqwest::Client,
    /// Checked before every call; the NTLM path also pins curl to the vetted addresses.
    policy: orbit_security::OutboundPolicy,
    /// EWS ids of the allowed folders, with well-known names resolved on first use and
    /// shared by clones. See [`Self::require_allowed_parent`].
    folder_ids: std::sync::Arc<tokio::sync::OnceCell<Vec<String>>>,
}

impl ExchangeClient {
    pub fn from_connection(config: &Value, credential: Option<String>) -> Result<Self, String> {
        Self::from_connection_with_policy(
            config,
            credential,
            orbit_security::OutboundPolicy::from_env(),
        )
    }

    pub fn from_connection_with_policy(
        config: &Value,
        credential: Option<String>,
        policy: orbit_security::OutboundPolicy,
    ) -> Result<Self, String> {
        let config = Config::parse(config)?;
        let credential = credential.ok_or("Exchange username/password credential is missing")?;
        let credentials: Credentials = serde_json::from_str(&credential).map_err(|_| {
            "Exchange credential must be JSON with username and password".to_string()
        })?;
        if credentials.username.trim().is_empty() || credentials.password.is_empty() {
            return Err("Exchange username and password must not be empty".into());
        }
        let (ntlm_domain, ntlm_user) = match credentials
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|domain| !domain.is_empty())
        {
            Some(domain) => (domain.to_string(), credentials.username.clone()),
            None => credentials
                .username
                .split_once('\\')
                .map(|(domain, user)| (domain.to_string(), user.to_string()))
                .unwrap_or_else(|| (String::new(), credentials.username.clone())),
        };
        let basic_user = if ntlm_domain.is_empty()
            || ntlm_user.contains('@')
            || credentials.username.contains('\\')
        {
            credentials.username.clone()
        } else {
            format!("{ntlm_domain}\\{ntlm_user}")
        };
        let base64_auth = base64::engine::general_purpose::STANDARD
            .encode(format!("{basic_user}:{}", credentials.password));
        Ok(Self {
            config,
            base64_auth,
            ntlm_user,
            ntlm_domain,
            ntlm_password: credentials.password,
            http: orbit_security::guarded_client_with_policy(
                std::time::Duration::from_secs(30),
                policy.clone(),
            ),
            policy,
            folder_ids: Default::default(),
        })
    }

    pub fn allowed_folders(&self) -> Vec<String> {
        let folders: Vec<String> = self
            .config
            .allowed_folders
            .iter()
            .map(|folder| folder_name(folder))
            .filter(|folder| !folder.is_empty())
            .collect();
        if folders.is_empty() {
            vec!["inbox".into()]
        } else {
            folders
        }
    }

    /// Whether a recipient is inside the configured send allowlist. `*` means every
    /// recipient is allowed; an empty list denies every send.
    pub fn recipient_allowed(&self, address: &str) -> bool {
        let address = address.trim().to_ascii_lowercase();
        if address.is_empty() {
            return false;
        }
        let Some((local, domain)) = address.rsplit_once('@') else {
            return false;
        };
        if local.is_empty() || domain.is_empty() {
            return false;
        }
        self.config.allowed_recipients.iter().any(|rule| {
            let rule = rule.trim().to_ascii_lowercase();
            if rule == "*" {
                return true;
            }
            if let Some(domain_rule) = rule.strip_prefix("*@") {
                return domain == domain_rule;
            }
            rule == address
        })
    }

    pub async fn test(&self) -> Result<(), ExchangeError> {
        for folder in &self.allowed_folders() {
            require_known_folder(folder)?;
        }
        let xml = self
            .call(&find_item_body("inbox", None, 1, false, None))
            .await?;
        match response_error(&xml) {
            Some(error) => Err(ExchangeError::Ews(error)),
            None => Ok(()),
        }
    }

    pub async fn invoke(&self, capability: &str, args: &Value) -> Result<Value, CallError> {
        let result = match capability {
            "mail.search" => self.search(args).await,
            "mail.get" => self.get(args).await,
            "mail.attachments.get" => self.attachment(args).await,
            "mail.send" => self.send(args).await,
            "mail.reply" => self.reply(args).await,
            "mail.forward" => self.forward(args).await,
            "mail.mark_read" | "mail.markRead" => self.mark_read(args).await,
            "mail.move" => self.move_item(args).await,
            other => return Err(format!("unsupported Exchange capability '{other}'").into()),
        };
        result.map_err(CallError::from)
    }

    /// The one call that changes something. Without a usable answer the change may have
    /// been made.
    async fn submit(&self, body: &str) -> Result<String, ExchangeError> {
        self.call(body).await.map_err(|error| match error {
            ExchangeError::Transport(_) | ExchangeError::TooLarge(_) => {
                ExchangeError::Unconfirmed(error.to_string())
            }
            other => other,
        })
    }

    async fn send(&self, args: &Value) -> Result<Value, ExchangeError> {
        let to = recipients(args, "to")?;
        let cc = recipients_optional(args, "cc")?;
        let bcc = recipients_optional(args, "bcc")?;
        for address in to.iter().chain(cc.iter()).chain(bcc.iter()) {
            if !self.recipient_allowed(address) {
                return Err(ExchangeError::Config(format!(
                    "recipient '{address}' is not in allowedRecipients"
                )));
            }
        }
        let subject = args
            .get("subject")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ExchangeError::Config("subject is required".into()))?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ExchangeError::Config("body is required".into()))?;
        let attachments = outgoing_attachments(args)?;
        let xml = self
            .submit(&create_message_body(
                &to,
                &cc,
                &bcc,
                subject,
                body,
                &attachments,
            ))
            .await?;
        let id = parse_create_item_result(&xml)?;
        Ok(json!({
            "id": id,
            "to": to,
            "cc": cc,
            "bcc": bcc,
            "subject": subject,
            "attachmentCount": attachments.len(),
        }))
    }

    async fn reply(&self, args: &Value) -> Result<Value, ExchangeError> {
        let item_id = required(args, "itemId")?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ExchangeError::Config("body is required".into()))?;
        let original = self.get(&json!({ "itemId": item_id })).await?;
        let sender = original["from"]["address"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ExchangeError::Config("original message has no sender".into()))?;
        let mut to = vec![sender.to_string()];
        let mut cc: Vec<String> = Vec::new();
        if args
            .get("replyAll")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            // The original's To recipients join the sender; its Cc recipients stay on Cc.
            // The agent's own mailbox is left out: it would read its own reply as new mail.
            for (field, list) in [("to", &mut to), ("cc", &mut cc)] {
                for address in original[field].as_array().into_iter().flatten() {
                    let Some(address) = address.as_str() else {
                        continue;
                    };
                    let known = |items: &[String]| {
                        items.iter().any(|item| item.eq_ignore_ascii_case(address))
                    };
                    if !address.eq_ignore_ascii_case(sender)
                        && !address.eq_ignore_ascii_case(&self.config.mailbox)
                        && !known(list)
                    {
                        list.push(address.to_string());
                    }
                }
            }
            cc.retain(|address| !to.iter().any(|item| item.eq_ignore_ascii_case(address)));
        }
        let subject = original["subject"].as_str().unwrap_or("").trim();
        let subject = if subject.to_ascii_lowercase().starts_with("re:") {
            subject.to_string()
        } else {
            format!("Re: {subject}")
        };
        self.send(&json!({ "to": to, "cc": cc, "subject": subject, "body": body }))
            .await
    }

    async fn forward(&self, args: &Value) -> Result<Value, ExchangeError> {
        let item_id = required(args, "itemId")?;
        let to = recipients(args, "to")?;
        let original = self.get(&json!({ "itemId": item_id })).await?;
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "---------- Forwarded message ----------\nFrom: {}\nSubject: {}\n\n{}",
                    original["from"]["address"].as_str().unwrap_or(""),
                    original["subject"].as_str().unwrap_or(""),
                    original["body"].as_str().unwrap_or("")
                )
            });
        // What GetItem reported is checked before anything is downloaded.
        for attachment in original["attachments"].as_array().into_iter().flatten() {
            if attachment["kind"] == "item" {
                return Err(ExchangeError::Config(format!(
                    "attachment '{}' is an Outlook item (a mail, contact or appointment), which cannot be forwarded",
                    attachment["name"].as_str().unwrap_or("")
                )));
            }
            let size = attachment["size"].as_u64().unwrap_or(0);
            if size > self.config.max_attachment_bytes as u64 {
                return Err(ExchangeError::Config(format!(
                    "attachment '{}' is {size} bytes; maxAttachmentBytes is {}",
                    attachment["name"].as_str().unwrap_or(""),
                    self.config.max_attachment_bytes
                )));
            }
        }
        let mut attachments = Vec::new();
        for attachment in original["attachments"].as_array().into_iter().flatten() {
            let Some(id) = attachment["id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            let downloaded = self.attachment(&json!({ "attachmentId": id })).await?;
            attachments.push(json!({
                "name": downloaded["name"],
                "contentType": downloaded["contentType"],
                "contentBase64": downloaded["contentBase64"],
            }));
        }
        let subject = original["subject"].as_str().unwrap_or("").trim();
        let subject = if subject.to_ascii_lowercase().starts_with("fwd:")
            || subject.to_ascii_lowercase().starts_with("fw:")
        {
            subject.to_string()
        } else {
            format!("Fwd: {subject}")
        };
        self.send(&json!({
            "to": to,
            "subject": subject,
            "body": body,
            "attachments": attachments
        }))
        .await
    }

    async fn mark_read(&self, args: &Value) -> Result<Value, ExchangeError> {
        let item_id = required(args, "itemId")?;
        self.require_item_in_allowed_folder(item_id).await?;
        let read = args.get("read").and_then(Value::as_bool).unwrap_or(true);
        let xml = self.submit(&update_read_body(item_id, read)).await?;
        if let Some(error) = parse_ews_error(&xml) {
            return Err(ExchangeError::Ews(error));
        }
        Ok(json!({ "id": item_id, "read": read }))
    }

    async fn move_item(&self, args: &Value) -> Result<Value, ExchangeError> {
        let item_id = required(args, "itemId")?;
        let folder = args
            .get("folder")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(folder_name)
            .ok_or_else(|| ExchangeError::Config("folder is required".into()))?;
        require_known_folder(&folder)?;
        if !self.allowed_folders().contains(&folder) {
            return Err(ExchangeError::Config(format!(
                "folder '{folder}' is not in allowedFolders"
            )));
        }
        self.require_item_in_allowed_folder(item_id).await?;
        let xml = self.submit(&move_item_body(item_id, &folder)).await?;
        if let Some(error) = parse_ews_error(&xml) {
            return Err(ExchangeError::Ews(error));
        }
        Ok(json!({ "id": item_id, "folder": folder }))
    }

    async fn search(&self, args: &Value) -> Result<Value, ExchangeError> {
        let folder = args
            .get("folder")
            .and_then(Value::as_str)
            .map(folder_name)
            .unwrap_or_else(|| "inbox".into());
        require_known_folder(&folder)?;
        if !self.allowed_folders().contains(&folder) {
            return Err(ExchangeError::Config(format!(
                "folder '{folder}' is not in allowedFolders"
            )));
        }
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(25)
            .min(self.config.max_results.max(1));
        let unread_only = args
            .get("unreadOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let received_after = args
            .get("receivedAfter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let xml = self
            .call(&find_item_body(
                &folder,
                query,
                limit,
                unread_only,
                received_after,
            ))
            .await?;
        parse_find_items(&xml, limit)
    }

    /// Read a message in an allowed folder. `mail.reply` and `mail.forward` read the
    /// original through here, so they are bound to the allowed folders as well.
    async fn get(&self, args: &Value) -> Result<Value, ExchangeError> {
        let item_id = required(args, "itemId")?;
        let xml = self.call(&get_item_body(item_id)).await?;
        self.require_allowed_parent(&xml).await?;
        parse_get_item(&xml)
    }

    /// Refuse a message outside the allowed folders before acting on it: an item id can
    /// come from anywhere (a message body, another tool), not only from `mail.search`.
    async fn require_item_in_allowed_folder(&self, item_id: &str) -> Result<(), ExchangeError> {
        let xml = self.call(&item_parent_body(item_id)).await?;
        self.require_allowed_parent(&xml).await
    }

    /// Check the `ParentFolderId` of a GetItem response against the allowed folders.
    async fn require_allowed_parent(&self, xml: &str) -> Result<(), ExchangeError> {
        let Some(parent) = parse_parent_folder_id(xml) else {
            return Err(ExchangeError::Ews(parse_ews_error(xml).unwrap_or_else(
                || "EWS did not report the message's folder".into(),
            )));
        };
        if self.allowed_folder_ids().await?.contains(&parent) {
            Ok(())
        } else {
            Err(ExchangeError::Config(
                "the message is not in an allowed folder (allowedFolders)".into(),
            ))
        }
    }

    /// The allowed folders as EWS ids, resolved once per client. Each allowed folder, a
    /// well-known name (`inbox`, ...) or a configured id, is looked up with its own
    /// GetFolder, and the ids EWS returns are compared: a configured id may be in another
    /// form than the `ParentFolderId` EWS reports. A folder the mailbox or the server
    /// version lacks is left out without failing the others. A transport error is
    /// returned and the lookup is tried again on the next call.
    async fn allowed_folder_ids(&self) -> Result<&Vec<String>, ExchangeError> {
        self.folder_ids
            .get_or_try_init(|| async {
                let mut ids = Vec::new();
                let mut last_error = None;
                for name in &self.allowed_folders() {
                    // It must not fail the tools for the other folders of the list.
                    if let Err(error) = require_known_folder(name) {
                        last_error = Some(error.to_string());
                        continue;
                    }
                    let xml = self.call(&get_folder_body(name)).await?;
                    let resolved = parse_folder_ids(&xml);
                    if resolved.is_empty() {
                        last_error = parse_ews_error(&xml);
                    }
                    ids.extend(resolved);
                }
                if ids.is_empty() {
                    return Err(ExchangeError::Ews(last_error.unwrap_or_else(|| {
                        "EWS did not resolve any allowed folder".into()
                    })));
                }
                Ok(ids)
            })
            .await
    }

    /// Download one attachment. The answer read is capped near `maxAttachmentBytes`, and
    /// the size EWS declares (or the length of the content) is checked before decoding.
    async fn attachment(&self, args: &Value) -> Result<Value, ExchangeError> {
        let attachment_id = required(args, "attachmentId")?;
        let max = self.config.max_attachment_bytes;
        let too_large = |size: String| {
            ExchangeError::Config(format!(
                "attachment is {size} bytes; maxAttachmentBytes is {max}"
            ))
        };
        let xml = match self
            .call_limited(
                &get_attachment_body(attachment_id),
                attachment_response_limit(max),
            )
            .await
        {
            Err(ExchangeError::TooLarge(_)) => return Err(too_large("more than".into())),
            other => other?,
        };
        if let Some(error) = response_error(&xml) {
            return Err(ExchangeError::Ews(error));
        }
        let attachment = parse_attachment(&xml)?;
        if let Some(declared) = attachment.size.filter(|size| *size > max as u64) {
            return Err(too_large(declared.to_string()));
        }
        // Base64 decodes to at most three bytes per four characters.
        if attachment.content_base64.len() / 4 * 3 > max.saturating_add(3) {
            return Err(too_large("more than".into()));
        }
        let content = base64::engine::general_purpose::STANDARD
            .decode(attachment.content_base64.trim())
            .map_err(|_| ExchangeError::Ews("EWS attachment content is not valid base64".into()))?;
        let size = content.len();
        if size > max {
            return Err(too_large(size.to_string()));
        }
        Ok(json!({
            "name": attachment.name,
            "contentType": attachment.content_type,
            "size": size,
            "contentBase64": base64::engine::general_purpose::STANDARD.encode(content),
        }))
    }

    async fn call(&self, body: &str) -> Result<String, ExchangeError> {
        self.call_limited(body, MAX_EWS_RESPONSE_BYTES).await
    }

    /// One EWS call whose answer is read up to `limit` bytes ([`ExchangeError::TooLarge`]
    /// past that).
    async fn call_limited(&self, body: &str, limit: usize) -> Result<String, ExchangeError> {
        let vetted = orbit_security::resolve_outbound_url(&self.config.ews_url, &self.policy)
            .await
            .map_err(|error| ExchangeError::Config(format!("EWS URL refused: {error}")))?;
        let impersonation = match self.config.access_type {
            AccessType::Impersonation => format!(
                r#"<t:ExchangeImpersonation><t:ConnectingSID><t:PrimarySmtpAddress>{}</t:PrimarySmtpAddress></t:ConnectingSID></t:ExchangeImpersonation>"#,
                xml_escape(&self.config.mailbox)
            ),
            AccessType::Delegate | AccessType::Own => String::new(),
        };
        let envelope = soap_envelope(body, &impersonation);
        if self.config.auth_mode == AuthMode::Ntlm {
            return self.call_ntlm(&envelope, vetted, limit).await;
        }
        let mut request = self
            .http
            .post(&self.config.ews_url)
            .header("Authorization", format!("Basic {}", self.base64_auth))
            // Delegate access is routed by the target mailbox; Exchange uses this header
            // for affinity. It is harmless for an own mailbox.
            .header("X-AnchorMailbox", &self.config.mailbox)
            .header("Content-Type", "text/xml; charset=utf-8")
            .header("Accept", "text/xml");
        if let Some(action) = soap_action(&envelope) {
            request = request.header("SOAPAction", format!("\"{action}\""));
        }
        let response = request.body(envelope).send().await.map_err(|error| {
            let message = orbit_security::describe_request_error(&error);
            if orbit_security::never_sent(&error) {
                ExchangeError::Refused(message)
            } else {
                ExchangeError::Transport(message)
            }
        })?;
        let status = response.status();
        let text = if status.is_success() {
            read_capped(response, limit).await?
        } else {
            // Only for the reason of the failure: the status counts without it too.
            read_capped(response, MAX_FAULT_BYTES)
                .await
                .unwrap_or_default()
        };
        let text = String::from_utf8_lossy(&text).into_owned();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(ExchangeError::Auth(
                "EWS authentication failed; check the domain, username and password (Basic auth must be enabled)"
                    .into(),
            ));
        }
        if !status.is_success() {
            return Err(http_error(status.as_u16(), &text));
        }
        Ok(text)
    }
    /// NTLM through curl, which resolves the host itself: `pinned` holds the addresses
    /// that passed the outbound policy, and curl is held to them (DNS rebinding).
    async fn call_ntlm(
        &self,
        envelope: &str,
        pinned: Vec<std::net::SocketAddr>,
        limit: usize,
    ) -> Result<String, ExchangeError> {
        use std::io::Write;
        let envelope = envelope.to_string();
        let url = self.config.ews_url.clone();
        let user = if self.ntlm_domain.is_empty() {
            self.ntlm_user.clone()
        } else {
            format!("{}\\{}", self.ntlm_domain, self.ntlm_user)
        };
        let password = self.ntlm_password.clone();
        let mailbox = self.config.mailbox.clone();
        let ca = std::env::var("SSL_CERT_FILE")
            .or_else(|_| std::env::var("REQUESTS_CA_BUNDLE"))
            .or_else(|_| std::env::var("NODE_EXTRA_CA_CERTS"))
            .ok()
            .filter(|path| !path.trim().is_empty());
        let binary = std::env::var_os("ORBIT_CURL_BIN").unwrap_or_else(|| "curl".into());
        tokio::task::spawn_blocking(move || {
            let mut file = tempfile::NamedTempFile::new().map_err(|error| {
                ExchangeError::Refused(format!("could not create curl config: {error}"))
            })?;
            let config = ntlm_curl_config(&NtlmRequest {
                url: &url,
                user: &user,
                password: &password,
                mailbox: &mailbox,
                action: soap_action(&envelope),
                ca: ca.as_deref(),
                pinned: &pinned,
            });
            file.write_all(config.as_bytes()).map_err(|error| {
                ExchangeError::Refused(format!("could not write curl config: {error}"))
            })?;
            let (body, status) =
                run_curl(ntlm_curl_command(&binary, file.path()), &envelope, limit)?;
            match status {
                200..=299 => Ok(body),
                401 | 403 => Err(ExchangeError::Auth(
                    "EWS NTLM authentication failed; check the domain, username and password"
                        .into(),
                )),
                _ => Err(http_error(status, &body)),
            }
        })
        .await
        .map_err(|error| ExchangeError::Transport(format!("NTLM task failed: {error}")))?
    }
}

/// Largest body read of an answer that is no success.
const MAX_FAULT_BYTES: usize = 64 * 1024;

/// Fault codes for a request that Exchange refused before it did anything. Other codes
/// (a time-out, an internal error) say nothing about a send that was under way.
const REFUSED_FAULTS: [&str; 4] = [
    "ErrorSchemaValidation",
    "ErrorInvalidRequest",
    "ErrorImpersonateUserDenied",
    "ErrorImpersonationDenied",
];

/// An answer that is no success and no sign-in problem. Exchange explains a refused
/// request in a SOAP fault, which it sends with status 500.
fn http_error(status: u16, body: &str) -> ExchangeError {
    let name = reqwest::StatusCode::from_u16(status).map_or(status.to_string(), |s| s.to_string());
    let mut message = format!("EWS returned HTTP {name}");
    let code = element_text(body, "ResponseCode");
    if let Some(code) = &code {
        let reason = element_text(body, "faultstring").unwrap_or_default();
        message = format!("{message}: {code} {reason}").trim_end().to_string();
    }
    let refused = code.is_some_and(|code| REFUSED_FAULTS.contains(&code.as_str()));
    match status {
        _ if refused => ExchangeError::Refused(message),
        400..=499 => ExchangeError::Refused(message),
        _ => ExchangeError::Transport(message),
    }
}

/// Reads a response body up to `limit` bytes; [`ExchangeError::TooLarge`] past that.
async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ExchangeError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(ExchangeError::TooLarge(limit));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ExchangeError::Transport(orbit_security::describe_request_error(&error)))?
    {
        if body.len() + chunk.len() > limit {
            return Err(ExchangeError::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Variables curl may see: the search path and the CA bundle settings it reads itself.
const CURL_ENVIRONMENT: [&str; 4] = ["PATH", "SSL_CERT_FILE", "SSL_CERT_DIR", "CURL_CA_BUNDLE"];

/// The curl command for one NTLM call with the config at `config`. `-q` comes first so
/// curl reads no `~/.curlrc`, no proxy is used for any host, and the environment holds
/// only [`CURL_ENVIRONMENT`]: a curlrc or a proxy variable (`HTTPS_PROXY`, `ALL_PROXY`)
/// could otherwise route the call around the pinned addresses.
fn ntlm_curl_command(binary: &std::ffi::OsStr, config: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(binary);
    command
        .arg("-q")
        .arg("--config")
        .arg(config)
        .arg("--noproxy")
        .arg("*")
        .arg("--silent")
        .arg("--show-error")
        .arg("--connect-timeout")
        .arg("10")
        .arg("--max-time")
        .arg("30")
        .arg("--write-out")
        .arg("\n%{http_code}")
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for name in CURL_ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// Runs curl with `envelope` on stdin and returns the body and the HTTP status it wrote.
/// At most `limit` bytes of body are read: past that curl is killed and the call fails
/// with [`ExchangeError::TooLarge`].
fn run_curl(
    mut command: std::process::Command,
    envelope: &str,
    limit: usize,
) -> Result<(String, u16), ExchangeError> {
    use std::io::{Read, Write};
    /// `--write-out` appends a newline and the three-digit status.
    const STATUS_BYTES: usize = 8;
    const STDERR_KEPT: u64 = 16 * 1024;
    let mut child = command
        .spawn()
        .map_err(|error| ExchangeError::Refused(format!("could not start curl: {error}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(envelope.as_bytes()).map_err(|error| {
            ExchangeError::Transport(format!("could not write EWS request: {error}"))
        })?;
    }
    // stderr is drained on its own thread so a chatty curl cannot block on it.
    let stderr = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let mut limited = stderr.take(STDERR_KEPT);
            let _ = limited.read_to_end(&mut kept);
            let _ = std::io::copy(&mut limited.into_inner(), &mut std::io::sink());
            kept
        })
    });
    let mut stdout = Vec::new();
    if let Some(out) = child.stdout.take() {
        out.take((limit + STATUS_BYTES + 1) as u64)
            .read_to_end(&mut stdout)
            .map_err(|error| ExchangeError::Transport(format!("could not read curl: {error}")))?;
    }
    if stdout.len() > limit + STATUS_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ExchangeError::TooLarge(limit));
    }
    let status = child
        .wait()
        .map_err(|error| ExchangeError::Transport(format!("could not run curl: {error}")))?;
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let message = format!(
            "curl failed ({}): {}",
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&stderr).trim()
        );
        // 6 and 7: the host was not found or did not accept a connection.
        return Err(match status.code() {
            Some(6 | 7) => ExchangeError::Refused(message),
            _ => ExchangeError::Transport(message),
        });
    }
    let stdout = String::from_utf8_lossy(&stdout);
    let (body, code) = stdout.rsplit_once('\n').unwrap_or((stdout.as_ref(), ""));
    if body.len() > limit {
        return Err(ExchangeError::TooLarge(limit));
    }
    Ok((body.to_string(), code.trim().parse::<u16>().unwrap_or(0)))
}

fn soap_envelope(body: &str, impersonation: &str) -> String {
    // Both `t` and `m` must be in scope for the Body. Declaring `t` only on
    // RequestServerVersion leaves every Body prefix unbound, which Exchange rejects
    // with HTTP 400 before it processes the SOAP operation.
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="{SOAP_NS}" xmlns:t="{TYPES_NS}" xmlns:m="{MESSAGES_NS}"><s:Header>{impersonation}<t:RequestServerVersion Version="Exchange2013"/></s:Header><s:Body>{body}</s:Body></s:Envelope>"#
    )
}

fn soap_action(xml: &str) -> Option<&'static str> {
    let rest = xml.split_once("<m:")?.1;
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    match &rest[..end] {
        "FindItem" => Some("http://schemas.microsoft.com/exchange/services/2006/messages/FindItem"),
        "GetItem" => Some("http://schemas.microsoft.com/exchange/services/2006/messages/GetItem"),
        "GetFolder" => {
            Some("http://schemas.microsoft.com/exchange/services/2006/messages/GetFolder")
        }
        "GetAttachment" => {
            Some("http://schemas.microsoft.com/exchange/services/2006/messages/GetAttachment")
        }
        "CreateItem" => {
            Some("http://schemas.microsoft.com/exchange/services/2006/messages/CreateItem")
        }
        "UpdateItem" => {
            Some("http://schemas.microsoft.com/exchange/services/2006/messages/UpdateItem")
        }
        "MoveItem" => Some("http://schemas.microsoft.com/exchange/services/2006/messages/MoveItem"),
        _ => None,
    }
}

/// What goes into the curl config of one NTLM call.
struct NtlmRequest<'a> {
    url: &'a str,
    user: &'a str,
    password: &'a str,
    mailbox: &'a str,
    action: Option<&'a str>,
    ca: Option<&'a str>,
    /// Vetted addresses of the URL's host; empty for an address-literal host.
    pinned: &'a [std::net::SocketAddr],
}

/// The curl config for one NTLM call. With a host name, `resolve` pins curl to the
/// addresses the outbound policy passed, so curl does not look the name up again.
fn ntlm_curl_config(request: &NtlmRequest<'_>) -> String {
    let mut config = String::new();
    config.push_str(&format!("url = \"{}\"\n", curl_escape(request.url)));
    let host = reqwest::Url::parse(request.url).ok().and_then(|url| {
        let port = url.port_or_known_default()?;
        let name = url.host_str()?.to_string();
        let literal = name.trim_start_matches('[').trim_end_matches(']');
        literal
            .parse::<std::net::IpAddr>()
            .is_err()
            .then_some((name, port))
    });
    if let Some((name, port)) = host.filter(|_| !request.pinned.is_empty()) {
        let addresses = request
            .pinned
            .iter()
            .map(|addr| match addr.ip() {
                std::net::IpAddr::V4(ip) => ip.to_string(),
                std::net::IpAddr::V6(ip) => format!("[{ip}]"),
            })
            .collect::<Vec<_>>()
            .join(",");
        config.push_str(&format!(
            "resolve = \"{}\"\n",
            curl_escape(&format!("{name}:{port}:{addresses}"))
        ));
    }
    config.push_str("request = \"POST\"\nhttp1.1\nntlm\n");
    config.push_str(&format!(
        "user = \"{}\"\n",
        curl_escape(&format!("{}:{}", request.user, request.password))
    ));
    config.push_str("header = \"Content-Type: text/xml; charset=utf-8\"\n");
    config.push_str("header = \"Accept: text/xml\"\n");
    config.push_str(&format!(
        "header = \"X-AnchorMailbox: {}\"\n",
        curl_escape(request.mailbox)
    ));
    if let Some(action) = request.action {
        config.push_str(&format!("header = \"SOAPAction: \\\"{action}\\\"\"\n"));
    }
    config.push_str("data-binary = \"@-\"\n");
    if let Some(ca) = request.ca {
        config.push_str(&format!("cacert = \"{}\"\n", curl_escape(ca)));
    }
    config
}

fn curl_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, ExchangeError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ExchangeError::Config(format!("{key} is required")))
}

fn recipients(args: &Value, key: &str) -> Result<Vec<String>, ExchangeError> {
    let values = recipient_values(args, key)?;
    if values.is_empty() {
        return Err(ExchangeError::Config(format!(
            "{key} requires at least one recipient"
        )));
    }
    Ok(values)
}

fn recipients_optional(args: &Value, key: &str) -> Result<Vec<String>, ExchangeError> {
    recipient_values(args, key)
}

fn recipient_values(args: &Value, key: &str) -> Result<Vec<String>, ExchangeError> {
    let Some(value) = args.get(key) else {
        return Ok(Vec::new());
    };
    let values: Vec<String> = match value {
        Value::String(value) => vec![value.clone()],
        Value::Array(values) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| ExchangeError::Config(format!("{key} must contain strings")))
            })
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(ExchangeError::Config(format!(
                "{key} must be a string or array"
            )))
        }
    };
    Ok(values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect())
}

fn outgoing_attachments(args: &Value) -> Result<Vec<Value>, ExchangeError> {
    let Some(value) = args.get("attachments") else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or_else(|| ExchangeError::Config("attachments must be an array".into()))?;
    let mut total = 0usize;
    for attachment in values {
        let name = attachment
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let content = attachment
            .get("contentBase64")
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.is_empty() || content.is_empty() {
            return Err(ExchangeError::Config(
                "each attachment needs name and contentBase64".into(),
            ));
        }
        total += content.len();
    }
    if total > 25 * 1024 * 1024 {
        return Err(ExchangeError::Config("attachments exceed 25 MiB".into()));
    }
    Ok(values.clone())
}

/// The EWS schema fixes the order of the elements: Attachments right after Body.
fn create_message_body(
    to: &[String],
    cc: &[String],
    bcc: &[String],
    subject: &str,
    body: &str,
    attachments: &[Value],
) -> String {
    let recipients = |values: &[String]| {
        values
            .iter()
            .map(|address| {
                format!(
                    r#"<t:Mailbox><t:EmailAddress>{}</t:EmailAddress></t:Mailbox>"#,
                    xml_escape(address)
                )
            })
            .collect::<String>()
    };
    let cc_xml = if cc.is_empty() {
        String::new()
    } else {
        format!("<t:CcRecipients>{}</t:CcRecipients>", recipients(cc))
    };
    let bcc_xml = if bcc.is_empty() {
        String::new()
    } else {
        format!("<t:BccRecipients>{}</t:BccRecipients>", recipients(bcc))
    };
    let attachment_xml = if attachments.is_empty() {
        String::new()
    } else {
        let items = attachments
            .iter()
            .map(|attachment| {
                format!(
                    r#"<t:FileAttachment><t:Name>{}</t:Name><t:ContentType>{}</t:ContentType><t:Content>{}</t:Content></t:FileAttachment>"#,
                    xml_escape(attachment.get("name").and_then(Value::as_str).unwrap_or("")),
                    xml_escape(
                        attachment
                            .get("contentType")
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream")
                    ),
                    attachment
                        .get("contentBase64")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )
            })
            .collect::<String>();
        format!("<t:Attachments>{items}</t:Attachments>")
    };
    format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy"><m:SavedItemFolderId><t:DistinguishedFolderId Id="sentitems"/></m:SavedItemFolderId><m:Items><t:Message><t:Subject>{}</t:Subject><t:Body BodyType="Text">{}</t:Body>{attachment_xml}<t:ToRecipients>{}</t:ToRecipients>{cc_xml}{bcc_xml}</t:Message></m:Items></m:CreateItem>"#,
        xml_escape(subject),
        xml_escape(body),
        recipients(to)
    )
}

fn update_read_body(item_id: &str, read: bool) -> String {
    format!(
        r#"<m:UpdateItem ConflictResolution="AlwaysOverwrite" MessageDisposition="SaveOnly"><m:ItemChanges><t:ItemChange><t:ItemId Id="{}"/><t:Updates><t:SetItemField><t:FieldURI FieldURI="message:IsRead"/><t:Message><t:IsRead>{read}</t:IsRead></t:Message></t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>"#,
        xml_escape(item_id)
    )
}

/// Well-known folders, addressed by `DistinguishedFolderId`.
const DISTINGUISHED_FOLDERS: [&str; 5] = ["inbox", "sentitems", "drafts", "deleteditems", "outbox"];

/// Refuse the name `archive`, which was offered before: EWS has no well-known folder of
/// that name.
fn require_known_folder(folder: &str) -> Result<(), ExchangeError> {
    if folder.eq_ignore_ascii_case("archive") {
        return Err(ExchangeError::Config(
            "Exchange has no well-known folder 'archive'; put the EWS folder id of the archive folder in allowedFolders and use that id".into(),
        ));
    }
    Ok(())
}

/// A folder as configured or requested: a well-known name in lower case, or an EWS folder
/// id as it is (ids are case-sensitive base64).
fn folder_name(folder: &str) -> String {
    let folder = folder.trim();
    let lower = folder.to_ascii_lowercase();
    if DISTINGUISHED_FOLDERS.contains(&lower.as_str()) {
        lower
    } else {
        folder.to_string()
    }
}

/// The folder element for a [`folder_name`], escaped for the XML it goes into.
fn folder_id_xml(folder: &str) -> String {
    if DISTINGUISHED_FOLDERS.contains(&folder) {
        format!(r#"<t:DistinguishedFolderId Id="{folder}"/>"#)
    } else {
        format!(r#"<t:FolderId Id="{}"/>"#, xml_escape(folder))
    }
}

fn move_item_body(item_id: &str, folder: &str) -> String {
    let folder_id = folder_id_xml(folder);
    format!(
        r#"<m:MoveItem><m:ToFolderId>{folder_id}</m:ToFolderId><m:ItemIds><t:ItemId Id="{}"/></m:ItemIds></m:MoveItem>"#,
        xml_escape(item_id)
    )
}

/// The ResponseClass on the first `...ResponseMessage` (`CreateItemResponseMessage`,
/// `FindItemResponseMessage`, ...). EWS reports a failed operation with HTTP 200 and
/// `Error` here. Exchange does not always include an item id after `SendAndSaveCopy`; a
/// successful ResponseClass is the authoritative confirmation.
fn parse_response_class(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                if local(&event).ends_with("ResponseMessage") {
                    return attribute(&event, "ResponseClass");
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// The error of a response whose ResponseClass is `Error`.
fn response_error(xml: &str) -> Option<String> {
    (parse_response_class(xml).as_deref() == Some("Error"))
        .then(|| parse_ews_error(xml).unwrap_or_else(|| "EWS returned ResponseClass=Error".into()))
}

/// The first ItemId anywhere in the response. Some Exchange versions put it directly
/// under `Items`; others wrap it in `Message`.
fn parse_item_id(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                if local(&event) == "ItemId" {
                    if let Some(id) = attribute(&event, "Id") {
                        return Some(id);
                    }
                }
            }
            Ok(Event::Eof) => return None,
            _ => {}
        }
    }
}

fn parse_create_item_result(xml: &str) -> Result<Option<String>, ExchangeError> {
    let id = parse_item_id(xml);
    match parse_response_class(xml).as_deref() {
        // Warning still means Exchange accepted the item; the message may name a
        // recipient problem, but the send itself is not a failure.
        Some("Success" | "Warning") => Ok(id),
        Some("Error") => Err(ExchangeError::Ews(
            parse_ews_error(xml).unwrap_or_else(|| "EWS rejected the send".into()),
        )),
        Some(other) => Err(ExchangeError::Unconfirmed(format!(
            "EWS returned ResponseClass={other}"
        ))),
        // Older/mediated responses may omit ResponseClass. An item id still proves
        // acceptance; anything else is not confirmation.
        None => id
            .map(Some)
            .ok_or_else(|| ExchangeError::Unconfirmed("EWS did not confirm the send".into())),
    }
}

fn parse_ews_error(xml: &str) -> Option<String> {
    element_text(xml, "MessageText")
}

/// The text of the first element named `name` that has any.
fn element_text(xml: &str, name: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut text = String::new();
    let mut in_element = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                in_element = local(&event) == name;
                text.clear();
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))) if in_element => {
                append_text(&mut text, &event)
            }
            Ok(Event::End(_)) => {
                let value = text.trim();
                if in_element && !value.is_empty() {
                    return Some(value.to_string());
                }
                in_element = false;
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// The EWS schema fixes the order of the elements: Restriction before ParentFolderIds.
fn find_item_body(
    folder: &str,
    query: Option<&str>,
    limit: usize,
    unread_only: bool,
    received_after: Option<&str>,
) -> String {
    let folder_id = folder_id_xml(folder);
    let mut restriction_parts = Vec::new();
    if let Some(query) = query {
        restriction_parts.push(format!(
            r#"<t:Contains ContainmentMode="Substring" ContainmentComparison="IgnoreCase"><t:FieldURI FieldURI="item:Subject"/><t:Constant Value="{}"/></t:Contains>"#,
            xml_escape(query)
        ));
    }
    if unread_only {
        restriction_parts.push(
            r#"<t:IsEqualTo><t:FieldURI FieldURI="message:IsRead"/><t:FieldURIOrConstant><t:Constant Value="false"/></t:FieldURIOrConstant></t:IsEqualTo>"#.into(),
        );
    }
    if let Some(received_after) = received_after {
        restriction_parts.push(format!(
            r#"<t:IsGreaterThan><t:FieldURI FieldURI="item:DateTimeReceived"/><t:FieldURIOrConstant><t:Constant Value="{}"/></t:FieldURIOrConstant></t:IsGreaterThan>"#,
            xml_escape(received_after)
        ));
    }
    let restriction = match restriction_parts.len() {
        0 => String::new(),
        1 => format!("<m:Restriction>{}</m:Restriction>", restriction_parts[0]),
        _ => format!(
            "<m:Restriction><t:And>{}</t:And></m:Restriction>",
            restriction_parts.join("")
        ),
    };
    format!(
        r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties><t:FieldURI FieldURI="item:Subject"/><t:FieldURI FieldURI="item:DateTimeReceived"/><t:FieldURI FieldURI="message:From"/><t:FieldURI FieldURI="item:Preview"/></t:AdditionalProperties></m:ItemShape><m:IndexedPageItemView MaxEntriesReturned="{limit}" Offset="0" BasePoint="Beginning"/>{restriction}<m:ParentFolderIds>{folder_id}</m:ParentFolderIds></m:FindItem>"#
    )
}

fn get_item_body(item_id: &str) -> String {
    format!(
        r#"<m:GetItem><m:ItemShape><t:BaseShape>AllProperties</t:BaseShape><t:BodyType>Text</t:BodyType><t:AdditionalProperties><t:FieldURI FieldURI="item:ParentFolderId"/></t:AdditionalProperties></m:ItemShape><m:ItemIds><t:ItemId Id="{}"/></m:ItemIds></m:GetItem>"#,
        xml_escape(item_id)
    )
}

/// GetItem for the folder a message is in, and nothing else.
fn item_parent_body(item_id: &str) -> String {
    format!(
        r#"<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties><t:FieldURI FieldURI="item:ParentFolderId"/></t:AdditionalProperties></m:ItemShape><m:ItemIds><t:ItemId Id="{}"/></m:ItemIds></m:GetItem>"#,
        xml_escape(item_id)
    )
}

/// GetFolder for the id of one well-known folder.
fn get_folder_body(name: &str) -> String {
    format!(
        r#"<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds>{}</m:FolderIds></m:GetFolder>"#,
        folder_id_xml(name)
    )
}

/// The `Id` of every element named `name` in an EWS response.
fn element_ids(xml: &str, name: &str) -> Vec<String> {
    let mut reader = Reader::from_str(xml);
    let mut ids = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) if local(&event) == name => {
                ids.extend(attribute(&event, "Id").filter(|id| !id.is_empty()));
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    ids
}

/// The folder of the message in a GetItem response.
fn parse_parent_folder_id(xml: &str) -> Option<String> {
    element_ids(xml, "ParentFolderId").into_iter().next()
}

/// The folder ids in a GetFolder response; failed lookups carry none.
fn parse_folder_ids(xml: &str) -> Vec<String> {
    element_ids(xml, "FolderId")
}

fn get_attachment_body(attachment_id: &str) -> String {
    format!(
        r#"<m:GetAttachment><m:AttachmentIds><t:AttachmentId Id="{}"/></m:AttachmentIds></m:GetAttachment>"#,
        xml_escape(attachment_id)
    )
}

/// `value` escaped for XML, without the characters XML 1.0 does not allow in any form.
fn xml_escape(value: &str) -> String {
    value
        .replace(
            |c: char| {
                (c < ' ' && !matches!(c, '\t' | '\n' | '\r'))
                    || matches!(c, '\u{fffe}' | '\u{ffff}')
            },
            "",
        )
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[derive(Debug, Default)]
struct Message {
    id: String,
    subject: String,
    received: String,
    from_name: String,
    from_address: String,
    preview: String,
    body: String,
    to: Vec<String>,
    cc: Vec<String>,
    attachments: Vec<AttachmentSummary>,
}

#[derive(Debug, Default, Clone)]
struct AttachmentSummary {
    /// `file`, or `item` for an attached Outlook item, which has no file content.
    kind: &'static str,
    id: String,
    name: String,
    content_type: String,
    size: i64,
}

#[derive(Debug, Default)]
struct ParsedAttachment {
    name: String,
    content_type: String,
    /// The size EWS declares, when it does.
    size: Option<u64>,
    /// Still encoded: the size is checked before it is decoded.
    content_base64: String,
}

fn parse_find_items(xml: &str, limit: usize) -> Result<Value, ExchangeError> {
    if let Some(error) = response_error(xml) {
        return Err(ExchangeError::Ews(error));
    }
    let messages = parse_messages(xml);
    let items: Vec<Value> = messages
        .into_iter()
        .take(limit)
        .map(|message| {
            json!({
                "id": message.id,
                "subject": message.subject,
                "receivedAt": message.received,
                "from": { "name": message.from_name, "address": message.from_address },
                "preview": message.preview,
            })
        })
        .collect();
    Ok(json!({ "items": items, "count": items.len() }))
}

/// The first message of a GetItem response, whether or not it has body text.
fn parse_get_item(xml: &str) -> Result<Value, ExchangeError> {
    if let Some(error) = response_error(xml) {
        return Err(ExchangeError::Ews(error));
    }
    let message = parse_messages(xml)
        .into_iter()
        .next()
        .ok_or_else(|| ExchangeError::Ews("EWS returned no message".into()))?;
    Ok(json!({
        "id": message.id,
        "subject": message.subject,
        "receivedAt": message.received,
        "from": { "name": message.from_name, "address": message.from_address },
        "to": message.to,
        "cc": message.cc,
        "body": message.body,
        "attachments": message.attachments.iter().map(|a| json!({
            "kind": a.kind, "id": a.id, "name": a.name, "contentType": a.content_type, "size": a.size
        })).collect::<Vec<_>>(),
    }))
}

fn parse_attachment(xml: &str) -> Result<ParsedAttachment, ExchangeError> {
    let mut reader = Reader::from_str(xml);
    let mut text = String::new();
    let mut attachment = ParsedAttachment::default();
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) if local(&event) == "ItemAttachment" => {
                return Err(ExchangeError::Config(
                    "the attachment is an Outlook item (a mail, contact or appointment) and has no file content".into(),
                ))
            }
            Ok(Event::Start(_)) => text.clear(),
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))) => {
                append_text(&mut text, &event)
            }
            Ok(Event::End(event)) => {
                let value = text.trim();
                match local_end(&event).as_str() {
                    "Name" => attachment.name = value.to_string(),
                    "ContentType" => attachment.content_type = value.to_string(),
                    "Size" => attachment.size = value.parse().ok(),
                    "Content" => attachment.content_base64.push_str(value),
                    _ => {}
                }
                text.clear();
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(ExchangeError::Ews(format!("invalid EWS XML: {error}"))),
            _ => {}
        }
    }
    Ok(attachment)
}

/// Whether an element is a mail. Meeting mails have element names of their own.
fn is_message(name: &str) -> bool {
    matches!(
        name,
        "Message" | "MeetingMessage" | "MeetingRequest" | "MeetingResponse" | "MeetingCancellation"
    )
}

fn attachment_kind(name: &str) -> Option<&'static str> {
    match name {
        "FileAttachment" => Some("file"),
        "ItemAttachment" => Some("item"),
        _ => None,
    }
}

fn parse_messages(xml: &str) -> Vec<Message> {
    let mut reader = Reader::from_str(xml);
    let mut messages = Vec::new();
    let mut message: Option<Message> = None;
    // Character data of the element that is open, committed to its field when it ends.
    let mut text = String::new();
    let mut attachment: Option<AttachmentSummary> = None;
    let mut in_from = false;
    // `ToRecipients` or `CcRecipients` while one is open. Other addresses (Sender,
    // ReplyTo, Bcc) are not reported as recipients.
    let mut recipients: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let name = local(&event);
                text.clear();
                if is_message(&name) {
                    message = Some(Message::default());
                } else if let Some(kind) = attachment_kind(&name).filter(|_| message.is_some()) {
                    attachment = Some(AttachmentSummary {
                        kind,
                        ..Default::default()
                    });
                } else if name == "From" && message.is_some() {
                    in_from = true;
                } else if name == "ToRecipients" || name == "CcRecipients" {
                    recipients = Some(name.clone());
                }
                if name == "ItemId" || name == "AttachmentId" {
                    if let Some(value) = attribute(&event, "Id") {
                        if let Some(message) = message.as_mut() {
                            if let Some(attachment) = attachment.as_mut() {
                                attachment.id = value;
                            } else if message.id.is_empty() {
                                message.id = value;
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(event)) => {
                let name = local(&event);
                if name == "ItemId" || name == "AttachmentId" {
                    if let Some(value) = attribute(&event, "Id") {
                        if let Some(message) = message.as_mut() {
                            if let Some(attachment) = attachment.as_mut() {
                                attachment.id = value;
                            } else if message.id.is_empty() {
                                message.id = value;
                            }
                        }
                    }
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))) => {
                append_text(&mut text, &event)
            }
            Ok(Event::End(event)) => {
                let name = local_end(&event);
                let value = text.trim().to_string();
                if let Some(message) = message.as_mut() {
                    if let Some(attachment) = attachment.as_mut() {
                        match name.as_str() {
                            "Name" => attachment.name = value,
                            "ContentType" => attachment.content_type = value,
                            "Size" => attachment.size = value.parse().unwrap_or(0),
                            _ => {}
                        }
                    } else {
                        match name.as_str() {
                            "Subject" => message.subject = value,
                            "DateTimeReceived" => message.received = value,
                            "Preview" => message.preview = value,
                            "EmailAddress" if in_from => message.from_address = value,
                            "Name" if in_from => message.from_name = value,
                            "Body" => message.body = value,
                            "EmailAddress" => match recipients.as_deref() {
                                Some("ToRecipients") => message.to.push(value),
                                Some("CcRecipients") => message.cc.push(value),
                                _ => {}
                            },
                            _ => {}
                        }
                    }
                }
                text.clear();
                if name == "From" {
                    in_from = false;
                }
                if name == "ToRecipients" || name == "CcRecipients" {
                    recipients = None;
                }
                if attachment_kind(&name).is_some() {
                    if let (Some(message), Some(attachment)) = (message.as_mut(), attachment.take())
                    {
                        message.attachments.push(attachment);
                    }
                }
                if is_message(&name) {
                    if let Some(message) = message.take() {
                        messages.push(message);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    messages
}

/// Appends the character data of a text event to `buffer`. quick-xml reports every
/// entity (`&amp;`) and character reference (`&#38;`) as a `GeneralRef` event of its own
/// between `Text` events, so a value is collected from all of them until its element
/// ends. The readers do not trim text: trimming applies to each fragment and would drop
/// the spaces around a reference. A value is trimmed once it is complete.
fn append_text(buffer: &mut String, event: &Event<'_>) {
    match event {
        Event::Text(text) => buffer.push_str(&text.xml10_content()),
        Event::CData(data) => buffer.push_str(&data.xml10_content()),
        Event::GeneralRef(reference) => match reference.resolve_char_ref() {
            Ok(Some(character)) => buffer.push(character),
            _ => match quick_xml::escape::resolve_xml_entity(reference) {
                Some(resolved) => buffer.push_str(resolved),
                // An entity XML does not define, or a reference to an invalid character,
                // is kept as written.
                None => {
                    buffer.push('&');
                    buffer.push_str(reference);
                    buffer.push(';');
                }
            },
        },
        _ => {}
    }
}

fn attribute(event: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
    event
        .attributes()
        .flatten()
        .find(|attr| attr.key.as_ref() == key)
        .map(|attr| {
            attr.normalized_value_with(
                quick_xml::XmlVersion::Implicit1_0,
                1,
                quick_xml::escape::resolve_xml_entity,
            )
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_else(|_| attr.value.as_ref().to_string())
        })
}

fn local(event: &quick_xml::events::BytesStart<'_>) -> String {
    event.local_name().as_ref().to_string()
}

fn local_end(event: &quick_xml::events::BytesEnd<'_>) -> String {
    event.local_name().as_ref().to_string()
}

pub fn capability_input_schema(capability: &str) -> Value {
    match capability {
        "mail.search" => json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Subject substring; omit for the newest messages" },
                "folder": { "type": "string", "description": "Allowed folder, default inbox" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                "unreadOnly": { "type": "boolean" },
                "receivedAfter": { "type": "string", "description": "EWS DateTime, for example 2026-01-01T00:00:00Z" }
            }
        }),
        "mail.get" => json!({
            "type": "object",
            "properties": { "itemId": { "type": "string" } },
            "required": ["itemId"]
        }),
        "mail.attachments.get" => json!({
            "type": "object",
            "properties": { "attachmentId": { "type": "string" } },
            "required": ["attachmentId"]
        }),
        "mail.mark_read" => json!({
            "type": "object",
            "properties": {
                "itemId": { "type": "string" },
                "read": { "type": "boolean", "default": true }
            },
            "required": ["itemId"]
        }),
        "mail.move" => json!({
            "type": "object",
            "properties": {
                "itemId": { "type": "string" },
                "folder": { "type": "string" }
            },
            "required": ["itemId", "folder"]
        }),
        "mail.reply" => json!({
            "type": "object",
            "properties": {
                "itemId": { "type": "string" },
                "body": { "type": "string", "minLength": 1 },
                "replyAll": { "type": "boolean" }
            },
            "required": ["itemId", "body"]
        }),
        "mail.forward" => json!({
            "type": "object",
            "properties": {
                "itemId": { "type": "string" },
                "to": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] },
                "body": { "type": "string" }
            },
            "required": ["itemId", "to"]
        }),
        "mail.send" => json!({
            "type": "object",
            "properties": {
                "to": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] },
                "cc": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] },
                "bcc": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] },
                "subject": { "type": "string", "minLength": 1 },
                "body": { "type": "string", "minLength": 1 },
                "attachments": {
                    "type": "array",
                    "description": "Files to attach, at most 25 MiB together",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "minLength": 1 },
                            "contentType": { "type": "string" },
                            "contentBase64": { "type": "string", "minLength": 1 }
                        },
                        "required": ["name", "contentBase64"]
                    }
                }
            },
            "required": ["to", "subject", "body"]
        }),
        _ => json!({ "type": "object" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_contracts::CallOutcome;

    #[test]
    fn parses_find_item_ids_and_previews() {
        let xml = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:FindItemResponse><m:ResponseMessages><m:FindItemResponseMessage ResponseClass="Success"><m:RootFolder><t:Items><t:Message><t:ItemId Id="AAMk="/><t:Subject>Hello</t:Subject><t:DateTimeReceived>2026-01-01T10:00:00Z</t:DateTimeReceived><t:From><t:Mailbox><t:Name>Sender</t:Name><t:EmailAddress>s@example.com</t:EmailAddress></t:Mailbox></t:From><t:Preview>Preview text</t:Preview></t:Message></t:Items></m:RootFolder></m:FindItemResponseMessage></m:ResponseMessages></m:FindItemResponse></s:Body></s:Envelope>"#;
        let result = parse_find_items(xml, 25).unwrap();
        assert_eq!(result["items"][0]["id"], "AAMk=");
        assert_eq!(result["items"][0]["subject"], "Hello");
        assert_eq!(result["items"][0]["from"]["address"], "s@example.com");
    }

    #[test]
    fn parses_message_body_and_attachments() {
        let xml = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Success"><m:Items><t:Message><t:ItemId Id="ID"/><t:Subject>S</t:Subject><t:Body BodyType="Text">Body text</t:Body><t:ToRecipients><t:Mailbox><t:EmailAddress>to@example.com</t:EmailAddress></t:Mailbox></t:ToRecipients><t:Attachments><t:FileAttachment><t:AttachmentId Id="ATT"/><t:Name>a.txt</t:Name><t:ContentType>text/plain</t:ContentType><t:Size>3</t:Size></t:FileAttachment></t:Attachments></t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#;
        let result = parse_get_item(xml).unwrap();
        assert_eq!(result["body"], "Body text");
        assert_eq!(result["attachments"][0]["id"], "ATT");
        assert_eq!(result["to"][0], "to@example.com");
    }

    /// quick-xml reports each entity and character reference as its own event between
    /// text events, so every field is read whole: text before and after a reference, the
    /// spaces around it and the reference itself.
    #[test]
    fn text_around_entity_and_character_references_is_kept() {
        let xml = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Success"><m:Items><t:Message><t:ItemId Id="ID"/><t:Subject>Q &amp; A &lt;draft&gt; &#169; &#x41;</t:Subject><t:Body BodyType="Text">First &amp; second&#xD;
next line &quot;quoted&quot; &unknown; end</t:Body><t:From><t:Mailbox><t:Name>Smith &amp; Sons</t:Name><t:EmailAddress>s@example.test</t:EmailAddress></t:Mailbox></t:From><t:Attachments><t:FileAttachment><t:AttachmentId Id="ATT"/><t:Name>a &amp; b.txt</t:Name><t:ContentType>text/plain</t:ContentType><t:Size>3</t:Size></t:FileAttachment></t:Attachments></t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#;
        let result = parse_get_item(xml).unwrap();
        assert_eq!(result["subject"], "Q & A <draft> \u{a9} A");
        assert_eq!(
            result["body"],
            "First & second\r\nnext line \"quoted\" &unknown; end"
        );
        assert_eq!(result["from"]["name"], "Smith & Sons");
        assert_eq!(result["attachments"][0]["name"], "a & b.txt");

        let attachment = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:GetAttachmentResponse><m:ResponseMessages><m:GetAttachmentResponseMessage ResponseClass="Success"><m:Attachments><t:FileAttachment><t:Name>Q &amp; A &#8211; notes.txt</t:Name><t:ContentType>text/plain</t:ContentType><t:Content>aGVs&#x62;G8=</t:Content></t:FileAttachment></m:Attachments></m:GetAttachmentResponseMessage></m:ResponseMessages></m:GetAttachmentResponse></s:Body></s:Envelope>"#;
        let parsed = parse_attachment(attachment).unwrap();
        assert_eq!(parsed.name, "Q & A \u{2013} notes.txt");
        assert_eq!(parsed.content_base64, "aGVsbG8=");

        let error = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Error"><m:MessageText>Folder &quot;Q &amp; A&quot; was not found &#40;id&#41;.</m:MessageText></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#;
        assert_eq!(
            parse_ews_error(error).as_deref(),
            Some("Folder \"Q & A\" was not found (id).")
        );
    }

    #[test]
    fn parses_attachment_content() {
        let xml = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:GetAttachmentResponse><m:ResponseMessages><m:GetAttachmentResponseMessage ResponseClass="Success"><m:Attachments><t:FileAttachment><t:Name>a.txt</t:Name><t:ContentType>text/plain</t:ContentType><t:Content>aGVsbG8=</t:Content></t:FileAttachment></m:Attachments></m:GetAttachmentResponseMessage></m:ResponseMessages></m:GetAttachmentResponse></s:Body></s:Envelope>"#;
        let result = parse_attachment(xml).unwrap();
        assert_eq!(result.name, "a.txt");
        assert_eq!(result.content_base64, "aGVsbG8=");
    }

    #[test]
    fn recipient_allowlist_supports_exact_domain_and_everyone() {
        let client = ExchangeClient::from_connection(
            &json!({
                "ewsUrl": "https://exchange/EWS/Exchange.asmx",
                "mailbox": "a@b",
                "allowedRecipients": ["ops@example.com", "*@customer.test"]
            }),
            Some(r#"{"username":"u","password":"p"}"#.into()),
        )
        .unwrap();
        assert!(client.recipient_allowed("ops@example.com"));
        assert!(client.recipient_allowed("OPS@EXAMPLE.COM"));
        assert!(client.recipient_allowed("anyone@customer.test"));
        assert!(!client.recipient_allowed("other@example.com"));
        assert!(!client.recipient_allowed(""));

        let everyone = ExchangeClient::from_connection(
            &json!({
                "ewsUrl": "https://exchange/EWS/Exchange.asmx",
                "mailbox": "a@b",
                "allowedRecipients": ["*"]
            }),
            Some(r#"{"username":"u","password":"p"}"#.into()),
        )
        .unwrap();
        assert!(everyone.recipient_allowed("anyone@anywhere.test"));
    }

    #[test]
    fn soap_envelope_declares_types_and_messages_namespaces() {
        let envelope = soap_envelope("<m:FindItem/>", "");
        assert!(envelope
            .contains("xmlns:t=\"http://schemas.microsoft.com/exchange/services/2006/types\""));
        assert!(envelope
            .contains("xmlns:m=\"http://schemas.microsoft.com/exchange/services/2006/messages\""));
    }

    #[test]
    fn find_item_uses_anchor_not_a_mailbox_element() {
        let xml = find_item_body("inbox", None, 10, true, None);
        assert!(xml.contains(r#"<t:DistinguishedFolderId Id="inbox"/>"#));
        assert!(!xml.contains("<t:Mailbox>"));
        assert_eq!(
            soap_action(&format!("<m:FindItem>{xml}</m:FindItem>")),
            Some("http://schemas.microsoft.com/exchange/services/2006/messages/FindItem")
        );
    }

    #[test]
    fn unread_and_received_after_become_combined_restrictions() {
        let xml = find_item_body("inbox", None, 10, true, Some("2026-01-01T00:00:00Z"));
        assert!(xml.contains("<t:And>"));
        assert!(xml.contains(r#"<t:IsEqualTo><t:FieldURI FieldURI="message:IsRead"/><t:FieldURIOrConstant><t:Constant Value="false"/></t:FieldURIOrConstant></t:IsEqualTo>"#));
        assert!(xml.contains(r#"<t:IsGreaterThan><t:FieldURI FieldURI="item:DateTimeReceived"/><t:FieldURIOrConstant><t:Constant Value="2026-01-01T00:00:00Z"/></t:FieldURIOrConstant></t:IsGreaterThan>"#));
        assert!(xml.find("<m:Restriction>").unwrap() < xml.find("<m:ParentFolderIds>").unwrap());
    }

    /// EWS folder ids are case-sensitive base64: only the well-known folder names are
    /// matched in any case, and every folder is escaped where it goes into the XML.
    #[test]
    fn folder_ids_keep_their_case_and_are_escaped() {
        let client = ExchangeClient::from_connection(
            &json!({
                "ewsUrl": "https://exchange.example.test/EWS/Exchange.asmx",
                "mailbox": "a@example.test",
                "allowedFolders": [" Inbox ", "AAMkADq+/Z="]
            }),
            Some(r#"{"username":"u","password":"p"}"#.into()),
        )
        .unwrap();
        assert_eq!(client.allowed_folders(), vec!["inbox", "AAMkADq+/Z="]);
        assert_eq!(folder_name("INBOX"), "inbox");
        assert_eq!(folder_name(" AAMkADq+/Z= "), "AAMkADq+/Z=");
        let xml = find_item_body("AAMkADq+/Z=", None, 10, false, None);
        assert!(xml.contains(r#"<t:FolderId Id="AAMkADq+/Z="/>"#), "{xml}");
        let xml = find_item_body(r#"a"/><x y=""#, None, 10, false, None);
        assert!(
            xml.contains(r#"<t:FolderId Id="a&quot;/&gt;&lt;x y=&quot;"/>"#),
            "{xml}"
        );
        let xml = move_item_body("ID", "AAMkADq+/Z=");
        assert!(xml.contains(r#"<t:FolderId Id="AAMkADq+/Z="/>"#), "{xml}");
    }

    #[test]
    fn mark_read_and_move_build_item_operations() {
        assert!(update_read_body("ID", true).contains("<t:IsRead>true</t:IsRead>"));
        assert!(update_read_body("ID", false).contains("<t:IsRead>false</t:IsRead>"));
        assert!(move_item_body("ID", "drafts").contains(r#"DistinguishedFolderId Id="drafts""#));
    }

    #[test]
    fn create_message_carries_html_safe_text_and_attachments() {
        let xml = create_message_body(
            &["ops@example.test".into()],
            &[],
            &[],
            "A & B",
            "body < text",
            &[json!({
                "name": "a.txt",
                "contentType": "text/plain",
                "contentBase64": "aGVsbG8="
            })],
        );
        assert!(xml.contains("A &amp; B"));
        assert!(xml.contains("body &lt; text"));
        assert!(xml.contains("<t:Name>a.txt</t:Name>"));
        assert!(xml.contains("<t:Content>aGVsbG8=</t:Content>"));
        assert!(xml.contains("SendAndSaveCopy"));
        assert!(xml.contains("</t:Body><t:Attachments>"));
        assert!(xml.find("<t:Attachments>").unwrap() < xml.find("<t:ToRecipients>").unwrap());
    }

    #[test]
    fn parses_sent_item_id_and_ews_error() {
        let sent = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:CreateItemResponse><m:ResponseMessages><m:CreateItemResponseMessage ResponseClass="Success"><m:Items><t:Message><t:ItemId Id="SENT"/></t:Message></m:Items></m:CreateItemResponseMessage></m:ResponseMessages></m:CreateItemResponse></s:Body></s:Envelope>"#;
        assert_eq!(parse_create_item_result(sent).unwrap(), Some("SENT".into()));
        let direct = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:CreateItemResponse><m:ResponseMessages><m:CreateItemResponseMessage ResponseClass="Success"><m:Items><t:ItemId Id="SENT"/></m:Items></m:CreateItemResponseMessage></m:ResponseMessages></m:CreateItemResponse></s:Body></s:Envelope>"#;
        assert_eq!(
            parse_create_item_result(direct).unwrap(),
            Some("SENT".into())
        );
        let no_id = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:CreateItemResponse><m:ResponseMessages><m:CreateItemResponseMessage ResponseClass="Success"/></m:ResponseMessages></m:CreateItemResponse></s:Body></s:Envelope>"#;
        assert_eq!(parse_create_item_result(no_id).unwrap(), None);
        let error = r#"<s:Envelope xmlns:s="x" xmlns:t="t" xmlns:m="m"><s:Body><m:CreateItemResponse><m:ResponseMessages><m:CreateItemResponseMessage ResponseClass="Error"><m:MessageText>Recipient rejected</m:MessageText></m:CreateItemResponseMessage></m:ResponseMessages></m:CreateItemResponse></s:Body></s:Envelope>"#;
        assert_eq!(
            parse_ews_error(error).as_deref(),
            Some("Recipient rejected")
        );
        let outcome = |xml: &str| {
            let error = CallError::from(parse_create_item_result(xml).unwrap_err());
            (error.message, error.outcome)
        };
        assert_eq!(
            outcome(error),
            ("Recipient rejected".into(), CallOutcome::NotApplied)
        );
        // An answer that neither accepts nor rejects the message confirms nothing.
        assert_eq!(outcome("<x/>").1, CallOutcome::Unknown);
    }

    #[test]
    fn parses_access_type_and_impersonation_header() {
        let client = ExchangeClient::from_connection(
            &json!({
                "ewsUrl": "https://exchange/EWS/Exchange.asmx",
                "mailbox": "target@example.test",
                "authMode": "ntlm",
                "accessType": "impersonation"
            }),
            Some(r#"{"domain":"EXAMPLE","username":"svc","password":"p"}"#.into()),
        )
        .unwrap();
        assert_eq!(client.config.access_type, AccessType::Impersonation);
        let header = format!(
            r#"<t:ExchangeImpersonation><t:ConnectingSID><t:PrimarySmtpAddress>{}</t:PrimarySmtpAddress></t:ConnectingSID></t:ExchangeImpersonation>"#,
            xml_escape(&client.config.mailbox)
        );
        assert!(header.contains("target@example.test"));
    }

    #[test]
    fn parses_ntlm_auth_mode_and_domain_username() {
        let client = ExchangeClient::from_connection(
            &json!({
                "ewsUrl": "https://exchange/EWS/Exchange.asmx",
                "mailbox": "a@b",
                "authMode": "ntlm"
            }),
            Some(r#"{"domain":"EXAMPLE","username":"svc","password":"p"}"#.into()),
        )
        .unwrap();
        assert_eq!(client.config.auth_mode, AuthMode::Ntlm);
        assert_eq!(client.ntlm_domain, "EXAMPLE");
        assert_eq!(client.ntlm_user, "svc");
    }

    /// The pre-flight address check uses the policy the client was built with, not one
    /// read from the environment: a policy that lists a loopback EWS host lets the call
    /// through to the transport (here a closed port), and the default one refuses it.
    #[tokio::test]
    async fn the_address_check_uses_the_injected_policy() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let config = json!({
            "ewsUrl": format!("https://127.0.0.1:{port}/EWS/Exchange.asmx"),
            "mailbox": "a@example.test"
        });
        let credential = Some(r#"{"username":"u","password":"p"}"#.to_string());
        let listed = ExchangeClient::from_connection_with_policy(
            &config,
            credential.clone(),
            orbit_security::OutboundPolicy::new(true, "127.0.0.1"),
        )
        .unwrap();
        // Nothing listens there, so nothing was sent.
        let error = listed.call("<m:FindItem/>").await.unwrap_err();
        assert!(matches!(error, ExchangeError::Refused(_)), "{error}");

        let strict = ExchangeClient::from_connection_with_policy(
            &json!({
                "ewsUrl": "https://10.0.0.1/EWS/Exchange.asmx",
                "mailbox": "a@example.test"
            }),
            credential,
            orbit_security::OutboundPolicy::new(false, ""),
        )
        .unwrap();
        let error = strict.call("<m:FindItem/>").await.unwrap_err();
        assert!(matches!(error, ExchangeError::Config(_)), "{error}");
    }

    /// curl resolves the host again on its own. The NTLM config pins it to the addresses
    /// that passed the policy check, so a second DNS answer cannot change the target.
    #[test]
    fn ntlm_curl_config_pins_the_vetted_addresses() {
        let addrs = [
            "192.0.2.10:443".parse().unwrap(),
            "[2001:db8::10]:443".parse().unwrap(),
        ];
        let config = ntlm_curl_config(&NtlmRequest {
            url: "https://exchange.example.test/EWS/Exchange.asmx",
            user: "EXAMPLE\\svc",
            password: "p\"w",
            mailbox: "a@example.test",
            action: Some("FindItem"),
            ca: None,
            pinned: &addrs,
        });
        assert!(
            config.contains("resolve = \"exchange.example.test:443:192.0.2.10,[2001:db8::10]\"\n"),
            "{config}"
        );
        assert!(
            config.contains("user = \"EXAMPLE\\\\svc:p\\\"w\"\n"),
            "{config}"
        );
        let literal = ntlm_curl_config(&NtlmRequest {
            url: "https://192.0.2.10/EWS/Exchange.asmx",
            user: "svc",
            password: "p",
            mailbox: "a@example.test",
            action: None,
            ca: None,
            pinned: &[],
        });
        assert!(!literal.contains("resolve"), "{literal}");
    }

    /// Debug output never carries the password.
    #[test]
    fn credentials_debug_redacts_the_password() {
        let credentials: Credentials =
            serde_json::from_str(r#"{"username":"svc","password":"hunter2-pass"}"#).unwrap();
        let rendered = format!("{credentials:?}");
        assert!(!rendered.contains("hunter2-pass"), "{rendered}");
        assert!(rendered.contains("svc"), "{rendered}");
    }

    /// What [`fake_ews`] saw: the operation of each request, and each request body.
    #[derive(Clone, Default)]
    struct FakeLog {
        ops: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        /// An operation to answer with this HTTP status; 0 closes the connection instead.
        fails: std::sync::Arc<std::sync::Mutex<Option<(&'static str, u16)>>>,
        /// The fault code in the body of such an answer; empty for no body.
        fault: std::sync::Arc<std::sync::Mutex<&'static str>>,
    }

    impl FakeLog {
        fn ops(&self) -> Vec<String> {
            self.ops.lock().unwrap().clone()
        }
        fn bodies(&self) -> Vec<String> {
            self.bodies.lock().unwrap().clone()
        }
    }

    /// The fake's answer to one request, by operation and the ids it names.
    fn fake_ews_answer(op: &str, text: &str) -> String {
        let named = |id: &str| text.contains(&format!(r#"Id="{id}""#));
        let message = |parent: &str, rest: &str| {
            format!(
                r#"<m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:Items><t:Message><t:ItemId Id="ITEM" ChangeKey="c"/><t:ParentFolderId Id="{parent}" ChangeKey="p"/>{rest}</t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse>"#
            )
        };
        let attachment = |rest: &str| {
            format!(
                r#"<m:GetAttachmentResponse><m:ResponseMessages><m:GetAttachmentResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:Attachments><t:FileAttachment><t:AttachmentId Id="A"/><t:Name>a.txt</t:Name><t:ContentType>text/plain</t:ContentType>{rest}</t:FileAttachment></m:Attachments></m:GetAttachmentResponseMessage></m:ResponseMessages></m:GetAttachmentResponse>"#
            )
        };
        let error = |op: &str, text: &str, code: &str| {
            format!(
                r#"<m:{op}Response><m:ResponseMessages><m:{op}ResponseMessage ResponseClass="Error"><m:MessageText>{text}</m:MessageText><m:ResponseCode>{code}</m:ResponseCode></m:{op}ResponseMessage></m:ResponseMessages></m:{op}Response>"#
            )
        };
        let hello = "<t:Subject>Hello</t:Subject><t:From><t:Mailbox><t:Name>Sender</t:Name><t:EmailAddress>s@example.test</t:EmailAddress></t:Mailbox></t:From>";
        match op {
            "GetFolder" if named("inbox") || named("RAW-FORM") => r#"<m:GetFolderResponse><m:ResponseMessages><m:GetFolderResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:Folders><t:Folder><t:FolderId Id="FOLDER-INBOX" ChangeKey="k"/></t:Folder></m:Folders></m:GetFolderResponseMessage></m:ResponseMessages></m:GetFolderResponse>"#.to_string(),
            "GetFolder" => error(op, "The specified folder could not be found in the store.", "ErrorFolderNotFound"),
            "FindItem" if named("GONE") => error(op, "The specified folder could not be found in the store.", "ErrorFolderNotFound"),
            "FindItem" => r#"<m:FindItemResponse><m:ResponseMessages><m:FindItemResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:RootFolder><t:Items><t:Message><t:ItemId Id="ITEM-INBOX"/><t:Subject>Hello</t:Subject></t:Message></t:Items></m:RootFolder></m:FindItemResponseMessage></m:ResponseMessages></m:FindItemResponse>"#.to_string(),
            "GetItem" if named("ITEM-OTHER") => message("FOLDER-OTHER", &format!(r#"{hello}<t:Body BodyType="Text">Text</t:Body>"#)),
            "GetItem" if named("ITEM-ATTACH-ONLY") => message("FOLDER-INBOX", r#"<t:Subject>Files</t:Subject><t:Attachments><t:FileAttachment><t:AttachmentId Id="ATT"/><t:Name>a.txt</t:Name><t:Size>5</t:Size></t:FileAttachment></t:Attachments>"#),
            "GetItem" if named("ITEM-BIG-ATT") => message("FOLDER-INBOX", &format!(r#"{hello}<t:Body BodyType="Text">Text</t:Body><t:Attachments><t:FileAttachment><t:AttachmentId Id="ATT"/><t:Name>big.bin</t:Name><t:Size>5000</t:Size></t:FileAttachment></t:Attachments>"#)),
            "GetItem" if named("ITEM-NESTED") => message("FOLDER-INBOX", &format!(r#"{hello}<t:Body BodyType="Text">Text</t:Body><t:Attachments><t:ItemAttachment><t:AttachmentId Id="NESTED"/><t:Name>Earlier mail</t:Name></t:ItemAttachment><t:FileAttachment><t:AttachmentId Id="ATT"/><t:Name>a.txt</t:Name><t:Size>5</t:Size></t:FileAttachment></t:Attachments>"#)),
            "GetItem" if named("ITEM-CC") => message("FOLDER-INBOX", r#"<t:Subject>Plans</t:Subject><t:Sender><t:Mailbox><t:EmailAddress>assistant@example.test</t:EmailAddress></t:Mailbox></t:Sender><t:ToRecipients><t:Mailbox><t:Name>To</t:Name><t:EmailAddress>to@example.test</t:EmailAddress></t:Mailbox></t:ToRecipients><t:CcRecipients><t:Mailbox><t:EmailAddress>cc@example.test</t:EmailAddress></t:Mailbox></t:CcRecipients><t:From><t:Mailbox><t:EmailAddress>s@example.test</t:EmailAddress></t:Mailbox></t:From><t:ReplyTo><t:Mailbox><t:EmailAddress>replies@example.test</t:EmailAddress></t:Mailbox></t:ReplyTo><t:Body BodyType="Text">Text</t:Body>"#),
            "GetItem" => message("FOLDER-INBOX", &format!(r#"{hello}<t:Body BodyType="Text">Text</t:Body>"#)),
            "GetAttachment" if named("ATT-GONE") => error(op, "The specified object was not found in the store.", "ErrorItemNotFound"),
            "GetAttachment" if named("ATT-SIZE") => attachment("<t:Size>5000</t:Size><t:Content>aGVsbG8=</t:Content>"),
            "GetAttachment" if named("ATT-BIG") => attachment(&format!("<t:Content>{}</t:Content>", "A".repeat(200_000))),
            "GetAttachment" => attachment("<t:Size>5</t:Size><t:Content>aGVsbG8=</t:Content>"),
            "CreateItem" => r#"<m:CreateItemResponse><m:ResponseMessages><m:CreateItemResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:Items><t:Message><t:ItemId Id="SENT"/></t:Message></m:Items></m:CreateItemResponseMessage></m:ResponseMessages></m:CreateItemResponse>"#.to_string(),
            _ => format!(r#"<m:{op}Response><m:ResponseMessages><m:{op}ResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode></m:{op}ResponseMessage></m:ResponseMessages></m:{op}Response>"#),
        }
    }

    /// A loopback stand-in for EWS over plain HTTP: answers from fixed data (see
    /// [`fake_ews_answer`]) and records what it saw. Messages `ITEM-INBOX` and `ITEM-OTHER`
    /// live in `FOLDER-INBOX` and `FOLDER-OTHER`; `inbox` and the configured id `RAW-FORM`
    /// both resolve to `FOLDER-INBOX`, and the mailbox has no other folder.
    async fn fake_ews() -> (u16, FakeLog) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = FakeLog::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let read = socket.read(&mut buf).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        request.extend_from_slice(&buf[..read]);
                        let text = String::from_utf8_lossy(&request).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())?
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&request).to_string();
                    let op = [
                        "GetFolder",
                        "GetItem",
                        "UpdateItem",
                        "MoveItem",
                        "FindItem",
                        "GetAttachment",
                        "CreateItem",
                    ]
                    .into_iter()
                    .find(|op| {
                        text.contains(&format!("<m:{op}>")) || text.contains(&format!("<m:{op} "))
                    })
                    .unwrap_or("unknown");
                    log.ops.lock().unwrap().push(op.to_string());
                    log.bodies.lock().unwrap().push(text.clone());
                    let fails = *log.fails.lock().unwrap();
                    if let Some((_, status)) = fails.filter(|(failing, _)| *failing == op) {
                        if status > 0 {
                            let body = match *log.fault.lock().unwrap() {
                                "" => String::new(),
                                code => format!(
                                    r#"<s:Envelope xmlns:s="{SOAP_NS}"><s:Body><s:Fault><faultcode>a:{code}</faultcode><faultstring xml:lang="en-US">Why it failed.</faultstring><detail><e:ResponseCode xmlns:e="e">{code}</e:ResponseCode></detail></s:Fault></s:Body></s:Envelope>"#
                                ),
                            };
                            let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                            let _ = socket.write_all(answer.as_bytes()).await;
                        }
                        return;
                    }
                    let body = fake_ews_answer(op, &text);
                    let envelope = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="{SOAP_NS}" xmlns:t="{TYPES_NS}" xmlns:m="{MESSAGES_NS}"><s:Body>{body}</s:Body></s:Envelope>"#
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{envelope}",
                        envelope.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (port, seen)
    }

    /// A client for [`fake_ews`] with the given connection settings.
    fn fake_client(port: u16, mut config: Value) -> ExchangeClient {
        config["ewsUrl"] = json!("https://exchange.example.test/EWS/Exchange.asmx");
        config["mailbox"] = json!("a@example.test");
        let mut client = ExchangeClient::from_connection_with_policy(
            &config,
            Some(r#"{"username":"u","password":"p"}"#.into()),
            orbit_security::OutboundPolicy::new(true, "127.0.0.1"),
        )
        .unwrap();
        // The fake speaks plain HTTP; the HTTPS rule is checked at parse time.
        client.config.ews_url = format!("http://127.0.0.1:{port}/EWS/Exchange.asmx");
        client
    }

    /// A send whose answer is lost may have been delivered. A reply that stopped at reading
    /// the original sent nothing, whatever became of that read.
    #[tokio::test]
    async fn a_failed_send_says_whether_it_may_have_been_applied() {
        let (port, seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedRecipients": ["*"] }));
        let mail = json!({ "to": ["s@example.test"], "subject": "Hi", "body": "Text" });
        let answer = json!({ "itemId": "ITEM-INBOX", "body": "Thanks" });
        for (capability, args, fails, outcome) in [
            ("mail.send", &mail, ("CreateItem", 0), CallOutcome::Unknown),
            (
                "mail.send",
                &mail,
                ("CreateItem", 500),
                CallOutcome::Unknown,
            ),
            (
                "mail.send",
                &mail,
                ("CreateItem", 401),
                CallOutcome::NotApplied,
            ),
            (
                "mail.send",
                &mail,
                ("CreateItem", 413),
                CallOutcome::NotApplied,
            ),
            (
                "mail.reply",
                &answer,
                ("CreateItem", 0),
                CallOutcome::Unknown,
            ),
            (
                "mail.reply",
                &answer,
                ("GetItem", 0),
                CallOutcome::NotApplied,
            ),
            (
                "mail.reply",
                &answer,
                ("GetItem", 500),
                CallOutcome::NotApplied,
            ),
        ] {
            *seen.fails.lock().unwrap() = Some(fails);
            let error = client.invoke(capability, args).await.unwrap_err();
            assert_eq!(error.outcome, outcome, "{capability} {fails:?}: {error}");
        }
        // A fault names the reason. Only a request that was refused as such sent nothing.
        *seen.fails.lock().unwrap() = Some(("CreateItem", 500));
        for (code, outcome) in [
            ("ErrorSchemaValidation", CallOutcome::NotApplied),
            ("ErrorInternalServerError", CallOutcome::Unknown),
        ] {
            *seen.fault.lock().unwrap() = code;
            let error = client.invoke("mail.send", &mail).await.unwrap_err();
            assert_eq!(error.outcome, outcome, "{error}");
            assert!(
                error.message.ends_with(&format!(": {code} Why it failed.")),
                "{error}"
            );
        }
    }

    /// The name `archive` was offered before and is none that EWS knows. It is refused with
    /// the reason, and does not stop the tools for the other folders of the list.
    #[tokio::test]
    async fn the_folder_name_archive_is_refused_with_the_reason() {
        let (port, _seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedFolders": ["inbox", "Archive"] }));
        for error in [
            client.test().await.unwrap_err().to_string(),
            client
                .invoke("mail.search", &json!({ "folder": "archive" }))
                .await
                .unwrap_err()
                .message,
            client
                .invoke(
                    "mail.move",
                    &json!({ "itemId": "ITEM-INBOX", "folder": "archive" }),
                )
                .await
                .unwrap_err()
                .message,
        ] {
            assert!(error.contains("folder id of the archive folder"), "{error}");
        }
        client
            .invoke("mail.get", &json!({ "itemId": "ITEM-INBOX" }))
            .await
            .unwrap();
    }

    /// A mail attached to a mail is listed, and a forward that would lose it is refused.
    #[tokio::test]
    async fn an_attached_outlook_item_is_not_dropped() {
        let (port, seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedRecipients": ["*"] }));
        let message = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-NESTED" }))
            .await
            .unwrap();
        assert_eq!(message["attachments"][0]["kind"], "item");
        assert_eq!(message["attachments"][0]["name"], "Earlier mail");
        assert_eq!(message["attachments"][1]["kind"], "file");
        let error = client
            .invoke(
                "mail.forward",
                &json!({ "itemId": "ITEM-NESTED", "to": "ops@example.test" }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("'Earlier mail'"), "{error}");
        assert!(!seen.ops().iter().any(|op| op == "CreateItem"));
        assert!(parse_attachment(
            r#"<m:Attachments xmlns:m="m" xmlns:t="t"><t:ItemAttachment><t:Name>x</t:Name></t:ItemAttachment></m:Attachments>"#
        )
        .is_err());
    }

    /// Meeting mails have element names of their own.
    #[test]
    fn meeting_mails_are_messages() {
        for name in ["MeetingRequest", "MeetingResponse", "MeetingCancellation"] {
            let xml = format!(
                r#"<t:Items xmlns:t="t"><t:{name}><t:ItemId Id="M"/><t:Subject>Plan</t:Subject></t:{name}></t:Items>"#
            );
            let found = parse_find_items(&xml, 10).unwrap();
            assert_eq!(found["items"][0]["subject"], "Plan", "{name}");
        }
    }

    #[test]
    fn characters_xml_forbids_are_left_out() {
        assert_eq!(
            xml_escape("a\u{b}\u{1b}[1m\u{ffff}\tb\r\n<\u{e9}>"),
            "a[1m\tb\r\n&lt;\u{e9}&gt;"
        );
    }

    /// Reading, marking and moving act only on messages in an allowed folder: an item id
    /// from elsewhere in the mailbox is refused before anything changes. Well-known
    /// folder names are resolved to ids once per client, and a missing one (outbox here)
    /// does not stop the others.
    #[tokio::test]
    async fn item_tools_act_only_on_messages_in_allowed_folders() {
        let (port, seen) = fake_ews().await;
        let mut client = ExchangeClient::from_connection_with_policy(
            &json!({
                "ewsUrl": "https://exchange.example.test/EWS/Exchange.asmx",
                "mailbox": "a@example.test",
                "allowedFolders": ["inbox", "outbox"]
            }),
            Some(r#"{"username":"u","password":"p"}"#.into()),
            orbit_security::OutboundPolicy::new(true, "127.0.0.1"),
        )
        .unwrap();
        // The fake speaks plain HTTP; the HTTPS rule is checked at parse time.
        client.config.ews_url = format!("http://127.0.0.1:{port}/EWS/Exchange.asmx");

        let message = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-INBOX" }))
            .await
            .unwrap();
        assert_eq!(message["subject"], "Hello");
        for (capability, args) in [
            ("mail.get", json!({ "itemId": "ITEM-OTHER" })),
            ("mail.mark_read", json!({ "itemId": "ITEM-OTHER" })),
            (
                "mail.move",
                json!({ "itemId": "ITEM-OTHER", "folder": "outbox" }),
            ),
            (
                "mail.reply",
                json!({ "itemId": "ITEM-OTHER", "body": "hi" }),
            ),
        ] {
            let error = client.invoke(capability, &args).await.unwrap_err();
            assert!(
                error.message.contains("not in an allowed folder"),
                "{capability}: {error}"
            );
        }
        client
            .invoke("mail.mark_read", &json!({ "itemId": "ITEM-INBOX" }))
            .await
            .unwrap();
        let seen = seen.ops();
        // One lookup per allowed folder, once per client.
        assert_eq!(
            seen.iter().filter(|op| *op == "GetFolder").count(),
            2,
            "{seen:?}"
        );
        assert_eq!(
            seen.iter().filter(|op| *op == "UpdateItem").count(),
            1,
            "{seen:?}"
        );
        assert!(!seen.iter().any(|op| op == "MoveItem"), "{seen:?}");
    }

    /// A message with attachments and no body text can be read (and so forwarded).
    #[tokio::test]
    async fn a_message_without_body_text_can_be_read() {
        let (port, _seen) = fake_ews().await;
        let client = fake_client(port, json!({}));
        let message = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-ATTACH-ONLY" }))
            .await
            .unwrap();
        assert_eq!(message["subject"], "Files");
        assert_eq!(message["body"], "");
        assert_eq!(message["attachments"][0]["name"], "a.txt");
    }

    /// EWS answers a failed operation with HTTP 200 and `ResponseClass="Error"`. A search
    /// of a configured folder that no longer exists, an attachment that is gone and a
    /// connection test that EWS refuses are errors, not empty results.
    #[tokio::test]
    async fn a_response_class_error_is_an_error() {
        let (port, _seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedFolders": ["inbox", "GONE"] }));
        let found = client
            .invoke("mail.search", &json!({ "folder": "inbox" }))
            .await
            .unwrap();
        assert_eq!(found["count"], 1);
        let error = client
            .invoke("mail.search", &json!({ "folder": "GONE" }))
            .await
            .unwrap_err();
        assert!(error.message.contains("could not be found"), "{error}");
        let error = client
            .invoke(
                "mail.attachments.get",
                &json!({ "attachmentId": "ATT-GONE" }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("not found"), "{error}");
        assert!(parse_find_items(
            r#"<m:FindItemResponseMessage xmlns:m="m" ResponseClass="Error"><m:MessageText>No access</m:MessageText></m:FindItemResponseMessage>"#,
            10
        )
        .is_err());
    }

    /// Only To and Cc recipients are reported, separately; Sender and ReplyTo are not
    /// recipients. A reply to all goes to the sender and the To recipients, with the Cc
    /// recipients on Cc.
    #[tokio::test]
    async fn recipients_are_read_as_to_and_cc_and_reply_all_keeps_them_apart() {
        let (port, seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedRecipients": ["*"] }));
        let message = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-CC" }))
            .await
            .unwrap();
        assert_eq!(message["from"]["address"], "s@example.test");
        assert_eq!(message["to"], json!(["to@example.test"]));
        assert_eq!(message["cc"], json!(["cc@example.test"]));

        let sent = client
            .invoke(
                "mail.reply",
                &json!({ "itemId": "ITEM-CC", "body": "Agreed", "replyAll": true }),
            )
            .await
            .unwrap();
        assert_eq!(sent["to"], json!(["s@example.test", "to@example.test"]));
        assert_eq!(sent["cc"], json!(["cc@example.test"]));
        let create = seen
            .bodies()
            .into_iter()
            .find(|body| body.contains("<m:CreateItem "))
            .unwrap();
        assert!(!create.contains("assistant@example.test"), "{create}");
        assert!(!create.contains("replies@example.test"), "{create}");
        assert!(
            create.contains("<t:CcRecipients><t:Mailbox><t:EmailAddress>cc@example.test"),
            "{create}"
        );

        // The agent's own mailbox is left out, also when it is written in another case.
        for own in ["TO@example.test", "CC@example.test"] {
            let (port, _) = fake_ews().await;
            let mut client = fake_client(port, json!({ "allowedRecipients": ["*"] }));
            client.config.mailbox = own.into();
            let sent = client
                .invoke(
                    "mail.reply",
                    &json!({ "itemId": "ITEM-CC", "body": "Agreed", "replyAll": true }),
                )
                .await
                .unwrap();
            let all = format!("{}{}", sent["to"], sent["cc"]);
            assert!(all.contains("s@example.test"), "{all}");
            assert!(!all.contains(&own.to_lowercase()), "{all}");
        }
        // A reply to its own message still has a recipient.
        let (port, _) = fake_ews().await;
        let mut client = fake_client(port, json!({ "allowedRecipients": ["*"] }));
        client.config.mailbox = "s@example.test".into();
        let sent = client
            .invoke(
                "mail.reply",
                &json!({ "itemId": "ITEM-CC", "body": "Agreed", "replyAll": true }),
            )
            .await
            .unwrap();
        assert_eq!(sent["to"], json!(["s@example.test", "to@example.test"]));

        // A Cc recipient goes through the send allowlist as a To recipient does.
        let (port, seen) = fake_ews().await;
        let limited = fake_client(
            port,
            json!({ "allowedRecipients": ["s@example.test", "to@example.test"] }),
        );
        let error = limited
            .invoke(
                "mail.reply",
                &json!({ "itemId": "ITEM-CC", "body": "Agreed", "replyAll": true }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("cc@example.test"), "{error}");
        assert!(!seen.ops().iter().any(|op| op == "CreateItem"));
    }

    /// The tool schema names the attachments `mail.send` takes.
    #[test]
    fn the_send_schema_offers_attachments() {
        let schema = capability_input_schema("mail.send");
        let item = &schema["properties"]["attachments"]["items"];
        assert_eq!(item["required"], json!(["name", "contentBase64"]));
        assert!(item["properties"]["contentType"].is_object());
    }

    /// An attachment over `maxAttachmentBytes` is refused by its declared size before
    /// it is decoded, a forward refuses one before downloading it, and the answer read
    /// for an attachment is capped near that size.
    #[tokio::test]
    async fn oversized_attachments_are_refused_before_they_are_read() {
        let (port, seen) = fake_ews().await;
        let client = fake_client(
            port,
            json!({ "allowedRecipients": ["*"], "maxAttachmentBytes": 1000 }),
        );
        let small = client
            .invoke("mail.attachments.get", &json!({ "attachmentId": "ATT" }))
            .await
            .unwrap();
        assert_eq!(small["contentBase64"], "aGVsbG8=");
        for id in ["ATT-SIZE", "ATT-BIG"] {
            let error = client
                .invoke("mail.attachments.get", &json!({ "attachmentId": id }))
                .await
                .unwrap_err();
            assert!(
                error.message.contains("maxAttachmentBytes"),
                "{id}: {error}"
            );
        }
        let before = seen.ops().len();
        let error = client
            .invoke(
                "mail.forward",
                &json!({ "itemId": "ITEM-BIG-ATT", "to": "ops@example.test" }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("maxAttachmentBytes"), "{error}");
        let after = seen.ops()[before..].to_vec();
        assert!(
            !after
                .iter()
                .any(|op| op == "GetAttachment" || op == "CreateItem"),
            "{after:?}"
        );
        assert!(attachment_response_limit(1000) < 200_000);
    }

    /// Configured folder ids are resolved through GetFolder as well, so a message is
    /// matched by the id form EWS returns, not the form that was configured.
    #[tokio::test]
    async fn configured_folder_ids_are_resolved_through_get_folder() {
        let (port, seen) = fake_ews().await;
        let client = fake_client(port, json!({ "allowedFolders": ["RAW-FORM"] }));
        let message = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-INBOX" }))
            .await
            .unwrap();
        assert_eq!(message["subject"], "Hello");
        let error = client
            .invoke("mail.get", &json!({ "itemId": "ITEM-OTHER" }))
            .await
            .unwrap_err();
        assert!(
            error.message.contains("not in an allowed folder"),
            "{error}"
        );
        assert_eq!(seen.ops().iter().filter(|op| *op == "GetFolder").count(), 1);
    }

    /// Write an executable script without this process ever holding it open for writing.
    ///
    /// A file this process has open for writing is inherited by every child another test
    /// forks until that child execs, and exec of the file fails with ETXTBSY ("Text file
    /// busy") meanwhile. A short-lived `sh` writes the script instead: forks here never see
    /// that descriptor, and it is closed once `sh` has exited.
    #[cfg(unix)]
    fn write_executable(path: &std::path::Path, contents: &str) {
        use std::io::Write;
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(
            writer.wait().unwrap().success(),
            "writing {}",
            path.display()
        );
    }

    /// curl runs with `-q` first (no `~/.curlrc`), without any proxy, and with only the
    /// variables it needs: a curlrc or a proxy variable could route the call around the
    /// pinned addresses.
    #[cfg(unix)]
    #[test]
    fn ntlm_curl_runs_without_curlrc_proxy_or_inherited_environment() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("curl");
        write_executable(
            &script,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{dir}/args'\nenv > '{dir}/env'\ncat > /dev/null\nprintf 'body\\n200'\n",
                dir = dir.path().display()
            ),
        );
        let config = dir.path().join("config");
        std::fs::write(&config, "").unwrap();
        let (body, status) = run_curl(
            ntlm_curl_command(script.as_os_str(), &config),
            "<envelope/>",
            1024,
        )
        .unwrap();
        assert_eq!((body.as_str(), status), ("body", 200));
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(args[0], "-q", "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--noproxy", "*"]), "{args:?}");
        let env = std::fs::read_to_string(dir.path().join("env")).unwrap();
        for line in env.lines() {
            let name = line.split('=').next().unwrap_or_default();
            assert!(
                [
                    "PATH",
                    "SSL_CERT_FILE",
                    "SSL_CERT_DIR",
                    "CURL_CA_BUNDLE",
                    "PWD",
                    "SHLVL",
                    "_"
                ]
                .contains(&name),
                "{name} reached curl"
            );
        }
    }

    /// A curl answer larger than the cap is refused, and curl is stopped.
    #[cfg(unix)]
    #[test]
    fn ntlm_curl_output_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("curl");
        write_executable(
            &script,
            "#!/bin/sh\ncat > /dev/null\nwhile :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done\n",
        );
        let config = dir.path().join("config");
        std::fs::write(&config, "").unwrap();
        let error = run_curl(
            ntlm_curl_command(script.as_os_str(), &config),
            "<envelope/>",
            4096,
        )
        .unwrap_err();
        assert!(matches!(error, ExchangeError::TooLarge(4096)), "{error}");
    }

    #[test]
    fn config_requires_https_and_credential() {
        let config = json!({ "ewsUrl": "http://exchange/EWS/Exchange.asmx", "mailbox": "a@b" });
        assert!(ExchangeClient::from_connection(
            &config,
            Some(r#"{"username":"u","password":"p"}"#.into())
        )
        .is_err());
        let config = json!({ "ewsUrl": "https://exchange/EWS/Exchange.asmx", "mailbox": "a@b" });
        assert!(ExchangeClient::from_connection(&config, None).is_err());
    }
}
