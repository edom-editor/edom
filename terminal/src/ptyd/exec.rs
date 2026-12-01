//! The agent's `exec` service (spec/platform/remote-files.md §4.5, decision 0170): one
//! program per channel of mux 2, started by `edom-ptyd --mux` on a host as the ssh user,
//! with no token (ssh's login is the door, R31).
//!
//! ```text
//! editor → agent: Spawn 32, then Stdin 33 | CloseStdin 34 | Signal 35 | Resize 36
//! agent → editor: Started 80 | Fail 66, then Stdout 81 | Stderr 82 | StdinStopped 84,
//!                 and Exit 83 last
//! ```
//!
//! Frames are the files wire's (a u32 big-endian length, a u8 tag and the body, numbers
//! little-endian, byte strings and lists counted, R34), without request ids: a channel
//! carries one program. The program starts in the agent's own environment with the
//! `Spawn`'s unsets and sets applied, in its directory, as the leader of a session of its
//! own, looked up on that environment's `PATH` with relative entries skipped (R49). When
//! the channel ends (the editor closed it, or the link dropped) the program's process
//! group gets `SIGHUP` and, [`HANGUP_GRACE`] later if it still runs, `SIGKILL` (R51): no
//! program of edom's outlives its link.
//!
//! [`serve`] is the agent's end; [`super::exec_client`] the editor's.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::agent::AgentOptions;
use super::files::{broken, read_frame, valid_path, write_frame, FailKind, In, Out};

/// The most exec channels open on one connection: the editor refuses one more (R52).
pub const EXEC_MAX: usize = 64;
/// How long a program whose channel ended has after its `SIGHUP` before `SIGKILL` (R51).
pub const HANGUP_GRACE: Duration = Duration::from_secs(2);
/// The most bytes of one `Stdout`, `Stderr` or `Stdin` body (R50: at most `CHUNK_MAX`).
pub const EXEC_CHUNK: usize = 64 * 1024;
/// The most arguments, variables set and names unset of one `Spawn`.
pub const SPAWN_ITEMS_MAX: usize = 16 * 1024;
/// How many bytes of standard input wait for a program that does not read before its
/// input is closed, after what waits, and the editor told (`StdinStopped`); the channel is
/// read on (R180, R191).
const STDIN_PENDING_MAX: usize = 16 << 20;

const T_SPAWN: u8 = 32;
const T_STDIN: u8 = 33;
const T_CLOSE_STDIN: u8 = 34;
const T_SIGNAL: u8 = 35;
const T_RESIZE: u8 = 36;
const T_FAIL: u8 = 66;
const T_STARTED: u8 = 80;
const T_STDOUT: u8 = 81;
const T_STDERR: u8 = 82;
const T_EXIT: u8 = 83;
const T_STDIN_STOPPED: u8 = 84;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What to run (R48).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawn {
    /// A name looked up on `PATH`, or a path on the host (a relative one in `dir`).
    pub program: Vec<u8>,
    pub args: Vec<Vec<u8>>,
    /// The absolute directory on the host it runs in.
    pub dir: Vec<u8>,
    /// Variables set on top of the agent's environment, in order (a later one wins).
    pub set: Vec<(Vec<u8>, Vec<u8>)>,
    /// Variables of the agent's environment the program does not get (an unset wins over
    /// a set of the same name).
    pub unset: Vec<Vec<u8>>,
    /// On a pty of this many columns and rows, else on pipes.
    pub pty: Option<(u16, u16)>,
    /// Its standard input is a pipe the editor writes to; else `/dev/null`.
    pub stdin: bool,
}

/// A signal for a program on a host, as the daemon's (R50).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecSignal {
    Interrupt = 1,
    Terminate = 2,
    Hangup = 3,
    Kill = 4,
}

impl ExecSignal {
    fn from_u8(b: u8) -> io::Result<ExecSignal> {
        Ok(match b {
            1 => ExecSignal::Interrupt,
            2 => ExecSignal::Terminate,
            3 => ExecSignal::Hangup,
            4 => ExecSignal::Kill,
            _ => return Err(broken("a signal")),
        })
    }

    fn signal(self) -> crate::Signal {
        match self {
            ExecSignal::Interrupt => crate::Signal::Interrupt,
            ExecSignal::Terminate => crate::Signal::Terminate,
            ExecSignal::Hangup => crate::Signal::Hangup,
            ExecSignal::Kill => crate::Signal::Kill,
        }
    }
}

/// How a program on a host ended (R50).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    /// It ended without a code the agent could tell.
    NoCode,
    Code(i32),
    /// A signal ended it.
    Signal(u8),
}

/// What the editor says on an exec channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToAgent {
    Spawn(Spawn),
    Stdin(Vec<u8>),
    CloseStdin,
    Signal(ExecSignal),
    Resize { cols: u16, rows: u16 },
}

/// What the agent says on an exec channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromAgent {
    Started {
        pid: u32,
    },
    Fail {
        kind: FailKind,
        message: String,
    },
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(ExitStatus),
    /// The program's input took no more: what the agent had accepted is written, then the
    /// input is closed, and later `Stdin` frames are dropped (R191). Sent once.
    StdinStopped,
}

fn list_len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl ToAgent {
    /// The frame's body: the tag and the message.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out::default();
        match self {
            ToAgent::Spawn(spawn) => {
                o.u8(T_SPAWN).bytes(&spawn.program);
                o.u32(list_len(spawn.args.len()));
                for arg in &spawn.args {
                    o.bytes(arg);
                }
                o.bytes(&spawn.dir);
                o.u32(list_len(spawn.set.len()));
                for (name, value) in &spawn.set {
                    o.bytes(name).bytes(value);
                }
                o.u32(list_len(spawn.unset.len()));
                for name in &spawn.unset {
                    o.bytes(name);
                }
                match spawn.pty {
                    None => {
                        o.u8(0);
                    }
                    Some((cols, rows)) => {
                        o.u8(1).u16(cols).u16(rows);
                    }
                }
                o.bool(spawn.stdin);
            }
            ToAgent::Stdin(bytes) => {
                o.u8(T_STDIN).bytes(bytes);
            }
            ToAgent::CloseStdin => {
                o.u8(T_CLOSE_STDIN);
            }
            ToAgent::Signal(signal) => {
                o.u8(T_SIGNAL).u8(*signal as u8);
            }
            ToAgent::Resize { cols, rows } => {
                o.u8(T_RESIZE).u16(*cols).u16(*rows);
            }
        }
        o.0
    }

    /// The message a frame's body is; an unknown tag or a body of the wrong length is an
    /// error (R34), and so is a list longer than [`SPAWN_ITEMS_MAX`].
    pub fn decode(body: &[u8]) -> io::Result<ToAgent> {
        let mut i = In { rest: body };
        let message = match i.u8()? {
            T_SPAWN => {
                let program = i.bytes()?;
                let n = bounded(i.count(4)?)?;
                let mut args = Vec::with_capacity(n);
                for _ in 0..n {
                    args.push(i.bytes()?);
                }
                let dir = i.bytes()?;
                let n = bounded(i.count(8)?)?;
                let mut set = Vec::with_capacity(n);
                for _ in 0..n {
                    set.push((i.bytes()?, i.bytes()?));
                }
                let n = bounded(i.count(4)?)?;
                let mut unset = Vec::with_capacity(n);
                for _ in 0..n {
                    unset.push(i.bytes()?);
                }
                let pty = match i.u8()? {
                    0 => None,
                    1 => Some((i.u16()?, i.u16()?)),
                    _ => return Err(broken("a pty flag")),
                };
                let stdin = i.bool()?;
                ToAgent::Spawn(Spawn {
                    program,
                    args,
                    dir,
                    set,
                    unset,
                    pty,
                    stdin,
                })
            }
            T_STDIN => ToAgent::Stdin(i.bytes()?),
            T_CLOSE_STDIN => ToAgent::CloseStdin,
            T_SIGNAL => ToAgent::Signal(ExecSignal::from_u8(i.u8()?)?),
            T_RESIZE => ToAgent::Resize {
                cols: i.u16()?,
                rows: i.u16()?,
            },
            other => return Err(broken(&format!("an unknown exec message {other}"))),
        };
        i.end()?;
        Ok(message)
    }
}

fn bounded(n: usize) -> io::Result<usize> {
    if n > SPAWN_ITEMS_MAX {
        return Err(broken("a list longer than a spawn may have"));
    }
    Ok(n)
}

impl FromAgent {
    /// The frame's body: the tag and the message.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out::default();
        match self {
            FromAgent::Started { pid } => {
                o.u8(T_STARTED).u32(*pid);
            }
            FromAgent::Fail { kind, message } => {
                o.u8(T_FAIL).u8(*kind as u8).str(message);
            }
            FromAgent::Stdout(bytes) => {
                o.u8(T_STDOUT).bytes(bytes);
            }
            FromAgent::Stderr(bytes) => {
                o.u8(T_STDERR).bytes(bytes);
            }
            FromAgent::StdinStopped => {
                o.u8(T_STDIN_STOPPED);
            }
            FromAgent::Exit(status) => {
                o.u8(T_EXIT);
                match status {
                    ExitStatus::NoCode => {
                        o.u8(0);
                    }
                    ExitStatus::Code(code) => {
                        o.u8(1).u32(*code as u32);
                    }
                    ExitStatus::Signal(signal) => {
                        o.u8(2).u8(*signal);
                    }
                }
            }
        }
        o.0
    }

    /// The message a frame's body is (R34).
    pub fn decode(body: &[u8]) -> io::Result<FromAgent> {
        let mut i = In { rest: body };
        let message = match i.u8()? {
            T_STARTED => FromAgent::Started { pid: i.u32()? },
            T_FAIL => FromAgent::Fail {
                kind: FailKind::from_u8(i.u8()?)?,
                message: i.string()?,
            },
            T_STDOUT => FromAgent::Stdout(i.bytes()?),
            T_STDERR => FromAgent::Stderr(i.bytes()?),
            T_STDIN_STOPPED => FromAgent::StdinStopped,
            T_EXIT => FromAgent::Exit(match i.u8()? {
                0 => ExitStatus::NoCode,
                1 => ExitStatus::Code(i.u32()? as i32),
                2 => ExitStatus::Signal(i.u8()?),
                _ => return Err(broken("an exit")),
            }),
            other => return Err(broken(&format!("an unknown exec answer {other}"))),
        };
        i.end()?;
        Ok(message)
    }
}

// ----- the agent's end -------------------------------------------------------------------

type Failure = (FailKind, String);

/// The path here that host path `path` names under the test's root, if any (as the file
/// service's agent maps it).
fn real(root: &Option<PathBuf>, path: &[u8]) -> Option<PathBuf> {
    if !valid_path(path) {
        return None;
    }
    let text = std::str::from_utf8(path).ok()?;
    Some(match root {
        Some(root) => match text.trim_start_matches('/') {
            "" => root.clone(),
            rest => root.join(rest),
        },
        None => PathBuf::from(text),
    })
}

fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .take(200)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A name that may be a variable's: not empty, no `=`, no NUL.
fn name_ok(name: &[u8]) -> bool {
    !name.is_empty() && !name.contains(&b'=') && !name.contains(&0)
}

/// The environment `spawn` runs in: `base`, its unsets removed, its sets applied in order,
/// an unset winning over a set of the same name (R49).
pub fn environment(base: Vec<(OsString, OsString)>, spawn: &Spawn) -> Vec<(OsString, OsString)> {
    let unset = |name: &[u8]| spawn.unset.iter().any(|u| u.as_slice() == name);
    let mut env: Vec<(OsString, OsString)> = base
        .into_iter()
        .filter(|(name, _)| !unset(name.as_bytes()))
        .collect();
    for (name, value) in &spawn.set {
        if unset(name) {
            continue;
        }
        let name = OsStr::from_bytes(name).to_os_string();
        let value = OsStr::from_bytes(value).to_os_string();
        match env.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = value,
            None => env.push((name, value)),
        }
    }
    env
}

/// `path` (absolute, on the host) with `.` and `..` resolved lexically.
fn normalize_host_path(path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|b| *b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let mut out = Vec::new();
    for part in parts {
        out.push(b'/');
        out.extend_from_slice(part);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// The program `spawn` names, found as `execvp` would on `path` with relative entries
/// skipped, or at the path it names (a relative one in its directory) (R49, R89).
fn find_program(root: &Option<PathBuf>, spawn: &Spawn, path: Option<&OsStr>) -> Option<PathBuf> {
    let program = &spawn.program;
    if program.contains(&b'/') {
        let host: Vec<u8> = if program.first() == Some(&b'/') {
            program.clone()
        } else {
            let mut joined = spawn.dir.clone();
            if joined.last() != Some(&b'/') {
                joined.push(b'/');
            }
            joined.extend_from_slice(program);
            joined
        };
        let host = normalize_host_path(&host);
        return real(root, &host).filter(|p| runnable(p));
    }
    let path = path?;
    for dir in path.as_bytes().split(|b| *b == b':') {
        if dir.first() != Some(&b'/') {
            continue;
        }
        let mut candidate = dir.to_vec();
        while candidate.len() > 1 && candidate.last() == Some(&b'/') {
            candidate.pop();
        }
        if candidate != b"/" {
            candidate.push(b'/');
        }
        candidate.extend_from_slice(program);
        if let Some(found) = real(root, &candidate).filter(|p| runnable(p)) {
            return Some(found);
        }
    }
    None
}

/// A program running for a channel.
enum Running {
    Pipes {
        child: std::process::Child,
    },
    Pty {
        output: std::fs::File,
        input: std::fs::File,
        control: crate::PtyControl,
    },
}

/// Check `spawn` and start it (R48, R49), or say why not, having started nothing.
fn start(spawn: &Spawn, options: &AgentOptions) -> Result<Running, Failure> {
    let bad = |what: &str| (FailKind::Other, what.to_owned());
    if spawn.program.is_empty() || spawn.program.contains(&0) {
        return Err(bad("no program"));
    }
    if spawn.args.iter().any(|a| a.contains(&0)) {
        return Err(bad("an argument holds NUL"));
    }
    if spawn.set.iter().any(|(n, v)| !name_ok(n) || v.contains(&0))
        || spawn.unset.iter().any(|n| !name_ok(n))
    {
        return Err(bad("not a variable's name"));
    }
    if !valid_path(&spawn.dir) {
        return Err(bad("not an absolute path"));
    }
    let dir = real(&options.root, &spawn.dir).ok_or_else(|| bad("not an absolute path"))?;
    if !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err((
            FailKind::NotFound,
            format!("no such directory: {}", shown(&spawn.dir)),
        ));
    }
    let env = environment(options.environment(), spawn);
    let path = env
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value.clone());
    let program = find_program(&options.root, spawn, path.as_deref()).ok_or_else(|| {
        (
            FailKind::NotFound,
            format!("not found: {}", shown(&spawn.program)),
        )
    })?;
    let mut command = std::process::Command::new(&program);
    command
        .args(spawn.args.iter().map(|a| OsStr::from_bytes(a)))
        .current_dir(&dir)
        .env_clear()
        .envs(env);
    let failed = |error: io::Error| {
        (
            FailKind::of(&error),
            format!("cannot run {}: {error}", shown(&spawn.program)),
        )
    };
    if let Some((cols, rows)) = spawn.pty {
        let pty = crate::Pty::spawn(command, crate::PtySize::cells(cols.max(1), rows.max(1)))
            .map_err(failed)?;
        let (output, input, control) = pty.into_parts().map_err(failed)?;
        return Ok(Running::Pty {
            output,
            input,
            control,
        });
    }
    use std::process::Stdio;
    command
        .stdin(if spawn.stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A session and a group of its own: signals and the hangup reach what it started.
    crate::detach_from_terminal(&mut command);
    let child = command.spawn().map_err(failed)?;
    Ok(Running::Pipes { child })
}

type Sink = Arc<Mutex<Box<dyn Write + Send>>>;

fn send(out: &Sink, message: &FromAgent) -> bool {
    write_frame(&mut *lock(out), &message.encode()).is_ok()
}

/// Copy what `from` gives to the channel as `Stdout` or `Stderr` bodies of at most
/// [`EXEC_CHUNK`], in the order read (R50), until it ends.
fn pump(mut from: impl Read, out: Sink, stderr: bool) {
    let mut buf = vec![0u8; EXEC_CHUNK];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let bytes = buf[..n].to_vec();
                let message = if stderr {
                    FromAgent::Stderr(bytes)
                } else {
                    FromAgent::Stdout(bytes)
                };
                // The channel went: the program's output is read on and dropped, so that
                // it is not held up writing until the hangup reaches it.
                let _ = send(&out, &message);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

fn spawn_thread(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(128 * 1024)
        .spawn(work)
        .is_ok()
}

/// Serve one exec channel: `input` and `output` are its two directions. Returns when the
/// input ends; the program then gets the hangup of R51 if it still runs.
pub fn serve(input: Box<dyn Read + Send>, output: Box<dyn Write + Send>, options: AgentOptions) {
    serve_in(input, output, options, &Channels::default());
}

/// [`serve`], counted among `channels` (the relay's) while it lives.
pub fn serve_in(
    input: Box<dyn Read + Send>,
    output: Box<dyn Write + Send>,
    options: AgentOptions,
    channels: &Channels,
) {
    let _serving = channels.serving();
    let out: Sink = Arc::new(Mutex::new(output));
    let mut input = input;
    let spawn = match read_frame(&mut input).map(|b| b.map(|b| ToAgent::decode(&b))) {
        Ok(Some(Ok(ToAgent::Spawn(spawn)))) => spawn,
        Ok(None) => return,
        _ => {
            send(
                &out,
                &FromAgent::Fail {
                    kind: FailKind::Other,
                    message: "an exec channel starts with a spawn".to_owned(),
                },
            );
            return;
        }
    };
    let running = match start(&spawn, &options) {
        Ok(running) => running,
        Err((kind, message)) => {
            send(&out, &FromAgent::Fail { kind, message });
            return;
        }
    };
    // It ended (a program on pipes: its leader, not yet reaped).
    let ended = Arc::new(AtomicBool::new(false));
    // A program on pipes: its leader, kept unreaped until its group is killed.
    let leader = Arc::new(Leader::default());
    let (pid, stdin, pty) = match running {
        Running::Pipes { mut child } => {
            let pid = child.id();
            let stdin = child.stdin.take();
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            send(&out, &FromAgent::Started { pid });
            let mut pumps = Vec::new();
            for (stream, is_err) in [
                (stdout.map(|s| Box::new(s) as Box<dyn Read + Send>), false),
                (stderr.map(|s| Box::new(s) as Box<dyn Read + Send>), true),
            ] {
                if let Some(stream) = stream {
                    let out = out.clone();
                    let handle = std::thread::Builder::new()
                        .name("edom-exec-out".into())
                        .stack_size(128 * 1024)
                        .spawn(move || pump(stream, out, is_err));
                    if let Ok(handle) = handle {
                        pumps.push(handle);
                    }
                }
            }
            let (out, done) = (out.clone(), ended.clone());
            let held = leader.clone();
            let waited = spawn_thread("edom-exec-wait", move || {
                for pump in pumps {
                    let _ = pump.join();
                }
                // How it ended, without reaping it: its id is its group's, and it stays
                // no one else's until the group has been killed at the channel's end
                // (processes R86, R85).
                let status = match ended_unreaped(pid) {
                    Some(status) => status,
                    None => {
                        let status = reaped_status(child.wait());
                        held.reaped.store(true, Ordering::Release);
                        done.store(true, Ordering::Release);
                        send(&out, &FromAgent::Exit(status));
                        return;
                    }
                };
                done.store(true, Ordering::Release);
                send(&out, &FromAgent::Exit(status));
                held.keep(child);
            });
            if !waited {
                // Nobody would reap it or say how it ended: it does not run.
                crate::kill_process_group(pid);
                return;
            }
            let stdin = stdin.map(|s| Box::new(s) as Box<dyn Write + Send>);
            (pid, stdin, None)
        }
        Running::Pty {
            output,
            input: pty_input,
            control,
        } => {
            let pid = control.id();
            send(&out, &FromAgent::Started { pid });
            let control = Arc::new(control);
            let (sink, done, waiter) = (out.clone(), ended.clone(), control.clone());
            let waited = spawn_thread("edom-exec-pty", move || {
                pump(output, sink.clone(), false);
                let status = match waiter.wait() {
                    Some(code) => ExitStatus::Code(code),
                    None => ExitStatus::NoCode,
                };
                done.store(true, Ordering::Release);
                send(&sink, &FromAgent::Exit(status));
            });
            if !waited {
                control.kill();
                return;
            }
            (
                pid,
                Some(Box::new(pty_input) as Box<dyn Write + Send>),
                Some(control),
            )
        }
    };
    // Standard input is written by a thread of its own, from a queue this thread never
    // waits on: the channel's frames are read on whatever the program does, so that its
    // signals and its close always reach it (R180).
    let mut feed = None;
    if let Some(mut stdin) = stdin {
        let queue = Arc::new(Feed::default());
        let from = queue.clone();
        let fed = spawn_thread("edom-exec-in", move || {
            while let Some(bytes) = from.next() {
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    // The program closed it: the rest is dropped.
                    from.close(true);
                    break;
                }
            }
        });
        if fed {
            feed = Some(queue);
        }
    }
    let target = Arc::new(Target {
        pid,
        pty,
        ended,
        leader,
    });
    let _running = channels.running(target.clone());
    while let Ok(Some(body)) = read_frame(&mut input) {
        // A frame that is not a message of this channel ends it (R34).
        let Ok(message) = ToAgent::decode(&body) else {
            break;
        };
        match message {
            ToAgent::Stdin(bytes) => {
                if let Some(queue) = &feed {
                    if !queue.push(bytes) {
                        // Past the bound, or the program closed it: the editor is told,
                        // once, and its sends fail from then on (R191).
                        feed = None;
                        send(&out, &FromAgent::StdinStopped);
                    }
                }
            }
            ToAgent::CloseStdin => {
                // What came before it is written first.
                if let Some(queue) = feed.take() {
                    queue.close(false);
                }
            }
            ToAgent::Signal(which) => target.signal(which),
            ToAgent::Resize { cols, rows } => {
                if let Some(control) = &target.pty {
                    let _ = control.resize(crate::PtySize::cells(cols.max(1), rows.max(1)));
                }
            }
            ToAgent::Spawn(_) => break,
        }
    }
    // The channel ended: input the program has not taken is dropped (R180).
    if let Some(queue) = feed.take() {
        queue.close(true);
    }
    // The channel ended: the program goes too, as with TRAMP, and what it started (R51).
    // This thread waits for it, so that the relay, which waits for its channels, does not
    // exit before it (R179).
    target.hang_up();
}

/// A program's standard input waiting for it: the channel's reader puts and never waits;
/// the writer thread takes. At most [`STDIN_PENDING_MAX`] bytes wait: a program that has
/// not taken that much is not reading, and its input stops (closed once what waits is
/// written) rather than the channel's frames (R180, R191).
#[derive(Default)]
struct Feed {
    state: Mutex<FeedState>,
    cond: Condvar,
}

#[derive(Default)]
struct FeedState {
    queue: std::collections::VecDeque<Vec<u8>>,
    bytes: usize,
    /// No more comes: the writer ends once the queue is empty.
    closed: bool,
}

impl Feed {
    /// Put `bytes` for the program; `false` when its input is closed, or is now: past the
    /// bound, `bytes` is refused and what was accepted before is still written (R191).
    fn push(&self, bytes: Vec<u8>) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        if state.bytes + bytes.len() > STDIN_PENDING_MAX {
            state.closed = true;
            self.cond.notify_all();
            return false;
        }
        state.bytes += bytes.len();
        state.queue.push_back(bytes);
        self.cond.notify_all();
        true
    }

    /// No more input; `drop` also drops what waits.
    fn close(&self, drop: bool) {
        let mut state = lock(&self.state);
        state.closed = true;
        if drop {
            state.queue.clear();
            state.bytes = 0;
        }
        self.cond.notify_all();
    }

    /// The next bytes for the program, waiting for them; `None` once closed and empty.
    fn next(&self) -> Option<Vec<u8>> {
        let mut state = lock(&self.state);
        loop {
            if let Some(bytes) = state.queue.pop_front() {
                state.bytes -= bytes.len();
                return Some(bytes);
            }
            if state.closed {
                return None;
            }
            state = self
                .cond
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// How the child `pid` ended, waiting for it without reaping it (`waitid` with `WNOWAIT`):
/// `None` when that cannot be asked, and the caller reaps it to know.
fn ended_unreaped(pid: u32) -> Option<ExitStatus> {
    use rustix::process::{waitid, WaitId, WaitIdOptions};
    let id = rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)?;
    loop {
        match waitid(
            WaitId::Pid(id),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) => {
                return Some(match (status.exit_status(), status.terminating_signal()) {
                    (Some(code), _) => ExitStatus::Code(code),
                    (None, Some(signal)) => {
                        ExitStatus::Signal(u8::try_from(signal).unwrap_or(u8::MAX))
                    }
                    (None, None) => ExitStatus::NoCode,
                })
            }
            Ok(None) => continue,
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return None,
        }
    }
}

fn reaped_status(status: io::Result<std::process::ExitStatus>) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => ExitStatus::Code(code),
            (None, Some(signal)) => ExitStatus::Signal(u8::try_from(signal).unwrap_or(u8::MAX)),
            (None, None) => ExitStatus::NoCode,
        },
        Err(_) => ExitStatus::NoCode,
    }
}

/// The leader of a program on pipes once it has ended: kept unreaped, so that its id, its
/// group's, is no one else's until the group has been killed (processes R85, R86).
#[derive(Default)]
struct Leader {
    held: Mutex<LeaderState>,
    reaped: AtomicBool,
}

#[derive(Default)]
struct LeaderState {
    child: Option<std::process::Child>,
    /// The group was killed before it ended: reap it as soon as it has.
    reap_now: bool,
}

impl Leader {
    /// It ended: hold it, unless its group was killed already.
    fn keep(&self, mut child: std::process::Child) {
        let mut held = lock(&self.held);
        if held.reap_now {
            let _ = child.wait();
            self.reaped.store(true, Ordering::Release);
        } else {
            held.child = Some(child);
        }
    }

    /// Its group was killed: reap it now, or as soon as it has ended.
    fn reap(&self) {
        let mut held = lock(&self.held);
        match held.child.take() {
            Some(mut child) => {
                let _ = child.wait();
                self.reaped.store(true, Ordering::Release);
            }
            None => held.reap_now = true,
        }
    }
}

/// A program of an exec channel, to signal while it runs.
struct Target {
    pid: u32,
    pty: Option<Arc<crate::PtyControl>>,
    /// It ended: on a pty, reaped (its id may be another's, so no signal goes to it); on
    /// pipes, its leader ended and is held unreaped by [`Leader`].
    ended: Arc<AtomicBool>,
    leader: Arc<Leader>,
}

impl Target {
    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Whether its group may no longer be signalled: its id may be another's.
    fn gone(&self) -> bool {
        match &self.pty {
            Some(_) => self.ended(),
            None => self.leader.reaped.load(Ordering::Acquire),
        }
    }

    fn signal(&self, which: ExecSignal) {
        if self.gone() {
            return;
        }
        match &self.pty {
            Some(control) => {
                let _ = control.signal(which.signal());
            }
            None => crate::signal_process_group(self.pid, which.signal()),
        }
    }

    fn kill(&self) {
        if self.gone() {
            return;
        }
        match &self.pty {
            Some(control) => control.kill(),
            None => crate::kill_process_group(self.pid),
        }
    }

    /// Wait at most `within` for it to end; whether it did.
    fn wait_ended(&self, within: Duration) -> bool {
        let step = Duration::from_millis(20);
        let mut waited = Duration::ZERO;
        while !self.ended() {
            if waited >= within {
                return false;
            }
            std::thread::sleep(step);
            waited += step;
        }
        true
    }

    /// R51: `SIGHUP` to its group and, [`HANGUP_GRACE`] later if it still runs, `SIGKILL`;
    /// then a little more for it to be reaped. A program on pipes has its group killed at
    /// the grace's end whether or not its leader ended (`nohup`'s members do not end with
    /// it, processes R86), and its leader reaped only then.
    fn hang_up(&self) {
        if self.gone() {
            return;
        }
        if self.pty.is_some() {
            if self.ended() {
                return;
            }
            self.signal(ExecSignal::Hangup);
            if !self.wait_ended(HANGUP_GRACE) {
                self.kill();
                self.wait_ended(Duration::from_secs(1));
            }
            return;
        }
        self.signal(ExecSignal::Hangup);
        std::thread::sleep(HANGUP_GRACE);
        self.kill();
        self.wait_ended(Duration::from_secs(1));
        self.leader.reap();
    }
}

/// The agent's channels of one relay, files and exec, and the programs they run: what the
/// relay ends and waits for before it exits (spec/platform/remote-files.md#R179). The
/// programs run in sessions of their own (R49), so no hangup from sshd reaches them.
#[derive(Clone, Default)]
pub struct Channels {
    inner: Arc<(Mutex<ChannelsState>, Condvar)>,
}

#[derive(Default)]
struct ChannelsState {
    serving: usize,
    next: u64,
    running: HashMap<u64, Arc<Target>>,
}

/// Counts a channel as served while it lives.
pub struct Serving(Channels);

impl Drop for Serving {
    fn drop(&mut self) {
        let (state, cond) = &*self.0.inner;
        lock(state).serving -= 1;
        cond.notify_all();
    }
}

/// Keeps a program among those running while it lives.
struct Registered(Channels, u64);

impl Drop for Registered {
    fn drop(&mut self) {
        lock(&self.0.inner.0).running.remove(&self.1);
    }
}

impl Channels {
    /// A channel is served from now until the guard goes.
    pub fn serving(&self) -> Serving {
        lock(&self.inner.0).serving += 1;
        Serving(self.clone())
    }

    fn running(&self, target: Arc<Target>) -> Registered {
        let mut state = lock(&self.inner.0);
        let id = state.next;
        state.next += 1;
        state.running.insert(id, target);
        Registered(self.clone(), id)
    }

    fn targets(&self) -> Vec<Arc<Target>> {
        lock(&self.inner.0).running.values().cloned().collect()
    }

    /// Wait at most `within` for every channel to have ended; whether they did.
    fn wait_served(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let (state, cond) = &*self.inner;
        let mut state = lock(state);
        while state.serving > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = cond
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// The transport ended: every program gets `SIGHUP` and, [`HANGUP_GRACE`] later,
    /// `SIGKILL` to its group, whether or not its channel's thread saw the end; then the
    /// channels are waited for (a files channel removing a write's temporary file, R40).
    pub fn end_all(&self) {
        for target in self.targets() {
            target.signal(ExecSignal::Hangup);
        }
        if !self.wait_served(HANGUP_GRACE + Duration::from_millis(500)) {
            for target in self.targets() {
                target.kill();
            }
            self.wait_served(Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip_to(message: &ToAgent) -> ToAgent {
        ToAgent::decode(&message.encode()).unwrap()
    }
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Instant;

    // spec: platform/remote-files#R48, platform/remote-files#R50
    #[test]
    fn every_exec_message_goes_both_ways() {
        let spawn = Spawn {
            program: b"git".to_vec(),
            args: vec![b"status".to_vec(), b"--porcelain=v2".to_vec()],
            dir: b"/home/me/repo".to_vec(),
            set: vec![(b"GIT_TERMINAL_PROMPT".to_vec(), b"0".to_vec())],
            unset: vec![b"GIT_DIR".to_vec()],
            pty: Some((80, 24)),
            stdin: true,
        };
        for message in [
            ToAgent::Spawn(spawn.clone()),
            ToAgent::Spawn(Spawn {
                pty: None,
                stdin: false,
                ..spawn
            }),
            ToAgent::Stdin(b"input".to_vec()),
            ToAgent::CloseStdin,
            ToAgent::Signal(ExecSignal::Interrupt),
            ToAgent::Resize {
                cols: 100,
                rows: 30,
            },
        ] {
            assert_eq!(round_trip_to(&message), message);
            let body = message.encode();
            if body.len() > 1 {
                assert!(ToAgent::decode(&body[..body.len() - 1]).is_err());
            }
            let mut longer = body.clone();
            longer.push(0);
            assert!(ToAgent::decode(&longer).is_err());
        }
        for answer in [
            FromAgent::Started { pid: 42 },
            FromAgent::Fail {
                kind: FailKind::NotFound,
                message: "not found: rg".into(),
            },
            FromAgent::Stdout(b"out".to_vec()),
            FromAgent::Stderr(b"err".to_vec()),
            FromAgent::Exit(ExitStatus::NoCode),
            FromAgent::Exit(ExitStatus::Code(-3)),
            FromAgent::Exit(ExitStatus::Signal(9)),
            FromAgent::StdinStopped,
        ] {
            let body = answer.encode();
            assert_eq!(FromAgent::decode(&body).unwrap(), answer);
            assert!(FromAgent::decode(&body[..body.len() - 1]).is_err());
        }
        // A count that cannot fit is refused before anything is allocated (R34).
        let mut huge = vec![T_SPAWN, 1, 0, 0, 0, b'x'];
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(ToAgent::decode(&huge).is_err());
        assert!(ToAgent::decode(&[99]).is_err());
    }

    // spec: platform/remote-files#R49
    #[test]
    fn an_unset_wins_over_a_set_and_a_later_set_over_an_earlier() {
        let base = vec![
            (OsString::from("HOME"), OsString::from("/home/me")),
            (OsString::from("GIT_DIR"), OsString::from("/x")),
        ];
        let spawn = Spawn {
            program: b"x".to_vec(),
            args: Vec::new(),
            dir: b"/".to_vec(),
            set: vec![
                (b"A".to_vec(), b"1".to_vec()),
                (b"A".to_vec(), b"2".to_vec()),
                (b"GIT_DIR".to_vec(), b"/y".to_vec()),
            ],
            unset: vec![b"GIT_DIR".to_vec()],
            pty: None,
            stdin: false,
        };
        let env = environment(base, &spawn);
        assert_eq!(
            env,
            vec![
                (OsString::from("HOME"), OsString::from("/home/me")),
                (OsString::from("A"), OsString::from("2")),
            ]
        );
    }

    /// A test's host: a temporary directory with programs in its `bin`, and the editor's
    /// end of one exec channel.
    struct Host {
        root: PathBuf,
    }

    impl Host {
        fn new(name: &str) -> Host {
            let root =
                std::env::temp_dir().join(format!("edom-exec-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/me")).unwrap();
            std::fs::create_dir_all(root.join("bin")).unwrap();
            Host {
                root: std::fs::canonicalize(&root).unwrap(),
            }
        }

        /// A shell script named `name` in the host's `/bin`.
        fn program(&self, name: &str, body: &str) {
            let path = self.root.join("bin").join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn options(&self) -> AgentOptions {
            AgentOptions {
                root: Some(self.root.clone()),
                home: Some(PathBuf::from("/home/me")),
                poll: Duration::from_millis(100),
                env: Some(vec![
                    // Looked up under the root (/bin is ROOT/bin); the scripts' own
                    // commands are this machine's.
                    ("PATH".to_owned(), "/bin:/usr/bin".to_owned()),
                    ("HOME".to_owned(), "/home/me".to_owned()),
                    ("AGENT_ONLY".to_owned(), "here".to_owned()),
                ]),
            }
        }

        /// Run `spawn` on a channel: the editor's end, and what the agent says on it.
        fn run(&self, spawn: Spawn) -> (UnixStream, Receiver<FromAgent>) {
            let (near, far) = UnixStream::pair().unwrap();
            let options = self.options();
            let input = far.try_clone().unwrap();
            std::thread::spawn(move || serve(Box::new(input), Box::new(far), options));
            let mut to = near.try_clone().unwrap();
            write_frame(&mut to, &ToAgent::Spawn(spawn).encode()).unwrap();
            let (send, answers) = channel();
            let mut from = near.try_clone().unwrap();
            std::thread::spawn(move || {
                while let Ok(Some(body)) = read_frame(&mut from) {
                    if send.send(FromAgent::decode(&body).unwrap()).is_err() {
                        break;
                    }
                }
            });
            (near, answers)
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn spawn(program: &str, args: &[&str]) -> Spawn {
        Spawn {
            program: program.as_bytes().to_vec(),
            args: args.iter().map(|a| a.as_bytes().to_vec()).collect(),
            dir: b"/home/me".to_vec(),
            set: vec![(b"SET_HERE".to_vec(), b"yes".to_vec())],
            unset: vec![b"AGENT_ONLY".to_vec()],
            pty: None,
            stdin: false,
        }
    }

    /// Everything said until `Exit`: what came on standard output, on standard error, and
    /// how it ended.
    fn collect(answers: &Receiver<FromAgent>) -> (String, String, ExitStatus) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            match answers
                .recv_timeout(Duration::from_secs(10))
                .expect("an answer")
            {
                FromAgent::Started { .. } => {}
                FromAgent::Stdout(bytes) => out.extend(bytes),
                FromAgent::Stderr(bytes) => err.extend(bytes),
                FromAgent::Exit(status) => {
                    return (
                        String::from_utf8_lossy(&out).into_owned(),
                        String::from_utf8_lossy(&err).into_owned(),
                        status,
                    )
                }
                FromAgent::Fail { message, .. } => panic!("failed: {message}"),
                FromAgent::StdinStopped => panic!("its input stopped"),
            }
        }
    }

    // spec: platform/remote-files#R48, platform/remote-files#R49, platform/remote-files#R50
    #[test]
    fn a_program_runs_in_its_directory_with_the_agents_environment_changed_as_asked() {
        let host = Host::new("run");
        host.program(
            "show",
            "pwd; echo \"$1 $SET_HERE [$AGENT_ONLY] $HOME\"; echo oops >&2; exit 3",
        );
        let (_near, answers) = host.run(spawn("show", &["first"]));
        let (out, err, status) = collect(&answers);
        let mut lines = out.lines();
        assert!(
            lines.next().unwrap().ends_with("/home/me"),
            "it ran in its directory: {out}"
        );
        assert_eq!(lines.next(), Some("first yes [] /home/me"));
        assert_eq!(err, "oops\n");
        assert_eq!(status, ExitStatus::Code(3));
    }

    // spec: platform/remote-files#R49, platform/remote-files#R45
    #[test]
    fn nothing_starts_without_its_directory_or_its_program() {
        let host = Host::new("missing");
        host.program("there", "echo ran > \"$PWD/ran\"");
        let mut far_away = spawn("there", &[]);
        far_away.dir = b"/home/me/nowhere".to_vec();
        let (_near, answers) = host.run(far_away);
        match answers.recv_timeout(Duration::from_secs(10)).unwrap() {
            FromAgent::Fail { kind, message } => {
                assert_eq!(kind, FailKind::NotFound);
                assert!(message.contains("no such directory"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let (_near, answers) = host.run(spawn("rg", &[]));
        match answers.recv_timeout(Duration::from_secs(10)).unwrap() {
            FromAgent::Fail { kind, message } => {
                assert_eq!(kind, FailKind::NotFound);
                assert_eq!(message, "not found: rg");
            }
            other => panic!("{other:?}"),
        }
        // A relative entry of PATH is not looked in: `bin` here would be the directory's.
        std::fs::create_dir_all(host.root.join("home/me/bin")).unwrap();
        host.program("../home/me/bin/planted", "echo planted");
        let mut relative = spawn("planted", &[]);
        relative.set.push((b"PATH".to_vec(), b"bin".to_vec()));
        let (_near, answers) = host.run(relative);
        assert!(matches!(
            answers.recv_timeout(Duration::from_secs(10)).unwrap(),
            FromAgent::Fail {
                kind: FailKind::NotFound,
                ..
            }
        ));
        assert!(!host.root.join("home/me/ran").exists());
    }

    // spec: platform/remote-files#R50
    #[test]
    fn standard_input_reaches_the_program_and_a_signal_its_group() {
        let host = Host::new("stdin");
        host.program("echoes", "cat");
        let mut piped = spawn("echoes", &[]);
        piped.stdin = true;
        let (mut near, answers) = host.run(piped);
        write_frame(&mut near, &ToAgent::Stdin(b"hello\n".to_vec()).encode()).unwrap();
        write_frame(&mut near, &ToAgent::CloseStdin.encode()).unwrap();
        let (out, _, status) = collect(&answers);
        assert_eq!(out, "hello\n");
        assert_eq!(status, ExitStatus::Code(0));

        host.program("waits", "sleep 30");
        let (mut near, answers) = host.run(spawn("waits", &[]));
        assert!(matches!(
            answers.recv_timeout(Duration::from_secs(10)).unwrap(),
            FromAgent::Started { .. }
        ));
        write_frame(&mut near, &ToAgent::Signal(ExecSignal::Terminate).encode()).unwrap();
        let (_, _, status) = collect(&answers);
        assert_eq!(status, ExitStatus::Signal(15));
    }

    /// A program that does not read its input: what waits for it never holds back a
    /// signal sent after it (R180, D57).
    // spec: platform/remote-files#R180, platform/processes#R86
    #[test]
    fn a_signal_is_never_queued_behind_input() {
        let host = Host::new("unread");
        host.program("ignores", "sleep 8");
        let mut piped = spawn("ignores", &[]);
        piped.stdin = true;
        let (near, answers) = host.run(piped);
        assert!(matches!(
            answers.recv_timeout(Duration::from_secs(10)).unwrap(),
            FromAgent::Started { .. }
        ));
        // More input than the pipe and any queue hold, then a signal; written on a
        // thread, as the editor's writer would wait.
        let mut to = near.try_clone().unwrap();
        std::thread::spawn(move || {
            for _ in 0..64 {
                let chunk = ToAgent::Stdin(vec![b'x'; EXEC_CHUNK]).encode();
                if write_frame(&mut to, &chunk).is_err() {
                    return;
                }
            }
            let _ = write_frame(&mut to, &ToAgent::Signal(ExecSignal::Terminate).encode());
        });
        let started = std::time::Instant::now();
        let status = loop {
            match answers.recv_timeout(Duration::from_secs(5)) {
                Ok(FromAgent::Exit(status)) => break Some(status),
                Ok(_) => {}
                Err(_) => break None,
            }
        };
        assert_eq!(
            status,
            Some(ExitStatus::Signal(15)),
            "the signal never came"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(near);
    }

    /// A program that reads too slowly: past the bound its input is closed after what the
    /// agent accepted, none of which is dropped, and the editor is told (R191, D69).
    // spec: platform/remote-files#R191
    #[test]
    fn input_past_the_bound_is_kept_and_its_stop_is_told() {
        let host = Host::new("slow");
        host.program("slow", "sleep 2; wc -c");
        let mut piped = spawn("slow", &[]);
        piped.stdin = true;
        let (near, answers) = host.run(piped);
        assert!(matches!(
            answers.recv_timeout(Duration::from_secs(10)).unwrap(),
            FromAgent::Started { .. }
        ));
        let chunks = STDIN_PENDING_MAX / EXEC_CHUNK + 32;
        let mut to = near.try_clone().unwrap();
        std::thread::spawn(move || {
            for _ in 0..chunks {
                let chunk = ToAgent::Stdin(vec![b'x'; EXEC_CHUNK]).encode();
                if write_frame(&mut to, &chunk).is_err() {
                    return;
                }
            }
            let _ = write_frame(&mut to, &ToAgent::CloseStdin.encode());
        });
        let (mut stopped, mut out) = (0, Vec::new());
        let status = loop {
            match answers
                .recv_timeout(Duration::from_secs(20))
                .expect("an answer")
            {
                FromAgent::StdinStopped => stopped += 1,
                FromAgent::Stdout(bytes) => out.extend(bytes),
                FromAgent::Exit(status) => break status,
                _ => {}
            }
        };
        assert_eq!(status, ExitStatus::Code(0));
        assert_eq!(stopped, 1, "told once");
        // What the agent accepted reached the program: at least the bound, not all sent.
        let read: usize = String::from_utf8_lossy(&out).trim().parse().unwrap();
        assert!(read >= STDIN_PENDING_MAX, "{read}");
        assert!(read < chunks * EXEC_CHUNK, "{read}");
        drop(near);
    }

    // spec: platform/remote-files#R51
    #[test]
    fn a_program_ends_when_its_channel_does() {
        let host = Host::new("hangup");
        // It leaves its pid, and a word when the hangup reaches it.
        host.program(
            "lingers",
            "echo $$ > \"$PWD/pid\"; trap 'echo hup > \"$PWD/hup\"; exit 1' HUP; \
             echo ready; sleep 30 & wait $!",
        );
        let (near, answers) = host.run(spawn("lingers", &[]));
        loop {
            match answers.recv_timeout(Duration::from_secs(10)).unwrap() {
                FromAgent::Stdout(bytes) if bytes.starts_with(b"ready") => break,
                FromAgent::Started { .. } | FromAgent::Stdout(_) => {}
                other => panic!("{other:?}"),
            }
        }
        // The link drops.
        near.shutdown(std::net::Shutdown::Both).unwrap();
        drop(near);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !host.root.join("home/me/hup").exists() {
            assert!(Instant::now() < deadline, "the program was not hung up");
            std::thread::sleep(Duration::from_millis(20));
        }
        // And nothing of its group is left: `sleep` got the hangup too.
        let pid = std::fs::read_to_string(host.root.join("home/me/pid")).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        let group = rustix::process::Pid::from_raw(pid).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let alive = rustix::process::test_kill_process_group(group).is_ok();
            if !alive {
                break;
            }
            assert!(Instant::now() < deadline, "its group outlived the channel");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A program whose leader has ended leaves a member that ignores the hangup and writes
    /// nowhere the channel sees (`nohup`): the channel's end still kills its group within
    /// the grace (processes R86, R85; D23).
    // spec: platform/processes#R86
    #[test]
    fn the_group_is_killed_when_its_leader_has_ended() {
        let host = Host::new("leftover");
        host.program(
            "detaches",
            "nohup sleep 30 > /dev/null 2>&1 & echo $! > member; exit 0",
        );
        let (near, answers) = host.run(spawn("detaches", &[]));
        loop {
            match answers.recv_timeout(Duration::from_secs(10)).unwrap() {
                FromAgent::Exit(status) => {
                    assert_eq!(status, ExitStatus::Code(0));
                    break;
                }
                FromAgent::Started { .. } | FromAgent::Stdout(_) | FromAgent::Stderr(_) => {}
                other => panic!("{other:?}"),
            }
        }
        let member: u32 = std::fs::read_to_string(host.root.join("home/me/member"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(crate::ptyd::process_exists(member));
        // The editor closes the channel once the program has ended.
        near.shutdown(std::net::Shutdown::Both).unwrap();
        drop(near);
        let deadline = Instant::now() + HANGUP_GRACE + Duration::from_secs(3);
        while crate::ptyd::process_exists(member) {
            if Instant::now() > deadline {
                crate::kill_process_group(member);
                panic!("a member of its group outlived the channel");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // spec: platform/remote-files#R50, platform/remote-files#R48
    #[test]
    fn a_program_on_a_pty_on_the_host() {
        let host = Host::new("pty");
        host.program("tty", "tty >/dev/null && echo on-a-tty; stty size");
        let mut on_pty = spawn("tty", &[]);
        on_pty.pty = Some((90, 33));
        let (_near, answers) = host.run(on_pty);
        let (out, _, status) = collect(&answers);
        assert!(out.contains("on-a-tty"), "{out:?}");
        assert!(out.contains("33 90"), "{out:?}");
        assert_eq!(status, ExitStatus::Code(0));
    }
}
