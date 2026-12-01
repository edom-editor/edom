//! Remote file names, as TRAMP writes them (spec/platform/remote-files.md §4.1, decision
//! 0167): `/METHOD:[USER@]HOST[#PORT]:LOCALNAME`, multi-hop with `|`, `/-:HOST:` for
//! `tramp-default-method`, and `/:` quoting a local name that looks remote.
//!
//! Inside edom a file name is a [`FileName`], never a string that might be either (R8): it
//! is parsed once, where it enters (a prompt, the session, the recent files, the trust and
//! grants files, a package's or Lisp's string), and a remote one is printed in the
//! canonical form `/ssh:USER@HOST[#PORT]:/path` wherever it is stored (R10), once ssh's
//! own idea of the user and port ([`HopIdentity`], `ssh -G`) and the host's home are known.

use std::path::{Component, Path, PathBuf};

/// The most hops one name may have (R3).
pub const HOPS_MAX: usize = 4;
/// The methods that mean ssh (R2). edom's method chooses the login, not the copy program.
pub const SSH_METHODS: [&str; 5] = ["ssh", "scp", "sftp", "rsync", "sshx"];
/// The canonical method.
pub const SSH: &str = "ssh";
/// The port a name leaves out.
pub const DEFAULT_PORT: u16 = 22;

/// Why a string is not a file name edom takes: the `file-error` it is refused with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameError {
    pub message: String,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NameError {}

fn not_remote(name: &str) -> NameError {
    let shown = crate::unicode::shown_name(name, 200);
    NameError {
        message: format!(
            "Not a remote file name: {shown} (a local name that looks so is written /:{shown})"
        ),
    }
}

/// One hop: `METHOD:[USER@]HOST[#PORT]` as written.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hop {
    /// As written (`ssh`, `scp`, ..., or `-` resolved to `tramp-default-method`'s): shown
    /// names show it so (R11); it always means ssh.
    pub method: String,
    pub user: Option<String>,
    /// ASCII letters folded to lower case (R9); an IPv6 address keeps its brackets.
    pub host: String,
    pub port: Option<u16>,
}

impl Hop {
    /// The hop as written, without its method: `[USER@]HOST[#PORT]`.
    pub fn target(&self) -> String {
        let mut out = String::new();
        if let Some(user) = &self.user {
            out.push_str(user);
            out.push('@');
        }
        out.push_str(&self.host);
        if let Some(port) = self.port {
            out.push('#');
            out.push_str(&port.to_string());
        }
        out
    }

    /// What `ssh -G` is asked about this hop: its user and port given, else ssh's own
    /// (R9). The key of the answers kept for the run.
    pub fn resolve_key(&self) -> String {
        format!("ssh:{}", self.target())
    }
}

/// A hop's identity (R9): the user, the host and the port, as ssh will use them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HopIdentity {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl HopIdentity {
    /// `ssh:USER@HOST[#PORT]`.
    pub fn canonical(&self) -> String {
        match self.port {
            DEFAULT_PORT => format!("ssh:{}@{}", self.user, self.host),
            port => format!("ssh:{}@{}#{port}", self.user, self.host),
        }
    }

    /// `USER@HOST[:PORT]`, as `ssh -J` takes a jump host.
    pub fn jump(&self) -> String {
        match self.port {
            DEFAULT_PORT => format!("{}@{}", self.user, self.host),
            port => format!("{}@{}:{port}", self.user, self.host),
        }
    }
}

/// A connection's identity: the last hop's and the jump hops' before it, in order (R9).
/// Compared exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Identity {
    /// Every hop, the last (the host the files are on) last.
    pub hops: Vec<HopIdentity>,
}

impl Identity {
    pub fn last(&self) -> &HopIdentity {
        self.hops.last().expect("an identity has a hop")
    }

    /// The canonical prefix: `/ssh:USER@HOST[#PORT]|...:` (R10).
    pub fn prefix(&self) -> String {
        let hops: Vec<String> = self.hops.iter().map(HopIdentity::canonical).collect();
        format!("/{}:", hops.join("|"))
    }

    /// The host as messages name it (`devbox`).
    pub fn host(&self) -> &str {
        &self.last().host
    }
}

/// The local name of a remote name (R4): an absolute path on the host, or one under its
/// home not known yet.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocalName {
    /// Absolute, normalized lexically.
    Absolute(PathBuf),
    /// Under the remote home: `~` itself (empty) or `~/REST`. Not canonical until the home
    /// is known (R10).
    Home(PathBuf),
}

/// A remote file name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteName {
    pub hops: Vec<Hop>,
    pub local: LocalName,
}

/// A file name: here, or on a host. Never a string that might be either (R8).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileName {
    Local(PathBuf),
    Remote(RemoteName),
}

fn method_ok(m: &str) -> bool {
    m == "-"
        || ((1..=32).contains(&m.len())
            && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn user_ok(u: &str) -> bool {
    (1..=64).contains(&u.len())
        && !u.starts_with('-')
        && u.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn host_ok(h: &str) -> bool {
    if let Some(inner) = h.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return !inner.is_empty()
            && inner.len() <= 64
            && inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    (1..=253).contains(&h.len())
        && !h.starts_with('-')
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

fn port_of(p: &str) -> Option<u16> {
    if p.is_empty() || p.len() > 5 || p.starts_with('0') || !p.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    p.parse::<u16>().ok().filter(|p| *p >= 1)
}

/// The hops of `text` and where its local name starts, when `text` looks remote (R1):
/// after `/`, hops of `METHOD:REST` separated by `|`, ended by a `:` before any `/`.
/// Brackets of an IPv6 address may hold colons. `None` when it does not look remote.
fn split_hops(text: &str) -> Option<(Vec<(&str, &str)>, usize)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'/') || text.starts_with("/:") {
        return None;
    }
    let mut hops = Vec::new();
    let mut i = 1;
    loop {
        // METHOD, up to its `:`.
        let start = i;
        while i < bytes.len() && !b":/|".contains(&bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            return None;
        }
        let method = &text[start..i];
        i += 1;
        // [USER@]HOST[#PORT], up to `|` or the final `:`; `[...]` may hold colons.
        let rest_start = i;
        let mut bracket = false;
        while i < bytes.len() {
            match bytes[i] {
                b'[' => bracket = true,
                b']' => bracket = false,
                b':' | b'|' if !bracket => break,
                b'/' if !bracket => return None,
                _ => {}
            }
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        hops.push((method, &text[rest_start..i]));
        if bytes[i] == b'|' {
            i += 1;
            continue;
        }
        // The `:` that ends the hops.
        return Some((hops, i + 1));
    }
}

/// `path` without `.` and `..`, lexically, as local paths are normalized.
fn normalize_absolute(path: &str) -> PathBuf {
    crate::fs::normalize(Path::new(path))
}

impl RemoteName {
    /// Parse a string that looks remote (R1 to R4). `default_method` is
    /// `tramp-default-method`, what `-` means.
    pub fn parse_with(text: &str, default_method: &str) -> Result<Option<RemoteName>, NameError> {
        let Some((raw, local_at)) = split_hops(text) else {
            return Ok(None);
        };
        if raw.len() > HOPS_MAX {
            return Err(not_remote(text));
        }
        let mut hops = Vec::with_capacity(raw.len());
        for (method, rest) in raw {
            if !method_ok(method) {
                return Err(not_remote(text));
            }
            let method = if method == "-" {
                default_method.to_owned()
            } else {
                method.to_owned()
            };
            if !SSH_METHODS.contains(&method.as_str()) {
                let shown = crate::unicode::shown_name(&method, 64);
                return Err(NameError {
                    message: format!("Method {shown} is not supported"),
                });
            }
            let (user, rest) = match rest.rsplit_once('@') {
                Some((user, host)) => (Some(user), host),
                None => (None, rest),
            };
            // A port after `#`, outside an IPv6 address's brackets.
            let (host, port) = match rest.rfind('#') {
                Some(at) if !rest[at..].contains(']') => (&rest[..at], Some(&rest[at + 1..])),
                _ => (rest, None),
            };
            if let Some(user) = user {
                if !user_ok(user) {
                    return Err(not_remote(text));
                }
            }
            if !host_ok(host) {
                return Err(not_remote(text));
            }
            let port = match port {
                Some(p) => Some(port_of(p).ok_or_else(|| not_remote(text))?),
                None => None,
            };
            hops.push(Hop {
                method,
                user: user.map(str::to_owned),
                host: host.to_ascii_lowercase(),
                port,
            });
        }
        let local = &text[local_at..];
        let local = if local.is_empty() || local == "~" {
            LocalName::Home(PathBuf::new())
        } else if let Some(rest) = local.strip_prefix("~/") {
            let rest = normalize_absolute(&format!("/{rest}"));
            LocalName::Home(rest.strip_prefix("/").unwrap_or(&rest).to_path_buf())
        } else if local.starts_with('/') {
            LocalName::Absolute(normalize_absolute(local))
        } else {
            // Relative, or `~USER`.
            return Err(not_remote(text));
        };
        if local_text_bad(&local) {
            return Err(not_remote(text));
        }
        Ok(Some(RemoteName { hops, local }))
    }

    /// The last hop: the host the file is on.
    pub fn last(&self) -> &Hop {
        self.hops.last().expect("a remote name has a hop")
    }

    /// The host as written, for messages (`devbox`).
    pub fn host(&self) -> &str {
        &self.last().host
    }

    /// The identity, given the hops' resolved identities in order (R9); `None` when one
    /// is missing.
    pub fn identity_with(&self, resolve: impl Fn(&Hop) -> Option<HopIdentity>) -> Option<Identity> {
        let hops: Option<Vec<HopIdentity>> = self.hops.iter().map(resolve).collect();
        hops.map(|hops| Identity { hops })
    }

    /// The identity from the hops alone: every hop's user and port written. What a
    /// canonical name read back from a file has.
    pub fn identity(&self) -> Option<Identity> {
        self.identity_with(|hop| {
            Some(HopIdentity {
                user: hop.user.clone()?,
                host: hop.host.clone(),
                port: hop.port.unwrap_or(DEFAULT_PORT),
            })
        })
    }

    /// The absolute local name, `~` resolved under `home` (the agent's, R46).
    pub fn absolute_with(&self, home: &Path) -> PathBuf {
        match &self.local {
            LocalName::Absolute(path) => path.clone(),
            LocalName::Home(rest) if rest.as_os_str().is_empty() => home.to_path_buf(),
            LocalName::Home(rest) => crate::fs::normalize(&home.join(rest)),
        }
    }

    /// The absolute local name, if it is one already.
    pub fn absolute(&self) -> Option<&Path> {
        match &self.local {
            LocalName::Absolute(path) => Some(path),
            LocalName::Home(_) => None,
        }
    }

    /// This name with `identity`'s hops and `local` as its absolute local name: canonical.
    pub fn canonicalized(&self, identity: &Identity, local: PathBuf) -> RemoteName {
        let hops = self
            .hops
            .iter()
            .zip(&identity.hops)
            // The canonical method: names that differ only in it (`scp:`, `ssh:`) are one
            // file (R10, R127).
            .map(|(_, id)| Hop {
                method: SSH.to_owned(),
                user: Some(id.user.clone()),
                host: id.host.clone(),
                port: (id.port != DEFAULT_PORT).then_some(id.port),
            })
            .collect();
        RemoteName {
            hops,
            local: LocalName::Absolute(local),
        }
    }

    /// Another file on the same host and hops.
    pub fn with_local(&self, local: PathBuf) -> RemoteName {
        RemoteName {
            hops: self.hops.clone(),
            local: LocalName::Absolute(crate::fs::normalize(&local)),
        }
    }

    /// Whether the name is canonical: every hop's user given, and an absolute local name
    /// (R10). Only canonical names are stored (R109).
    pub fn is_canonical(&self) -> bool {
        self.hops.iter().all(|h| h.user.is_some()) && self.absolute().is_some()
    }

    /// The prefix as written, with methods canonical: `/ssh:[USER@]HOST[#PORT]|...:`. For a
    /// canonical name, the canonical prefix (R10).
    pub fn prefix(&self) -> String {
        let hops: Vec<String> = self
            .hops
            .iter()
            .map(|hop| format!("{SSH}:{}", hop.target()))
            .collect();
        format!("/{}:", hops.join("|"))
    }

    /// The local name as written: `/path`, `~` or `~/rest`.
    pub fn local_text(&self) -> String {
        match &self.local {
            LocalName::Absolute(path) => path.to_string_lossy().into_owned(),
            LocalName::Home(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            LocalName::Home(rest) => format!("~/{}", rest.to_string_lossy()),
        }
    }

    /// How the owner is shown the name (R11): the method as written, the user left out
    /// when it is `default_user` (what `ssh -G` would choose), port 22 left out, the home
    /// as `~`.
    pub fn shown_with(
        &self,
        default_user: impl Fn(&Hop) -> Option<String>,
        home: Option<&Path>,
    ) -> String {
        let hops: Vec<String> = self
            .hops
            .iter()
            .map(|hop| {
                let mut out = format!("{}:", hop.method);
                if let Some(user) = &hop.user {
                    if default_user(hop).as_deref() != Some(user.as_str()) {
                        out.push_str(user);
                        out.push('@');
                    }
                }
                out.push_str(&hop.host);
                if let Some(port) = hop.port.filter(|p| *p != DEFAULT_PORT) {
                    out.push('#');
                    out.push_str(&port.to_string());
                }
                out
            })
            .collect();
        let local = match (&self.local, home) {
            (LocalName::Absolute(path), Some(home)) if path.starts_with(home) => {
                let rest = path.strip_prefix(home).unwrap_or(path);
                match rest.as_os_str().is_empty() {
                    true => "~".to_owned(),
                    false => format!("~/{}", rest.to_string_lossy()),
                }
            }
            _ => self.local_text(),
        };
        crate::unicode::shown_name(&format!("/{}:{local}", hops.join("|")), 500)
    }

    /// The last component of the local name, cleaned as a buffer name is (R58).
    pub fn file_name(&self) -> Option<String> {
        let path = match &self.local {
            LocalName::Absolute(path) | LocalName::Home(path) => path,
        };
        path.file_name()
            .map(|n| crate::unicode::shown_name(&n.to_string_lossy(), 200))
    }

    /// The directory the file is in, on the same host.
    pub fn parent(&self) -> Option<RemoteName> {
        let local = match &self.local {
            LocalName::Absolute(path) => LocalName::Absolute(path.parent()?.to_path_buf()),
            LocalName::Home(path) if path.as_os_str().is_empty() => return None,
            LocalName::Home(path) => LocalName::Home(path.parent()?.to_path_buf()),
        };
        Some(RemoteName {
            hops: self.hops.clone(),
            local,
        })
    }

    /// `name` under this directory, lexically.
    pub fn join(&self, name: &str) -> RemoteName {
        let local = match &self.local {
            LocalName::Absolute(path) => {
                LocalName::Absolute(crate::fs::normalize(&path.join(name)))
            }
            LocalName::Home(path) => {
                let joined = crate::fs::normalize(&Path::new("/").join(path).join(name));
                LocalName::Home(joined.strip_prefix("/").unwrap_or(&joined).to_path_buf())
            }
        };
        RemoteName {
            hops: self.hops.clone(),
            local,
        }
    }

    /// Whether `other` is this directory or below it on the same identity, by components
    /// (R111): both canonical.
    pub fn covers(&self, other: &RemoteName) -> bool {
        match (
            self.identity(),
            other.identity(),
            self.absolute(),
            other.absolute(),
        ) {
            (Some(a), Some(b), Some(root), Some(path)) => a == b && path.starts_with(root),
            _ => false,
        }
    }
}

/// A path a program printed (`git rev-parse --absolute-git-dir`, a file of `rg`'s), as a
/// file name of the machine the program ran on, `dir` being the directory it ran in as the
/// process choke point takes it (a local path, or a remote name's text) (R92, R161): for a
/// program on a host, a relative path under `dir` and an absolute one on the same host,
/// both as remote names' text; for a program here, a local path, and `None` for one whose
/// text would be taken for a remote name (a program here never names a host). `None` too
/// for an empty path or one holding NUL.
pub fn printed_path(dir: &Path, printed: &str) -> Option<PathBuf> {
    if printed.is_empty() || printed.contains('\0') {
        return None;
    }
    let text = dir.to_str()?;
    if FileName::looks_remote(text) {
        let FileName::Remote(remote) = FileName::parse(text).ok()? else {
            return None;
        };
        let name = if printed.starts_with('/') {
            remote.with_local(PathBuf::from(printed))
        } else {
            remote.join(printed)
        };
        return Some(PathBuf::from(name.to_string()));
    }
    let path = Path::new(printed);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    };
    (!FileName::looks_remote(&joined.to_string_lossy())).then_some(joined)
}

/// Whether a local name holds what no path on the wire may (R37): NUL, or more than the
/// longest path.
fn local_text_bad(local: &LocalName) -> bool {
    let path = match local {
        LocalName::Absolute(path) | LocalName::Home(path) => path,
    };
    let bytes = path.as_os_str().as_encoded_bytes();
    bytes.contains(&0) || bytes.len() > edom_terminal::ptyd::files::PATH_MAX_BYTES
}

impl std::fmt::Display for RemoteName {
    /// The canonical name for a canonical one; otherwise the name with its methods
    /// canonical and the rest as written.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.prefix(), self.local_text())
    }
}

impl FileName {
    /// Parse `text` (R1 to R6) with `ssh` for `-`: a remote name, or a local one (`/:` quoting
    /// removed). A local one is taken as written, not normalized.
    pub fn parse(text: &str) -> Result<FileName, NameError> {
        FileName::parse_with(text, SSH)
    }

    /// [`FileName::parse`] with `default_method` for `-` (`tramp-default-method`).
    pub fn parse_with(text: &str, default_method: &str) -> Result<FileName, NameError> {
        if let Some(rest) = text.strip_prefix("/:") {
            // Quoted: the path is the rest, from its `/`.
            let path = if rest.is_empty() { "/" } else { rest };
            return Ok(FileName::Local(PathBuf::from(path)));
        }
        match RemoteName::parse_with(text, default_method)? {
            Some(remote) => Ok(FileName::Remote(remote)),
            None => Ok(FileName::Local(PathBuf::from(text))),
        }
    }

    /// Whether `text` would be taken as a remote name (or refused as a broken one): what
    /// local code must never take as a path (R8).
    pub fn looks_remote(text: &str) -> bool {
        split_hops(text).is_some()
    }

    pub fn local(&self) -> Option<&Path> {
        match self {
            FileName::Local(path) => Some(path),
            FileName::Remote(_) => None,
        }
    }

    pub fn remote(&self) -> Option<&RemoteName> {
        match self {
            FileName::Local(_) => None,
            FileName::Remote(name) => Some(name),
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, FileName::Remote(_))
    }

    /// `name` under this directory.
    pub fn join(&self, name: &str) -> FileName {
        match self {
            FileName::Local(path) => FileName::Local(crate::fs::normalize(&path.join(name))),
            FileName::Remote(remote) => FileName::Remote(remote.join(name)),
        }
    }

    /// The directory a file is in.
    pub fn parent(&self) -> Option<FileName> {
        match self {
            FileName::Local(path) => path.parent().map(|p| FileName::Local(p.to_path_buf())),
            FileName::Remote(remote) => remote.parent().map(FileName::Remote),
        }
    }
}

impl std::fmt::Display for FileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileName::Local(path) => {
                // A local path that looks remote is printed quoted, so that it reads back
                // as the same local file (R6).
                let text = path.to_string_lossy();
                if FileName::looks_remote(&text) || text.starts_with("/:") {
                    write!(f, "/:{text}")
                } else {
                    f.write_str(&text)
                }
            }
            FileName::Remote(remote) => std::fmt::Display::fmt(remote, f),
        }
    }
}

impl From<PathBuf> for FileName {
    fn from(path: PathBuf) -> FileName {
        FileName::Local(path)
    }
}

/// What a string typed at a file prompt names (R5): whatever precedes the last `//` or
/// `/~/` is dropped, host and all; then a remote name is parsed, `/:` quotes a local one, a
/// name from `/` or `~` is local (`~` this machine's home), and a relative one is under
/// `dir`, on `dir`'s host when it is remote.
/// Where the name typed in `input` starts once what precedes its last `//` or `/~/` is
/// dropped (R5): a quoted name (`/:`) is not cut.
pub fn typed_start(input: &str) -> usize {
    let mut at = 0;
    if input.starts_with("/:") {
        return 0;
    }
    if let Some(slash) = input.rfind("//") {
        at = slash + 1;
    }
    if let Some(home) = input[at..].rfind("/~/") {
        at += home + 1;
    }
    at
}

pub fn expand(
    input: &str,
    dir: &FileName,
    home: Option<&Path>,
    default_method: &str,
) -> Result<FileName, NameError> {
    let text = &input[typed_start(input)..];
    if text.starts_with('/') {
        return match FileName::parse_with(text, default_method)? {
            FileName::Local(path) => Ok(FileName::Local(crate::fs::normalize(&path))),
            remote => Ok(remote),
        };
    }
    if text == "~" || text.starts_with("~/") {
        let path = crate::files::expand_path_in(home, text, Path::new("/"));
        return Ok(FileName::Local(path));
    }
    match dir {
        FileName::Local(dir) => Ok(FileName::Local(crate::files::expand_path_in(
            home, text, dir,
        ))),
        FileName::Remote(remote) => {
            let mut joined = remote.clone();
            for part in Path::new(text).components() {
                if let Component::Normal(part) = part {
                    joined = joined.join(&part.to_string_lossy());
                } else if let Component::ParentDir = part {
                    joined = joined.parent().unwrap_or(joined);
                }
            }
            Ok(FileName::Remote(joined))
        }
    }
}

/// `(file-remote-p FILE IDENTIFICATION)` without connecting (§3.4): `None` for a local
/// name; else the prefix, or the part IDENTIFICATION names (`method`, `user`, `host`,
/// `localname`, `hop`), `None` when it is absent.
pub fn file_remote_p(file: &str, identification: Option<&str>) -> Option<String> {
    let FileName::Remote(name) = FileName::parse(file).ok()? else {
        return None;
    };
    let last = name.last();
    match identification {
        None => Some(name.prefix()),
        Some("method") => Some(last.method.clone()),
        Some("user") => last.user.clone(),
        Some("host") => Some(last.host.clone()),
        Some("localname") => Some(name.local_text()),
        Some("hop") => {
            let jumps: Vec<String> = name.hops[..name.hops.len() - 1]
                .iter()
                .map(|hop| format!("{}:{}", hop.method, hop.target()))
                .collect();
            (!jumps.is_empty()).then(|| format!("/{}|", jumps.join("|")))
        }
        Some(_) => None,
    }
}

/// `(file-local-name FILE)`: the local name of a remote FILE, FILE itself if local.
pub fn file_local_name(file: &str) -> String {
    match FileName::parse(file) {
        Ok(FileName::Remote(name)) => name.local_text(),
        Ok(FileName::Local(path)) => path.to_string_lossy().into_owned(),
        Err(_) => file.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(text: &str) -> RemoteName {
        match FileName::parse(text).unwrap() {
            FileName::Remote(name) => name,
            FileName::Local(path) => panic!("{text} is local: {}", path.display()),
        }
    }

    // spec: platform/remote-files#R1, platform/remote-files#R2
    #[test]
    fn names_that_look_remote_are_parsed_and_others_are_local() {
        let name = remote("/ssh:me@Devbox#2222:/home/me/repo/src/main.rs");
        assert_eq!(name.hops.len(), 1);
        let hop = name.last();
        assert_eq!(hop.method, "ssh");
        assert_eq!(hop.user.as_deref(), Some("me"));
        assert_eq!(hop.host, "devbox");
        assert_eq!(hop.port, Some(2222));
        assert_eq!(
            name.absolute(),
            Some(Path::new("/home/me/repo/src/main.rs"))
        );
        for method in SSH_METHODS {
            let text = format!("/{method}:h:/x");
            assert_eq!(remote(&text).last().method, method);
        }
        // `-` is tramp-default-method.
        assert_eq!(remote("/-:h:/x").last().method, "ssh");
        // IPv6 in brackets, with a port.
        let six = remote("/ssh:[::1]#2200:/etc/hosts");
        assert_eq!(six.last().host, "[::1]");
        assert_eq!(six.last().port, Some(2200));
        for local in [
            "/usr/bin",
            "/foo:bar",
            "/a:b/c:d",
            "relative:x:y",
            "/",
            "/:/ssh:h:/x",
        ] {
            assert!(
                !FileName::parse(local).unwrap().is_remote(),
                "{local} taken as remote"
            );
        }
        // `/:` quotes: the path is what follows.
        assert_eq!(
            FileName::parse("/:/ssh:h:/x").unwrap(),
            FileName::Local(PathBuf::from("/ssh:h:/x"))
        );
        let error = FileName::parse("/docker:box:/x").unwrap_err();
        assert_eq!(error.message, "Method docker is not supported");
    }

    // spec: platform/remote-files#R3, platform/remote-files#R4
    #[test]
    fn broken_names_are_refused_and_say_how_to_quote() {
        for bad in [
            "/ssh::/x",
            "/ssh:-oProxyCommand=x:/y",
            "/ssh:h#0:/x",
            "/ssh:h#022:/x",
            "/ssh:h#70000:/x",
            "/ssh:a b:/x",
            "/ssh:a|ssh:b|ssh:c|ssh:d|ssh:e:/x",
            "/ssh:h:relative",
            "/ssh:h:~other/x",
            "/ssh:-me@h:/x",
        ] {
            let error = FileName::parse(bad).expect_err(bad);
            assert!(
                error.message.starts_with("Not a remote file name: "),
                "{bad}: {}",
                error.message
            );
            assert!(error.message.contains("written /:"), "{}", error.message);
        }
        // Four hops are allowed.
        assert_eq!(remote("/ssh:a|ssh:b|ssh:c|ssh:d:/x").hops.len(), 4);
        // The home and under it.
        assert_eq!(remote("/ssh:h:").local, LocalName::Home(PathBuf::new()));
        assert_eq!(remote("/ssh:h:~").local, LocalName::Home(PathBuf::new()));
        assert_eq!(
            remote("/ssh:h:~/a/../b").local,
            LocalName::Home(PathBuf::from("b"))
        );
        assert_eq!(
            remote("/ssh:h:/a/./b/../c").absolute(),
            Some(Path::new("/a/c"))
        );
    }

    // spec: platform/remote-files#R5, platform/remote-files#R6
    #[test]
    fn a_typed_name_drops_what_precedes_a_double_slash_host_and_all() {
        let home = Path::new("/Users/me");
        let dir = FileName::parse("/ssh:me@devbox:/home/me/repo/").unwrap();
        let expand = |text: &str| expand(text, &dir, Some(home), SSH).unwrap();
        assert_eq!(
            expand("/ssh:devbox:/x//etc"),
            FileName::Local("/etc".into())
        );
        assert_eq!(
            expand("/ssh:devbox:/x/~/notes"),
            FileName::Local("/Users/me/notes".into())
        );
        // Relative: on the host, under the directory.
        assert_eq!(
            expand("src/main.rs").to_string(),
            "/ssh:me@devbox:/home/me/repo/src/main.rs"
        );
        assert_eq!(expand("../x").to_string(), "/ssh:me@devbox:/home/me/x");
        // `/ssh:a:~/y` is on a.
        assert!(expand("/ssh:a:~/y").is_remote());
        // A quoted name keeps its slashes.
        assert_eq!(
            expand("/:/ssh:h:/x//y"),
            FileName::Local("/ssh:h:/x//y".into())
        );
    }

    // spec: platform/remote-files#R9, platform/remote-files#R10, platform/remote-files#R11
    #[test]
    fn canonical_and_shown_names() {
        let name = remote("/scp:Devbox:~/repo/main.rs");
        assert!(!name.is_canonical());
        let identity = Identity {
            hops: vec![HopIdentity {
                user: "me".into(),
                host: "devbox".into(),
                port: 22,
            }],
        };
        let canonical = name.canonicalized(&identity, name.absolute_with(Path::new("/home/me")));
        assert!(canonical.is_canonical());
        assert_eq!(
            canonical.to_string(),
            "/ssh:me@devbox:/home/me/repo/main.rs"
        );
        assert_eq!(identity.prefix(), "/ssh:me@devbox:");
        // Shown: the default user and port 22 left out, `~`; the method as written while
        // the name is as written, the canonical one once canonical.
        let shown = canonical.shown_with(|_| Some("me".into()), Some(Path::new("/home/me")));
        assert_eq!(shown, "/ssh:devbox:~/repo/main.rs");
        assert_eq!(
            name.shown_with(|_| None, None),
            "/scp:devbox:~/repo/main.rs"
        );
        // Another user and a port are shown.
        let other = remote("/ssh:root@devbox#2222:/etc/x");
        assert_eq!(
            other.shown_with(|_| Some("me".into()), None),
            "/ssh:root@devbox#2222:/etc/x"
        );
        // Multi-hop: the jump hops' identities come first.
        let hops = remote("/ssh:me@jump|ssh:me@devbox#2200:/x");
        let id = hops.identity().unwrap();
        assert_eq!(id.prefix(), "/ssh:me@jump|ssh:me@devbox#2200:");
        assert_eq!(id.hops[0].jump(), "me@jump");
        // A canonical name reads back as itself.
        let text = canonical.to_string();
        assert_eq!(FileName::parse(&text).unwrap(), FileName::Remote(canonical));
        // A local path that looks remote prints quoted, and reads back local.
        let odd = FileName::Local("/ssh:h:/x".into());
        assert_eq!(FileName::parse(&odd.to_string()).unwrap(), odd);
    }

    // spec: platform/remote-files#R111
    #[test]
    fn a_remote_root_covers_its_host_below_it_only() {
        let root = remote("/ssh:me@devbox:/repo");
        assert!(root.covers(&remote("/ssh:me@devbox:/repo/src/x")));
        assert!(root.covers(&remote("/ssh:me@devbox:/repo")));
        assert!(!root.covers(&remote("/ssh:me@devbox:/repository")));
        assert!(!root.covers(&remote("/ssh:you@devbox:/repo/x")));
        assert!(!root.covers(&remote("/ssh:me@devbox#2222:/repo/x")));
        assert!(!root.covers(&remote("/ssh:me@jump|ssh:me@devbox:/repo/x")));
    }

    #[test]
    fn file_remote_p_and_local_name_as_in_emacs() {
        assert_eq!(file_remote_p("/tmp/x", None), None);
        assert_eq!(
            file_remote_p("/ssh:me@devbox:/x", None).as_deref(),
            Some("/ssh:me@devbox:")
        );
        assert_eq!(
            file_remote_p("/scp:devbox:/x", Some("method")).as_deref(),
            Some("scp")
        );
        assert_eq!(file_remote_p("/ssh:devbox:/x", Some("user")), None);
        assert_eq!(
            file_remote_p("/ssh:devbox:/x", Some("host")).as_deref(),
            Some("devbox")
        );
        assert_eq!(
            file_remote_p("/ssh:j|ssh:devbox:/x", Some("hop")).as_deref(),
            Some("/ssh:j|")
        );
        assert_eq!(file_local_name("/ssh:devbox:/a/b"), "/a/b");
        assert_eq!(file_local_name("/a/b"), "/a/b");
    }
}
