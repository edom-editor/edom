//! Network access: the one place the core reaches the network from.
//!
//! This is the sibling of [`crate::fs`]. Everything the core fetches goes through
//! [`NetAccess::fetch`], which asks [`NetAccess::check`] first: the owner fetches anything,
//! the core's features only `http:` and `https:` and, where they say so, only their hosts
//! or origin and nothing on this machine or the local network ([`NetPrincipal`],
//! spec/security/broker.md); Lisp packages reach the network only through the runtime's
//! guard. The check for local sockets ([`NetAccess::listen_socket`]) allows every socket
//! the core itself names. `file:` URLs are read through the editor's [`FileAccess`], so
//! they pass the file-system check as well.
//!
//! Fetching blocks, so it is never called on the thread that owns the editor
//! ([`crate::Editor::browse`] starts a thread per fetch). A [`Fetcher`] is the transport:
//! [`RealNet`] speaks HTTP and HTTPS with `ureq`; [`MemNet`] serves canned responses to tests
//! and can be made slow or left hanging.

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use url::Url;

use crate::fs::{FileAccess, FsErrorKind};

/// What a fetch asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: Url,
    /// The body may be at most this long; a longer one fails with
    /// [`NetErrorKind::TooLarge`] without being read to the end.
    pub max_len: u64,
    /// For connecting and for the whole exchange.
    pub timeout: Duration,
}

/// What came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The URL the body came from, after redirects.
    pub url: Url,
    /// The `Content-Type` header, if there was one.
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetErrorKind {
    /// A scheme other than `file`, `http` and `https`.
    UnsupportedScheme,
    /// The server answered with an error status.
    Status(u16),
    /// The body is longer than the request allows.
    TooLarge,
    /// The capability check refused the origin.
    Denied,
    /// No such file, for a `file:` URL.
    NotFound,
    /// Anything else: resolution, connection, TLS, a timeout, a broken transfer.
    Failed,
    /// The server sent the request elsewhere: the message is the `Location`, which
    /// [`NetAccess::fetch_as`] checks before it follows it (SEC-0096). A fetcher never
    /// follows a redirect itself.
    Redirect,
}

/// At most this many redirects are followed for one fetch.
pub const MAX_REDIRECTS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetError {
    pub kind: NetErrorKind,
    pub message: String,
}

impl NetError {
    pub fn new(kind: NetErrorKind, message: impl Into<String>) -> NetError {
        NetError {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NetError {}

/// An HTTP exchange with a method, headers and a body, for a protocol over HTTP (WebDAV, the
/// bookmark sync, WV-0055). Redirects are not followed: a 3xx comes back as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// `GET`, `PUT`, `DELETE`, ...
    pub method: String,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// The answer's body may be at most this long ([`NetErrorKind::TooLarge`]).
    pub max_len: u64,
    /// For connecting and for the whole exchange.
    pub timeout: Duration,
}

/// What an [`Exchange`] got back: any status, error statuses included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    /// The first header called `name` (any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// The transport for `http:` and `https:` URLs. Called on a background thread; it may block
/// for as long as the request's timeout.
pub trait Fetcher: Send + Sync {
    fn fetch(&self, request: &Request) -> Result<Response, NetError>;

    /// [`Fetcher::fetch`], connecting only to public addresses: a host whose name resolves
    /// to this machine or the local network ([`is_local_ip`]) is refused, at every
    /// connection the fetch makes, so a name rebound in DNS after a check reaches nothing
    /// local (spec/security/broker.md#R84). A transport that cannot hold to that refuses.
    fn fetch_public(&self, request: &Request) -> Result<Response, NetError> {
        Err(NetError::new(
            NetErrorKind::Denied,
            format!(
                "Cannot fetch {}: this transport cannot keep to public addresses",
                request.url
            ),
        ))
    }

    /// Make `exchange` and return the answer, whatever its status. A transport that only
    /// fetches refuses.
    fn exchange(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        Err(NetError::new(
            NetErrorKind::UnsupportedScheme,
            format!(
                "Cannot {} {}: this transport only fetches",
                exchange.method, exchange.url
            ),
        ))
    }

    /// [`Fetcher::exchange`], connecting only to public addresses, as
    /// [`Fetcher::fetch_public`] fetches. A transport that cannot hold to that refuses.
    fn exchange_public(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        Err(NetError::new(
            NetErrorKind::Denied,
            format!(
                "Cannot {} {}: this transport cannot keep to public addresses",
                exchange.method, exchange.url
            ),
        ))
    }
}

/// Who a fetch is for: what [`NetAccess::check`] decides on (P-17, SEC-0070).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetPrincipal {
    /// The owner: a page the owner opened (typed, a link followed, a bookmark, the
    /// session). `http:`, `https:` and `file:`.
    Owner,
    /// A resource a page asks for (the built-in renderer's stylesheets): `http:` and
    /// `https:`, but not a local or private host from a public page, and `file:` only for
    /// a page that is a file itself.
    Subresource { page: Url },
    /// A feature of the core (the blocker's filter lists): `http:` and `https:` only.
    Core(&'static str),
    /// A feature of the core held to a list of hosts (helia's PDF fetcher, HEL-0013):
    /// `http:` and `https:` to one of `hosts` or a name under one, and never a host on
    /// this machine or the local network, whatever the list says.
    CoreHosts {
        what: &'static str,
        hosts: Vec<String>,
    },
    /// A feature of the core held to the one origin the owner configured for it (the
    /// bookmark sync's WebDAV server, WV-0055): exactly that scheme, host and port, which
    /// may be on the home network since the owner named it; `https:` only, or `http:` to
    /// 127.0.0.1 (tests).
    CoreOrigin { what: &'static str, origin: Url },
    /// A Lisp package's brokered fetch (protocol 24, spec/security/broker.md#R79): `http:`
    /// and `https:` to a host it was granted, by name or as `host:port`, and nothing else,
    /// a redirect included; `any` for a principal granted the network whole (remote
    /// control's `network`). A host on this machine or the local network only when granted
    /// by that name.
    Package {
        package: String,
        hosts: Vec<String>,
        any: bool,
    },
}

/// Whether `url`'s host is one of `hosts`, by name or as `host:port` (a `net` grant's
/// target, compared as [`crate::Grant`]s are, ignoring case).
pub fn url_host_granted(url: &Url, hosts: &[String]) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let port = url.port_or_known_default();
    hosts.iter().any(|target| {
        target.eq_ignore_ascii_case(host)
            || port.is_some_and(|p| target.eq_ignore_ascii_case(&format!("{host}:{p}")))
    })
}

/// Whether `url` may be used by a [`NetPrincipal::CoreOrigin`]: `https:` with a host, or
/// `http:` to 127.0.0.1.
pub fn secure_or_loopback(url: &Url) -> bool {
    match url.scheme() {
        "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        "http" => url.host() == Some(url::Host::Ipv4(std::net::Ipv4Addr::LOCALHOST)),
        _ => false,
    }
}

/// Whether `host` is `allowed` or a name under it (`export.arxiv.org` under `arxiv.org`).
pub fn host_within(host: &str, allowed: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let allowed = allowed.trim_end_matches('.').to_ascii_lowercase();
    !allowed.is_empty()
        && (host == allowed
            || host
                .strip_suffix(&allowed)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// Whether `host` is this machine, the local network or the owner's private network: a
/// name that is one label (`nas`), `localhost` and `*.localhost`, `*.local`, `*.home.arpa`,
/// `*.internal`, Tailscale's `*.ts.net`; an address in 127.0.0.0/8, 10.0.0.0/8,
/// 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, Tailscale's 100.64.0.0/10 or 0.0.0.0;
/// `::1`, `::`, fc00::/7, fe80::/10, and IPv4 addresses of those mapped into IPv6. Pages
/// on such hosts are the owner's home stack and dev servers; a public page may not reach
/// them ([`NetPrincipal::Subresource`], the web views' rule list, F-19).
pub fn is_local_host(host: &url::Host<&str>) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    fn v4(ip: Ipv4Addr) -> bool {
        let [a, b, ..] = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || a == 0
            || ip.is_broadcast()
            || ip.is_multicast()
            || (a == 198 && (b & 0xfe) == 18)
            || (a == 100 && (64..128).contains(&b))
    }
    fn v6(ip: Ipv6Addr) -> bool {
        let segments = ip.segments();
        let first = segments[0];
        let [a, b, c, d] = [
            segments[6] >> 8,
            segments[6] & 0xff,
            segments[7] >> 8,
            segments[7] & 0xff,
        ]
        .map(|octet| octet as u8);
        let embedded = Ipv4Addr::new(a, b, c, d);
        ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_multicast()
            || (first & 0xfe00) == 0xfc00
            || (first & 0xffc0) == 0xfe80
            || ip.to_ipv4_mapped().is_some_and(v4)
            // IPv4-compatible (`::a.b.c.d`) and NAT64 (`64:ff9b::/96`) forms of a local
            // IPv4 address.
            || (segments[..6] == [0; 6] && v4(embedded))
            || (segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && v4(embedded))
    }
    match host {
        url::Host::Ipv4(ip) => v4(*ip),
        url::Host::Ipv6(ip) => v6(*ip),
        url::Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !name.contains('.')
                || [
                    ".localhost",
                    ".local",
                    ".home.arpa",
                    ".internal",
                    ".ts.net",
                    ".lan",
                    ".home",
                    ".corp",
                    ".intranet",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        }
    }
}

/// Whether `ip` is an address on this machine, the local network or the owner's private
/// network ([`is_local_host`]'s addresses).
pub fn is_local_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => is_local_host(&url::Host::Ipv4(ip)),
        std::net::IpAddr::V6(ip) => is_local_host(&url::Host::Ipv6(ip)),
    }
}

/// What a fetch that keeps to public addresses says of a host that resolves to a local
/// one (R84).
fn local_address_refused(url: &Url) -> NetError {
    NetError::new(
        NetErrorKind::Denied,
        format!(
            "Cannot fetch {url}: its host resolves to an address on this machine or the local \
             network, which a grant of its name does not reach"
        ),
    )
}

/// Whether `url` names a host that [`is_local_host`].
pub fn is_local_url(url: &Url) -> bool {
    url.host().is_some_and(|host| is_local_host(&host))
}

/// Whether a fetch or exchange of `url` for `principal` connects only to public addresses:
/// a package's host is reached only there unless its grant names the local host or address
/// itself (R84), since its name may be rebound to one.
fn keeps_to_public(url: &Url, principal: &NetPrincipal) -> bool {
    match principal {
        NetPrincipal::Package { hosts, .. } => !(is_local_url(url) && url_host_granted(url, hosts)),
        _ => false,
    }
}

/// The core's network access. Every fetch the core makes is [`NetAccess::fetch_as`].
#[derive(Clone)]
pub struct NetAccess {
    fetcher: Arc<dyn Fetcher>,
    files: FileAccess,
    /// The native package whose powers this copy is held to (decision 0187), if any.
    held: Option<Arc<crate::package::Held>>,
}

impl NetAccess {
    pub(crate) fn new(fetcher: Arc<dyn Fetcher>, files: FileAccess) -> NetAccess {
        NetAccess {
            fetcher,
            files,
            held: None,
        }
    }

    /// The same network, held to a native package's network powers and, for `file:` URLs
    /// and sockets, its file powers (`None`: to the principal's check only), decision
    /// 0187. Its copies, on any thread, are held too.
    pub fn held_by(&self, held: Option<Arc<crate::package::Held>>) -> NetAccess {
        NetAccess {
            fetcher: self.fetcher.clone(),
            files: self.files.held_by(held.clone()),
            held,
        }
    }

    pub(crate) fn set_fetcher(&mut self, fetcher: Arc<dyn Fetcher>) {
        self.fetcher = fetcher;
    }

    pub(crate) fn set_files(&mut self, files: FileAccess) {
        self.files = files;
    }

    /// The capability check for `principal` fetching `url` ([`NetPrincipal`]). Lisp has
    /// no network through the core; its packages are held by the runtime's guard.
    ///
    /// A copy lent to a native package's code is also held to its manifest's network
    /// powers (decision 0187): a host it declares, or a name under one, or the server a
    /// setting it declares names; a `file:` URL to its file powers.
    fn check(&self, url: &Url, principal: &NetPrincipal) -> Result<(), NetError> {
        let denied = |why: String| Err(NetError::new(NetErrorKind::Denied, why));
        let scheme = url.scheme();
        if let Some(held) = &self.held {
            let within = match scheme {
                "file" => url.to_file_path().map_or_else(
                    |()| Err(format!("{} may not read {url}", held.package)),
                    |path| held.file(&path, false),
                ),
                _ => held.url(url),
            };
            within.map_err(|why| NetError::new(NetErrorKind::Denied, why))?;
        }
        match principal {
            NetPrincipal::Owner => Ok(()),
            NetPrincipal::Core(what) => match scheme {
                "http" | "https" => Ok(()),
                _ => denied(format!(
                    "the core ({what}) fetches only http: and https:, not {url}"
                )),
            },
            NetPrincipal::CoreHosts { what, hosts } => {
                if !matches!(scheme, "http" | "https") {
                    return denied(format!(
                        "the core ({what}) fetches only http: and https:, not {url}"
                    ));
                }
                if is_local_url(url) {
                    return denied(format!(
                        "the core ({what}) may not reach {url} on this machine or the local \
                         network"
                    ));
                }
                let host = url.host_str().unwrap_or_default();
                if hosts.iter().any(|allowed| host_within(host, allowed)) {
                    Ok(())
                } else {
                    denied(format!("the core ({what}) has no grant for {host}"))
                }
            }
            NetPrincipal::CoreOrigin { what, origin } => {
                if !secure_or_loopback(url) {
                    return denied(format!("the core ({what}) speaks only https:, not {url}"));
                }
                if url.origin() == origin.origin() {
                    Ok(())
                } else {
                    denied(format!(
                        "the core ({what}) may reach only {}, not {url}",
                        origin.origin().ascii_serialization()
                    ))
                }
            }
            NetPrincipal::Package {
                package,
                hosts,
                any,
            } => {
                if !matches!(scheme, "http" | "https") {
                    return denied(format!(
                        "{package} fetches only http: and https:, not {url}"
                    ));
                }
                if *any || url_host_granted(url, hosts) {
                    Ok(())
                } else {
                    denied(format!(
                        "{package} has no grant for {}",
                        url.host_str().unwrap_or_default()
                    ))
                }
            }
            NetPrincipal::Subresource { page } => {
                let remote = matches!(page.scheme(), "http" | "https");
                match scheme {
                    "file" if remote => denied(format!(
                        "{page} is a web page and may not read the file {url}"
                    )),
                    "http" | "https" if remote && !is_local_url(page) && is_local_url(url) => {
                        denied(format!(
                            "{page} is a public page and may not reach {url} on this machine or \
                             the local network"
                        ))
                    }
                    _ => Ok(()),
                }
            }
        }
    }

    /// Whether the owner may load `url` at all: the capability check, for a caller that
    /// does not fetch through here itself (the host's web view, [`crate::web`]).
    pub(crate) fn allows(&self, url: &Url) -> Result<(), NetError> {
        self.check(url, &NetPrincipal::Owner)
    }

    /// Fetch `request.url` for `principal`. Blocks; call it off the editor's thread.
    /// Every redirect is checked as the first URL was (SEC-0096): a public page cannot
    /// redirect its stylesheet to the local network, nor a site the owner opened to a
    /// `file:` URL.
    pub fn fetch_as(
        &self,
        request: &Request,
        principal: &NetPrincipal,
    ) -> Result<Response, NetError> {
        let mut request = request.clone();
        for _ in 0..=MAX_REDIRECTS {
            self.check(&request.url, principal)?;
            let public = keeps_to_public(&request.url, principal);
            let fetched = match public && matches!(request.url.scheme(), "http" | "https") {
                true => self.fetcher.fetch_public(&request),
                false => self.fetch_unchecked(&request),
            };
            match fetched {
                Err(error) if error.kind == NetErrorKind::Redirect => {
                    let next = request.url.join(&error.message).map_err(|_| {
                        NetError::new(
                            NetErrorKind::Failed,
                            format!(
                                "{} redirected to {:?}, which is no URL",
                                request.url, error.message
                            ),
                        )
                    })?;
                    if !matches!(next.scheme(), "http" | "https") {
                        return Err(NetError::new(
                            NetErrorKind::Denied,
                            format!(
                                "{} redirected to {next}, which is not a web address",
                                request.url
                            ),
                        ));
                    }
                    request.url = next;
                }
                other => return other,
            }
        }
        Err(NetError::new(
            NetErrorKind::Failed,
            format!("{} redirected more than {MAX_REDIRECTS} times", request.url),
        ))
    }

    /// Make `exchange` for `principal`, checked first; `http:` and `https:` only. Blocks;
    /// call it off the editor's thread.
    pub fn exchange_as(
        &self,
        exchange: &Exchange,
        principal: &NetPrincipal,
    ) -> Result<Answer, NetError> {
        self.check(&exchange.url, principal)?;
        match exchange.url.scheme() {
            // As a fetch is (R84): a package's host only at public addresses, unless its
            // grant names the local host or address itself.
            "http" | "https" if keeps_to_public(&exchange.url, principal) => {
                self.fetcher.exchange_public(exchange)
            }
            "http" | "https" => self.fetcher.exchange(exchange),
            other => Err(NetError::new(
                NetErrorKind::UnsupportedScheme,
                format!("Cannot reach {}: no support for {other}:", exchange.url),
            )),
        }
    }

    /// Fetch `request.url` for the owner ([`NetAccess::fetch_as`]).
    #[cfg(test)]
    pub(crate) fn fetch(&self, request: &Request) -> Result<Response, NetError> {
        self.fetch_as(request, &NetPrincipal::Owner)
    }

    fn fetch_unchecked(&self, request: &Request) -> Result<Response, NetError> {
        match request.url.scheme() {
            "http" | "https" => self.fetcher.fetch(request),
            "file" => self.read_file(request),
            other => Err(NetError::new(
                NetErrorKind::UnsupportedScheme,
                format!("Cannot fetch {}: no support for {other}: URLs", request.url),
            )),
        }
    }

    fn read_file(&self, request: &Request) -> Result<Response, NetError> {
        let url = &request.url;
        let path = url.to_file_path().map_err(|()| {
            NetError::new(
                NetErrorKind::Failed,
                format!("{url} does not name a local file"),
            )
        })?;
        let body = self
            .files
            .read(&path, request.max_len)
            .map_err(|error| match error.kind {
                FsErrorKind::NotFound => NetError::new(NetErrorKind::NotFound, error.message),
                FsErrorKind::TooLarge => NetError::new(
                    NetErrorKind::TooLarge,
                    format!(
                        "{} is larger than the limit of {} bytes",
                        path.display(),
                        request.max_len
                    ),
                ),
                _ => NetError::new(NetErrorKind::Failed, error.message),
            })?;
        Ok(Response {
            url: url.clone(),
            content_type: content_type_of_path(url.path()).map(str::to_owned),
            body,
        })
    }
}

/// The content type a file name's extension implies, for files, which have no header.
fn content_type_of_path(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "txt" | "text" | "md" | "rs" | "rkt" | "el" | "toml" | "json" => "text/plain",
        _ => return None,
    })
}

/// HTTP and HTTPS through `ureq`: blocking, with rustls. A redirect is not followed here
/// but handed back ([`NetErrorKind::Redirect`]) for [`NetAccess::fetch_as`] to check;
/// compressed bodies are decoded, and nothing is kept between requests (no cookies, no
/// cache).
#[derive(Debug, Clone, Copy, Default)]
pub struct RealNet;

/// The addresses `netloc` (`HOST:PORT`) resolves to that are public: none on this machine
/// or the local network. Failing when none is left (R84).
pub fn public_addresses(netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    let public: Vec<_> = netloc
        .to_socket_addrs()?
        .filter(|addr| !is_local_ip(addr.ip()))
        .collect();
    if public.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{netloc} resolves to an address on this machine or the local network"),
        ));
    }
    Ok(public)
}

impl RealNet {
    fn fetch_with(&self, request: &Request, public: bool) -> Result<Response, NetError> {
        let url = &request.url;
        let failed = |error: &dyn std::fmt::Display| {
            NetError::new(NetErrorKind::Failed, format!("Cannot fetch {url}: {error}"))
        };
        if public
            && url
                .host()
                .is_some_and(|host| !matches!(host, url::Host::Domain(_)) && is_local_host(&host))
        {
            return Err(local_address_refused(url));
        }
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(request.timeout)
            .timeout(request.timeout)
            .redirects(0)
            .user_agent("edom");
        // ureq asks the resolver for every connection it makes, so the address checked is
        // the one connected to.
        if public {
            builder = builder.resolver(public_addresses);
        }
        let agent = builder.build();
        let response = match agent.get(url.as_str()).call() {
            Ok(response) if (300..400).contains(&response.status()) => {
                return Err(match response.header("location") {
                    Some(location) => NetError::new(NetErrorKind::Redirect, location),
                    None => NetError::new(
                        NetErrorKind::Status(response.status()),
                        format!("{url} redirected without saying where"),
                    ),
                });
            }
            Ok(response) => response,
            Err(ureq::Error::Status(status, _)) => {
                return Err(NetError::new(
                    NetErrorKind::Status(status),
                    format!("{url} answered with status {status}"),
                ));
            }
            Err(error) => return Err(failed(&error)),
        };
        let final_url = Url::parse(response.get_url()).unwrap_or_else(|_| url.clone());
        let content_type = response.header("content-type").map(str::to_owned);
        let mut body = Vec::new();
        response
            .into_reader()
            .take(request.max_len.saturating_add(1))
            .read_to_end(&mut body)
            .map_err(|error| failed(&error))?;
        if body.len() as u64 > request.max_len {
            return Err(NetError::new(
                NetErrorKind::TooLarge,
                format!(
                    "{url} is larger than the limit of {} bytes",
                    request.max_len
                ),
            ));
        }
        Ok(Response {
            url: final_url,
            content_type,
            body,
        })
    }
}

impl Fetcher for RealNet {
    fn fetch(&self, request: &Request) -> Result<Response, NetError> {
        self.fetch_with(request, false)
    }

    fn fetch_public(&self, request: &Request) -> Result<Response, NetError> {
        self.fetch_with(request, true)
    }

    /// Through `ureq`: no redirects followed, nothing kept between exchanges.
    fn exchange(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        self.exchange_with(exchange, false)
    }

    fn exchange_public(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        self.exchange_with(exchange, true)
    }
}

impl RealNet {
    /// [`Fetcher::exchange`]; with `public`, through the resolver that keeps to public
    /// addresses, as [`RealNet::fetch_with`] connects.
    fn exchange_with(&self, exchange: &Exchange, public: bool) -> Result<Answer, NetError> {
        let url = &exchange.url;
        if public
            && url
                .host()
                .is_some_and(|host| !matches!(host, url::Host::Domain(_)) && is_local_host(&host))
        {
            return Err(local_address_refused(url));
        }
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(exchange.timeout)
            .timeout(exchange.timeout)
            .redirects(0)
            .user_agent("edom");
        if public {
            builder = builder.resolver(public_addresses);
        }
        let agent = builder.build();
        let mut request = agent.request(&exchange.method, url.as_str());
        for (name, value) in &exchange.headers {
            request = request.set(name, value);
        }
        let sent = match &exchange.body {
            Some(body) => request.send_bytes(body),
            None => request.call(),
        };
        let response = match sent {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(error) => {
                return Err(NetError::new(
                    NetErrorKind::Failed,
                    format!("Cannot reach {url}: {error}"),
                ))
            }
        };
        let status = response.status();
        let headers = response
            .headers_names()
            .into_iter()
            .filter_map(|name| {
                let value = response.header(&name)?.to_owned();
                Some((name.to_ascii_lowercase(), value))
            })
            .collect();
        let mut body = Vec::new();
        response
            .into_reader()
            .take(exchange.max_len.saturating_add(1))
            .read_to_end(&mut body)
            .map_err(|error| {
                NetError::new(NetErrorKind::Failed, format!("Cannot read {url}: {error}"))
            })?;
        if body.len() as u64 > exchange.max_len {
            return Err(NetError::new(
                NetErrorKind::TooLarge,
                format!(
                    "{url} is larger than the limit of {} bytes",
                    exchange.max_len
                ),
            ));
        }
        Ok(Answer {
            status,
            headers,
            body,
        })
    }
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

/// A network in memory, for tests: canned responses by URL. Unknown URLs fail. A URL can
/// be held back until [`MemNet::release`], to stand for a slow server.
#[derive(Default)]
pub struct MemNet {
    pages: Mutex<HashMap<String, Result<Response, NetError>>>,
    /// The address each host name resolves to, for [`Fetcher::fetch_public`].
    addresses: Mutex<HashMap<String, std::net::IpAddr>>,
    held: Mutex<HashMap<String, Arc<Gate>>>,
    fetches: AtomicUsize,
    log: Mutex<Vec<String>>,
    hold_all: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemNet {
    pub fn new() -> MemNet {
        MemNet::default()
    }

    /// Serve `body` with `content_type` at `url`.
    pub fn serve(&self, url: &str, content_type: &str, body: impl Into<Vec<u8>>) {
        let parsed = Url::parse(url).expect("a valid URL");
        lock(&self.pages).insert(
            parsed.to_string(),
            Ok(Response {
                url: parsed,
                content_type: Some(content_type.to_owned()),
                body: body.into(),
            }),
        );
    }

    /// Resolve the host name `host` to `ip` ([`Fetcher::fetch_public`]).
    pub fn resolve(&self, host: &str, ip: std::net::IpAddr) {
        lock(&self.addresses).insert(host.to_ascii_lowercase(), ip);
    }

    /// Answer `url` with what `target` serves, as a redirect would.
    pub fn redirect(&self, url: &str, target: &str) {
        let key = Url::parse(url).expect("a valid URL").to_string();
        let target = Url::parse(target).expect("a valid URL").to_string();
        let answer = lock(&self.pages).get(&target).cloned();
        if let Some(answer) = answer {
            lock(&self.pages).insert(key, answer);
        }
    }

    /// Fail fetches of `url` with `error`.
    pub fn fail(&self, url: &str, error: NetError) {
        let key = Url::parse(url).expect("a valid URL").to_string();
        lock(&self.pages).insert(key, Err(error));
    }

    /// Make fetches of `url` wait until [`MemNet::release`] is called for it.
    pub fn hold(&self, url: &str) {
        let key = Url::parse(url).expect("a valid URL").to_string();
        lock(&self.held).insert(key, Arc::new(Gate::default()));
    }

    /// Let the fetches of `url` that are waiting, and later ones, go through.
    pub fn release(&self, url: &str) {
        let key = Url::parse(url).expect("a valid URL").to_string();
        if let Some(gate) = lock(&self.held).get(&key) {
            *lock(&gate.open) = true;
            gate.opened.notify_all();
        }
    }

    /// How many fetches have been started.
    pub fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }

    /// The URLs fetched, in the order the fetches started.
    pub fn fetched(&self) -> Vec<String> {
        lock(&self.log).clone()
    }
}

impl MemNet {
    /// Whether `url`'s host is a local address, or a name [`MemNet::resolve`] made one.
    fn resolves_locally(&self, url: &Url) -> bool {
        match url.host() {
            Some(url::Host::Domain(name)) => lock(&self.addresses)
                .get(&name.to_ascii_lowercase())
                .is_some_and(|ip| is_local_ip(*ip)),
            Some(host) => is_local_host(&host),
            None => false,
        }
    }
}

impl Fetcher for MemNet {
    /// Refused when the host is a local address, or a name [`MemNet::resolve`] made one.
    fn fetch_public(&self, request: &Request) -> Result<Response, NetError> {
        if self.resolves_locally(&request.url) {
            return Err(local_address_refused(&request.url));
        }
        self.fetch(request)
    }

    /// What [`MemNet::serve`] serves at the URL, status 200, whatever the method.
    fn exchange(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        let response = self.fetch(&Request {
            url: exchange.url.clone(),
            max_len: exchange.max_len,
            timeout: exchange.timeout,
        })?;
        Ok(Answer {
            status: 200,
            headers: response
                .content_type
                .map(|value| vec![("content-type".to_owned(), value)])
                .unwrap_or_default(),
            body: response.body,
        })
    }

    /// Refused as [`MemNet::fetch_public`] refuses.
    fn exchange_public(&self, exchange: &Exchange) -> Result<Answer, NetError> {
        if self.resolves_locally(&exchange.url) {
            return Err(local_address_refused(&exchange.url));
        }
        self.exchange(exchange)
    }

    fn fetch(&self, request: &Request) -> Result<Response, NetError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        let key = request.url.to_string();
        lock(&self.log).push(key.clone());
        let gate = lock(&self.held).get(&key).cloned();
        if let Some(gate) = gate {
            let mut open = lock(&gate.open);
            while !*open && !self.hold_all.load(Ordering::SeqCst) {
                let (guard, timeout) = gate
                    .opened
                    .wait_timeout(open, request.timeout)
                    .unwrap_or_else(PoisonError::into_inner);
                open = guard;
                if timeout.timed_out() && !*open {
                    return Err(NetError::new(
                        NetErrorKind::Failed,
                        format!("Cannot fetch {key}: timed out"),
                    ));
                }
            }
        }
        let answer = lock(&self.pages).get(&key).cloned();
        let response = answer.unwrap_or_else(|| {
            Err(NetError::new(
                NetErrorKind::Status(404),
                format!("{key} answered with status 404"),
            ))
        })?;
        if response.body.len() as u64 > request.max_len {
            return Err(NetError::new(
                NetErrorKind::TooLarge,
                format!(
                    "{key} is larger than the limit of {} bytes",
                    request.max_len
                ),
            ));
        }
        Ok(response)
    }
}

/// The text of a fetched body. UTF-8 is read as it is; a body that declares
/// `charset=iso-8859-1`, `latin1` or `windows-1252` is read as Latin-1; anything else that is
/// not valid UTF-8 is read as UTF-8 with the invalid bytes replaced by U+FFFD. The second
/// value says whether bytes had to be replaced. A byte order mark is dropped and CRLF line
/// endings become LF.
pub fn decode_body(body: &[u8], content_type: Option<&str>) -> (String, bool) {
    let charset = content_type
        .and_then(|value| {
            value.split(';').skip(1).find_map(|parameter| {
                let (name, value) = parameter.split_once('=')?;
                name.trim()
                    .eq_ignore_ascii_case("charset")
                    .then(|| value.trim().trim_matches('"').to_ascii_lowercase())
            })
        })
        .unwrap_or_default();
    let (text, lossy) = match std::str::from_utf8(body) {
        Ok(text) => (text.to_owned(), false),
        Err(_) if matches!(charset.as_str(), "iso-8859-1" | "latin1" | "windows-1252") => {
            (body.iter().map(|b| char::from(*b)).collect(), false)
        }
        Err(_) => (String::from_utf8_lossy(body).into_owned(), true),
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    (text.replace("\r\n", "\n"), lossy)
}

/// The media type of a `Content-Type` value, lower case, without parameters.
pub fn media_type(content_type: Option<&str>) -> Option<String> {
    let value = content_type?.split(';').next()?.trim();
    (!value.is_empty()).then(|| value.to_ascii_lowercase())
}

// ----- Unix sockets speaking JSON ----------------------------------------------------------------
//
// A local server reached through a Unix-domain socket, with one JSON value per line (what
// `helia daemon` and helia's sync replica speak, docs/design/decisions/helia.md HEL-0002). Two
// shapes: a JSON-RPC 2.0 connection that stays open ([`crate::jsonrpc::Rpc`]), whose threads
// connect, write, read and time requests out, and a single exchange of one line each way
// ([`NetAccess::json_exchange`]), which blocks and is called from worker threads. The
// editor's thread never connects, writes or reads.

/// The longest answer [`NetAccess::json_exchange`] reads: a longer one fails, unparsed
/// (spec/packages/helia.md#R82).
pub const EXCHANGE_ANSWER_LIMIT: usize = 16 * 1024 * 1024;

/// Connect to the Unix socket at `path` only if it is the owner's: the socket file (links
/// followed) is a socket owned by this user, and the process that accepts is this user's
/// (`getpeereid`). A project can name any socket path (`.helia/sync/socket`, F-19); this
/// keeps edom from talking to another user's or root's service there (SEC-0074).
pub(crate) fn connect_own_socket(
    path: &std::path::Path,
) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let uid = edom_terminal::current_uid();
    let meta = std::fs::metadata(path)?;
    if !meta.file_type().is_socket() {
        return Err(std::io::Error::other("it is not a socket"));
    }
    if meta.uid() != uid {
        return Err(std::io::Error::other(format!(
            "the socket belongs to user {}, not to you",
            meta.uid()
        )));
    }
    let stream = std::os::unix::net::UnixStream::connect(path)?;
    let peer = edom_terminal::peer_uid(&stream)?;
    if peer != uid {
        return Err(std::io::Error::other(format!(
            "the process behind it runs as user {peer}, not as you"
        )));
    }
    Ok(stream)
}

impl NetAccess {
    /// The capability check for a local socket: every socket the core names is allowed
    /// (the edit server's, remote control's); a copy lent to a native package's code
    /// connects only to a socket its file powers let it write (decision 0187).
    pub(crate) fn check_socket(&self, path: &std::path::Path) -> Result<(), NetError> {
        match &self.held {
            Some(held) => held
                .file(path, true)
                .map_err(|why| NetError::new(NetErrorKind::Denied, why)),
            None => Ok(()),
        }
    }

    /// Listen on a Unix socket at `path`, for a local client of the editor's own (the
    /// editor server's `edom-edit`). A socket file left there by an editor that is gone
    /// (nobody accepts on it) is removed first; one that answers is in use and refused.
    pub(crate) fn listen_socket(
        &self,
        path: &std::path::Path,
    ) -> Result<std::os::unix::net::UnixListener, NetError> {
        self.check_socket(path)?;
        let failed = |error: std::io::Error| {
            NetError::new(
                NetErrorKind::Failed,
                format!("Cannot listen on {}: {error}", path.display()),
            )
        };
        if path.exists() {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(NetError::new(
                    NetErrorKind::Failed,
                    format!("{} is in use", path.display()),
                ));
            }
            std::fs::remove_file(path).map_err(failed)?;
        }
        // The owner's alone, whatever the umask, from the moment it can be reached: bound
        // in a private directory and renamed into place (SEC-0097); its clients are
        // checked too.
        edom_terminal::bind_private_socket(path).map_err(failed)
    }

    /// Send `message` as one line to the Unix socket at `path` and read one line back: the
    /// answer, or `None` when the server closed the connection without one. Blocks for up
    /// to `timeout`; call it off the editor's thread.
    pub fn json_exchange(
        &self,
        path: &std::path::Path,
        message: &serde_json::Value,
        timeout: Duration,
    ) -> Result<Option<serde_json::Value>, NetError> {
        use std::io::Write;
        self.check_socket(path)?;
        let failed = |what: &str, error: &dyn std::fmt::Display| {
            NetError::new(
                NetErrorKind::Failed,
                format!("{what} {}: {error}", path.display()),
            )
        };
        let mut stream = connect_own_socket(path).map_err(|e| failed("Cannot connect to", &e))?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|()| stream.set_write_timeout(Some(timeout)))
            .map_err(|e| failed("Cannot use", &e))?;
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        stream
            .write_all(&line)
            .and_then(|()| stream.flush())
            .map_err(|e| failed("Cannot write to", &e))?;
        // One line, at most the limit, within `timeout` in all: a server that trickles its
        // answer a byte at a time does not hold this thread past it (R82).
        let deadline = std::time::Instant::now() + timeout;
        let mut answer = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(failed("No answer from", &"the time is up"));
            }
            // macOS refuses the option once the peer has closed its side (EINVAL); the
            // read then ends at once with what is there, so the timeout set before holds.
            let _ = stream.set_read_timeout(Some(left));
            let n = match stream.read(&mut chunk) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(failed("No answer from", &"the time is up"));
                }
                Err(e) => return Err(failed("No answer from", &e)),
            };
            if n == 0 {
                break;
            }
            match chunk[..n].iter().position(|b| *b == b'\n') {
                Some(at) => {
                    answer.extend_from_slice(&chunk[..=at]);
                    break;
                }
                None => answer.extend_from_slice(&chunk[..n]),
            }
            if answer.len() > EXCHANGE_ANSWER_LIMIT {
                break;
            }
        }
        if answer.len() > EXCHANGE_ANSWER_LIMIT {
            return Err(failed(
                "No answer from",
                &format!("an answer longer than {EXCHANGE_ANSWER_LIMIT} bytes"),
            ));
        }
        if answer.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        serde_json::from_slice(&answer)
            .map(Some)
            .map_err(|e| failed("Cannot read the answer of", &e))
    }
}

/// Whether the peer of `stream` is a process of this user: `Err` saying who it is
/// otherwise (`getpeereid`). For the Lisp host's one connection from its runtime
/// (spec/security/broker.md#R45).
pub fn peer_is_own_user(stream: &std::os::unix::net::UnixStream) -> Result<(), String> {
    crate::remote_control::peer_verdict(
        edom_terminal::peer_uid(stream),
        edom_terminal::current_uid(),
    )
}

/// Whether the peer of `stream` is process `pid`: `Err` saying who it is otherwise
/// (`LOCAL_PEERPID`). For the Lisp host's one connection, from the runtime it started
/// (spec/security/broker.md#R52).
pub fn peer_is_process(stream: &std::os::unix::net::UnixStream, pid: u32) -> Result<(), String> {
    peer_pid_verdict(edom_terminal::peer_pid(stream), pid)
}

fn peer_pid_verdict(peer: std::io::Result<u32>, pid: u32) -> Result<(), String> {
    match peer {
        Ok(peer) if peer == pid => Ok(()),
        Ok(peer) => Err(format!(
            "it came from process {peer}, not the runtime edom started ({pid})"
        )),
        Err(error) => Err(format!("its process could not be told: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;

    /// Only the runtime the host started is taken: another process of the user that
    /// connects first is refused, and so is a peer whose pid cannot be told.
    // spec: security/broker#R52
    #[test]
    fn the_lisp_socket_takes_only_the_runtime_it_started() {
        assert!(peer_pid_verdict(Ok(42), 42).is_ok());
        assert!(peer_pid_verdict(Ok(43), 42)
            .unwrap_err()
            .contains("process 43"));
        assert!(peer_pid_verdict(Err(std::io::Error::other("x")), 42).is_err());
        // A real pair: the peer is this process.
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(peer_is_process(&a, std::process::id()).is_ok());
        assert!(peer_is_process(&a, std::process::id() + 1).is_err());
    }

    /// The other local and special ranges and the home network's names (R46).
    // spec: security/broker#R46
    #[test]
    fn every_local_range_and_home_name_is_local() {
        let local = |url: &str| is_local_url(&Url::parse(url).unwrap());
        for url in [
            "http://0.1.2.3/",
            "http://255.255.255.255/",
            "http://224.0.0.1/",
            "http://239.255.255.250/",
            "http://198.18.0.1/",
            "http://198.19.255.1/",
            "http://[ff02::1]/",
            "http://[::127.0.0.1]/",
            "http://[::192.168.1.1]/",
            "http://[64:ff9b::10.0.0.1]/",
            "http://router.lan/",
            "http://nas.home/",
            "http://wiki.corp/",
            "http://portal.intranet/",
        ] {
            assert!(local(url), "{url}");
        }
        for url in [
            "http://198.20.0.1/",
            "http://[64:ff9b::8.8.8.8]/",
            "http://example.org/",
            "http://lan.example.org/",
        ] {
            assert!(!local(url), "{url}");
        }
    }

    /// The spellings of this machine a page could use to slip past the rule (decision
    /// 0153): every one is local, because the URL parser reads each as the address it is.
    // spec: security/broker#R4
    #[test]
    fn every_spelling_of_this_machine_is_local() {
        let local = |url: &str| is_local_url(&Url::parse(url).unwrap());
        for url in [
            "http://2130706433/",
            "http://0x7f000001/",
            "http://0x7f.0.0.1/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "http://127.0.1/",
            "http://localhost./",
            "http://LOCALHOST/",
            "http://LocalHost.:8080/",
            "http://app.LOCALHOST./",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:7f00:1]/",
            "http://[0:0:0:0:0:0:0:1]/",
            "http://[::]/",
            "http://0/",
            "http://%6c%6f%63%61%6c%68%6f%73%74/",
            "http://xn--nxasmq6b.local/",
        ] {
            assert!(local(url), "{url} is local");
        }
        // Nor does a public name become local by looking like one.
        for url in [
            "http://localhost.example.com/",
            "http://127.0.0.1.nip.io/",
            "http://[::ffff:8.8.8.8]/",
            "http://0x08080808/",
        ] {
            assert!(!local(url), "{url} is not local");
        }
    }

    // spec: security/broker#R4
    #[test]
    fn local_and_private_hosts_are_told_from_public_ones() {
        let local = |url: &str| is_local_url(&Url::parse(url).unwrap());
        for url in [
            "http://localhost:3000/",
            "http://app.localhost/",
            "http://nas/",
            "http://printer.local/",
            "http://router.home.arpa/",
            "https://media.tail1234.ts.net/",
            "http://127.0.0.1/",
            "http://127.8.9.10:8080/",
            "http://10.0.0.5/",
            "http://172.16.0.1/",
            "http://172.31.255.1/",
            "http://192.168.1.10:8096/",
            "http://169.254.1.1/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fd7a:115c:a1e0::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:192.168.0.1]/",
        ] {
            assert!(local(url), "{url} is local");
        }
        for url in [
            "https://example.com/",
            "http://172.32.0.1/",
            "http://100.128.0.1/",
            "http://8.8.8.8/",
            "http://[2001:db8::1]/",
            "https://localhost.example.com/",
            "https://ts.net.example/",
        ] {
            assert!(!local(url), "{url} is public");
        }
    }

    // spec: security/broker#R4, security/principals#R30
    #[test]
    fn a_page_reaches_what_its_principal_may() {
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let url = |s: &str| Url::parse(s).unwrap();
        let sheet = |page: &str, css: &str| {
            access.check(&url(css), &NetPrincipal::Subresource { page: url(page) })
        };
        assert!(sheet("https://example.com/", "https://cdn.example.net/a.css").is_ok());
        assert!(sheet("https://example.com/", "file:///Users/me/.ssh/config").is_err());
        assert!(sheet("https://example.com/", "http://127.0.0.1:8080/a.css").is_err());
        assert!(sheet("https://example.com/", "http://nas.tail1.ts.net/a.css").is_err());
        // The owner's home stack reaches itself and the rest of it.
        assert!(sheet("http://192.168.1.10/", "http://nas.local/a.css").is_ok());
        assert!(sheet("https://media.tail1.ts.net/", "http://100.100.1.2/a.css").is_ok());
        assert!(sheet("file:///Users/me/page.html", "file:///Users/me/a.css").is_ok());
        // The owner opens anything; the blocker only the web.
        assert!(access
            .check(&url("http://localhost:3000/"), &NetPrincipal::Owner)
            .is_ok());
        assert!(access
            .check(&url("file:///etc/hosts"), &NetPrincipal::Core("blocker"))
            .is_err());
        // A feature held to hosts reaches them and the names under them, nothing else.
        let held = NetPrincipal::CoreHosts {
            what: "helia",
            hosts: vec!["arxiv.org".to_owned(), "api.openalex.org".to_owned()],
        };
        assert!(access.check(&url("https://arxiv.org/pdf/1"), &held).is_ok());
        assert!(access
            .check(&url("https://export.arxiv.org/pdf/1"), &held)
            .is_ok());
        assert!(access
            .check(&url("https://api.openalex.org/w"), &held)
            .is_ok());
        assert!(access.check(&url("https://openalex.org/w"), &held).is_err());
        assert!(access
            .check(&url("https://evilarxiv.org/x"), &held)
            .is_err());
        assert!(access
            .check(&url("https://example.com/x.pdf"), &held)
            .is_err());
        assert!(access.check(&url("file:///etc/hosts"), &held).is_err());
        let local = NetPrincipal::CoreHosts {
            what: "helia",
            hosts: vec!["localhost".to_owned(), "127.0.0.1".to_owned()],
        };
        assert!(access
            .check(&url("http://127.0.0.1/a.pdf"), &local)
            .is_err());
        assert!(access
            .check(&url("http://localhost/a.pdf"), &local)
            .is_err());
        // The bookmark sync: its one origin, on the tailnet too; https: only.
        let sync = NetPrincipal::CoreOrigin {
            what: "bookmark sync",
            origin: url("https://mac.example.ts.net:8892/bookmarks.xbel"),
        };
        for allowed in [
            "https://mac.example.ts.net:8892/bookmarks.xbel",
            "https://mac.example.ts.net:8892/bookmarks.xbel.lock",
        ] {
            assert!(access.check(&url(allowed), &sync).is_ok(), "{allowed}");
        }
        for refused in [
            "http://mac.example.ts.net:8892/bookmarks.xbel",
            "https://mac.example.ts.net/bookmarks.xbel",
            "https://other.example.ts.net:8892/bookmarks.xbel",
            "https://evil.test/",
            "file:///etc/hosts",
        ] {
            assert!(access.check(&url(refused), &sync).is_err(), "{refused}");
        }
        let test = NetPrincipal::CoreOrigin {
            what: "bookmark sync",
            origin: url("http://127.0.0.1:4000/b.xbel"),
        };
        assert!(access
            .check(&url("http://127.0.0.1:4000/b.xbel"), &test)
            .is_ok());
        assert!(access
            .check(&url("http://127.0.0.1:4001/b.xbel"), &test)
            .is_err());
        assert!(!secure_or_loopback(&url("http://localhost:4000/")));
    }

    fn request(url: &str, max_len: u64) -> Request {
        Request {
            url: Url::parse(url).unwrap(),
            max_len,
            timeout: Duration::from_secs(5),
        }
    }

    fn access(net: Arc<MemNet>, fs: Arc<MemFs>) -> NetAccess {
        NetAccess::new(net, FileAccess::new(fs))
    }

    // spec: packages/model#R21
    #[test]
    fn a_copy_held_to_a_package_reaches_only_its_sockets_files_and_hosts() {
        use crate::package::{Access, Held};
        let net = Arc::new(MemNet::new());
        net.serve("https://notes.example/a", "text/plain", "a");
        let fs = Arc::new(MemFs::new());
        fs.add_file("/notes/a.txt", b"a");
        fs.add_file("/etc/b.txt", b"b");
        let held = Arc::new(Held::new(
            "pkg",
            vec![
                ("/notes".into(), Access::Read),
                ("/run/pkg".into(), Access::Write),
            ],
            vec!["notes.example".to_owned()],
            Vec::new(),
        ));
        let access = access(net, fs).held_by(Some(held));
        let socket = access
            .json_exchange(
                std::path::Path::new("/tmp/other.sock"),
                &serde_json::json!({}),
                Duration::from_millis(10),
            )
            .unwrap_err();
        assert_eq!(socket.kind, NetErrorKind::Denied);
        assert!(
            socket.message.contains("pkg may not write /tmp/other.sock"),
            "{socket:?}"
        );
        // Its own socket's directory passes the check (nothing listens there).
        let own = access
            .json_exchange(
                std::path::Path::new("/run/pkg/s.sock"),
                &serde_json::json!({}),
                Duration::from_millis(10),
            )
            .unwrap_err();
        assert_ne!(own.kind, NetErrorKind::Denied, "{own:?}");
        assert!(access
            .fetch_as(&request("file:///notes/a.txt", 10), &NetPrincipal::Owner)
            .is_ok());
        let file = access
            .fetch_as(&request("file:///etc/b.txt", 10), &NetPrincipal::Owner)
            .unwrap_err();
        assert_eq!(file.kind, NetErrorKind::Denied);
        assert!(access
            .fetch_as(
                &request("https://notes.example/a", 10),
                &NetPrincipal::Owner
            )
            .is_ok());
        let other = access
            .fetch_as(
                &request("https://other.example/a", 10),
                &NetPrincipal::Owner,
            )
            .unwrap_err();
        assert!(
            other.message.contains("pkg may not reach other.example"),
            "{other:?}"
        );
    }

    // spec: security/broker#R7
    #[test]
    fn http_goes_to_the_fetcher_and_files_to_the_file_system() {
        let net = Arc::new(MemNet::new());
        net.serve("http://example.test/a", "text/html", "<p>hi");
        let fs = Arc::new(MemFs::new());
        fs.add_file("/pages/b.html", b"<p>file");
        let access = access(net.clone(), fs);

        let a = access
            .fetch(&request("http://example.test/a", 100))
            .unwrap();
        assert_eq!(a.body, b"<p>hi");
        assert_eq!(a.content_type.as_deref(), Some("text/html"));
        let b = access.fetch(&request("file:///pages/b.html", 100)).unwrap();
        assert_eq!(b.body, b"<p>file");
        assert_eq!(b.content_type.as_deref(), Some("text/html"));
        assert_eq!(net.fetches(), 1, "the file did not touch the network");

        let missing = access.fetch(&request("file:///pages/none.html", 100));
        assert_eq!(missing.unwrap_err().kind, NetErrorKind::NotFound);
        let gone = access.fetch(&request("http://example.test/none", 100));
        assert_eq!(gone.unwrap_err().kind, NetErrorKind::Status(404));
        let other = access.fetch(&request("ftp://example.test/a", 100));
        assert_eq!(other.unwrap_err().kind, NetErrorKind::UnsupportedScheme);
    }

    // spec: security/broker#R5
    #[test]
    fn every_redirect_is_checked_as_the_first_url_was() {
        let net = Arc::new(MemNet::new());
        net.serve("http://127.0.0.1/secret.css", "text/css", "x");
        let redirect = |to: &str| NetError::new(NetErrorKind::Redirect, to);
        net.fail(
            "https://public.test/a.css",
            redirect("http://127.0.0.1/secret.css"),
        );
        net.fail("https://public.test/f", redirect("file:///etc/passwd"));
        net.fail("https://public.test/loop", redirect("/loop"));
        let access = access(net.clone(), Arc::new(MemFs::new()));
        let page = Url::parse("https://public.test/").unwrap();
        let refused = access
            .fetch_as(
                &request("https://public.test/a.css", 100),
                &NetPrincipal::Subresource { page },
            )
            .unwrap_err();
        assert_eq!(refused.kind, NetErrorKind::Denied, "{refused:?}");
        assert_eq!(net.fetched(), ["https://public.test/a.css"]);
        // The owner may reach this machine, so follows it.
        let followed = access
            .fetch(&request("https://public.test/a.css", 100))
            .unwrap();
        assert_eq!(followed.body, b"x");
        // Never to a file, and not for ever.
        let file = access
            .fetch(&request("https://public.test/f", 100))
            .unwrap_err();
        assert_eq!(file.kind, NetErrorKind::Denied);
        let endless = access
            .fetch(&request("https://public.test/loop", 100))
            .unwrap_err();
        assert!(
            endless.message.contains("redirected more than"),
            "{endless:?}"
        );
    }

    /// A package's exchange (the bookmark sync's WebDAV) keeps to public addresses as its
    /// fetch does: a granted name rebound to this machine reaches nothing there, a name the
    /// grant gives as the local address itself does (spec/security/broker.md#R84).
    // spec: security/broker#R84
    #[test]
    fn a_packages_exchange_keeps_to_public_addresses() {
        let net = Arc::new(MemNet::new());
        for url in [
            "https://rebind.example/dav",
            "https://public.example/dav",
            "http://localhost:8080/dav",
        ] {
            net.serve(url, "text/plain", "x");
        }
        net.resolve("rebind.example", "127.0.0.1".parse().unwrap());
        net.resolve("public.example", "93.184.215.14".parse().unwrap());
        let access = access(net.clone(), Arc::new(MemFs::new()));
        let package = NetPrincipal::Package {
            package: "p".to_owned(),
            hosts: vec![
                "rebind.example".to_owned(),
                "public.example".to_owned(),
                "localhost:8080".to_owned(),
            ],
            any: false,
        };
        let exchange = |url: &str| Exchange {
            method: "PROPFIND".to_owned(),
            url: Url::parse(url).unwrap(),
            headers: Vec::new(),
            body: None,
            max_len: 100,
            timeout: Duration::from_secs(5),
        };
        let refused = access
            .exchange_as(&exchange("https://rebind.example/dav"), &package)
            .expect_err("rebound to this machine");
        assert_eq!(refused.kind, NetErrorKind::Denied, "{refused:?}");
        assert!(refused.message.contains("local network"), "{refused}");
        let public = access
            .exchange_as(&exchange("https://public.example/dav"), &package)
            .expect("a public address");
        assert_eq!(public.body, b"x");
        access
            .exchange_as(&exchange("http://localhost:8080/dav"), &package)
            .expect("named by its grant");
        // The owner's exchange is his to make anywhere.
        access
            .exchange_as(
                &exchange("https://rebind.example/dav"),
                &NetPrincipal::Owner,
            )
            .expect("the owner's");
        assert_eq!(
            net.fetched(),
            [
                "https://public.example/dav",
                "http://localhost:8080/dav",
                "https://rebind.example/dav"
            ]
        );
    }

    // spec: security/broker#R7, security/broker#R8
    #[test]
    fn bodies_over_the_limit_are_refused() {
        let net = Arc::new(MemNet::new());
        net.serve("http://example.test/big", "text/plain", vec![b'x'; 11]);
        let fs = Arc::new(MemFs::new());
        fs.add_file("/big.txt", [b'x'; 11]);
        let access = access(net, fs);
        for url in ["http://example.test/big", "file:///big.txt"] {
            let error = access.fetch(&request(url, 10)).unwrap_err();
            assert_eq!(error.kind, NetErrorKind::TooLarge, "{url}");
            assert!(access.fetch(&request(url, 11)).is_ok(), "{url}");
        }
    }

    #[test]
    fn bodies_decode_by_charset_with_a_lossy_fallback() {
        assert_eq!(
            decode_body(
                "h\u{e9}\r\nllo".as_bytes(),
                Some("text/html; charset=utf-8")
            ),
            ("h\u{e9}\nllo".to_owned(), false)
        );
        assert_eq!(
            decode_body(b"\xef\xbb\xbfbom", None),
            ("bom".to_owned(), false)
        );
        assert_eq!(
            decode_body(b"caf\xe9", Some("text/html; charset=ISO-8859-1")),
            ("caf\u{e9}".to_owned(), false)
        );
        assert_eq!(
            decode_body(b"caf\xe9", Some("text/html; charset=\"windows-1252\"")),
            ("caf\u{e9}".to_owned(), false)
        );
        assert_eq!(
            decode_body(b"caf\xe9", Some("text/html")),
            ("caf\u{fffd}".to_owned(), true)
        );
        assert_eq!(
            media_type(Some("Text/HTML; charset=utf-8")).as_deref(),
            Some("text/html")
        );
        assert_eq!(media_type(None), None);
    }

    fn socket_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-net-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("s.sock")
    }

    /// A socket edom listens on: refused where one answers, a stale one replaced, 0600
    /// from the moment it can be reached (SEC-0097).
    #[test]
    // spec: security/broker#R10
    fn a_socket_listened_on_is_private_and_one_in_use_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let path = socket_path("listen");
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        // A stale file is replaced.
        std::fs::write(&path, "stale").unwrap();
        let listener = access.listen_socket(&path).unwrap();
        let mode = std::fs::symlink_metadata(&path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let refused = access.listen_socket(&path).unwrap_err();
        assert!(refused.message.contains("is in use"), "{refused:?}");
        drop(listener);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // spec: security/broker#R9
    #[test]
    fn only_a_socket_of_the_owners_is_connected_to() {
        let path = socket_path("own");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(connect_own_socket(&path).is_ok());
        // A file that is not a socket, as a project's `.helia/sync/socket` could name.
        let file = path.with_file_name("plain");
        std::fs::write(&file, "x").unwrap();
        let refused = connect_own_socket(&file).unwrap_err();
        assert!(refused.to_string().contains("not a socket"), "{refused}");
        // A socket of root's (the system's): refused before connecting.
        if let Ok(meta) = std::fs::metadata("/var/run/syslog") {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() == 0 && edom_terminal::current_uid() != 0 {
                let refused =
                    connect_own_socket(std::path::Path::new("/var/run/syslog")).unwrap_err();
                assert!(
                    refused.to_string().contains("belongs to user 0"),
                    "{refused}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn one_line_each_way() {
        use std::io::{BufRead, Write};
        let path = socket_path("exchange");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(stream)
                .read_line(&mut line)
                .unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let answer = serde_json::json!({"ok": true, "text": request["text"]});
            out.write_all(format!("{answer}\n").as_bytes()).unwrap();
        });
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let answer = access
            .json_exchange(
                &path,
                &serde_json::json!({"op": "edit", "text": "a\nb"}),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            answer,
            Some(serde_json::json!({"ok": true, "text": "a\nb"}))
        );
        server.join().unwrap();
    }

    /// An exchange's answer is at most 16 MiB, and the exchange takes at most its timeout
    /// in all, however slowly the server trickles.
    // spec: packages/helia#R82
    #[test]
    fn an_exchange_is_bounded_in_size_and_in_time() {
        use std::io::Write;
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let path = socket_path("big");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(&vec![b'x'; EXCHANGE_ANSWER_LIMIT + 2]);
        });
        let error = access
            .json_exchange(&path, &serde_json::json!({}), Duration::from_secs(20))
            .unwrap_err();
        assert!(error.message.contains("longer than"), "{error:?}");
        let _ = server.join();

        let path = socket_path("slow");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for _ in 0..40 {
                if stream.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let started = std::time::Instant::now();
        let error = access
            .json_exchange(&path, &serde_json::json!({}), Duration::from_millis(400))
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        assert!(error.message.contains("time is up"), "{error:?}");
        let _ = server.join();
    }
}
