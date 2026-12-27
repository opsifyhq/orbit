//! HTTP client helpers that honour custom CA certificates.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

/// Build a `reqwest::Client` that trusts the built-in roots **and** any CA bundle
/// pointed to by `SSL_CERT_FILE` / `REQUESTS_CA_BUNDLE` / `NODE_EXTRA_CA_CERTS`.
///
/// `reqwest` with `rustls-tls` uses webpki roots and does not read the system trust
/// store, so a private CA mounted by the Helm chart would otherwise be ignored. Bundles
/// may contain multiple certificates (root + intermediates); every certificate in the
/// file is added, not just the first one.
pub fn client_with_custom_ca(timeout: Duration) -> reqwest::Client {
    build_client(client_builder_with_custom_ca(timeout), timeout, |builder| {
        builder
    })
}

/// Build `builder` with the limits `limit` puts on it. When that fails, the client in its
/// place has the built-in roots only, and the same limits and timeout.
fn build_client(
    builder: reqwest::ClientBuilder,
    timeout: Duration,
    limit: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> reqwest::Client {
    limit(builder)
        .build()
        .or_else(|error| {
            tracing::error!(%error, "failed to build HTTP client with custom CAs; leaving them out");
            limit(reqwest::Client::builder().timeout(timeout)).build()
        })
        .expect("an HTTP client with the built-in roots can be built")
}

/// Same as [`client_with_custom_ca`] but returns the builder so callers can add policy.
pub fn client_builder_with_custom_ca(timeout: Duration) -> reqwest::ClientBuilder {
    client_builder_with_ca_files(timeout, &ca_bundle_files())
}

/// The bundle files the environment names, each with its variable (for the log).
fn ca_bundle_files() -> Vec<(&'static str, String)> {
    ["SSL_CERT_FILE", "REQUESTS_CA_BUNDLE", "NODE_EXTRA_CA_CERTS"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok().map(|path| (var, path)))
        .collect()
}

/// The certificates of the CA bundles the environment names, one PEM block each, for a
/// client that is not `reqwest`.
pub fn custom_ca_certificates() -> Vec<Vec<u8>> {
    usable_certificates(&ca_bundle_files())
}

/// The certificates of the bundles that a TLS client accepts. One that it refuses would
/// keep the client from being built, so it is logged and left out.
fn usable_certificates(paths: &[(&str, String)]) -> Vec<Vec<u8>> {
    let accepts = |blocks: &[&[u8]]| {
        let mut builder = reqwest::Client::builder().tls_built_in_root_certs(false);
        for block in blocks {
            builder = builder.add_root_certificate(reqwest::Certificate::from_pem(block)?);
        }
        builder.build()
    };
    let certificates = certificates_of(paths);
    // A bundle can hold more than a hundred certificates: they are tried one at a time only
    // when they are not accepted together.
    let all: Vec<&[u8]> = certificates
        .iter()
        .map(|(_, _, block)| &block[..])
        .collect();
    if all.is_empty() || accepts(&all).is_ok() {
        return certificates
            .into_iter()
            .map(|(_, _, block)| block)
            .collect();
    }
    let mut usable = Vec::new();
    for (var, path, block) in certificates {
        match accepts(&[&block]) {
            Ok(_) => usable.push(block),
            Err(error) => {
                tracing::warn!(%error, path, variable = var, "left out a certificate of the CA bundle that cannot be read");
            }
        }
    }
    usable
}

fn certificates_of<'a>(paths: &'a [(&'a str, String)]) -> Vec<(&'a str, &'a str, Vec<u8>)> {
    let bundles = read_bundles(paths);
    let blocks = bundles.into_iter().flat_map(|(var, path, pem)| {
        let blocks = certificate_blocks(&pem);
        if blocks.is_empty() {
            tracing::warn!(path, variable = var, "CA bundle holds no certificate");
        }
        blocks.into_iter().map(move |block| (var, path, block))
    });
    blocks.collect()
}

/// Read each bundle once. One that cannot be read is logged and left out.
fn read_bundles<'a>(paths: &'a [(&'a str, String)]) -> Vec<(&'a str, &'a str, Vec<u8>)> {
    let mut seen = BTreeSet::new();
    let mut bundles = Vec::new();
    for (var, path) in paths {
        let path = path.trim();
        if path.is_empty() || !seen.insert(path) {
            continue;
        }
        match std::fs::read(path) {
            Ok(pem) => bundles.push((*var, path, pem)),
            Err(error) => {
                tracing::warn!(%error, path, variable = var, "failed to read CA bundle");
            }
        }
    }
    bundles
}

/// [`client_builder_with_custom_ca`] with the bundle files given, each named by the
/// variable it came from (for the log). The files are read now: a client built before a
/// bundle changes keeps the certificates it read, so a rotated CA reaches only clients
/// built after the file changed.
pub fn client_builder_with_ca_files(
    timeout: Duration,
    paths: &[(&str, String)],
) -> reqwest::ClientBuilder {
    let certificates: Vec<_> = usable_certificates(paths)
        .iter()
        .filter_map(|block| reqwest::Certificate::from_pem(block).ok())
        .collect();
    if !certificates.is_empty() {
        tracing::debug!(
            certificates = certificates.len(),
            "loaded custom CA certificates"
        );
    }
    certificates.into_iter().fold(
        reqwest::Client::builder().timeout(timeout),
        reqwest::ClientBuilder::add_root_certificate,
    )
}

/// Extract every `-----BEGIN CERTIFICATE-----` … `-----END CERTIFICATE-----` block.
fn certificate_blocks(pem: &[u8]) -> Vec<Vec<u8>> {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    const END: &[u8] = b"-----END CERTIFICATE-----";
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(start) = find(&pem[cursor..], BEGIN) {
        let start = cursor + start;
        let Some(end) = find(&pem[start..], END) else {
            break;
        };
        let end = start + end + END.len();
        blocks.push(pem[start..end].to_vec());
        cursor = end;
    }
    blocks
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---------------------------------------------------------------- outbound guard

/// Why an outbound request target was refused. The `Display` text is deliberately
/// generic (category only) so it can be returned to API callers without leaking
/// internal topology or resolver error strings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutboundError {
    #[error("outbound URL is invalid or not http(s)")]
    Invalid,
    #[error("outbound host could not be resolved (dns)")]
    Dns,
    #[error(
        "ORBIT is not allowed to connect to this address (a loopback, link-local, metadata or \
         reserved address). The person who runs this ORBIT installation may be able to allow it."
    )]
    Blocked,
    /// Allowlist mode only: the host is neither listed by name nor inside a listed range.
    #[error(
        "ORBIT is not allowed to connect to this host: it is not on this installation's list of \
         allowed hosts. The person who runs this ORBIT installation can add it."
    )]
    NotListed,
}

impl OutboundError {
    /// Short machine category: `invalid`, `dns`, `blocked` or `not_listed`.
    pub fn category(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Dns => "dns",
            Self::Blocked => "blocked",
            Self::NotListed => "not_listed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AllowEntry {
    Host(String),
    Cidr(IpAddr, u8),
}

impl AllowEntry {
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().to_ascii_lowercase();
        if raw.is_empty() {
            return None;
        }
        if let Some((ip, bits)) = raw.split_once('/') {
            let ip: IpAddr = ip.parse().ok()?;
            let bits: u8 = bits.parse().ok()?;
            let max = if ip.is_ipv4() { 32 } else { 128 };
            return (bits <= max).then_some(Self::Cidr(ip, bits));
        }
        if let Ok(ip) = raw.parse::<IpAddr>() {
            let bits = if ip.is_ipv4() { 32 } else { 128 };
            return Some(Self::Cidr(ip, bits));
        }
        Some(Self::Host(raw))
    }

    fn matches_host(&self, host: &str) -> bool {
        matches!(self, Self::Host(h) if h == &host.to_ascii_lowercase())
    }

    fn matches_ip(&self, ip: IpAddr) -> bool {
        let Self::Cidr(net, bits) = self else {
            return false;
        };
        match (net, ip) {
            (IpAddr::V4(n), IpAddr::V4(a)) => prefix_eq(&n.octets(), &a.octets(), *bits),
            (IpAddr::V6(n), IpAddr::V6(a)) => prefix_eq(&n.octets(), &a.octets(), *bits),
            _ => false,
        }
    }
}

fn prefix_eq(a: &[u8], b: &[u8], bits: u8) -> bool {
    let full = (bits / 8) as usize;
    if a[..full] != b[..full] {
        return false;
    }
    let rem = bits % 8;
    if rem == 0 {
        return true;
    }
    let mask = 0xffu8 << (8 - rem);
    (a[full] & mask) == (b[full] & mask)
}

/// Policy for outbound requests whose target is operator/tenant supplied (provider
/// base URLs, output webhooks, work-source base URLs).
///
/// Defaults: private ranges (RFC 1918, CGNAT, IPv6 ULA) are **allowed** because
/// self-hosted model servers and GitLab instances normally live there; loopback,
/// link-local, cloud-metadata, unspecified, multicast and reserved addresses are
/// **blocked**. Configure with:
///
/// * `ORBIT_OUTBOUND_ALLOW_PRIVATE` (default `true`): set `false` to also block private ranges.
///   Any other value that is not a boolean is logged and read as `false`.
/// * `ORBIT_OUTBOUND_ALLOWED_HOSTS`: comma-separated hostnames, IPs or CIDRs that are exempt
///   (for example `localhost,10.0.0.0/8,ollama.internal`). This is the only way to permit
///   loopback or link-local targets. Cloud metadata endpoints can never be allowed.
/// * `ORBIT_OUTBOUND_MODE` (#707): `open` (the default) applies the rules above. `allowlist`
///   lets through only hosts in `ORBIT_OUTBOUND_ALLOWED_HOSTS`, by name or by address
///   range, so a public address or an unlisted internal one is refused before any
///   connection; the addresses that are never allowed stay refused. Any other value is
///   read as `allowlist`, so a typo fails closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundPolicy {
    allow_private: bool,
    allowed: Vec<AllowEntry>,
    allowlist_only: bool,
}

impl Default for OutboundPolicy {
    fn default() -> Self {
        Self {
            allow_private: true,
            allowed: Vec::new(),
            allowlist_only: false,
        }
    }
}

impl OutboundPolicy {
    pub fn new(allow_private: bool, allowed: &str) -> Self {
        Self {
            allow_private,
            allowed: allowed.split(',').filter_map(AllowEntry::parse).collect(),
            allowlist_only: false,
        }
    }

    /// Only the listed hosts and ranges pass (`ORBIT_OUTBOUND_MODE=allowlist`).
    pub fn allowlist_only(mut self) -> Self {
        self.allowlist_only = true;
        self
    }

    pub fn is_allowlist_only(&self) -> bool {
        self.allowlist_only
    }

    /// Whether `ORBIT_OUTBOUND_MODE` asks for allowlist mode: empty or `open` does not;
    /// `allowlist`, and anything unrecognised, does.
    pub fn mode_is_allowlist(value: &str) -> bool {
        !matches!(value.trim().to_ascii_lowercase().as_str(), "" | "open")
    }

    pub fn from_env() -> Self {
        let allow_private = allows_private(
            std::env::var("ORBIT_OUTBOUND_ALLOW_PRIVATE")
                .ok()
                .as_deref(),
        );
        let allowed = std::env::var("ORBIT_OUTBOUND_ALLOWED_HOSTS").unwrap_or_default();
        let policy = Self::new(allow_private, &allowed);
        match std::env::var("ORBIT_OUTBOUND_MODE") {
            Ok(mode) if Self::mode_is_allowlist(&mode) => policy.allowlist_only(),
            _ => policy,
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        self.allowed.iter().any(|entry| entry.matches_host(host))
    }

    /// Whether `url`'s host is on the list as written: a listed name, or an address
    /// literal inside a listed range. Nothing is resolved, so a name that is not listed
    /// is not on the list even if it would resolve into a listed range.
    pub fn lists_url(&self, url: &str) -> bool {
        let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
            return false;
        };
        let Some(host) = parsed.host_str() else {
            return false;
        };
        let literal = host.trim_start_matches('[').trim_end_matches(']');
        match literal.parse::<IpAddr>() {
            Ok(ip) => {
                let reached = reached_ip(ip);
                !is_hard_blocked(reached) && self.listed(ip.to_canonical(), reached)
            }
            Err(_) => self.host_allowed(host),
        }
    }

    /// Check a resolved address. `host_exempt` is true when the hostname was allowlisted.
    pub fn check_ip(&self, ip: IpAddr, host_exempt: bool) -> Result<(), OutboundError> {
        let written = ip.to_canonical();
        let ip = reached_ip(ip);
        if is_hard_blocked(ip) {
            return Err(OutboundError::Blocked);
        }
        let explicitly_allowed = host_exempt || self.listed(written, ip);
        if explicitly_allowed {
            return Ok(());
        }
        if self.allowlist_only {
            return Err(OutboundError::NotListed);
        }
        if is_loopback_or_link_local(ip) {
            return Err(OutboundError::Blocked);
        }
        if !self.allow_private && is_private(ip) {
            return Err(OutboundError::Blocked);
        }
        Ok(())
    }
}

impl OutboundPolicy {
    /// Whether a listed range holds the address as written or the IPv4 address it reaches.
    fn listed(&self, written: IpAddr, reached: IpAddr) -> bool {
        self.allowed
            .iter()
            .any(|entry| entry.matches_ip(written) || entry.matches_ip(reached))
    }
}

/// `ORBIT_OUTBOUND_ALLOW_PRIVATE`: unset or blank is the default `true`, as the mode reads
/// a blank value. One that is not a boolean must not leave private ranges open.
fn allows_private(value: Option<&str>) -> bool {
    let value = value.filter(|value| !value.trim().is_empty());
    crate::auth::parse_env_bool("ORBIT_OUTBOUND_ALLOW_PRIVATE", value, true).unwrap_or_else(
        |error| {
            // The policy is read again for many requests.
            static LOGGED: std::sync::Once = std::sync::Once::new();
            LOGGED.call_once(|| tracing::warn!(%error, "private addresses are blocked"));
            false
        },
    )
}

/// The address a connection to `ip` ends up at, for the policy: an IPv6 address that
/// carries an IPv4 address (IPv4-mapped `::ffff:0:0/96`, NAT64 `64:ff9b::/96` with the
/// address in the last 32 bits, 6to4 `2002::/16` with it in bits 16 to 47) is judged as
/// that IPv4 address, so `64:ff9b::7f00:1` is loopback.
fn reached_ip(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip.to_canonical() else {
        return ip.to_canonical();
    };
    let (segments, o) = (v6.segments(), v6.octets());
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        IpAddr::V4(Ipv4Addr::new(o[12], o[13], o[14], o[15]))
    } else if segments[0] == 0x2002 {
        IpAddr::V4(Ipv4Addr::new(o[2], o[3], o[4], o[5]))
    } else {
        IpAddr::V6(v6)
    }
}

/// Addresses that can never be allowlisted: cloud metadata, unspecified, multicast,
/// broadcast and reserved space.
fn is_hard_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || o[0] >= 240
                || o == [169, 254, 169, 254]
                || o == [169, 254, 170, 2]
                || o == [169, 254, 170, 23]
                || o == [168, 63, 129, 16]
                || o == [100, 100, 100, 200]
        }
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6.is_multicast()
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254)
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x23)
                || v6 == Ipv6Addr::new(0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

fn is_loopback_or_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unicast_link_local(),
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => v6.is_unique_local(),
    }
}

/// Resolve and vet the target of `url`. Returns the generic [`OutboundError`] category.
pub async fn check_outbound_url(url: &str, policy: &OutboundPolicy) -> Result<(), OutboundError> {
    resolve_outbound_url(url, policy).await.map(|_| ())
}

/// Resolve and vet the target of `url`, and return the addresses that passed, with the
/// URL's port, for a client that resolves on its own (curl `--resolve`) to be pinned to.
/// An address-literal host is checked and returned as it is.
pub async fn resolve_outbound_url(
    url: &str,
    policy: &OutboundPolicy,
) -> Result<Vec<SocketAddr>, OutboundError> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| OutboundError::Invalid)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(OutboundError::Invalid);
    }
    let host = parsed.host_str().ok_or(OutboundError::Invalid)?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = literal.parse::<IpAddr>() {
        policy.check_ip(ip, false)?;
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let exempt = policy.host_allowed(host);
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| OutboundError::Dns)?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(OutboundError::Dns);
    }
    addrs
        .iter()
        .try_for_each(|addr| policy.check_ip(addr.ip(), exempt))?;
    Ok(addrs)
}

/// DNS resolver that refuses to hand out blocked addresses, closing the gap between
/// the pre-flight check and the connection (DNS rebinding) and covering redirects.
struct GuardedResolver {
    policy: OutboundPolicy,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let policy = self.policy.clone();
        Box::pin(async move {
            let host = name.as_str().to_string();
            let exempt = policy.host_allowed(&host);
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|_| Box::new(OutboundError::Dns) as BoxError)?
                .collect();
            for addr in &addrs {
                policy
                    .check_ip(addr.ip(), exempt)
                    .map_err(|e| Box::new(e) as BoxError)?;
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Build a client for tenant-supplied URLs: custom CA support, address policy enforced
/// at DNS resolution, and redirects followed only within the same service (see
/// [`stays_with_service`]), since credentials travel with them.
pub fn guarded_client_with_policy(timeout: Duration, policy: OutboundPolicy) -> reqwest::Client {
    build_client(client_builder_with_custom_ca(timeout), timeout, |builder| {
        guard_client_builder(builder, policy.clone())
    })
}

/// [`guarded_client_with_policy`] for requests that change something. It follows only the
/// redirects that keep the method and the body (307, 308). Any other one would turn a POST
/// into a GET, whose answer reads as if the write was done; here it is the answer itself.
pub fn guarded_write_client(timeout: Duration, policy: OutboundPolicy) -> reqwest::Client {
    build_client(client_builder_with_custom_ca(timeout), timeout, |builder| {
        guard(builder, policy.clone(), |status| {
            matches!(status.as_u16(), 307 | 308)
        })
    })
}

/// The guarded clients of a connection that is read and written.
#[derive(Clone)]
pub struct GuardedHttp {
    reads: reqwest::Client,
    writes: reqwest::Client,
}

impl GuardedHttp {
    pub fn new(timeout: Duration, policy: OutboundPolicy) -> Self {
        Self {
            reads: guarded_client_with_policy(timeout, policy.clone()),
            writes: guarded_write_client(timeout, policy),
        }
    }

    pub fn request(
        &self,
        method: reqwest::Method,
        url: impl reqwest::IntoUrl,
    ) -> reqwest::RequestBuilder {
        if method.is_safe() {
            self.reads.request(method, url)
        } else {
            self.writes.request(method, url)
        }
    }
}

/// Apply the outbound guard (refusing resolver, same-service redirects only) to a client
/// builder that needs its own TLS settings, such as a Kubernetes client with a cluster CA
/// or client certificate. IP-literal hosts never reach the resolver: pair this with
/// [`check_outbound_url`] before each request.
pub fn guard_client_builder(
    builder: reqwest::ClientBuilder,
    policy: OutboundPolicy,
) -> reqwest::ClientBuilder {
    guard(builder, policy, |_| true)
}

/// Whether a redirect stays with the service that was asked: the same host with the same
/// scheme and port, or that host's move from http to https on any port. Another port is
/// another service, and plain http would carry the token unencrypted.
fn stays_with_service(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.host_str() == to.host_str()
        && ((from.scheme() == to.scheme()
            && from.port_or_known_default() == to.port_or_known_default())
            || (from.scheme() == "http" && to.scheme() == "https"))
}

fn guard(
    builder: reqwest::ClientBuilder,
    policy: OutboundPolicy,
    follows: fn(reqwest::StatusCode) -> bool,
) -> reqwest::ClientBuilder {
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        let stays = attempt
            .previous()
            .last()
            .is_some_and(|from| stays_with_service(from, attempt.url()));
        if attempt.previous().len() >= 3 || !stays || !follows(attempt.status()) {
            attempt.stop()
        } else {
            attempt.follow()
        }
    });
    builder
        .redirect(redirect)
        .dns_resolver(std::sync::Arc::new(GuardedResolver { policy }))
}

/// [`guarded_client_with_policy`] using the policy from the environment.
pub fn guarded_client(timeout: Duration) -> reqwest::Client {
    guarded_client_with_policy(timeout, OutboundPolicy::from_env())
}

/// Whether a failed request cannot have changed anything at its target: it was refused
/// here, no connection was made, or the target answered with a redirect that was refused.
pub fn never_sent(error: &reqwest::Error) -> bool {
    error.is_builder() || error.is_connect() || error.is_redirect()
}

/// Classify a failed outbound request into a generic, non-leaky description.
pub fn describe_request_error(error: &reqwest::Error) -> String {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = source {
        if let Some(outbound) = err.downcast_ref::<OutboundError>() {
            return format!("request refused ({})", outbound.category());
        }
        source = err.source();
    }
    if error.is_timeout() {
        "request failed (timeout)".into()
    } else if error.is_redirect() {
        "request failed (redirect to another host refused)".into()
    } else if error.is_connect() {
        // The error itself names the URL, and a host can be called `dns` or `tls`. A
        // certificate error names the host too, so it is recognised first.
        let text = std::error::Error::source(error)
            .map(|source| format!("{source:?}").to_ascii_lowercase())
            .unwrap_or_default();
        if text.contains("certificate") || text.contains("tls") || text.contains("ssl") {
            "request failed (tls)".into()
        } else if text.contains("dns") || text.contains("resolve") || text.contains("lookup") {
            "request failed (dns)".into()
        } else {
            "request failed (connect)".into()
        }
    } else {
        "request failed".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// Only a value that says so leaves private ranges open.
    #[test]
    fn an_unknown_value_blocks_private_addresses() {
        for value in [
            None,
            Some(""),
            Some(" "),
            Some("true"),
            Some("ON"),
            Some("1"),
        ] {
            assert!(allows_private(value), "{value:?}");
        }
        for value in ["false", "0", "No", "OFF", "disabled", "flase"] {
            assert!(!allows_private(Some(value)), "{value}");
        }
    }

    /// The words that tell a DNS or TLS failure apart can be part of the host name.
    #[tokio::test]
    async fn a_refused_connection_is_not_named_after_its_host() {
        let address = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        for host in ["dns-admin.example.com", "tls-proxy.example.com"] {
            let error = reqwest::Client::builder()
                .no_proxy()
                .resolve(host, address)
                .build()
                .unwrap()
                .get(format!("https://{host}:{}/", address.port()))
                .send()
                .await
                .unwrap_err();
            assert_eq!(describe_request_error(&error), "request failed (connect)");
        }
    }

    #[test]
    fn default_policy_matrix() {
        let p = OutboundPolicy::default();
        for blocked in [
            "127.0.0.1",
            "127.8.9.1",
            "::1",
            "169.254.169.254",
            "169.254.10.10",
            "fe80::1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
            "255.255.255.255",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "fd00:ec2::254",
            "100.100.100.200",
            "240.0.0.1",
            "168.63.129.16",
            "169.254.170.23",
            "fd00:ec2::23",
            "fd20:ce::254",
        ] {
            assert_eq!(
                p.check_ip(ip(blocked), false),
                Err(OutboundError::Blocked),
                "{blocked}"
            );
        }
        for allowed in [
            "10.1.2.3",
            "172.16.0.5",
            "192.168.2.10",
            "100.64.0.1",
            "fd12::1",
            "8.8.8.8",
            "2606:4700::1",
        ] {
            assert!(p.check_ip(ip(allowed), false).is_ok(), "{allowed}");
        }
    }

    /// NAT64 (64:ff9b::/96) and 6to4 (2002::/16) addresses reach the IPv4 address they
    /// carry, so they are judged as that address.
    #[test]
    fn ipv6_addresses_that_carry_ipv4_are_judged_as_the_ipv4_address() {
        let p = OutboundPolicy::default();
        for blocked in [
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::",
            "2002:a9fe:a9fe::1",
            "2002:a9fe:a9fe:1:2:3:4:5",
        ] {
            assert_eq!(
                p.check_ip(ip(blocked), false),
                Err(OutboundError::Blocked),
                "{blocked}"
            );
        }
        assert!(p.check_ip(ip("64:ff9b::808:808"), false).is_ok());
        assert!(p.check_ip(ip("2002:808:808::1"), false).is_ok());
        let strict = OutboundPolicy::new(false, "");
        for private in ["64:ff9b::a00:1", "2002:c0a8:1::1"] {
            assert_eq!(
                strict.check_ip(ip(private), false),
                Err(OutboundError::Blocked),
                "{private}"
            );
        }
        // The metadata address stays refused, whatever the allowlist says.
        let listed = OutboundPolicy::new(true, "169.254.0.0/16,64:ff9b::/96");
        assert_eq!(
            listed.check_ip(ip("64:ff9b::a9fe:a9fe"), false),
            Err(OutboundError::Blocked)
        );
        assert!(!listed.lists_url("http://[64:ff9b::a9fe:a9fe]/"));
    }

    #[test]
    fn strict_policy_blocks_private_ranges() {
        let p = OutboundPolicy::new(false, "");
        for blocked in [
            "10.0.0.1",
            "172.31.255.1",
            "192.168.0.1",
            "100.64.1.1",
            "fc00::1",
        ] {
            assert_eq!(
                p.check_ip(ip(blocked), false),
                Err(OutboundError::Blocked),
                "{blocked}"
            );
        }
        assert!(p.check_ip(ip("93.184.216.34"), false).is_ok());
    }

    #[test]
    fn allowlist_exempts_cidr_and_ip_but_never_metadata() {
        let p = OutboundPolicy::new(
            false,
            "10.0.0.0/8, 127.0.0.1 ,fe80::/10,169.254.0.0/16,ollama.internal",
        );
        assert!(p.check_ip(ip("10.9.9.9"), false).is_ok());
        assert!(p.check_ip(ip("127.0.0.1"), false).is_ok());
        assert!(p.check_ip(ip("fe80::5"), false).is_ok());
        assert!(p.check_ip(ip("169.254.1.1"), false).is_ok());
        assert_eq!(
            p.check_ip(ip("127.0.0.2"), false),
            Err(OutboundError::Blocked)
        );
        assert_eq!(
            p.check_ip(ip("192.168.0.1"), false),
            Err(OutboundError::Blocked)
        );
        assert_eq!(
            p.check_ip(ip("169.254.170.23"), false),
            Err(OutboundError::Blocked)
        );
        // Metadata endpoints stay blocked even inside an allowlisted CIDR or host.
        assert_eq!(
            p.check_ip(ip("169.254.169.254"), false),
            Err(OutboundError::Blocked)
        );
        assert_eq!(
            p.check_ip(ip("169.254.169.254"), true),
            Err(OutboundError::Blocked)
        );
        assert!(p.host_allowed("Ollama.Internal"));
        assert!(p.check_ip(ip("127.0.0.5"), true).is_ok());
    }

    #[test]
    fn allow_entry_parsing() {
        assert_eq!(AllowEntry::parse("10.0.0.0/33"), None);
        assert_eq!(AllowEntry::parse(" "), None);
        let c24 = AllowEntry::parse("192.168.1.0/24").unwrap();
        assert!(c24.matches_ip(ip("192.168.1.77")));
        assert!(!c24.matches_ip(ip("192.168.2.1")));
        let c12 = AllowEntry::parse("10.0.0.0/12").unwrap();
        assert!(c12.matches_ip(ip("10.15.0.1")));
        assert!(!c12.matches_ip(ip("10.16.0.1")));
    }

    #[tokio::test]
    async fn url_check_rejects_literals_and_bad_schemes() {
        let p = OutboundPolicy::default();
        for url in [
            "http://169.254.169.254/latest/meta-data",
            "http://127.0.0.1:8080/x",
            "http://[::1]/x",
            "http://[fe80::1]/x",
            "http://0.0.0.0/",
        ] {
            assert_eq!(
                check_outbound_url(url, &p).await,
                Err(OutboundError::Blocked),
                "{url}"
            );
        }
        assert_eq!(
            check_outbound_url("ftp://example.com", &p).await,
            Err(OutboundError::Invalid)
        );
        assert_eq!(
            check_outbound_url("not a url", &p).await,
            Err(OutboundError::Invalid)
        );
        assert!(check_outbound_url("http://10.1.2.3:8080/v1", &p)
            .await
            .is_ok());
        let allow = OutboundPolicy::new(true, "127.0.0.1");
        assert!(check_outbound_url("http://127.0.0.1:9/", &allow)
            .await
            .is_ok());
        // `localhost` resolves to loopback and is blocked unless named in the allowlist.
        assert_eq!(
            check_outbound_url("http://localhost:9/", &p).await,
            Err(OutboundError::Blocked)
        );
        assert!(check_outbound_url(
            "http://localhost:9/",
            &OutboundPolicy::new(true, "localhost")
        )
        .await
        .is_ok());
    }

    /// The vetted addresses come back with the URL's port, for a client to be pinned to.
    #[tokio::test]
    async fn resolve_returns_the_vetted_addresses_with_the_port() {
        let p = OutboundPolicy::default();
        assert_eq!(
            resolve_outbound_url("https://10.1.2.3/EWS", &p).await,
            Ok(vec!["10.1.2.3:443".parse().unwrap()])
        );
        let allow = OutboundPolicy::new(true, "localhost");
        let addrs = resolve_outbound_url("http://localhost:9/", &allow)
            .await
            .unwrap();
        assert!(!addrs.is_empty());
        assert!(addrs
            .iter()
            .all(|addr| addr.ip().is_loopback() && addr.port() == 9));
        assert_eq!(
            resolve_outbound_url("http://localhost:9/", &p).await,
            Err(OutboundError::Blocked)
        );
    }

    #[tokio::test]
    async fn guarded_client_refuses_blocked_hostname_and_cross_host_redirect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://other.invalid/x\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        // Allowlisted loopback: the 302 to another host is returned, not followed.
        let client = guarded_client_with_policy(
            Duration::from_secs(5),
            OutboundPolicy::new(true, "localhost"),
        );
        let response = client
            .get(format!("http://localhost:{port}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 302);
        // Not allowlisted: the resolver refuses loopback.
        let strict = guarded_client_with_policy(Duration::from_secs(5), OutboundPolicy::default());
        let error = strict
            .get(format!("http://localhost:{port}/"))
            .send()
            .await
            .unwrap_err();
        let text = describe_request_error(&error);
        assert!(text.contains("blocked"), "{text}");
    }

    /// The whole answer to one request per connection, and the requests that arrived.
    async fn answering(reply: String) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 1024];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (port, hits)
    }

    /// Another port of the host is another service: it gets no request, and so no token.
    #[tokio::test]
    async fn a_redirect_to_another_port_of_the_host_is_not_followed() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_string();
        let (other, hits) = answering(ok).await;
        let (port, _) = answering(format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{other}/x\r\nContent-Length: 0\r\n\r\n"
        ))
        .await;
        let policy = OutboundPolicy::new(true, "localhost");
        let timeout = Duration::from_secs(5);
        for client in [
            guarded_client_with_policy(timeout, policy.clone()),
            guarded_write_client(timeout, policy),
        ] {
            let response = client
                .get(format!("http://localhost:{port}/"))
                .header("PRIVATE-TOKEN", "synthetic")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), 307);
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn a_redirect_stays_with_the_service_that_was_asked() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        for (from, to, stays) in [
            ("https://git.test/a", "https://git.test/b", true),
            ("https://git.test/a", "https://git.test:443/b", true),
            ("http://git.test/a", "https://git.test/a", true),
            ("http://git.test:8080/a", "https://git.test:8443/a", true),
            ("https://git.test/a", "http://git.test/a", false),
            ("https://git.test:8443/a", "http://git.test:8443/a", false),
            ("https://git.test/a", "https://git.test:9443/a", false),
            ("http://git.test/a", "http://git.test:8080/a", false),
            ("https://git.test/a", "https://other.test/a", false),
        ] {
            assert_eq!(
                stays_with_service(&url(from), &url(to)),
                stays,
                "{from} -> {to}"
            );
        }
    }

    /// The client that takes the place of one that cannot be built has the same limits.
    #[tokio::test]
    async fn a_client_that_cannot_be_built_keeps_the_guard_and_the_timeout() {
        let corrupt = reqwest::Certificate::from_pem(
            b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        let timeout = Duration::from_millis(300);
        let build = |policy: OutboundPolicy| {
            let broken = reqwest::Client::builder().add_root_certificate(corrupt.clone());
            build_client(broken, timeout, |builder| {
                guard_client_builder(builder, policy.clone())
            })
        };
        let (port, hits) = answering("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
        let refused = build(OutboundPolicy::default())
            .get(format!("http://localhost:{port}/"))
            .send()
            .await;
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(describe_request_error(&refused.unwrap_err()).contains("blocked"));
        // Accepts the connection and never answers.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://localhost:{}/", silent.local_addr().unwrap().port());
        let listed = build(OutboundPolicy::new(true, "localhost"));
        let answer = tokio::time::timeout(Duration::from_secs(5), listed.get(url).send()).await;
        assert!(answer
            .expect("the client has its timeout")
            .unwrap_err()
            .is_timeout());
    }

    #[tokio::test]
    async fn allowlist_mode_passes_only_listed_hosts_and_ranges() {
        let listed = OutboundPolicy::new(true, "localhost,192.0.2.0/24").allowlist_only();
        // Public and private addresses that are not listed are refused, before any
        // connection and without a fallback.
        for url in [
            "http://203.0.113.7/",
            "http://10.1.2.3/",
            "http://198.51.100.1/api/v4",
        ] {
            assert_eq!(
                check_outbound_url(url, &listed).await,
                Err(OutboundError::NotListed),
                "{url}"
            );
        }
        // A listed range and a listed name pass, including a base URL on a subpath.
        assert!(
            check_outbound_url("https://192.0.2.10/gitlab/api/v4", &listed)
                .await
                .is_ok()
        );
        assert!(
            check_outbound_url("http://localhost:9/gitlab/api/v4", &listed)
                .await
                .is_ok()
        );
        // Addresses that are never allowed stay refused even inside a listed range.
        let metadata = OutboundPolicy::new(true, "169.254.0.0/16").allowlist_only();
        assert_eq!(
            check_outbound_url("http://169.254.169.254/", &metadata).await,
            Err(OutboundError::Blocked)
        );
        // Open mode is unchanged: public and private addresses pass.
        let open = OutboundPolicy::new(true, "localhost,192.0.2.0/24");
        assert!(check_outbound_url("http://203.0.113.7/", &open)
            .await
            .is_ok());
        assert!(check_outbound_url("http://10.1.2.3/", &open).await.is_ok());
        assert!(!open.is_allowlist_only());
        assert_eq!(OutboundError::NotListed.category(), "not_listed");
    }

    #[test]
    fn allowlist_mode_reads_the_list_as_written() {
        let policy = OutboundPolicy::new(true, "gitlab.site.example,192.0.2.0/24").allowlist_only();
        assert!(policy.lists_url("https://gitlab.site.example/api/v4"));
        assert!(policy.lists_url("https://GITLAB.site.example:8443/sub/path"));
        assert!(policy.lists_url("https://192.0.2.10/"));
        assert!(!policy.lists_url("https://gitlab.com/api/v4"));
        assert!(!policy.lists_url("https://198.51.100.1/"));
        assert!(!policy.lists_url("not a url"));
        assert!(!OutboundPolicy::new(true, "169.254.0.0/16").lists_url("http://169.254.169.254/"));
    }

    #[test]
    fn an_unrecognised_mode_fails_closed() {
        for open in ["", "open", " OPEN "] {
            assert!(!OutboundPolicy::mode_is_allowlist(open), "{open}");
        }
        for closed in ["allowlist", "Allowlist", "allow-list", "strict"] {
            assert!(OutboundPolicy::mode_is_allowlist(closed), "{closed}");
        }
    }

    /// A listed host that redirects elsewhere: the redirect is returned, never followed,
    /// so a request cannot leave the list through a 302. A redirect on the same listed
    /// host (a subpath) is followed.
    #[tokio::test]
    async fn allowlist_mode_does_not_follow_a_redirect_off_the_list() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let reply: &[u8] = if request.starts_with("GET /away") {
                    b"HTTP/1.1 302 Found\r\nLocation: http://203.0.113.7/x\r\nContent-Length: 0\r\n\r\n"
                } else if request.starts_with("GET /moved") {
                    b"HTTP/1.1 301 Moved\r\nLocation: /gitlab/api/v4/version\r\nContent-Length: 0\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
                };
                let _ = sock.write_all(reply).await;
            }
        });
        let client = guarded_client_with_policy(
            Duration::from_secs(5),
            OutboundPolicy::new(true, "localhost").allowlist_only(),
        );
        let away = client
            .get(format!("http://localhost:{port}/away"))
            .send()
            .await
            .unwrap();
        assert_eq!(away.status().as_u16(), 302);
        let moved = client
            .get(format!("http://localhost:{port}/moved"))
            .send()
            .await
            .unwrap();
        assert_eq!(moved.status().as_u16(), 200);
        assert_eq!(moved.url().path(), "/gitlab/api/v4/version");
        // With only another address listed, the same server is refused at resolution.
        let unlisted = guarded_client_with_policy(
            Duration::from_secs(5),
            OutboundPolicy::new(true, "192.0.2.1").allowlist_only(),
        );
        let error = unlisted
            .get(format!("http://localhost:{port}/"))
            .send()
            .await
            .unwrap_err();
        assert!(describe_request_error(&error).contains("not_listed"));
    }

    #[test]
    fn a_bundle_that_cannot_be_read_does_not_hide_the_others() {
        let dir = std::env::temp_dir().join(format!("orbit-ca-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let block =
            |text: &str| format!("-----BEGIN CERTIFICATE-----\n{text}\n-----END CERTIFICATE-----");
        let named = |name: &str| dir.join(name).to_str().unwrap().to_string();
        std::fs::write(
            named("two.pem"),
            format!("{}\n# note\n{}\n", block("A"), block("B")),
        )
        .unwrap();
        let paths = [
            ("SSL_CERT_FILE", named("missing.pem")),
            ("REQUESTS_CA_BUNDLE", named("two.pem")),
            ("NODE_EXTRA_CA_CERTS", named("two.pem")),
        ];
        let found: Vec<_> = certificates_of(&paths)
            .into_iter()
            .map(|(_, _, block)| block)
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [block("A").into_bytes(), block("B").into_bytes()]);
    }

    #[test]
    fn extracts_multiple_certificate_blocks() {
        let pem =
            b"subject=/CN=one\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n\
-----BEGIN CERTIFICATE-----\nBBBB\n-----END CERTIFICATE-----\n";
        let blocks = certificate_blocks(pem);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].ends_with(b"-----END CERTIFICATE-----"));
        assert!(blocks[1].starts_with(b"-----BEGIN CERTIFICATE-----"));
    }

    #[test]
    fn ignores_unterminated_blocks() {
        let pem = b"-----BEGIN CERTIFICATE-----\nAAAA\n";
        assert!(certificate_blocks(pem).is_empty());
    }

    #[test]
    fn builds_a_client_without_a_configured_bundle() {
        // No env overrides in tests: the client must still build and be usable.
        let client = client_with_custom_ca(Duration::from_secs(1));
        assert!(client.get("http://127.0.0.1:1/").build().is_ok());
    }
}
