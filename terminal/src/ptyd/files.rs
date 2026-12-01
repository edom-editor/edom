//! The wire of the agent's `files` service (spec/platform/remote-files.md §4.4, decision
//! 0167): what edom and `edom-ptyd --mux` on a host say on a files channel of mux 2.
//!
//! A frame is a u32 big-endian length L, 1 ≤ L ≤ [`FILES_FRAME_LIMIT`], then L bytes: a
//! u8 tag and the body. Numbers in bodies are little-endian, byte strings a u32 length and
//! the bytes, lists a u32 count and the items (a count that cannot fit in what is left is
//! refused before anything is allocated). A frame that breaks this, an unknown tag, or a
//! body longer or shorter than its message ends the channel (R34).
//!
//! ```text
//! editor → agent: Hello 1, then requests 2..=21, each with a u32 request id first
//! agent → editor: Welcome 64 | Refused 65, then answers 66..=78, each with the id it answers
//! ```
//!
//! A write is one request over several frames: `WriteBegin` (answered `Ready`), its
//! `WriteChunk`s and `WriteCommit` (answered `Written`) or `WriteAbort`, all with the
//! `WriteBegin`'s id. A watch's events carry the `Watch` request's id.

use std::io::{self, Read, Write};

/// The first bytes of a hello on a files channel.
pub const FILES_MAGIC: [u8; 4] = *b"EDFS";
/// The versions of the file service this build speaks.
pub const FILES_VERSION_MIN: u16 = 1;
/// Version 2 adds `Getenv` (R173); version 1's requests and answers keep their meaning (R33).
pub const FILES_VERSION_MAX: u16 = 2;
/// The longest frame (R34).
pub const FILES_FRAME_LIMIT: usize = 1 << 20;
/// The most bytes of one `Chunk` or `WriteChunk` (R38).
pub const CHUNK_MAX: usize = 256 * 1024;
/// The most requests in flight on one channel (R38).
pub const REQUESTS_MAX: usize = 64;
/// The longest path the editor sends (R37) or takes (R119).
pub const PATH_MAX_BYTES: usize = 4096;
/// The longest entry name taken from a listing (R118).
pub const NAME_MAX_BYTES: usize = 1024;
/// The most watches on one connection (R43).
pub const WATCHES_MAX: usize = 4096;
/// The most markers of one `ProjectRoot` (R44), and the longest.
pub const MARKERS_MAX: usize = 16;
pub const MARKER_MAX_BYTES: usize = 64;
/// How long the agent has to answer a hello (R32).
pub const HELLO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

// Editor to agent.
const T_HELLO: u8 = 1;
const T_STAT: u8 = 2;
const T_REALPATH: u8 = 3;
const T_LIST: u8 = 4;
const T_READ: u8 = 5;
const T_WRITE_BEGIN: u8 = 6;
const T_WRITE_CHUNK: u8 = 7;
const T_WRITE_COMMIT: u8 = 8;
const T_WRITE_ABORT: u8 = 9;
const T_MKDIR: u8 = 10;
const T_REMOVE: u8 = 11;
const T_RENAME: u8 = 12;
const T_COPY: u8 = 13;
const T_CHMOD: u8 = 14;
const T_WATCH: u8 = 15;
const T_UNWATCH: u8 = 16;
const T_PROJECT_ROOT: u8 = 17;
const T_WHICH: u8 = 18;
const T_HASH: u8 = 19;
const T_CANCEL: u8 = 20;
const T_GETENV: u8 = 21;

// Agent to editor.
const T_WELCOME: u8 = 64;
const T_REFUSED: u8 = 65;
const T_FAIL: u8 = 66;
const T_DONE: u8 = 67;
const T_STAT_ANSWER: u8 = 68;
const T_PATH: u8 = 69;
const T_ENTRIES: u8 = 70;
const T_OPENED: u8 = 71;
const T_CHUNK: u8 = 72;
const T_END: u8 = 73;
const T_READY: u8 = 74;
const T_WRITTEN: u8 = 75;
const T_EVENT: u8 = 76;
const T_HASHED: u8 = 77;
const T_VALUE: u8 = 78;

/// The content hash of `spec/core/files.md` §2 (the core's `content_hash`): from the byte
/// length, each 8-byte little-endian word and then each byte left, `rotl(h, 5) ^ x` times
/// `0x517cc1b727220a95`. Not cryptographic: it tells two contents apart.
pub fn content_hash(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash = bytes.len() as u64;
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
        hash = (hash.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(K);
    }
    for byte in rest {
        hash = (hash.rotate_left(5) ^ u64::from(*byte)).wrapping_mul(K);
    }
    hash
}

/// What a `Stat` (and `Opened`, `Written`, `Hashed`) says a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File = 1,
    Dir = 2,
    Link = 3,
    Other = 4,
}

impl Kind {
    fn from_u8(b: u8) -> io::Result<Kind> {
        Ok(match b {
            1 => Kind::File,
            2 => Kind::Dir,
            3 => Kind::Link,
            4 => Kind::Other,
            _ => return Err(broken("a kind of file")),
        })
    }
}

/// A file's metadata, as the agent saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    pub len: u64,
    pub mode: u32,
    pub links: u64,
    pub uid: u32,
    pub gid: u32,
    /// Nanoseconds since 1970 by the host's clock.
    pub mtime_ns: i64,
    /// The host's clock when it looked (R76).
    pub host_time_ns: i64,
    /// Where a link leads (a `Stat` without following), else empty.
    pub link_target: Vec<u8>,
}

/// An entry of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Vec<u8>,
    pub kind: Kind,
    pub is_link: bool,
    /// With a listing's metadata.
    pub meta: Option<EntryMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMeta {
    pub len: u64,
    pub mode: u32,
    pub links: u64,
    pub owner: Vec<u8>,
    pub group: Vec<u8>,
    pub mtime_ns: i64,
}

/// How a write's temporary file gets its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// The target's (0644 less the agent's umask for a new file).
    Target,
    /// 0600.
    Private,
    Given(u32),
}

/// What must hold of the target when a write commits (R40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precondition {
    None,
    /// As visited: its modification time and length, and its hash when known.
    Stamp {
        mtime_ns: i64,
        len: u64,
        hash: Option<u64>,
    },
    /// The file must not exist.
    Absent,
}

/// Why the agent failed a request (R36).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    NotFound = 1,
    PermissionDenied = 2,
    IsADirectory = 3,
    NotADirectory = 4,
    Exists = 5,
    TooLarge = 6,
    NotAFile = 7,
    Changed = 8,
    Cancelled = 9,
    Other = 10,
}

impl FailKind {
    pub(super) fn from_u8(b: u8) -> io::Result<FailKind> {
        Ok(match b {
            1 => FailKind::NotFound,
            2 => FailKind::PermissionDenied,
            3 => FailKind::IsADirectory,
            4 => FailKind::NotADirectory,
            5 => FailKind::Exists,
            6 => FailKind::TooLarge,
            7 => FailKind::NotAFile,
            8 => FailKind::Changed,
            9 => FailKind::Cancelled,
            10 => FailKind::Other,
            _ => return Err(broken("a kind of failure")),
        })
    }

    /// The kind an I/O error is.
    pub fn of(error: &io::Error) -> FailKind {
        match error.kind() {
            io::ErrorKind::NotFound => FailKind::NotFound,
            io::ErrorKind::PermissionDenied => FailKind::PermissionDenied,
            io::ErrorKind::AlreadyExists => FailKind::Exists,
            io::ErrorKind::IsADirectory => FailKind::IsADirectory,
            io::ErrorKind::NotADirectory => FailKind::NotADirectory,
            _ => FailKind::Other,
        }
    }
}

/// What a watched file did (R43).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    Changed = 1,
    Removed = 2,
    /// The agent cannot keep watching: the editor polls.
    Overflow = 3,
}

/// The editor's side: a hello and the requests (R35).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Hello {
        low: u16,
        high: u16,
    },
    Stat {
        id: u32,
        path: Vec<u8>,
        follow: bool,
    },
    Realpath {
        id: u32,
        path: Vec<u8>,
    },
    List {
        id: u32,
        path: Vec<u8>,
        max: u32,
        metadata: bool,
    },
    Read {
        id: u32,
        path: Vec<u8>,
        max: u64,
    },
    WriteBegin {
        id: u32,
        path: Vec<u8>,
        mode: WriteMode,
        precondition: Precondition,
    },
    WriteChunk {
        id: u32,
        bytes: Vec<u8>,
    },
    WriteCommit {
        id: u32,
        len: u64,
        hash: u64,
    },
    WriteAbort {
        id: u32,
    },
    Mkdir {
        id: u32,
        path: Vec<u8>,
        parents: bool,
        mode: u32,
    },
    Remove {
        id: u32,
        path: Vec<u8>,
        recursive: bool,
    },
    Rename {
        id: u32,
        from: Vec<u8>,
        to: Vec<u8>,
        replace: bool,
    },
    Copy {
        id: u32,
        from: Vec<u8>,
        to: Vec<u8>,
        replace: bool,
        recursive: bool,
    },
    Chmod {
        id: u32,
        path: Vec<u8>,
        mode: u32,
    },
    Watch {
        id: u32,
        path: Vec<u8>,
    },
    Unwatch {
        id: u32,
        watch: u32,
    },
    ProjectRoot {
        id: u32,
        path: Vec<u8>,
        markers: Vec<Vec<u8>>,
    },
    Which {
        id: u32,
        program: Vec<u8>,
        path: Vec<u8>,
    },
    Hash {
        id: u32,
        path: Vec<u8>,
        max: u64,
    },
    Cancel {
        id: u32,
        target: u32,
    },
    /// Version 2: the value of a variable of the agent's own environment (R173).
    Getenv {
        id: u32,
        name: Vec<u8>,
    },
}

impl Request {
    /// The request id, for all but the hello.
    pub fn id(&self) -> Option<u32> {
        Some(match self {
            Request::Hello { .. } => return None,
            Request::Stat { id, .. }
            | Request::Realpath { id, .. }
            | Request::List { id, .. }
            | Request::Read { id, .. }
            | Request::WriteBegin { id, .. }
            | Request::WriteChunk { id, .. }
            | Request::WriteCommit { id, .. }
            | Request::WriteAbort { id }
            | Request::Mkdir { id, .. }
            | Request::Remove { id, .. }
            | Request::Rename { id, .. }
            | Request::Copy { id, .. }
            | Request::Chmod { id, .. }
            | Request::Watch { id, .. }
            | Request::Unwatch { id, .. }
            | Request::ProjectRoot { id, .. }
            | Request::Which { id, .. }
            | Request::Hash { id, .. }
            | Request::Cancel { id, .. }
            | Request::Getenv { id, .. } => *id,
        })
    }
}

/// The agent's side: its answer to a hello and its answers (R36).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Welcome {
        version: u16,
        agent: String,
        os: String,
        arch: String,
        home: Vec<u8>,
        uid: u32,
        host_time_ns: i64,
    },
    Refused {
        message: String,
    },
    Fail {
        id: u32,
        kind: FailKind,
        message: String,
    },
    Done {
        id: u32,
    },
    Stat {
        id: u32,
        stat: Stat,
    },
    Path {
        id: u32,
        found: bool,
        path: Vec<u8>,
    },
    Entries {
        id: u32,
        more: bool,
        entries: Vec<Entry>,
    },
    Opened {
        id: u32,
        stat: Stat,
    },
    Chunk {
        id: u32,
        bytes: Vec<u8>,
    },
    End {
        id: u32,
        len: u64,
        hash: u64,
    },
    Ready {
        id: u32,
    },
    Written {
        id: u32,
        stat: Stat,
    },
    Event {
        watch: u32,
        what: WatchEvent,
    },
    Hashed {
        id: u32,
        len: u64,
        hash: u64,
        stat: Stat,
    },
    /// Version 2: a `Getenv`'s answer, `set` false when the variable is not set.
    Value {
        id: u32,
        set: bool,
        value: Vec<u8>,
    },
}

impl Answer {
    /// The request (or watch) id it answers; none for the answers to a hello.
    pub fn id(&self) -> Option<u32> {
        Some(match self {
            Answer::Welcome { .. } | Answer::Refused { .. } => return None,
            Answer::Fail { id, .. }
            | Answer::Done { id }
            | Answer::Stat { id, .. }
            | Answer::Path { id, .. }
            | Answer::Entries { id, .. }
            | Answer::Opened { id, .. }
            | Answer::Chunk { id, .. }
            | Answer::End { id, .. }
            | Answer::Ready { id }
            | Answer::Written { id, .. }
            | Answer::Hashed { id, .. }
            | Answer::Value { id, .. } => *id,
            Answer::Event { watch, .. } => *watch,
        })
    }
}

pub(super) fn broken(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("a broken frame ({what})"),
    )
}

// ----- encoding --------------------------------------------------------------------------

/// A body being written; shared with the exec wire ([`super::exec`]).
#[derive(Default)]
pub(super) struct Out(pub(super) Vec<u8>);

impl Out {
    pub(super) fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub(super) fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }
    pub(super) fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(super) fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(super) fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(super) fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(super) fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(v);
        self
    }
    pub(super) fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    pub(super) fn stat(&mut self, s: &Stat) -> &mut Self {
        self.u8(s.kind as u8)
            .u64(s.len)
            .u32(s.mode)
            .u64(s.links)
            .u32(s.uid)
            .u32(s.gid)
            .i64(s.mtime_ns)
            .i64(s.host_time_ns)
            .bytes(&s.link_target)
    }
}

impl Request {
    /// The frame's body: the tag and the message.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out::default();
        match self {
            Request::Hello { low, high } => {
                o.u8(T_HELLO);
                o.0.extend_from_slice(&FILES_MAGIC);
                o.u16(*low).u16(*high);
            }
            Request::Stat { id, path, follow } => {
                o.u8(T_STAT).u32(*id).bytes(path).bool(*follow);
            }
            Request::Realpath { id, path } => {
                o.u8(T_REALPATH).u32(*id).bytes(path);
            }
            Request::List {
                id,
                path,
                max,
                metadata,
            } => {
                o.u8(T_LIST).u32(*id).bytes(path).u32(*max).bool(*metadata);
            }
            Request::Read { id, path, max } => {
                o.u8(T_READ).u32(*id).bytes(path).u64(*max);
            }
            Request::WriteBegin {
                id,
                path,
                mode,
                precondition,
            } => {
                o.u8(T_WRITE_BEGIN).u32(*id).bytes(path);
                match mode {
                    WriteMode::Target => o.u8(0).u32(0),
                    WriteMode::Private => o.u8(1).u32(0o600),
                    WriteMode::Given(m) => o.u8(2).u32(*m),
                };
                match precondition {
                    Precondition::None => {
                        o.u8(0);
                    }
                    Precondition::Stamp {
                        mtime_ns,
                        len,
                        hash,
                    } => {
                        o.u8(1)
                            .i64(*mtime_ns)
                            .u64(*len)
                            .bool(hash.is_some())
                            .u64(hash.unwrap_or(0));
                    }
                    Precondition::Absent => {
                        o.u8(2);
                    }
                }
            }
            Request::WriteChunk { id, bytes } => {
                o.u8(T_WRITE_CHUNK).u32(*id).bytes(bytes);
            }
            Request::WriteCommit { id, len, hash } => {
                o.u8(T_WRITE_COMMIT).u32(*id).u64(*len).u64(*hash);
            }
            Request::WriteAbort { id } => {
                o.u8(T_WRITE_ABORT).u32(*id);
            }
            Request::Mkdir {
                id,
                path,
                parents,
                mode,
            } => {
                o.u8(T_MKDIR).u32(*id).bytes(path).bool(*parents).u32(*mode);
            }
            Request::Remove {
                id,
                path,
                recursive,
            } => {
                o.u8(T_REMOVE).u32(*id).bytes(path).bool(*recursive);
            }
            Request::Rename {
                id,
                from,
                to,
                replace,
            } => {
                o.u8(T_RENAME).u32(*id).bytes(from).bytes(to).bool(*replace);
            }
            Request::Copy {
                id,
                from,
                to,
                replace,
                recursive,
            } => {
                o.u8(T_COPY)
                    .u32(*id)
                    .bytes(from)
                    .bytes(to)
                    .bool(*replace)
                    .bool(*recursive);
            }
            Request::Chmod { id, path, mode } => {
                o.u8(T_CHMOD).u32(*id).bytes(path).u32(*mode);
            }
            Request::Watch { id, path } => {
                o.u8(T_WATCH).u32(*id).bytes(path);
            }
            Request::Unwatch { id, watch } => {
                o.u8(T_UNWATCH).u32(*id).u32(*watch);
            }
            Request::ProjectRoot { id, path, markers } => {
                o.u8(T_PROJECT_ROOT).u32(*id).bytes(path);
                o.u32(u32::try_from(markers.len()).unwrap_or(u32::MAX));
                for marker in markers {
                    o.bytes(marker);
                }
            }
            Request::Which { id, program, path } => {
                o.u8(T_WHICH).u32(*id).bytes(program).bytes(path);
            }
            Request::Hash { id, path, max } => {
                o.u8(T_HASH).u32(*id).bytes(path).u64(*max);
            }
            Request::Cancel { id, target } => {
                o.u8(T_CANCEL).u32(*id).u32(*target);
            }
            Request::Getenv { id, name } => {
                o.u8(T_GETENV).u32(*id).bytes(name);
            }
        }
        o.0
    }
}

impl Answer {
    /// The frame's body: the tag and the message.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out::default();
        match self {
            Answer::Welcome {
                version,
                agent,
                os,
                arch,
                home,
                uid,
                host_time_ns,
            } => {
                o.u8(T_WELCOME)
                    .u16(*version)
                    .str(agent)
                    .str(os)
                    .str(arch)
                    .bytes(home)
                    .u32(*uid)
                    .i64(*host_time_ns);
            }
            Answer::Refused { message } => {
                o.u8(T_REFUSED).str(message);
            }
            Answer::Fail { id, kind, message } => {
                o.u8(T_FAIL).u32(*id).u8(*kind as u8).str(message);
            }
            Answer::Done { id } => {
                o.u8(T_DONE).u32(*id);
            }
            Answer::Stat { id, stat } => {
                o.u8(T_STAT_ANSWER).u32(*id).stat(stat);
            }
            Answer::Path { id, found, path } => {
                o.u8(T_PATH).u32(*id).bool(*found).bytes(path);
            }
            Answer::Entries { id, more, entries } => {
                o.u8(T_ENTRIES).u32(*id).bool(*more);
                o.u32(u32::try_from(entries.len()).unwrap_or(u32::MAX));
                for entry in entries {
                    o.bytes(&entry.name)
                        .u8(entry.kind as u8)
                        .bool(entry.is_link);
                    if let Some(meta) = &entry.meta {
                        o.u64(meta.len)
                            .u32(meta.mode)
                            .u64(meta.links)
                            .bytes(&meta.owner)
                            .bytes(&meta.group)
                            .i64(meta.mtime_ns);
                    }
                }
            }
            Answer::Opened { id, stat } => {
                o.u8(T_OPENED).u32(*id).stat(stat);
            }
            Answer::Chunk { id, bytes } => {
                o.u8(T_CHUNK).u32(*id).bytes(bytes);
            }
            Answer::End { id, len, hash } => {
                o.u8(T_END).u32(*id).u64(*len).u64(*hash);
            }
            Answer::Ready { id } => {
                o.u8(T_READY).u32(*id);
            }
            Answer::Written { id, stat } => {
                o.u8(T_WRITTEN).u32(*id).stat(stat);
            }
            Answer::Event { watch, what } => {
                o.u8(T_EVENT).u32(*watch).u8(*what as u8);
            }
            Answer::Hashed {
                id,
                len,
                hash,
                stat,
            } => {
                o.u8(T_HASHED).u32(*id).u64(*len).u64(*hash).stat(stat);
            }
            Answer::Value { id, set, value } => {
                o.u8(T_VALUE).u32(*id).bool(*set).bytes(value);
            }
        }
        o.0
    }

    /// An entry's size on the wire, with or without its metadata: how a listing is cut
    /// into frames that fit (R42).
    pub fn entry_size(entry: &Entry) -> usize {
        4 + entry.name.len()
            + 2
            + entry
                .meta
                .as_ref()
                .map_or(0, |m| 8 + 4 + 8 + 4 + m.owner.len() + 4 + m.group.len() + 8)
    }
}

// ----- decoding --------------------------------------------------------------------------

/// A body being read: every read checks what is left. Shared with the exec wire.
pub(super) struct In<'a> {
    pub(super) rest: &'a [u8],
}

impl<'a> In<'a> {
    pub(super) fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.rest.len() < n {
            return Err(broken("shorter than its message"));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }
    pub(super) fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(super) fn bool(&mut self) -> io::Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(broken("a flag that is not 0 or 1")),
        }
    }
    pub(super) fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2")))
    }
    pub(super) fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }
    pub(super) fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    pub(super) fn i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    pub(super) fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    pub(super) fn string(&mut self) -> io::Result<String> {
        // Text from the other side is taken lossily: it is shown cleaned, never trusted.
        Ok(String::from_utf8_lossy(&self.bytes()?).into_owned())
    }
    /// A count of items each at least `min` bytes long, refused when they cannot fit.
    pub(super) fn count(&mut self, min: usize) -> io::Result<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min.max(1)) > self.rest.len() {
            return Err(broken("a count larger than the frame"));
        }
        Ok(n)
    }
    pub(super) fn stat(&mut self) -> io::Result<Stat> {
        Ok(Stat {
            kind: Kind::from_u8(self.u8()?)?,
            len: self.u64()?,
            mode: self.u32()?,
            links: self.u64()?,
            uid: self.u32()?,
            gid: self.u32()?,
            mtime_ns: self.i64()?,
            host_time_ns: self.i64()?,
            link_target: self.bytes()?,
        })
    }
    pub(super) fn end(&self) -> io::Result<()> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(broken("longer than its message"))
        }
    }
}

impl Request {
    /// The request a frame's body is; an unknown tag or a body of the wrong length is an
    /// error (R34).
    pub fn decode(body: &[u8]) -> io::Result<Request> {
        let mut i = In { rest: body };
        let tag = i.u8()?;
        let request = match tag {
            T_HELLO => {
                if i.take(4)? != FILES_MAGIC {
                    return Err(broken("not a hello of the file service"));
                }
                Request::Hello {
                    low: i.u16()?,
                    high: i.u16()?,
                }
            }
            T_STAT => Request::Stat {
                id: i.u32()?,
                path: i.bytes()?,
                follow: i.bool()?,
            },
            T_REALPATH => Request::Realpath {
                id: i.u32()?,
                path: i.bytes()?,
            },
            T_LIST => Request::List {
                id: i.u32()?,
                path: i.bytes()?,
                max: i.u32()?,
                metadata: i.bool()?,
            },
            T_READ => Request::Read {
                id: i.u32()?,
                path: i.bytes()?,
                max: i.u64()?,
            },
            T_WRITE_BEGIN => {
                let id = i.u32()?;
                let path = i.bytes()?;
                let mode = match (i.u8()?, i.u32()?) {
                    (0, _) => WriteMode::Target,
                    (1, _) => WriteMode::Private,
                    (2, m) => WriteMode::Given(m & 0o7777),
                    _ => return Err(broken("a write mode")),
                };
                let precondition = match i.u8()? {
                    0 => Precondition::None,
                    1 => {
                        let mtime_ns = i.i64()?;
                        let len = i.u64()?;
                        let has = i.bool()?;
                        let hash = i.u64()?;
                        Precondition::Stamp {
                            mtime_ns,
                            len,
                            hash: has.then_some(hash),
                        }
                    }
                    2 => Precondition::Absent,
                    _ => return Err(broken("a precondition")),
                };
                Request::WriteBegin {
                    id,
                    path,
                    mode,
                    precondition,
                }
            }
            T_WRITE_CHUNK => Request::WriteChunk {
                id: i.u32()?,
                bytes: i.bytes()?,
            },
            T_WRITE_COMMIT => Request::WriteCommit {
                id: i.u32()?,
                len: i.u64()?,
                hash: i.u64()?,
            },
            T_WRITE_ABORT => Request::WriteAbort { id: i.u32()? },
            T_MKDIR => Request::Mkdir {
                id: i.u32()?,
                path: i.bytes()?,
                parents: i.bool()?,
                mode: i.u32()? & 0o7777,
            },
            T_REMOVE => Request::Remove {
                id: i.u32()?,
                path: i.bytes()?,
                recursive: i.bool()?,
            },
            T_RENAME => Request::Rename {
                id: i.u32()?,
                from: i.bytes()?,
                to: i.bytes()?,
                replace: i.bool()?,
            },
            T_COPY => Request::Copy {
                id: i.u32()?,
                from: i.bytes()?,
                to: i.bytes()?,
                replace: i.bool()?,
                recursive: i.bool()?,
            },
            T_CHMOD => Request::Chmod {
                id: i.u32()?,
                path: i.bytes()?,
                mode: i.u32()? & 0o7777,
            },
            T_WATCH => Request::Watch {
                id: i.u32()?,
                path: i.bytes()?,
            },
            T_UNWATCH => Request::Unwatch {
                id: i.u32()?,
                watch: i.u32()?,
            },
            T_PROJECT_ROOT => {
                let id = i.u32()?;
                let path = i.bytes()?;
                let n = i.count(4)?;
                let mut markers = Vec::with_capacity(n.min(MARKERS_MAX + 1));
                for _ in 0..n {
                    markers.push(i.bytes()?);
                }
                Request::ProjectRoot { id, path, markers }
            }
            T_WHICH => Request::Which {
                id: i.u32()?,
                program: i.bytes()?,
                path: i.bytes()?,
            },
            T_HASH => Request::Hash {
                id: i.u32()?,
                path: i.bytes()?,
                max: i.u64()?,
            },
            T_CANCEL => Request::Cancel {
                id: i.u32()?,
                target: i.u32()?,
            },
            T_GETENV => Request::Getenv {
                id: i.u32()?,
                name: i.bytes()?,
            },
            other => return Err(broken(&format!("an unknown request {other}"))),
        };
        i.end()?;
        Ok(request)
    }
}

impl Answer {
    /// The answer a frame's body is. `with_metadata` says, for an `Entries` answer's id,
    /// whether its listing asked for metadata: the entries' layout depends on it (R36);
    /// `None` when no listing of that id is in flight (the answer is then out of turn).
    pub fn decode(body: &[u8], with_metadata: impl Fn(u32) -> Option<bool>) -> io::Result<Answer> {
        let mut i = In { rest: body };
        let tag = i.u8()?;
        let answer = match tag {
            T_WELCOME => Answer::Welcome {
                version: i.u16()?,
                agent: i.string()?,
                os: i.string()?,
                arch: i.string()?,
                home: i.bytes()?,
                uid: i.u32()?,
                host_time_ns: i.i64()?,
            },
            T_REFUSED => Answer::Refused {
                message: i.string()?,
            },
            T_FAIL => Answer::Fail {
                id: i.u32()?,
                kind: FailKind::from_u8(i.u8()?)?,
                message: i.string()?,
            },
            T_DONE => Answer::Done { id: i.u32()? },
            T_STAT_ANSWER => Answer::Stat {
                id: i.u32()?,
                stat: i.stat()?,
            },
            T_PATH => Answer::Path {
                id: i.u32()?,
                found: i.bool()?,
                path: i.bytes()?,
            },
            T_ENTRIES => {
                let id = i.u32()?;
                let more = i.bool()?;
                let Some(meta) = with_metadata(id) else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "an answer out of turn (entries of no listing)",
                    ));
                };
                let n = i.count(6)?;
                let mut entries = Vec::with_capacity(n);
                for _ in 0..n {
                    let name = i.bytes()?;
                    let kind = Kind::from_u8(i.u8()?)?;
                    let is_link = i.bool()?;
                    let meta = if meta {
                        Some(EntryMeta {
                            len: i.u64()?,
                            mode: i.u32()?,
                            links: i.u64()?,
                            owner: i.bytes()?,
                            group: i.bytes()?,
                            mtime_ns: i.i64()?,
                        })
                    } else {
                        None
                    };
                    entries.push(Entry {
                        name,
                        kind,
                        is_link,
                        meta,
                    });
                }
                Answer::Entries { id, more, entries }
            }
            T_OPENED => Answer::Opened {
                id: i.u32()?,
                stat: i.stat()?,
            },
            T_CHUNK => Answer::Chunk {
                id: i.u32()?,
                bytes: i.bytes()?,
            },
            T_END => Answer::End {
                id: i.u32()?,
                len: i.u64()?,
                hash: i.u64()?,
            },
            T_READY => Answer::Ready { id: i.u32()? },
            T_WRITTEN => Answer::Written {
                id: i.u32()?,
                stat: i.stat()?,
            },
            T_EVENT => Answer::Event {
                watch: i.u32()?,
                what: match i.u8()? {
                    1 => WatchEvent::Changed,
                    2 => WatchEvent::Removed,
                    3 => WatchEvent::Overflow,
                    _ => return Err(broken("a watch event")),
                },
            },
            T_HASHED => Answer::Hashed {
                id: i.u32()?,
                len: i.u64()?,
                hash: i.u64()?,
                stat: i.stat()?,
            },
            T_VALUE => Answer::Value {
                id: i.u32()?,
                set: i.bool()?,
                value: i.bytes()?,
            },
            other => return Err(broken(&format!("an unknown answer {other}"))),
        };
        i.end()?;
        Ok(answer)
    }
}

// ----- frames ----------------------------------------------------------------------------

/// Write one frame of `body` (R34).
pub fn write_frame(out: &mut impl Write, body: &[u8]) -> io::Result<()> {
    if body.is_empty() || body.len() > FILES_FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a frame of the file service is 1 byte to 1 MiB",
        ));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    out.write_all(&frame)?;
    out.flush()
}

/// Read one frame's body; `None` at the end of the stream before a frame starts. A length
/// of 0 or over [`FILES_FRAME_LIMIT`] is an error before anything is allocated (R34).
pub fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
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
    if len == 0 || len > FILES_FRAME_LIMIT {
        return Err(broken(&format!("a frame of {len} bytes")));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Whether `path` is one the agent acts on (R37): absolute, UTF-8, no NUL, no `.`, `..`
/// or empty component, no trailing `/` but the root's, at most [`PATH_MAX_BYTES`].
pub fn valid_path(path: &[u8]) -> bool {
    if path.is_empty() || path.len() > PATH_MAX_BYTES || path[0] != b'/' {
        return false;
    }
    if path.contains(&0) || std::str::from_utf8(path).is_err() {
        return false;
    }
    if path == b"/" {
        return true;
    }
    path[1..]
        .split(|b| *b == b'/')
        .all(|part| !part.is_empty() && part != b"." && part != b"..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat() -> Stat {
        Stat {
            kind: Kind::File,
            len: 3,
            mode: 0o644,
            links: 1,
            uid: 501,
            gid: 20,
            mtime_ns: 1_700_000_000_000_000_000,
            host_time_ns: 1_700_000_001_000_000_000,
            link_target: Vec::new(),
        }
    }

    // spec: platform/remote-files#R34, platform/remote-files#R35, platform/remote-files#R36
    // spec: platform/remote-files#R173
    #[test]
    fn every_message_goes_both_ways() {
        let requests = vec![
            Request::Hello { low: 1, high: 1 },
            Request::Stat {
                id: 1,
                path: b"/a".to_vec(),
                follow: true,
            },
            Request::Realpath {
                id: 2,
                path: b"/a".to_vec(),
            },
            Request::List {
                id: 3,
                path: b"/".to_vec(),
                max: 10,
                metadata: true,
            },
            Request::Read {
                id: 4,
                path: b"/a".to_vec(),
                max: 8,
            },
            Request::WriteBegin {
                id: 5,
                path: b"/a".to_vec(),
                mode: WriteMode::Given(0o640),
                precondition: Precondition::Stamp {
                    mtime_ns: -1,
                    len: 9,
                    hash: Some(7),
                },
            },
            Request::WriteBegin {
                id: 6,
                path: b"/a".to_vec(),
                mode: WriteMode::Target,
                precondition: Precondition::Absent,
            },
            Request::WriteChunk {
                id: 5,
                bytes: b"xyz".to_vec(),
            },
            Request::WriteCommit {
                id: 5,
                len: 3,
                hash: 9,
            },
            Request::WriteAbort { id: 6 },
            Request::Mkdir {
                id: 7,
                path: b"/d".to_vec(),
                parents: true,
                mode: 0o755,
            },
            Request::Remove {
                id: 8,
                path: b"/d".to_vec(),
                recursive: true,
            },
            Request::Rename {
                id: 9,
                from: b"/a".to_vec(),
                to: b"/b".to_vec(),
                replace: false,
            },
            Request::Copy {
                id: 10,
                from: b"/a".to_vec(),
                to: b"/b".to_vec(),
                replace: true,
                recursive: false,
            },
            Request::Chmod {
                id: 11,
                path: b"/a".to_vec(),
                mode: 0o600,
            },
            Request::Watch {
                id: 12,
                path: b"/a".to_vec(),
            },
            Request::Unwatch { id: 13, watch: 12 },
            Request::ProjectRoot {
                id: 14,
                path: b"/r/src".to_vec(),
                markers: vec![b".git".to_vec(), b".jj".to_vec()],
            },
            Request::Which {
                id: 15,
                program: b"rg".to_vec(),
                path: b"/usr/bin:/bin".to_vec(),
            },
            Request::Hash {
                id: 16,
                path: b"/a".to_vec(),
                max: 100,
            },
            Request::Cancel { id: 17, target: 4 },
            Request::Getenv {
                id: 18,
                name: b"PATH".to_vec(),
            },
        ];
        for request in requests {
            let body = request.encode();
            assert_eq!(Request::decode(&body).unwrap(), request);
            // One byte short or one too many is a broken frame.
            assert!(
                Request::decode(&body[..body.len() - 1]).is_err(),
                "{request:?}"
            );
            let mut long = body.clone();
            long.push(0);
            assert!(Request::decode(&long).is_err(), "{request:?}");
        }
        let answers = vec![
            Answer::Welcome {
                version: 1,
                agent: "0.1".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                home: b"/home/me".to_vec(),
                uid: 1000,
                host_time_ns: 5,
            },
            Answer::Refused {
                message: "no".into(),
            },
            Answer::Fail {
                id: 1,
                kind: FailKind::Changed,
                message: "changed".into(),
            },
            Answer::Done { id: 2 },
            Answer::Stat {
                id: 3,
                stat: stat(),
            },
            Answer::Path {
                id: 4,
                found: true,
                path: b"/x".to_vec(),
            },
            Answer::Entries {
                id: 5,
                more: false,
                entries: vec![Entry {
                    name: b"a".to_vec(),
                    kind: Kind::File,
                    is_link: false,
                    meta: Some(EntryMeta {
                        len: 1,
                        mode: 0o644,
                        links: 1,
                        owner: b"me".to_vec(),
                        group: b"staff".to_vec(),
                        mtime_ns: 3,
                    }),
                }],
            },
            Answer::Opened {
                id: 6,
                stat: stat(),
            },
            Answer::Chunk {
                id: 6,
                bytes: b"abc".to_vec(),
            },
            Answer::End {
                id: 6,
                len: 3,
                hash: 1,
            },
            Answer::Ready { id: 7 },
            Answer::Written {
                id: 7,
                stat: stat(),
            },
            Answer::Event {
                watch: 8,
                what: WatchEvent::Removed,
            },
            Answer::Hashed {
                id: 9,
                len: 3,
                hash: 4,
                stat: stat(),
            },
            Answer::Value {
                id: 10,
                set: true,
                value: b"/usr/bin:/bin".to_vec(),
            },
        ];
        for answer in answers {
            let body = answer.encode();
            assert_eq!(Answer::decode(&body, |_| Some(true)).unwrap(), answer);
            assert!(Answer::decode(&body[..body.len() - 1], |_| Some(true)).is_err());
        }
    }

    // spec: platform/remote-files#R34
    #[test]
    fn broken_frames_are_refused_before_anything_is_allocated() {
        // A count of entries that cannot fit.
        let mut body = vec![T_ENTRIES];
        body.extend_from_slice(&1u32.to_le_bytes());
        body.push(0);
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(Answer::decode(&body, |_| Some(false)).is_err());
        // Entries of no listing in flight are out of turn.
        let entries = Answer::Entries {
            id: 1,
            more: false,
            entries: Vec::new(),
        }
        .encode();
        assert!(Answer::decode(&entries, |_| None).is_err());
        // An unknown tag.
        assert!(Request::decode(&[99]).is_err());
        assert!(Answer::decode(&[3], |_| None).is_err());
        // Lengths out of bounds.
        let mut zero: &[u8] = &[0, 0, 0, 0];
        assert!(read_frame(&mut zero).is_err());
        let huge = ((FILES_FRAME_LIMIT + 1) as u32).to_be_bytes();
        assert!(read_frame(&mut &huge[..]).is_err());
        // A hello of something else.
        assert!(Request::decode(&[T_HELLO, b'E', b'D', b'P', b'T', 1, 0, 1, 0]).is_err());
    }

    // spec: platform/remote-files#R37
    #[test]
    fn only_absolute_clean_paths_are_acted_on() {
        for good in [&b"/"[..], b"/a", b"/a/b.c", b"/home/me/.config"] {
            assert!(valid_path(good), "{good:?}");
        }
        for bad in [
            &b""[..],
            b"a",
            b"/a/",
            b"/a//b",
            b"/a/./b",
            b"/a/../b",
            b"/..",
            b"/a\0b",
            b"/\xff",
        ] {
            assert!(!valid_path(bad), "{bad:?}");
        }
        assert!(!valid_path(&[b'/'; PATH_MAX_BYTES + 1]));
    }
}
