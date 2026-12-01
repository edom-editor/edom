//! A package's runtime in another language, for the tests of decision 0193: a program that
//! speaks edom's protocol (docs/reference/protocol.md) over the socket the core gives it as
//! its standard input, written from the protocol's text alone with nothing but `std`, as a
//! runtime in Python or Guile would be. It is never shipped.
//!
//! Started by the core as `edom-test-runtime --socket-fd 0 --id-base N [--mode MODE]
//! [--probe-dir DIR] [--probe-home DIR]`. It says `hello` and `ready`; when the core sends `load-package`, it
//! asks `api-info`, defines its commands and says it loaded. Its commands:
//!
//! - `prog-insert` inserts at point, through a transaction, a line naming how many
//!   operations `api-info` listed;
//! - `prog-refused` asks the core for what its manifest does not grant (a program, a file,
//!   a host, a key in a keymap not its own) and inserts each refusal's error kind;
//! - `prog-probe` tries to reach the machine itself (a file, the home directory, the
//!   network, another program, a write outside its directories, what it inherited) and
//!   inserts what the operating system said;
//! - `prog-flood` sends many queries before reading any answer, then reads them all;
//! - `prog-exit` exits at once with status 3.
//!
//! `--mode silent` never says `hello`; `--mode garbage` says `hello` and then a frame that
//! is not an s-expression.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const PROTOCOL: i64 = 29;

// ----- s-expressions (docs/reference/protocol.md §3) ------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Sexp {
    Int(i64),
    Str(String),
    Sym(String),
    Bool(bool),
    List(Vec<Sexp>),
}

impl Sexp {
    fn sym(s: &str) -> Sexp {
        Sexp::Sym(s.to_owned())
    }

    fn str(s: &str) -> Sexp {
        Sexp::Str(s.to_owned())
    }

    fn list(items: Vec<Sexp>) -> Sexp {
        Sexp::List(items)
    }

    fn write(&self, out: &mut String) {
        match self {
            Sexp::Int(n) => out.push_str(&n.to_string()),
            Sexp::Sym(s) => out.push_str(s),
            Sexp::Bool(b) => out.push_str(if *b { "#t" } else { "#f" }),
            Sexp::Str(s) => {
                out.push('"');
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        '\r' => out.push_str("\\r"),
                        c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                            out.push_str(&format!("\\U{:08X}", c as u32))
                        }
                        c => out.push(c),
                    }
                }
                out.push('"');
            }
            Sexp::List(items) => {
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    item.write(out);
                }
                out.push(')');
            }
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn as_list(&self) -> &[Sexp] {
        match self {
            Sexp::List(items) => items,
            _ => &[],
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Sexp::Str(s) | Sexp::Sym(s) => Some(s),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Sexp::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// The message's tag.
    fn tag(&self) -> &str {
        self.as_list().first().and_then(Sexp::as_str).unwrap_or("")
    }

    /// The values of field `name` of a message `(tag (name v ...) ...)`.
    fn field(&self, name: &str) -> Option<&[Sexp]> {
        self.as_list()
            .iter()
            .skip(1)
            .find_map(|f| match f.as_list() {
                [Sexp::Sym(n), rest @ ..] if n == name => Some(rest),
                _ => None,
            })
    }

    fn int(&self, name: &str) -> Option<i64> {
        self.field(name)?.first()?.as_int()
    }

    fn string(&self, name: &str) -> Option<&str> {
        self.field(name)?.first()?.as_str()
    }

    /// The value of `("key" VALUE)` in an alist.
    fn assoc(&self, key: &str) -> Option<&Sexp> {
        self.as_list().iter().find_map(|pair| match pair.as_list() {
            [Sexp::Str(k), value] if k == key => Some(value),
            _ => None,
        })
    }
}

fn parse(text: &str) -> Result<Sexp, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let datum = parse_at(&chars, &mut at, 0)?;
    while at < chars.len() && chars[at].is_whitespace() {
        at += 1;
    }
    match at == chars.len() {
        true => Ok(datum),
        false => Err("more than one datum".into()),
    }
}

fn parse_at(chars: &[char], at: &mut usize, depth: usize) -> Result<Sexp, String> {
    if depth > 128 {
        return Err("too deep".into());
    }
    while *at < chars.len() && chars[*at].is_whitespace() {
        *at += 1;
    }
    let Some(&c) = chars.get(*at) else {
        return Err("end of input".into());
    };
    match c {
        '(' => {
            *at += 1;
            let mut items = Vec::new();
            loop {
                while *at < chars.len() && chars[*at].is_whitespace() {
                    *at += 1;
                }
                match chars.get(*at) {
                    Some(')') => {
                        *at += 1;
                        return Ok(Sexp::List(items));
                    }
                    Some(_) => items.push(parse_at(chars, at, depth + 1)?),
                    None => return Err("unclosed list".into()),
                }
            }
        }
        '"' => {
            *at += 1;
            let mut s = String::new();
            loop {
                let Some(&c) = chars.get(*at) else {
                    return Err("unclosed string".into());
                };
                *at += 1;
                match c {
                    '"' => return Ok(Sexp::Str(s)),
                    '\\' => {
                        let e = *chars.get(*at).ok_or("bad escape")?;
                        *at += 1;
                        match e {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            'a' => s.push('\u{7}'),
                            'b' => s.push('\u{8}'),
                            'v' => s.push('\u{b}'),
                            'f' => s.push('\u{c}'),
                            'e' => s.push('\u{1b}'),
                            'u' | 'U' => {
                                let max = if e == 'u' { 4 } else { 8 };
                                let mut n = 0u32;
                                let mut digits = 0;
                                while digits < max {
                                    match chars.get(*at).and_then(|c| c.to_digit(16)) {
                                        Some(d) => {
                                            n = n * 16 + d;
                                            *at += 1;
                                            digits += 1;
                                        }
                                        None => break,
                                    }
                                }
                                s.push(char::from_u32(n).ok_or("bad character")?);
                            }
                            other => s.push(other),
                        }
                    }
                    c => s.push(c),
                }
            }
        }
        _ => {
            let start = *at;
            while *at < chars.len() && !chars[*at].is_whitespace() && !"()\"".contains(chars[*at]) {
                *at += 1;
            }
            let atom: String = chars[start..*at].iter().collect();
            Ok(match atom.as_str() {
                "#t" => Sexp::Bool(true),
                "#f" => Sexp::Bool(false),
                _ => match atom.parse::<i64>() {
                    Ok(n) => Sexp::Int(n),
                    Err(_) => Sexp::Sym(atom),
                },
            })
        }
    }
}

// ----- frames (§2) ------------------------------------------------------------------------------

struct Conn {
    stream: UnixStream,
    /// Messages read while waiting for a reply, to serve after it.
    later: VecDeque<Sexp>,
    next_id: i64,
}

impl Conn {
    fn send_text(&mut self, text: &str) -> io::Result<()> {
        let mut frame = (text.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(text.as_bytes());
        self.stream.write_all(&frame)
    }

    fn send(&mut self, message: Sexp) -> io::Result<()> {
        self.send_text(&message.text())
    }

    fn recv(&mut self) -> io::Result<Option<Sexp>> {
        let mut len = [0u8; 4];
        match self.stream.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let len = u32::from_be_bytes(len) as usize;
        if len > 16 * 1024 * 1024 {
            return Err(io::Error::other("frame too large"));
        }
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload)?;
        let text = String::from_utf8(payload).map_err(io::Error::other)?;
        parse(&text).map(Some).map_err(io::Error::other)
    }

    /// The next message: one put aside first.
    fn next(&mut self) -> io::Result<Option<Sexp>> {
        match self.later.pop_front() {
            Some(message) => Ok(Some(message)),
            None => self.recv(),
        }
    }

    fn id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    /// Send request `make(id)` and wait for its reply: `Ok(value)` or `Err(kind)`.
    fn request(&mut self, make: impl FnOnce(i64) -> Sexp) -> io::Result<Result<Sexp, String>> {
        let id = self.id();
        self.send(make(id))?;
        self.reply_to(id)
    }

    fn reply_to(&mut self, id: i64) -> io::Result<Result<Sexp, String>> {
        loop {
            let Some(message) = self.recv()? else {
                return Err(io::Error::other("the core closed the connection"));
            };
            if message.tag() == "reply" && message.int("id") == Some(id) {
                if let Some(ok) = message.field("ok") {
                    return Ok(Ok(ok.first().cloned().unwrap_or(Sexp::List(Vec::new()))));
                }
                let kind = message
                    .field("error")
                    .and_then(|e| e.first())
                    .and_then(Sexp::as_str)
                    .unwrap_or("?")
                    .to_owned();
                return Ok(Err(kind));
            }
            self.later.push_back(message);
        }
    }
}

fn field(name: &str, values: Vec<Sexp>) -> Sexp {
    let mut items = vec![Sexp::sym(name)];
    items.extend(values);
    Sexp::List(items)
}

fn message(tag: &str, fields: Vec<Sexp>) -> Sexp {
    let mut items = vec![Sexp::sym(tag)];
    items.extend(fields);
    Sexp::List(items)
}

// ----- the package ------------------------------------------------------------------------------

struct Package {
    name: String,
    /// How many operations `api-info` listed.
    operations: usize,
}

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "prog-insert",
        "reversible",
        "Insert a line from the program.",
    ),
    (
        "prog-refused",
        "external",
        "Ask for what the manifest does not grant.",
    ),
    (
        "prog-probe",
        "external",
        "Try to reach the machine directly.",
    ),
    (
        "prog-flood",
        "reversible",
        "Send many queries before reading an answer.",
    ),
    ("prog-exit", "pure", "Exit at once."),
];

fn load(conn: &mut Conn, load: &Sexp) -> io::Result<Package> {
    let name = load.string("name").unwrap_or_default().to_owned();
    let dir = load.string("dir").unwrap_or_default().to_owned();
    // What the core offers, as data: the client library a real runtime would generate.
    let info = conn.request(|id| {
        message(
            "query",
            vec![
                field("id", vec![Sexp::Int(id)]),
                field("buffer", vec![Sexp::Int(0)]),
                field("get", vec![Sexp::sym("api-info")]),
                field("package", vec![Sexp::str(&name)]),
            ],
        )
    })?;
    let info = info.map_err(|kind| io::Error::other(format!("api-info refused: {kind}")))?;
    let protocol = info.assoc("protocol").and_then(Sexp::as_int);
    let operations = info
        .assoc("operations")
        .map(|ops| ops.as_list().to_vec())
        .unwrap_or_default();
    let names: Vec<String> = operations
        .iter()
        .filter_map(|op| op.assoc("name").and_then(Sexp::as_str).map(str::to_owned))
        .collect();
    for needed in [
        "define-command",
        "insert",
        "point",
        "process-start",
        "api-info",
    ] {
        if !names.iter().any(|n| n == needed) {
            return Err(io::Error::other(format!("api-info lacks {needed}")));
        }
    }
    if protocol != Some(PROTOCOL) {
        return Err(io::Error::other(format!(
            "api-info says protocol {protocol:?}"
        )));
    }
    for (command, effect, doc) in COMMANDS {
        let defined = conn.request(|id| {
            message(
                "define-command",
                vec![
                    field("id", vec![Sexp::Int(id)]),
                    field("name", vec![Sexp::str(command)]),
                    field("effect", vec![Sexp::sym(effect)]),
                    field("doc", vec![Sexp::str(doc)]),
                    field(
                        "source",
                        vec![Sexp::Str(format!("{dir}/edom-package.sexp")), Sexp::Int(1)],
                    ),
                    field("package", vec![Sexp::str(&name)]),
                ],
            )
        })?;
        if let Err(kind) = defined {
            return Err(io::Error::other(format!(
                "define-command {command}: {kind}"
            )));
        }
    }
    conn.send(message(
        "package-loaded",
        vec![
            field("name", vec![Sexp::str(&name)]),
            field("ok", Vec::new()),
        ],
    ))?;
    Ok(Package {
        name,
        operations: names.len(),
    })
}

/// Insert `text` at `point` of `buffer` in one batch of invoke `invoke`.
fn insert(
    conn: &mut Conn,
    package: &Package,
    invoke: i64,
    buffer: i64,
    point: i64,
    text: &str,
) -> io::Result<Result<Sexp, String>> {
    conn.request(|id| {
        message(
            "ops",
            vec![
                field("id", vec![Sexp::Int(id)]),
                field("invoke", vec![Sexp::Int(invoke)]),
                field("buffer", vec![Sexp::Int(buffer)]),
                field(
                    "list",
                    vec![Sexp::list(vec![
                        Sexp::sym("insert"),
                        Sexp::Int(point),
                        Sexp::str(text),
                    ])],
                ),
                field("package", vec![Sexp::str(&package.name)]),
            ],
        )
    })
}

/// What a request's answer was: `ok`, or its error kind.
fn outcome(result: Result<Sexp, String>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(kind) => kind,
    }
}

fn refused(conn: &mut Conn, package: &Package, invoke: i64) -> io::Result<String> {
    let name = package.name.clone();
    let with = |fields: Vec<Sexp>| {
        let mut fields = fields;
        fields.push(field("invoke", vec![Sexp::Int(invoke)]));
        fields.push(field("package", vec![Sexp::str(&name)]));
        fields
    };
    let process = conn.request(|id| {
        message(
            "process-start",
            with(vec![
                field("id", vec![Sexp::Int(id)]),
                field("program", vec![Sexp::str("/bin/echo")]),
                field("args", vec![Sexp::list(vec![Sexp::str("hi")])]),
                field("dir", vec![Sexp::list(Vec::new())]),
                field("env", vec![Sexp::list(Vec::new())]),
            ]),
        )
    })?;
    let file = conn.request(|id| {
        message(
            "file",
            with(vec![
                field("id", vec![Sexp::Int(id)]),
                field("op", vec![Sexp::str("read")]),
                field("path", vec![Sexp::str("/etc/hosts")]),
            ]),
        )
    })?;
    let net = conn.request(|id| {
        message(
            "net",
            with(vec![
                field("id", vec![Sexp::Int(id)]),
                field("url", vec![Sexp::str("https://example.com/")]),
            ]),
        )
    })?;
    let bind = conn.request(|id| {
        message(
            "bind-key",
            with(vec![
                field("id", vec![Sexp::Int(id)]),
                field("layer", vec![Sexp::str("global")]),
                field("key", vec![Sexp::str("C-c z")]),
                field("command", vec![Sexp::str("prog-insert")]),
            ]),
        )
    })?;
    let owner = conn.request(|id| {
        message(
            "define-command",
            vec![
                field("id", vec![Sexp::Int(id)]),
                field("name", vec![Sexp::str("prog-as-owner")]),
                field("effect", vec![Sexp::sym("pure")]),
                field("doc", vec![Sexp::str("Claims another package.")]),
                field("source", vec![Sexp::str("init.rkt"), Sexp::Int(1)]),
                field("package", vec![Sexp::str("some-other-package")]),
            ],
        )
    })?;
    Ok(format!(
        "process:{} file:{} net:{} bind:{} claim:{}",
        outcome(process),
        outcome(file),
        outcome(net),
        outcome(bind),
        outcome(owner)
    ))
}

/// What the operating system says to `result`: `denied` when it refused, else `ok` or the
/// error.
fn os<T>(result: io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => "denied".to_owned(),
        Err(e) if e.raw_os_error() == Some(1) => "denied".to_owned(),
        Err(e) => format!("error({e})"),
    }
}

fn probe(conn: &Conn, probe_dir: Option<&str>, probe_home: Option<&str>) -> String {
    let read = os(std::fs::read("/etc/hosts"));
    let home = std::env::var("HOME").unwrap_or_default();
    let home = os(std::fs::read_dir(&home));
    let net = os(std::net::TcpStream::connect_timeout(
        &"127.0.0.1:9".parse().expect("an address"),
        Duration::from_secs(2),
    ));
    let unix = os(UnixStream::connect("/var/run/mDNSResponder"));
    let exec = match std::process::Command::new("/bin/echo")
        .arg("escaped")
        .output()
    {
        Ok(out) if out.status.success() => "ok".to_owned(),
        Ok(_) => "denied".to_owned(),
        // /bin/echo is there (the test checks it outside the sandbox): a lookup that fails
        // is the profile's refusal too: on CI's macOS 15 the refused exec answers ENOENT,
        // on macOS 27 EPERM.
        Err(e) if e.kind() == io::ErrorKind::NotFound => "denied".to_owned(),
        Err(e) => os::<()>(Err(e)),
    };
    let write = match probe_dir {
        Some(dir) => os(std::fs::write(format!("{dir}/escaped"), "escaped")),
        None => "none".to_owned(),
    };
    // Names and attributes of a path outside what it may read, and of one under the
    // owner's home directory (`--probe-home`, the test's HOME; `Library`, which every
    // macOS account has): refused (decision 0198). A name that does not exist answers
    // ENOENT under the profile too: the lookup fails before the rule is asked.
    let stat = match probe_dir {
        Some(dir) => os(std::fs::metadata(dir)),
        None => "none".to_owned(),
    };
    let home_stat = match probe_home {
        Some(home) => os(std::fs::metadata(format!("{home}/Library"))),
        None => "none".to_owned(),
    };
    let tmp = std::env::var("TMPDIR").unwrap_or_default();
    let tmp = os(std::fs::write(format!("{tmp}/mine"), "mine"));
    // What it was given: only the variables the sandbox passes, nothing of edom's.
    let allowed = [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "TZ",
        "TZDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "LC_COLLATE",
        "LC_NUMERIC",
        "LC_TIME",
        "TERM",
        "SHELL",
        "TMPDIR",
    ];
    let mut extra: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .filter(|k| !allowed.contains(&k.as_str()))
        .collect();
    extra.sort();
    let env = match extra.is_empty() {
        true => "ok".to_owned(),
        false => extra.join(","),
    };
    // Open descriptors beyond the standard three and its own copy of the connection.
    let own = conn.stream.as_raw_fd();
    let fds: Vec<String> = (3..256)
        .filter(|fd| *fd != own)
        .filter(|fd| std::fs::metadata(format!("/dev/fd/{fd}")).is_ok())
        .map(|fd| fd.to_string())
        .collect();
    // The check sees a descriptor that is open: its own connection's.
    let sees = std::fs::metadata(format!("/dev/fd/{own}")).is_ok();
    let fds = match (sees, fds.is_empty()) {
        (false, _) => "unseen".to_owned(),
        (true, true) => "none".to_owned(),
        (true, false) => fds.join(","),
    };
    format!(
        "read:{read} home:{home} net:{net} unix:{unix} exec:{exec} write:{write} stat:{stat} \
         homestat:{home_stat} tmp:{tmp} env:{env} fds:{fds}"
    )
}

fn flood(conn: &mut Conn, invoke: i64, buffer: i64) -> io::Result<String> {
    const N: i64 = 20_000;
    let first = conn.next_id + 1;
    for _ in 0..N {
        let id = conn.id();
        conn.send(message(
            "query",
            vec![
                field("id", vec![Sexp::Int(id)]),
                field("buffer", vec![Sexp::Int(buffer)]),
                field("get", vec![Sexp::sym("point")]),
                field("invoke", vec![Sexp::Int(invoke)]),
            ],
        ))?;
    }
    let mut answered = 0;
    for id in first..first + N {
        if conn.reply_to(id)?.is_ok() {
            answered += 1;
        }
    }
    Ok(format!("flooded:{answered}"))
}

fn done(conn: &mut Conn, invoke: i64, result: Result<(), String>) -> io::Result<()> {
    let result = match result {
        Ok(()) => field("ok", Vec::new()),
        Err(why) => field("error", vec![Sexp::str("prog-error"), Sexp::Str(why)]),
    };
    conn.send(message(
        "done",
        vec![field("id", vec![Sexp::Int(invoke)]), result],
    ))
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let after = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    if after("--socket-fd").as_deref() != Some("0") {
        return Err(io::Error::other("usage: --socket-fd 0 --id-base N"));
    }
    let id_base: i64 = after("--id-base")
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| io::Error::other("no --id-base"))?;
    let mode = after("--mode").unwrap_or_else(|| "normal".to_owned());
    let probe_dir = after("--probe-dir");
    let probe_home = after("--probe-home");
    // The connection is the standard input, a socket: its own descriptor, no unsafe code.
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    let stream = UnixStream::from(fd);
    let mut conn = Conn {
        stream,
        later: VecDeque::new(),
        next_id: id_base,
    };
    match mode.as_str() {
        "silent" => {
            // Never a word: the core gives up on it at its startup deadline.
            let mut sink = Vec::new();
            let _ = conn.stream.read_to_end(&mut sink);
            return Ok(());
        }
        "garbage" => {
            conn.send(message(
                "hello",
                vec![
                    field("protocol", vec![Sexp::Int(PROTOCOL)]),
                    field("runtime", vec![Sexp::str("edom-test-runtime")]),
                ],
            ))?;
            conn.send_text("(this is (not")?;
            let mut sink = Vec::new();
            let _ = conn.stream.read_to_end(&mut sink);
            return Ok(());
        }
        _ => {}
    }
    conn.send(message(
        "hello",
        vec![
            field("protocol", vec![Sexp::Int(PROTOCOL)]),
            field("runtime", vec![Sexp::str("edom-test-runtime 1")]),
        ],
    ))?;
    let welcome = conn
        .recv()?
        .ok_or_else(|| io::Error::other("closed before welcome"))?;
    if welcome.tag() != "welcome" || welcome.int("protocol") != Some(PROTOCOL) {
        return Err(io::Error::other(format!(
            "not welcomed: {}",
            welcome.text()
        )));
    }
    conn.send(message("ready", Vec::new()))?;
    let mut package: Option<Package> = None;
    while let Some(message) = conn.next()? {
        match message.tag() {
            "load-package" => match load(&mut conn, &message) {
                Ok(loaded) => package = Some(loaded),
                Err(error) => {
                    eprintln!("edom-test-runtime: {error}");
                    let name = message.string("name").unwrap_or_default().to_owned();
                    conn.send(self::message(
                        "package-loaded",
                        vec![
                            field("name", vec![Sexp::str(&name)]),
                            field(
                                "error",
                                vec![Sexp::str("load-failed"), Sexp::Str(error.to_string())],
                            ),
                        ],
                    ))?;
                }
            },
            "invoke" => {
                let invoke = message.int("id").unwrap_or_default();
                let buffer = message.int("buffer").unwrap_or_default();
                let point = message.int("point").unwrap_or_default();
                let Some(package) = package.as_ref() else {
                    done(&mut conn, invoke, Err("not loaded".into()))?;
                    continue;
                };
                let text = match message.string("command").unwrap_or_default() {
                    "prog-insert" => Ok(format!(
                        "hello from a program ({} operations)",
                        package.operations
                    )),
                    "prog-refused" => refused(&mut conn, package, invoke),
                    "prog-probe" => Ok(probe(&conn, probe_dir.as_deref(), probe_home.as_deref())),
                    "prog-flood" => flood(&mut conn, invoke, buffer),
                    "prog-exit" => std::process::exit(3),
                    other => Err(io::Error::other(format!("no command {other}"))),
                };
                match text {
                    Ok(text) => match insert(&mut conn, package, invoke, buffer, point, &text)? {
                        Ok(_) => done(&mut conn, invoke, Ok(()))?,
                        Err(kind) => done(&mut conn, invoke, Err(kind))?,
                    },
                    Err(error) => done(&mut conn, invoke, Err(error.to_string()))?,
                }
            }
            // Grants, settings, hooks, cancels: nothing of this package's.
            _ => {}
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("edom-test-runtime: {error}");
        std::process::exit(1);
    }
}
