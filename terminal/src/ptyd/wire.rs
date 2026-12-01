//! The wire of the daemon of terminal sessions (TERM-0030): frames and the messages in
//! them.
//!
//! A frame is a 4-byte big-endian length and that many bytes of body; the body's first
//! byte says which message it is. Numbers are little-endian, strings and byte strings are
//! a 4-byte length and the bytes, lists a 4-byte count and the items. A connection starts
//! with [`Msg::Hello`] from the client, answered by [`Msg::Welcome`] or [`Msg::Refused`];
//! a client of another version is refused, never half understood. From version 3 the hello
//! carries the daemon's token (`ptyd.token` beside the socket), without which a daemon of
//! this build answers nobody (SEC-0083).

use std::io::{self, Read, Write};

use crate::grid::{Colors, Rgb};

/// The version of the protocol this build speaks. A daemon of this build answers only
/// this version ([`TOKEN_VERSION`] and later: SEC-0083 ended TERM-0034's answering of 1
/// and 2); a client says it first and, refused for its version by a daemon from before the
/// token, falls back down to [`OLDEST_VERSION`].
pub const PROTOCOL_VERSION: u16 = 4;
/// The first version whose hello carries the daemon's token. A daemon of this build
/// answers no older hello: an older client cannot show the token.
pub const TOKEN_VERSION: u16 = 3;
/// The first version whose daemon tells an attached client whether the program reads a
/// secret ([`Msg::Secret`], spec/platform/terminals.md#R173).
pub const SECRET_VERSION: u16 = 4;
/// The oldest version a client of this build still speaks, to a daemon from before the
/// token (which carries none). A daemon of this build answers none below
/// [`TOKEN_VERSION`].
pub const OLDEST_VERSION: u16 = 1;
/// The first bytes of a client's hello, so that something else that connects by mistake
/// is told apart from a client of another version.
pub const MAGIC: [u8; 4] = *b"EDPT";
/// The longest frame other than a snapshot.
pub const FRAME_LIMIT: usize = 1 << 20;
/// The longest snapshot frame: the screen and a full scrollback of a wide terminal.
pub const SNAPSHOT_LIMIT: usize = 512 << 20;
/// The most output bytes in one frame.
pub const OUTPUT_CHUNK: usize = 64 * 1024;

/// What a session is and how it is doing, as the daemon reports it. Nothing of the
/// program's environment is in it (TERM-0029).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionInfo {
    pub id: String,
    /// The program's process id.
    pub pid: u32,
    /// What was started (the shell).
    pub program: String,
    /// Where it was started.
    pub dir: String,
    /// The directory the shell last reported (OSC 7), as reported; empty without one.
    pub pwd: String,
    /// The title the program last set (OSC 0 or 2).
    pub title: String,
    pub cols: u16,
    pub rows: u16,
    /// Whether a client is attached now.
    pub attached: bool,
    /// The program has ended, with its exit code (`None` for a signal); the session is
    /// kept until a client has seen that.
    pub exited: Option<Option<i32>>,
    /// The client's own words about the session (the editor keeps the buffer's name and
    /// terminal serial here), at most [`META_LIMIT`] bytes.
    pub meta: String,
    /// When it was started, in seconds since 1970.
    pub started: u64,
    // ---- since version 2 (zero or empty from a daemon of version 1) ----
    /// When the program last wrote anything, in seconds since 1970.
    pub active: u64,
    /// When the program first rang the bell while no client was attached, since a client
    /// last attached; 0 if it did not.
    pub bell_at: u64,
    /// When it first asked for a desktop notification (OSC 9, OSC 777) while no client was
    /// attached; 0 if it did not.
    pub notice_at: u64,
    /// The last such notification's title and body, at most [`NOTICE_LIMIT`] bytes.
    pub notice: String,
}

/// The longest [`SessionInfo::notice`] kept.
pub const NOTICE_LIMIT: usize = 512;

/// The longest [`SessionInfo::meta`].
pub const META_LIMIT: usize = 4096;

/// How to start a session's program.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spec {
    pub program: String,
    pub args: Vec<String>,
    /// The working directory; the daemon's when `None`.
    pub dir: Option<String>,
    /// The program's whole environment: the daemon's own is not passed on.
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    /// Lines of scrollback the daemon's terminal keeps.
    pub scrollback_lines: u32,
    /// Reported to programs that ask (XTGETTCAP `TN`).
    pub terminfo: String,
    /// The colours the daemon answers colour queries with.
    pub colors: Option<Colors>,
    pub meta: String,
}

/// A signal for what runs in a session's terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireSignal {
    Interrupt = 1,
    Terminate = 2,
    Hangup = 3,
    Kill = 4,
}

impl WireSignal {
    fn from_u8(value: u8) -> Option<WireSignal> {
        Some(match value {
            1 => WireSignal::Interrupt,
            2 => WireSignal::Terminate,
            3 => WireSignal::Hangup,
            4 => WireSignal::Kill,
            _ => return None,
        })
    }
}

/// Every message, in both directions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    // ---- client to daemon, on any connection ----
    /// `token` is the daemon's (empty, and not sent, before [`TOKEN_VERSION`]).
    Hello {
        version: u16,
        token: String,
    },
    /// Answered by [`Msg::Sessions`].
    List,
    /// Answered by [`Msg::Created`] or [`Msg::Error`].
    Create(Box<Spec>),
    /// Make this connection the session's: answered by [`Msg::Snapshot`] (the session
    /// resized to `cols` by `rows` first), then output until the end. A client attached
    /// before is detached ([`Msg::Detached`]).
    Attach {
        id: String,
        cols: u16,
        rows: u16,
    },
    /// Stop a session's program. Answered by [`Msg::Done`].
    Kill {
        id: String,
    },
    /// Answered by [`Msg::Names`]: the names of the program in the foreground.
    Foreground {
        id: String,
    },
    SetMeta {
        id: String,
        meta: String,
    },
    /// Kill every session and exit. Answered by [`Msg::Done`] first.
    Shutdown,

    // ---- client to daemon, on an attached connection ----
    Input(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    Signal(WireSignal),
    Colors(Box<Colors>),
    /// Stop the program (as [`Msg::Kill`]).
    Terminate,
    /// Let go of the session; the program goes on.
    Detach,

    // ---- daemon to client ----
    Welcome {
        version: u16,
        pid: u32,
    },
    Refused {
        message: String,
    },
    Error {
        message: String,
    },
    Done,
    Sessions(Vec<SessionInfo>),
    Created {
        id: String,
    },
    Names(Vec<String>),
    /// The whole state of the session's terminal ([`crate::Terminal::snapshot`]).
    Snapshot {
        info: Box<SessionInfo>,
        bytes: Vec<u8>,
    },
    /// What the program wrote, after the snapshot or the output before.
    Output(Vec<u8>),
    /// The program ended; nothing follows.
    Exited {
        code: Option<i32>,
    },
    /// Another client attached; nothing follows.
    Detached {
        reason: String,
    },
    /// Since version 2: the daemon resized the session's terminal and its pty here, in
    /// the stream: output before this was written at the old size, output after it at
    /// the new one. The client resizes its own terminal now and only now (TERM-0036).
    Resized {
        cols: u16,
        rows: u16,
    },
    /// Since version 4: whether the session's program reads a secret now (its pty's echo
    /// off with canonical input on). Sent after the snapshot and whenever that changes.
    Secret {
        on: bool,
    },
}

mod tag {
    pub const HELLO: u8 = 1;
    pub const LIST: u8 = 2;
    pub const CREATE: u8 = 3;
    pub const ATTACH: u8 = 4;
    pub const KILL: u8 = 5;
    pub const FOREGROUND: u8 = 6;
    pub const SET_META: u8 = 7;
    pub const SHUTDOWN: u8 = 8;
    pub const INPUT: u8 = 16;
    pub const RESIZE: u8 = 17;
    pub const SIGNAL: u8 = 18;
    pub const COLORS: u8 = 19;
    pub const TERMINATE: u8 = 20;
    pub const DETACH: u8 = 21;
    pub const WELCOME: u8 = 64;
    pub const REFUSED: u8 = 65;
    pub const ERROR: u8 = 66;
    pub const DONE: u8 = 67;
    pub const SESSIONS: u8 = 68;
    pub const CREATED: u8 = 69;
    pub const NAMES: u8 = 70;
    pub const SNAPSHOT: u8 = 71;
    pub const OUTPUT: u8 = 72;
    pub const EXITED: u8 = 73;
    pub const DETACHED: u8 = 74;
    pub const RESIZED: u8 = 75;
    pub const SECRET: u8 = 76;
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("edom-ptyd: {what}"))
}

/// Builds a frame's body, in the version of the connection.
struct Out {
    buf: Vec<u8>,
    version: u16,
}

impl Out {
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
        self.buf.extend_from_slice(v);
    }
    fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }
    fn strs(&mut self, v: &[String]) {
        self.u32(v.len() as u32);
        for s in v {
            self.str(s);
        }
    }
    fn code(&mut self, v: Option<i32>) {
        match v {
            Some(code) => {
                self.u8(1);
                self.i32(code);
            }
            None => self.u8(0),
        }
    }
    fn rgb(&mut self, v: Rgb) {
        self.buf.extend_from_slice(&[v.0, v.1, v.2]);
    }
    fn colors(&mut self, v: &Colors) {
        self.rgb(v.foreground);
        self.rgb(v.background);
        self.rgb(v.cursor);
        for c in v.ansi {
            self.rgb(c);
        }
    }
    fn info(&mut self, v: &SessionInfo) {
        self.str(&v.id);
        self.u32(v.pid);
        self.str(&v.program);
        self.str(&v.dir);
        self.str(&v.pwd);
        self.str(&v.title);
        self.u16(v.cols);
        self.u16(v.rows);
        self.u8(u8::from(v.attached));
        match v.exited {
            Some(code) => {
                self.u8(1);
                self.code(code);
            }
            None => self.u8(0),
        }
        self.str(&v.meta);
        self.u64(v.started);
        if self.version >= 2 {
            self.u64(v.active);
            self.u64(v.bell_at);
            self.u64(v.notice_at);
            self.str(&v.notice);
        }
    }
}

/// Reads a frame's body, in the version of the connection.
struct In<'a> {
    data: &'a [u8],
    at: usize,
    version: u16,
}

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.data.len());
        let end = end.ok_or_else(|| bad("a frame ends too soon"))?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().unwrap_or_default(),
        ))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or_default(),
        ))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or_default(),
        ))
    }
    fn i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or_default(),
        ))
    }
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn str(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| bad("a string is not UTF-8"))
    }
    /// A count of items each at least `min` bytes long, checked against what is left, so
    /// that a lying count cannot make a large allocation.
    fn count(&mut self, min: usize) -> io::Result<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min) > self.data.len() - self.at {
            return Err(bad("a count is larger than the frame"));
        }
        Ok(n)
    }
    fn strs(&mut self) -> io::Result<Vec<String>> {
        let n = self.count(4)?;
        (0..n).map(|_| self.str()).collect()
    }
    fn code(&mut self) -> io::Result<Option<i32>> {
        Ok(match self.u8()? {
            0 => None,
            _ => Some(self.i32()?),
        })
    }
    fn rgb(&mut self) -> io::Result<Rgb> {
        let b = self.take(3)?;
        Ok(Rgb(b[0], b[1], b[2]))
    }
    fn colors(&mut self) -> io::Result<Colors> {
        let foreground = self.rgb()?;
        let background = self.rgb()?;
        let cursor = self.rgb()?;
        let mut ansi = [Rgb::default(); 16];
        for c in &mut ansi {
            *c = self.rgb()?;
        }
        Ok(Colors {
            foreground,
            background,
            cursor,
            ansi,
        })
    }
    fn info(&mut self) -> io::Result<SessionInfo> {
        let mut info = SessionInfo {
            id: self.str()?,
            pid: self.u32()?,
            program: self.str()?,
            dir: self.str()?,
            pwd: self.str()?,
            title: self.str()?,
            cols: self.u16()?,
            rows: self.u16()?,
            attached: self.u8()? != 0,
            exited: match self.u8()? {
                0 => None,
                _ => Some(self.code()?),
            },
            meta: self.str()?,
            started: self.u64()?,
            ..SessionInfo::default()
        };
        if self.version >= 2 {
            info.active = self.u64()?;
            info.bell_at = self.u64()?;
            info.notice_at = self.u64()?;
            info.notice = self.str()?;
        }
        Ok(info)
    }
}

impl Msg {
    /// The message's body in the newest version: its tag and its fields.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_in(PROTOCOL_VERSION)
    }

    /// The message's body in protocol `version`. A message that version does not have
    /// ([`Msg::Resized`] before 2) is the caller's to leave out.
    pub fn encode_in(&self, version: u16) -> Vec<u8> {
        let mut o = Out {
            buf: Vec::new(),
            version,
        };
        match self {
            Msg::Hello { version, token } => {
                o.u8(tag::HELLO);
                o.buf.extend_from_slice(&MAGIC);
                o.u16(*version);
                if *version >= TOKEN_VERSION {
                    o.str(token);
                }
            }
            Msg::List => o.u8(tag::LIST),
            Msg::Create(spec) => {
                o.u8(tag::CREATE);
                o.str(&spec.program);
                o.strs(&spec.args);
                match &spec.dir {
                    Some(dir) => {
                        o.u8(1);
                        o.str(dir);
                    }
                    None => o.u8(0),
                }
                o.u32(spec.env.len() as u32);
                for (name, value) in &spec.env {
                    o.str(name);
                    o.str(value);
                }
                o.u16(spec.cols);
                o.u16(spec.rows);
                o.u32(spec.scrollback_lines);
                o.str(&spec.terminfo);
                match &spec.colors {
                    Some(colors) => {
                        o.u8(1);
                        o.colors(colors);
                    }
                    None => o.u8(0),
                }
                o.str(&spec.meta);
            }
            Msg::Attach { id, cols, rows } => {
                o.u8(tag::ATTACH);
                o.str(id);
                o.u16(*cols);
                o.u16(*rows);
            }
            Msg::Kill { id } => {
                o.u8(tag::KILL);
                o.str(id);
            }
            Msg::Foreground { id } => {
                o.u8(tag::FOREGROUND);
                o.str(id);
            }
            Msg::SetMeta { id, meta } => {
                o.u8(tag::SET_META);
                o.str(id);
                o.str(meta);
            }
            Msg::Shutdown => o.u8(tag::SHUTDOWN),
            Msg::Input(bytes) => {
                o.u8(tag::INPUT);
                o.bytes(bytes);
            }
            Msg::Resize { cols, rows } => {
                o.u8(tag::RESIZE);
                o.u16(*cols);
                o.u16(*rows);
            }
            Msg::Signal(signal) => {
                o.u8(tag::SIGNAL);
                o.u8(*signal as u8);
            }
            Msg::Colors(colors) => {
                o.u8(tag::COLORS);
                o.colors(colors);
            }
            Msg::Terminate => o.u8(tag::TERMINATE),
            Msg::Detach => o.u8(tag::DETACH),
            Msg::Welcome { version, pid } => {
                o.u8(tag::WELCOME);
                o.u16(*version);
                o.u32(*pid);
            }
            Msg::Refused { message } => {
                o.u8(tag::REFUSED);
                o.str(message);
            }
            Msg::Error { message } => {
                o.u8(tag::ERROR);
                o.str(message);
            }
            Msg::Done => o.u8(tag::DONE),
            Msg::Sessions(sessions) => {
                o.u8(tag::SESSIONS);
                o.u32(sessions.len() as u32);
                for info in sessions {
                    o.info(info);
                }
            }
            Msg::Created { id } => {
                o.u8(tag::CREATED);
                o.str(id);
            }
            Msg::Names(names) => {
                o.u8(tag::NAMES);
                o.strs(names);
            }
            Msg::Snapshot { info, bytes } => {
                o.u8(tag::SNAPSHOT);
                o.info(info);
                o.bytes(bytes);
            }
            Msg::Output(bytes) => {
                o.u8(tag::OUTPUT);
                o.bytes(bytes);
            }
            Msg::Exited { code } => {
                o.u8(tag::EXITED);
                o.code(*code);
            }
            Msg::Detached { reason } => {
                o.u8(tag::DETACHED);
                o.str(reason);
            }
            Msg::Resized { cols, rows } => {
                o.u8(tag::RESIZED);
                o.u16(*cols);
                o.u16(*rows);
            }
            Msg::Secret { on } => {
                o.u8(tag::SECRET);
                o.u8(u8::from(*on));
            }
        }
        o.buf
    }

    /// The message a frame's body holds, in the newest version.
    pub fn decode(body: &[u8]) -> io::Result<Msg> {
        Msg::decode_in(body, PROTOCOL_VERSION)
    }

    /// The message a frame's body holds in protocol `version`. Fails for an unknown tag,
    /// a short or long body, or a field out of range.
    pub fn decode_in(body: &[u8], version: u16) -> io::Result<Msg> {
        let mut i = In {
            data: body,
            at: 0,
            version,
        };
        let msg = match i.u8()? {
            tag::HELLO => {
                if i.take(4)? != MAGIC {
                    return Err(bad("not a client of edom-ptyd"));
                }
                let version = i.u16()?;
                let token = if version >= TOKEN_VERSION {
                    i.str()?
                } else {
                    String::new()
                };
                Msg::Hello { version, token }
            }
            tag::LIST => Msg::List,
            tag::CREATE => {
                let program = i.str()?;
                let args = i.strs()?;
                let dir = match i.u8()? {
                    0 => None,
                    _ => Some(i.str()?),
                };
                let n = i.count(8)?;
                let env = (0..n)
                    .map(|_| Ok((i.str()?, i.str()?)))
                    .collect::<io::Result<Vec<_>>>()?;
                let cols = i.u16()?;
                let rows = i.u16()?;
                let scrollback_lines = i.u32()?;
                let terminfo = i.str()?;
                let colors = match i.u8()? {
                    0 => None,
                    _ => Some(i.colors()?),
                };
                let meta = i.str()?;
                Msg::Create(Box::new(Spec {
                    program,
                    args,
                    dir,
                    env,
                    cols,
                    rows,
                    scrollback_lines,
                    terminfo,
                    colors,
                    meta,
                }))
            }
            tag::ATTACH => Msg::Attach {
                id: i.str()?,
                cols: i.u16()?,
                rows: i.u16()?,
            },
            tag::KILL => Msg::Kill { id: i.str()? },
            tag::FOREGROUND => Msg::Foreground { id: i.str()? },
            tag::SET_META => Msg::SetMeta {
                id: i.str()?,
                meta: i.str()?,
            },
            tag::SHUTDOWN => Msg::Shutdown,
            tag::INPUT => Msg::Input(i.bytes()?),
            tag::RESIZE => Msg::Resize {
                cols: i.u16()?,
                rows: i.u16()?,
            },
            tag::SIGNAL => {
                Msg::Signal(WireSignal::from_u8(i.u8()?).ok_or_else(|| bad("unknown signal"))?)
            }
            tag::COLORS => Msg::Colors(Box::new(i.colors()?)),
            tag::TERMINATE => Msg::Terminate,
            tag::DETACH => Msg::Detach,
            tag::WELCOME => Msg::Welcome {
                version: i.u16()?,
                pid: i.u32()?,
            },
            tag::REFUSED => Msg::Refused { message: i.str()? },
            tag::ERROR => Msg::Error { message: i.str()? },
            tag::DONE => Msg::Done,
            tag::SESSIONS => {
                let n = i.count(16)?;
                Msg::Sessions((0..n).map(|_| i.info()).collect::<io::Result<_>>()?)
            }
            tag::CREATED => Msg::Created { id: i.str()? },
            tag::NAMES => Msg::Names(i.strs()?),
            tag::SNAPSHOT => Msg::Snapshot {
                info: Box::new(i.info()?),
                bytes: i.bytes()?,
            },
            tag::OUTPUT => Msg::Output(i.bytes()?),
            tag::EXITED => Msg::Exited { code: i.code()? },
            tag::DETACHED => Msg::Detached { reason: i.str()? },
            tag::RESIZED if version >= 2 => Msg::Resized {
                cols: i.u16()?,
                rows: i.u16()?,
            },
            tag::SECRET if version >= SECRET_VERSION => Msg::Secret {
                on: match i.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(bad("a secret flag is 0 or 1")),
                },
            },
            other => return Err(bad(&format!("unknown message {other}"))),
        };
        if i.at != body.len() {
            return Err(bad("a frame is longer than its message"));
        }
        Ok(msg)
    }
}

/// Write one message as a frame, in the newest version.
pub fn write_msg(out: &mut impl Write, msg: &Msg) -> io::Result<()> {
    write_msg_in(out, msg, PROTOCOL_VERSION)
}

/// Write one message as a frame in protocol `version`.
pub fn write_msg_in(out: &mut impl Write, msg: &Msg, version: u16) -> io::Result<()> {
    let body = msg.encode_in(version);
    let len = u32::try_from(body.len()).map_err(|_| bad("a frame is too long"))?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&body);
    out.write_all(&frame)?;
    out.flush()
}

/// Read one frame and its message, in the newest version; `None` at a clean end of the
/// stream (before a frame began). A frame longer than `limit` is refused without reading
/// it.
pub fn read_msg(input: &mut impl Read, limit: usize) -> io::Result<Option<Msg>> {
    read_msg_in(input, limit, PROTOCOL_VERSION)
}

/// [`read_msg`] in protocol `version`.
pub fn read_msg_in(input: &mut impl Read, limit: usize, version: u16) -> io::Result<Option<Msg>> {
    match read_frame(input, limit)? {
        Some(body) => Msg::decode_in(&body, version).map(Some),
        None => Ok(None),
    }
}

/// What a relay (`edom-ptyd --stdio`, `--mux`) does with the first frame of a connection it
/// carries: a hello of [`TOKEN_VERSION`] or later goes on with `token`, the daemon's, read
/// on the daemon's machine by the relay, which runs as its user; anything else goes on as
/// it came, for the daemon to refuse. Returns `false` at a clean end before a frame.
pub fn relay_hello(
    input: &mut impl Read,
    output: &mut impl Write,
    token: &str,
) -> io::Result<bool> {
    let Some(body) = read_frame(input, FRAME_LIMIT)? else {
        return Ok(false);
    };
    match Msg::decode(&body) {
        Ok(Msg::Hello { version, .. }) if version >= TOKEN_VERSION => {
            let hello = Msg::Hello {
                version,
                token: token.to_owned(),
            };
            write_msg_in(output, &hello, version)?;
        }
        _ => {
            let len = u32::try_from(body.len()).map_err(|_| bad("a frame is too long"))?;
            output.write_all(&len.to_be_bytes())?;
            output.write_all(&body)?;
            output.flush()?;
        }
    }
    Ok(true)
}

/// One frame's body; `None` at a clean end of the stream.
fn read_frame(input: &mut impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match input.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > limit {
        return Err(bad(&format!("a frame of {len} bytes")));
    }
    // Grown as the bytes come, not allocated from the length a peer claims (R131).
    let mut body = Vec::with_capacity(len.min(FRAME_START));
    input.take(len as u64).read_to_end(&mut body)?;
    if body.len() < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(body))
}

/// The most a frame's body is given before its bytes arrive.
const FRAME_START: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    /// A peer that sends only a large length makes nothing large be allocated.
    // spec: platform/terminals#R131
    #[test]
    fn a_frame_is_not_allocated_from_its_length_alone() {
        let mut input: &[u8] = &(256u32 << 20).to_be_bytes();
        let error = read_frame(&mut input, 512 << 20).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let mut whole: Vec<u8> = 3u32.to_be_bytes().to_vec();
        whole.extend_from_slice(b"abc");
        assert_eq!(
            read_frame(&mut &whole[..], 16).unwrap(),
            Some(b"abc".to_vec())
        );
    }

    fn colors() -> Colors {
        Colors {
            foreground: Rgb(1, 2, 3),
            background: Rgb(4, 5, 6),
            cursor: Rgb(7, 8, 9),
            ansi: [Rgb(10, 11, 12); 16],
        }
    }

    fn info() -> SessionInfo {
        SessionInfo {
            id: "1a2b-3".into(),
            pid: 4242,
            program: "/bin/zsh".into(),
            dir: "/tmp".into(),
            pwd: "file://host/tmp".into(),
            title: "vim ✓".into(),
            cols: 80,
            rows: 24,
            attached: true,
            exited: Some(Some(-3)),
            meta: "name=*terminal*".into(),
            started: 1_800_000_000,
            active: 1_800_000_100,
            bell_at: 1_800_000_050,
            notice_at: 0,
            notice: "Claude: done".into(),
        }
    }

    // spec: platform/terminals#R73, platform/terminals#R74, platform/terminals#R75
    // spec: platform/terminals#R76, platform/terminals#R77
    #[test]
    fn every_message_comes_back_as_it_went() {
        let all = vec![
            Msg::Hello {
                version: 7,
                token: "a1b2".into(),
            },
            Msg::List,
            Msg::Create(Box::new(Spec {
                program: "zsh".into(),
                args: vec!["-l".into(), String::new()],
                dir: Some("/".into()),
                env: vec![("A".into(), "b=c".into()), ("EMPTY".into(), String::new())],
                cols: 132,
                rows: 50,
                scrollback_lines: 10_000,
                terminfo: "xterm-256color".into(),
                colors: Some(colors()),
                meta: "m".into(),
            })),
            Msg::Create(Box::default()),
            Msg::Attach {
                id: "x".into(),
                cols: 1,
                rows: u16::MAX,
            },
            Msg::Kill { id: "x".into() },
            Msg::Foreground { id: "x".into() },
            Msg::SetMeta {
                id: "x".into(),
                meta: "y".into(),
            },
            Msg::Shutdown,
            Msg::Input(b"\x1b[A\0\xff".to_vec()),
            Msg::Resize { cols: 3, rows: 4 },
            Msg::Signal(WireSignal::Interrupt),
            Msg::Signal(WireSignal::Kill),
            Msg::Colors(Box::new(colors())),
            Msg::Terminate,
            Msg::Detach,
            Msg::Welcome {
                version: 1,
                pid: 99,
            },
            Msg::Refused {
                message: "no".into(),
            },
            Msg::Error {
                message: "bad".into(),
            },
            Msg::Done,
            Msg::Sessions(vec![info(), SessionInfo::default()]),
            Msg::Created { id: "z".into() },
            Msg::Names(vec!["claude".into(), ".claude-unwrapped".into()]),
            Msg::Snapshot {
                info: Box::new(info()),
                bytes: vec![0, 1, 2, 255],
            },
            Msg::Output(vec![b'a'; 1000]),
            Msg::Exited { code: None },
            Msg::Exited { code: Some(3) },
            Msg::Detached {
                reason: "another".into(),
            },
            Msg::Resized { cols: 7, rows: 8 },
            Msg::Secret { on: true },
            Msg::Secret { on: false },
        ];
        let mut stream = Vec::new();
        for msg in &all {
            write_msg(&mut stream, msg).unwrap();
        }
        let mut input = stream.as_slice();
        for msg in &all {
            assert_eq!(
                read_msg(&mut input, SNAPSHOT_LIMIT).unwrap().as_ref(),
                Some(msg)
            );
        }
        assert_eq!(read_msg(&mut input, SNAPSHOT_LIMIT).unwrap(), None);
    }

    // spec: platform/terminals#R73, platform/terminals#R74, platform/terminals#R75
    // spec: platform/terminals#R76, platform/terminals#R77
    #[test]
    fn version_1_has_no_new_fields_and_no_resized() {
        // A listing to a client of version 1 is what a daemon of version 1 sent.
        let msg = Msg::Sessions(vec![info()]);
        let body = msg.encode_in(1);
        let Msg::Sessions(back) = Msg::decode_in(&body, 1).unwrap() else {
            panic!("not a listing");
        };
        let old = SessionInfo {
            active: 0,
            bell_at: 0,
            notice_at: 0,
            notice: String::new(),
            ..info()
        };
        assert_eq!(back, vec![old]);
        assert!(body.len() < msg.encode().len());
        // The same body is too short for version 2.
        assert!(Msg::decode_in(&body, 2).is_err());
        let resized = Msg::Resized { cols: 1, rows: 2 }.encode();
        assert!(Msg::decode_in(&resized, 1).is_err());
    }

    /// `Secret` is a message of version 4: a client of 3 would not know it, and is never
    /// sent it; a flag other than 0 or 1 is refused.
    // spec: platform/terminals#R173
    #[test]
    fn secret_is_a_message_of_version_4_only() {
        let body = Msg::Secret { on: true }.encode();
        assert_eq!(body, vec![tag::SECRET, 1]);
        assert_eq!(
            Msg::decode_in(&body, SECRET_VERSION).unwrap(),
            Msg::Secret { on: true }
        );
        assert!(Msg::decode_in(&body, SECRET_VERSION - 1).is_err());
        assert!(Msg::decode(&[tag::SECRET, 2]).is_err());
    }

    // spec: platform/terminals#R73, platform/terminals#R74, platform/terminals#R75
    // spec: platform/terminals#R76, platform/terminals#R77
    #[test]
    fn bad_frames_are_refused() {
        // Too long for the limit: refused before the body is read.
        let mut frame = Vec::new();
        write_msg(&mut frame, &Msg::Output(vec![0; 100])).unwrap();
        assert!(read_msg(&mut frame.as_slice(), 50).is_err());
        // An unknown tag, a short body, a long body, a lying count, a bad hello.
        for body in [
            vec![200u8],
            vec![tag::RESIZE, 1],
            vec![tag::DONE, 0],
            vec![tag::NAMES, 255, 255, 255, 255],
            vec![tag::HELLO, b'X', b'X', b'X', b'X', 1, 0],
            vec![tag::SIGNAL, 9],
            vec![tag::OUTPUT, 10, 0, 0, 0, 1],
        ] {
            assert!(Msg::decode(&body).is_err(), "{body:?}");
        }
        // A stream that ends inside a frame is an error, not a clean end.
        assert!(read_msg(&mut [0u8, 0].as_slice(), 100).is_err());
        assert!(read_msg(&mut [0u8, 0, 0, 0].as_slice(), 100).is_err());
    }
}
