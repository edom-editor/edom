//! Programs on hosts (spec/platform/remote-files.md §4.11, decision 0170): the process
//! choke point's runner for a [`ProcessCommand`] whose directory is a remote name
//! (`/ssh:me@devbox:/home/me/repo`). It runs the program on that host through an exec
//! channel of the host's one connection, after the choke point's checks, which are the
//! same as for a program here ([`crate::process::ProcessAccess::check`]: the code hold,
//! the trust of the remote directory, the principal's grant, the host's policy).
//!
//! - The environment sent is the command's own variables, `GIT_TERMINAL_PROMPT=0` unless it
//!   names that, and the `PATH` of `tramp-remote-path`; never the editor's own environment
//!   and never a variable that names something here (`EDOM_*`, the edit server's editor)
//!   (R88, R93).
//! - A program that reads only its output is started before [`ProcessRunner::spawn`]
//!   returns (it runs off the editor's thread); one with pipes or a pty is handed out at
//!   once and its streams fill when the host has started it (R91).
//! - Its output reaches the caller through the same readers a local child's does, bounded
//!   by the exec client ([`edom_terminal::ptyd::exec_client`]): its standard error kept to
//!   [`STDERR_LIMIT`] when only its output is read (R90).
//! - When the link drops, the program ends on the host (R51) and here with no code and the
//!   note `the connection to HOST was lost` (R25); nothing runs here instead.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use edom_terminal::ptyd::exec::{ExecSignal, ExitStatus, Spawn};
use edom_terminal::ptyd::exec_client::{self, ExecControl, ExecError, Starter, Stderr};
use edom_terminal::ptyd::files::FailKind;
use edom_terminal::ptyd::files_client::FilesClient;

use super::hub::{self, Connection, Hub, Inner};
use super::name::{FileName, RemoteName};
use crate::process::{
    Child, Exit, PipedChild, ProcessCommand, ProcessError, ProcessErrorKind, ProcessHandle,
    ProcessRunner, ProcessSignal, PtyChild, PtyHandle, TerminalSize, STDERR_LIMIT,
};

/// The item of `tramp-remote-path` that stands for the agent's own `PATH` (R93).
pub const TRAMP_DEFAULT_REMOTE_PATH: &str = "tramp-default-remote-path";
/// The item that stands for what the host's login shell sets (R93).
pub const TRAMP_OWN_REMOTE_PATH: &str = "tramp-own-remote-path";
/// The most of the login shell's `PATH` read (R93).
const OWN_PATH_LIMIT: usize = 64 * 1024;
/// The most programs being started at once on one host: each takes a thread until its host
/// answers (R136's bound on threads); one host that never answers holds only its own
/// (R183).
const STARTING_MAX: usize = 64;
/// The most `Which` questions in flight on one host, apart from the starts (R183).
const WHICH_MAX: usize = 8;

/// The places taken, by kind and host.
static STARTING: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(kind: ProcessErrorKind, message: impl Into<String>) -> ProcessError {
    ProcessError::new(kind, message)
}

/// Whether `command` runs on a host: its directory's text is a remote name (R87).
pub(crate) fn is_remote(command: &ProcessCommand) -> bool {
    command.dir.as_deref().is_some_and(super::path_looks_remote)
}

/// The remote directory `command` runs in: canonical (R10), or refused with why.
pub(crate) fn remote_dir(command: &ProcessCommand) -> Result<RemoteName, ProcessError> {
    let text = command
        .dir
        .as_deref()
        .and_then(|dir| dir.to_str())
        .unwrap_or_default();
    match FileName::parse(text) {
        Ok(FileName::Remote(name)) if name.is_canonical() => Ok(name),
        Ok(FileName::Remote(name)) => Err(refused(
            ProcessErrorKind::Failed,
            format!(
                "{} is not known yet: {} runs there once the host has answered",
                crate::unicode::shown_name(&name.to_string(), 200),
                command.program
            ),
        )),
        _ => Err(refused(
            ProcessErrorKind::Denied,
            format!(
                "Not a remote file name: {}",
                crate::unicode::shown_name(text, 200)
            ),
        )),
    }
}

/// A variable the editor gives local children that names something on this machine: never
/// sent to a host (R88).
fn names_here(name: &str, command: &ProcessCommand) -> bool {
    if name.starts_with("EDOM_") || name == "ZDOTDIR" {
        return true;
    }
    // The edit server's editor (`edom-ctl edit` here) is set as EDITOR and VISUAL too.
    let ours = command
        .env
        .iter()
        .find(|(n, _)| n == "EDOM_EDITOR")
        .map(|(_, v)| v.as_str());
    matches!(name, "EDITOR" | "VISUAL")
        && ours.is_some_and(|ours| {
            command
                .env
                .iter()
                .any(|(n, v)| n == name && v.as_str() == ours)
        })
}

/// What the agent is asked to run for `command` in `dir` (R48, R88): the program as
/// named, its arguments, the command's own variables but those that name something here,
/// `GIT_TERMINAL_PROMPT=0` unless the command names it, and `path` as `PATH` unless the
/// command sets or unsets `PATH` itself.
pub(crate) fn spawn_of(
    command: &ProcessCommand,
    dir: &RemoteName,
    path: Option<&str>,
    pty: Option<TerminalSize>,
    stdin: bool,
) -> Spawn {
    let named = |name: &str| {
        command.env.iter().any(|(n, _)| n == name) || command.unset.iter().any(|u| u == name)
    };
    let mut set: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    if let Some(path) = path.filter(|_| !named("PATH")) {
        set.push((b"PATH".to_vec(), path.as_bytes().to_vec()));
    }
    if !named("GIT_TERMINAL_PROMPT") {
        set.push((b"GIT_TERMINAL_PROMPT".to_vec(), b"0".to_vec()));
    }
    set.extend(
        command
            .env
            .iter()
            .filter(|(name, _)| !names_here(name, command))
            .map(|(n, v)| (n.as_bytes().to_vec(), v.as_bytes().to_vec())),
    );
    let local = dir
        .absolute()
        .map(|p| p.as_os_str().as_encoded_bytes().to_vec())
        .unwrap_or_default();
    Spawn {
        program: command.program.as_bytes().to_vec(),
        args: command.args.iter().map(|a| a.as_bytes().to_vec()).collect(),
        dir: local,
        set,
        unset: command
            .unset
            .iter()
            .map(|u| u.as_bytes().to_vec())
            .collect(),
        pty: pty.map(|size| (size.cols, size.rows)),
        stdin,
    }
}

/// `PATH` of programs on a host from `tramp-remote-path`'s items (R93): a string an
/// absolute directory, [`TRAMP_DEFAULT_REMOTE_PATH`] the agent's `PATH` (`default`),
/// [`TRAMP_OWN_REMOTE_PATH`] the login shell's (`own`), joined in order with relative
/// entries and duplicates dropped. `None` when nothing is known: the program then gets the
/// agent's own `PATH` as it is.
pub(crate) fn assemble_path(
    items: &[String],
    default: Option<&str>,
    own: Option<&str>,
) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for item in items {
        let text = match item.as_str() {
            TRAMP_DEFAULT_REMOTE_PATH => default,
            TRAMP_OWN_REMOTE_PATH => own,
            dir => Some(dir),
        };
        for entry in text.unwrap_or_default().split(':') {
            if entry.starts_with('/') && !parts.contains(&entry) {
                parts.push(entry);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(":"))
}

/// The `PATH` of programs on `conn`'s host, found once per transport (R93), by one search
/// at a time, bounded by `timeout` (R182).
fn remote_path(
    conn: &Arc<Connection>,
    files: &FilesClient,
    items: &[String],
    timeout: Duration,
) -> Option<String> {
    if let Some(known) = conn.path_known(items) {
        return known;
    }
    // Another start searches: wait for its answer rather than run another shell.
    if !conn.path_search_begin(timeout + Duration::from_secs(1)) {
        return conn.path_known(items).flatten();
    }
    if let Some(known) = conn.path_known(items) {
        conn.path_search_end();
        return known;
    }
    let path = search_path(conn, files, items, timeout);
    conn.path_found(items, path.clone());
    conn.path_search_end();
    path
}

fn search_path(
    conn: &Arc<Connection>,
    files: &FilesClient,
    items: &[String],
    timeout: Duration,
) -> Option<String> {
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).ok();
    let default = items
        .iter()
        .any(|i| i == TRAMP_DEFAULT_REMOTE_PATH)
        .then(|| files.getenv("PATH").ok().flatten().and_then(text))
        .flatten();
    let own = items
        .iter()
        .any(|i| i == TRAMP_OWN_REMOTE_PATH)
        .then(|| login_shell_path(conn, files, timeout))
        .flatten();
    assemble_path(items, default.as_deref(), own.as_deref())
}

/// What the host's login shell sets `PATH` to: `$SHELL -lc 'printf %s "$PATH"'` through the
/// exec service, at most [`OWN_PATH_LIMIT`] read (R93), killed and `None` when it has not
/// ended within `timeout` (R182).
fn login_shell_path(
    conn: &Arc<Connection>,
    files: &FilesClient,
    timeout: Duration,
) -> Option<String> {
    use std::io::Read;
    let shell = files
        .getenv("SHELL")
        .ok()
        .flatten()
        .filter(|s| s.first() == Some(&b'/'))
        .unwrap_or_else(|| b"/bin/sh".to_vec());
    let home = files.welcome().home.clone();
    let (channel, _files, slot) = conn.exec_channel("$SHELL").ok()?;
    let (child, starter) = exec_client::pending(conn.host(), false, Stderr::Keep(4096));
    let spawn = Spawn {
        program: shell,
        args: vec![b"-lc".to_vec(), b"printf %s \"$PATH\"".to_vec()],
        dir: home,
        set: vec![(b"GIT_TERMINAL_PROMPT".to_vec(), b"0".to_vec())],
        unset: Vec::new(),
        pty: None,
        stdin: false,
    };
    let closer = channel.clone();
    let slot = Mutex::new(Some(slot));
    starter
        .start(
            Box::new(channel.clone()),
            Box::new(channel),
            Box::new(move || {
                closer.shutdown();
                lock(&slot).take();
            }),
            &spawn,
        )
        .ok()?;
    // Its deadline: killed then, its output ends, and it gives no `PATH`.
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (control, finished) = (child.control.clone(), done.clone());
    hub::spawn("path-deadline", move || {
        let deadline = std::time::Instant::now() + timeout;
        while !finished.load(Ordering::Acquire) {
            if std::time::Instant::now() >= deadline {
                control.kill();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let mut out = Vec::new();
    let mut stdout = child.stdout;
    let _ = (&mut stdout)
        .take(OWN_PATH_LIMIT as u64)
        .read_to_end(&mut out);
    let end = child.control.wait();
    done.store(true, Ordering::Release);
    (end.status == ExitStatus::Code(0) && !end.killed)
        .then(|| String::from_utf8(out).ok())
        .flatten()
}

/// Start `command` in `dir` on its host as `starter`'s program (R87, R89, R91): the
/// connection (made if there is none, R20), an exec channel of it (R52), the program's
/// `PATH`, then `Spawn`. Blocks: off the editor's thread. On `Err` the program has ended,
/// its standard error saying why.
fn launch(
    hub: &Hub,
    trust: &crate::trust::Trust,
    dir: &RemoteName,
    command: &ProcessCommand,
    starter: Starter,
    pty: Option<TerminalSize>,
    stdin: bool,
) -> Result<u32, ProcessError> {
    let identity = hub.identity(&dir.hops);
    let host = crate::unicode::shown_name(identity.host(), 200);
    let fail = |starter: Starter, kind: ProcessErrorKind, message: String| {
        starter.fail(ExecError {
            kind: None,
            message: message.clone(),
        });
        Err(ProcessError::new(kind, message))
    };
    let Some(conn) = hub.connection(&identity, &dir.hops) else {
        return fail(
            starter,
            ProcessErrorKind::Failed,
            "Too many hosts are connected (M-x tramp-cleanup-connection)".to_owned(),
        );
    };
    let (channel, files, slot) = match conn.exec_channel(&command.program) {
        Ok(opened) => opened,
        Err(why) => return fail(starter, ProcessErrorKind::Failed, why),
    };
    // The directory it runs code from, as the host resolves it, must be trusted too: a
    // link under a trusted root does not carry the trust (R186). It runs there. One
    // written from the home is resolved so too, and one the host cannot resolve is refused
    // (R192).
    let mut dir = dir.clone();
    if let Some(code) = &command.code_from {
        match resolved_code_dir(&files, code) {
            Ok((resolved, code_local, home)) => {
                if let Err(why) = resolved_trusted(trust, &resolved, code, &command.program, &host)
                {
                    return fail(starter, ProcessErrorKind::Denied, why);
                }
                if dir.absolute_with(&home) == code_local {
                    dir = resolved;
                }
            }
            Err(why) => return fail(starter, ProcessErrorKind::Denied, why),
        }
    }
    let dir = &dir;
    let config = hub.config();
    let path = remote_path(&conn, &files, &config.remote_path, config.timeout);
    let spawn = spawn_of(command, dir, path.as_deref(), pty, stdin);
    let program = crate::unicode::shown_name(&command.program, 200);
    let shown_dir = crate::unicode::shown_name(&dir.to_string(), 200);
    // What the agent said, as this host's program is said not to be there (R95).
    let explain = |error: &ExecError| -> ExecError {
        let message = match error.kind {
            Some(FailKind::NotFound) if error.message.starts_with("not found") => {
                format!("{program} is not installed on {host}")
            }
            Some(FailKind::NotFound) => format!("{shown_dir} is not a directory on {host}"),
            _ => crate::unicode::shown_name(&error.message, 200),
        };
        ExecError {
            kind: error.kind,
            message,
        }
    };
    let closer = channel.clone();
    let slot = Mutex::new(Some(slot));
    let started = starter.start_explained(
        Box::new(channel.clone()),
        Box::new(channel),
        Box::new(move || {
            closer.shutdown();
            lock(&slot).take();
        }),
        &spawn,
        explain,
    );
    started.map_err(|error| {
        let kind = match error.kind {
            Some(FailKind::NotFound)
                if error.message.ends_with(&format!("installed on {host}")) =>
            {
                ProcessErrorKind::NotFound
            }
            Some(FailKind::PermissionDenied) => ProcessErrorKind::Denied,
            _ => ProcessErrorKind::Failed,
        };
        ProcessError::new(kind, error.message)
    })
}

/// Whether the owner trusts `resolved`, what the host resolved `code` to: refused with
/// why otherwise (R186).
fn resolved_trusted(
    trust: &crate::trust::Trust,
    resolved: &RemoteName,
    code: &Path,
    program: &str,
    host: &str,
) -> Result<(), String> {
    if trust.allows(&PathBuf::from(resolved.to_string())) {
        return Ok(());
    }
    Err(format!(
        "{} is not trusted: {} would run code from it ({} is {} on {host}) (trust-directory)",
        crate::unicode::shown_name(&resolved.to_string(), 200),
        crate::unicode::shown_name(program, 200),
        crate::unicode::shown_name(&code.to_string_lossy(), 200),
        crate::unicode::shown_name(
            &resolved
                .absolute()
                .unwrap_or(Path::new(""))
                .to_string_lossy(),
            200
        ),
    ))
}

/// A terminal's code directory `code` (a remote name's text) as the host resolves it, when
/// the owner trusts that: what a `terminal-run` session on a host starts in (R192). Blocks
/// on the host: off the editor's thread.
pub(crate) fn trusted_code_dir(
    hub: &Hub,
    trust: &crate::trust::Trust,
    code: &Path,
    program: &str,
) -> Result<RemoteName, String> {
    let Some(Ok(FileName::Remote(name))) = code.to_str().map(FileName::parse) else {
        return Err(format!(
            "{} is not a directory on a host",
            crate::unicode::shown_name(&code.to_string_lossy(), 200)
        ));
    };
    let identity = hub.identity(&name.hops);
    let host = crate::unicode::shown_name(identity.host(), 200);
    let Some(conn) = hub.connection(&identity, &name.hops) else {
        return Err("Too many hosts are connected (M-x tramp-cleanup-connection)".to_owned());
    };
    let files = conn.files(false).map_err(|no| no.why)?;
    let (resolved, _, _) = resolved_code_dir(&files, code)?;
    resolved_trusted(trust, &resolved, code, program, &host)?;
    Ok(resolved)
}

/// `code`, a remote name's text, as the host resolves it (`Realpath`, R186), with its
/// absolute local name before that and the agent's home: one written from the home (`~`)
/// is made absolute under the agent's home first. One the host does not have, or cannot
/// resolve, is refused: its text is never trusted alone (R192).
fn resolved_code_dir(
    files: &FilesClient,
    code: &Path,
) -> Result<(RemoteName, PathBuf, PathBuf), String> {
    let shown = crate::unicode::shown_name(&code.to_string_lossy(), 200);
    let Some(Ok(FileName::Remote(name))) = code.to_str().map(FileName::parse) else {
        return Err(format!("{shown} is not a directory on a host"));
    };
    let host = crate::unicode::shown_name(name.host(), 200);
    let home = PathBuf::from(String::from_utf8_lossy(&files.welcome().home).into_owned());
    let local = name.absolute_with(&home);
    let refused = |why: &str| {
        format!(
            "{shown} cannot be resolved on {host} ({why}): code is not run from a directory \
             whose trust cannot be checked"
        )
    };
    match files.realpath(local.as_os_str().as_encoded_bytes()) {
        Ok((true, path)) => {
            use std::os::unix::ffi::OsStrExt;
            // The agent resolves a missing last name through its parent: the directory
            // itself must be there (R192).
            match files.stat(&path, true) {
                Ok(stat) if stat.kind == edom_terminal::ptyd::files::Kind::Dir => {}
                Ok(_) => return Err(refused("it is not a directory")),
                Err(_) => return Err(refused("it does not exist")),
            }
            let resolved = name.with_local(PathBuf::from(std::ffi::OsStr::from_bytes(&path)));
            Ok((resolved, local, home))
        }
        Ok((false, _)) => Err(refused("it does not exist")),
        Err(error) => Err(refused(&error.to_string())),
    }
}

/// A program on a host as the choke point's callers see a child.
struct RemoteHandle {
    control: Arc<ExecControl>,
}

impl ProcessHandle for RemoteHandle {
    fn kill(&self) {
        self.control.kill();
    }

    fn wait(&self) -> Exit {
        let end = self.control.wait();
        let code = match end.status {
            ExitStatus::Code(code) if !end.killed => Some(code),
            _ => None,
        };
        let mut stderr = String::from_utf8_lossy(&end.stderr).into_owned();
        if let Some(note) = end.note.filter(|note| !stderr.contains(note.as_str())) {
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str(&note);
        }
        Exit { code, stderr }
    }
}

impl PtyHandle for RemoteHandle {
    fn resize(&self, cols: u16, rows: u16) -> Result<(), ProcessError> {
        self.control
            .resize(cols.max(1), rows.max(1))
            .map_err(|e| ProcessError::new(ProcessErrorKind::Failed, e.to_string()))
    }

    fn signal(&self, signal: ProcessSignal) -> Result<(), ProcessError> {
        let signal = match signal {
            ProcessSignal::Interrupt => ExecSignal::Interrupt,
            ProcessSignal::Terminate => ExecSignal::Terminate,
            ProcessSignal::Hangup => ExecSignal::Hangup,
            ProcessSignal::Kill => ExecSignal::Kill,
        };
        self.control
            .signal(signal)
            .map_err(|e| ProcessError::new(ProcessErrorKind::Failed, e.to_string()))
    }
}

/// A place among the [`STARTING_MAX`] programs being started on a host (or the
/// [`WHICH_MAX`] questions), given back when dropped.
struct Starting(String);

impl Starting {
    /// A place to start a program on the host `dir` names.
    fn take(dir: &RemoteName) -> Result<Starting, ProcessError> {
        Starting::take_of(format!("start {}", dir.prefix()), STARTING_MAX).ok_or_else(|| {
            refused(
                ProcessErrorKind::Failed,
                format!(
                    "{STARTING_MAX} programs on {} are being started already",
                    crate::unicode::shown_name(dir.host(), 200)
                ),
            )
        })
    }

    /// A place for a `Which` on the host `dir` names: never one a start needs.
    fn take_which(dir: &RemoteName) -> Option<Starting> {
        Starting::take_of(format!("which {}", dir.prefix()), WHICH_MAX)
    }

    fn take_of(key: String, max: usize) -> Option<Starting> {
        let mut places = lock(&STARTING);
        let taken = places
            .get_or_insert_with(HashMap::new)
            .entry(key.clone())
            .or_insert(0);
        if *taken >= max {
            return None;
        }
        *taken += 1;
        Some(Starting(key))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let mut places = lock(&STARTING);
        if let Some(places) = places.as_mut() {
            if let Some(taken) = places.get_mut(&self.0) {
                *taken -= 1;
                if *taken == 0 {
                    places.remove(&self.0);
                }
            }
        }
    }
}

/// The choke point's runner for commands whose directory is on a host. It holds the hub
/// weakly: the hub's own configuration holds the choke point.
pub(crate) struct RemoteRunner {
    hub: Weak<Inner>,
    /// The owner's trusted directories, for the directory a program runs code from as
    /// the host resolves it (R186).
    trust: crate::trust::Trust,
}

impl RemoteRunner {
    pub(crate) fn new(hub: &Hub, trust: crate::trust::Trust) -> RemoteRunner {
        RemoteRunner {
            hub: Arc::downgrade(&hub.inner),
            trust,
        }
    }

    /// R185: a program runs on a host only when something in this run connected to it (a
    /// file visited, a directory listed, a root found, a terminal there: names the owner or
    /// R161 let name a host). Text that merely looks remote connects nowhere.
    fn named(hub: &Hub, dir: &RemoteName) -> Result<(), ProcessError> {
        let prefix = dir.prefix();
        let known = hub
            .identity_known(&dir.hops)
            .and_then(|identity| hub.existing(&identity))
            .is_some()
            || hub
                .all()
                .iter()
                .any(|conn| conn.identity.prefix() == prefix);
        match known {
            true => Ok(()),
            false => Err(refused(
                ProcessErrorKind::Denied,
                format!(
                    "{} is not connected: a program runs on a host once a file or directory \
                     there was opened",
                    crate::unicode::shown_name(dir.host(), 200)
                ),
            )),
        }
    }

    fn hub(&self) -> Result<Hub, ProcessError> {
        self.hub
            .upgrade()
            .map(|inner| Hub { inner })
            .ok_or_else(|| refused(ProcessErrorKind::Failed, "edom is quitting"))
    }

    /// A program handed out at once whose start runs on a thread (R91).
    fn start_late(
        &self,
        command: &ProcessCommand,
        pty: Option<TerminalSize>,
        stdin: bool,
        stderr: Stderr,
    ) -> Result<exec_client::ExecChild, ProcessError> {
        let dir = remote_dir(command)?;
        let hub = self.hub()?;
        RemoteRunner::named(&hub, &dir)?;
        let starting = Starting::take(&dir)?;
        let (child, starter) = exec_client::pending(dir.host(), stdin, stderr);
        let command = command.clone();
        let trust = self.trust.clone();
        // Without a thread the starter is dropped with the closure, and so fails: the
        // program ends at once, saying it was not started.
        hub::spawn("exec", move || {
            let _starting = starting;
            let _ = launch(&hub, &trust, &dir, &command, starter, pty, stdin);
        });
        Ok(child)
    }
}

impl ProcessRunner for RemoteRunner {
    fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError> {
        let dir = remote_dir(command)?;
        let hub = self.hub()?;
        RemoteRunner::named(&hub, &dir)?;
        let _starting = Starting::take(&dir)?;
        let (child, starter) = exec_client::pending(dir.host(), false, Stderr::Keep(STDERR_LIMIT));
        launch(&hub, &self.trust, &dir, command, starter, None, false)?;
        Ok(Child {
            output: Box::new(child.stdout),
            handle: Arc::new(RemoteHandle {
                control: child.control,
            }),
        })
    }

    fn spawn_piped(&self, command: &ProcessCommand) -> Result<PipedChild, ProcessError> {
        let child = self.start_late(command, None, true, Stderr::Pipe)?;
        Ok(PipedChild {
            stdin: Box::new(child.stdin),
            stdout: Box::new(child.stdout),
            stderr: Box::new(child.stderr),
            handle: Arc::new(RemoteHandle {
                control: child.control,
            }),
        })
    }

    fn spawn_pty(&self, command: &ProcessCommand) -> Result<PtyChild, ProcessError> {
        let size = command.pty.unwrap_or(TerminalSize { cols: 80, rows: 24 });
        let child = self.start_late(command, Some(size), true, Stderr::Keep(0))?;
        Ok(PtyChild {
            output: Box::new(child.stdout),
            input: Box::new(child.stdin),
            handle: Arc::new(RemoteHandle {
                control: child.control,
            }),
        })
    }

    /// `Which` on the host with its programs' `PATH`, cached for the transport (R89):
    /// what is known now; the first time `None`, and the host is asked in the background.
    fn installed(&self, command: &ProcessCommand) -> Option<bool> {
        let dir = remote_dir(command).ok()?;
        let program = command.program.clone();
        // A relative path is looked for in the directory, which `Which` does not do.
        if program.contains('/') && !program.starts_with('/') {
            return None;
        }
        let hub = self.hub().ok()?;
        let identity = hub.identity_known(&dir.hops)?;
        let conn = hub.existing(&identity)?;
        if let Some(known) = conn.which_known(&program) {
            return Some(known);
        }
        let config = hub.config();
        let starting = Starting::take_which(&dir)?;
        hub::spawn("which", move || {
            let _starting = starting;
            let Some(files) = conn.files_ready() else {
                return;
            };
            let path =
                remote_path(&conn, &files, &config.remote_path, config.timeout).unwrap_or_default();
            if let Ok(found) = files.which(&program, &path) {
                conn.which_found(&program, found.is_some());
            }
        });
        None
    }
}

/// The directory a program started for a buffer runs in, as the choke point takes it: a
/// local path, or a remote directory's canonical name as text (R87).
pub(crate) fn process_dir(dir: &FileName) -> PathBuf {
    match dir {
        FileName::Local(path) => path.clone(),
        FileName::Remote(name) => PathBuf::from(name.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: platform/remote-files#R93
    #[test]
    fn a_remote_path_is_made_of_its_items_in_order_without_relative_entries() {
        let items = vec![
            "/opt/bin".to_owned(),
            TRAMP_DEFAULT_REMOTE_PATH.to_owned(),
            TRAMP_OWN_REMOTE_PATH.to_owned(),
            "relative/bin".to_owned(),
        ];
        assert_eq!(
            assemble_path(
                &items,
                Some("/usr/bin:bin:/opt/bin:/bin"),
                Some("/home/me/.cargo/bin")
            ),
            Some("/opt/bin:/usr/bin:/bin:/home/me/.cargo/bin".to_owned())
        );
        // An agent that cannot say its PATH: its own is used, nothing is sent.
        assert_eq!(
            assemble_path(&[TRAMP_DEFAULT_REMOTE_PATH.to_owned()], None, None),
            None
        );
    }

    // spec: platform/remote-files#R88
    #[test]
    fn what_names_this_machine_is_never_sent_to_a_host() {
        let dir = match FileName::parse("/ssh:me@devbox:/home/me/repo").unwrap() {
            FileName::Remote(name) => name,
            FileName::Local(_) => unreachable!(),
        };
        let command = ProcessCommand::new("git")
            .args(["status"])
            .dir(process_dir(&FileName::Remote(dir.clone())))
            .env("GIT_EDITOR", "true")
            .env("EDOM_TERMINAL", "3")
            .env("EDOM_EDITOR", "/Applications/edom.app/edom-ctl")
            .env("EDITOR", "/Applications/edom.app/edom-ctl")
            .env("ZDOTDIR", "/Users/me/shim")
            .env_remove("GIT_DIR");
        assert!(is_remote(&command));
        assert_eq!(remote_dir(&command).unwrap(), dir);
        let spawn = spawn_of(&command, &dir, Some("/usr/bin:/bin"), None, false);
        let set: Vec<(String, String)> = spawn
            .set
            .iter()
            .map(|(n, v)| {
                (
                    String::from_utf8_lossy(n).into_owned(),
                    String::from_utf8_lossy(v).into_owned(),
                )
            })
            .collect();
        assert_eq!(
            set,
            vec![
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
                ("GIT_EDITOR".to_owned(), "true".to_owned()),
            ]
        );
        assert_eq!(spawn.dir, b"/home/me/repo");
        assert_eq!(spawn.unset, vec![b"GIT_DIR".to_vec()]);
        // A name not known yet (the home not resolved) runs nothing.
        let home = ProcessCommand::new("git").dir("/ssh:devbox:~/repo");
        assert!(remote_dir(&home).is_err());
    }

    /// A host that never answers holds only its own starting slots (R183, D60).
    // spec: platform/remote-files#R183
    #[test]
    fn starting_slots_are_per_host() {
        let name = |text: &str| match FileName::parse(text).unwrap() {
            FileName::Remote(name) => name,
            FileName::Local(_) => unreachable!(),
        };
        let (stuck, other) = (name("/ssh:me@stuck:/x"), name("/ssh:me@other:/x"));
        let held: Vec<Starting> = (0..STARTING_MAX)
            .map(|_| Starting::take(&stuck).unwrap())
            .collect();
        assert!(Starting::take(&stuck).is_err(), "the bound holds per host");
        assert!(Starting::take(&other).is_ok(), "another host cannot start");
        // Which's questions take none of the starts' places.
        let asked: Vec<Starting> = (0..WHICH_MAX)
            .map(|_| Starting::take_which(&other).unwrap())
            .collect();
        assert!(Starting::take_which(&other).is_none());
        assert!(Starting::take(&other).is_ok());
        drop((held, asked));
        assert!(Starting::take(&stuck).is_ok(), "the places come back");
    }
}
