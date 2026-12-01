//! Starting and supervising the runtime process (docs/reference/protocol.md section 1).

use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::route::Role;
use crate::{HostConfig, HostError};

/// `sun_path` holds 104 bytes on macOS and the BSDs (108 on Linux), including the final NUL.
const MAX_SOCKET_PATH: usize = 103;

/// How often startup checks for a connection and for the child having exited.
const STARTUP_POLL: Duration = Duration::from_millis(2);

/// Kills and reaps the child when dropped, so it can become neither a zombie nor an orphan
/// while this process lives.
pub(crate) struct ChildGuard {
    child: Child,
    reaped: bool,
}

impl ChildGuard {
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The exit status if the child has exited (this reaps it).
    fn try_exit(&mut self) -> Option<ExitStatus> {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.reaped = true;
                Some(status)
            }
            _ => None,
        }
    }

    pub(crate) fn kill(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A private directory holding the listening socket. Removed on drop.
struct SocketDir {
    dir: PathBuf,
    socket: PathBuf,
}

impl SocketDir {
    fn create() -> io::Result<SocketDir> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        // The system temp dir can be long on macOS; fall back to /tmp when the path would not
        // fit `sun_path`. Mode 0700 and exclusive creation keep the directory private either way.
        let bases = [std::env::temp_dir(), PathBuf::from("/tmp")];
        let mut last_error = io::Error::other("no temporary directory fits a socket path");
        for base in bases {
            for _ in 0..8 {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos());
                let name = format!(
                    "edom-{}-{}-{nanos:08x}",
                    std::process::id(),
                    COUNTER.fetch_add(1, Ordering::Relaxed)
                );
                let dir = base.join(name);
                let socket = dir.join("lisp.sock");
                if socket.as_os_str().len() > MAX_SOCKET_PATH {
                    break;
                }
                match DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => return Ok(SocketDir { dir, socket }),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_error = e,
                    Err(e) => {
                        last_error = e;
                        break;
                    }
                }
            }
        }
        Err(last_error)
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_dir(&self.dir);
    }
}

/// Racket's own variables (`PLTCOLLECTS`, `PLTADDONDIR`, `PLTUSERHOME`,
/// `PLTCOMPILEDROOTS`, ...) among `names`: none is passed to the runtime.
fn racket_variables(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    names
        .filter(|name| name.to_str().is_some_and(|name| name.starts_with("PLT")))
        .collect()
}

/// How the runtime is started, whatever the environment (SEC-0085): `-U` (no
/// user-specific collections or links, and no `PLTCOLLECTS`), Racket's variables removed,
/// and `-S <root>/lisp`, edom's collections, given absolutely after the installation's. A
/// collection directory of the user's or the environment's would otherwise shadow the
/// runtime's own modules. `inherited` names the variables of this process's environment.
fn runtime_environment(
    command: &mut Command,
    root: &std::path::Path,
    inherited: impl Iterator<Item = OsString>,
) {
    for name in racket_variables(inherited) {
        command.env_remove(name);
    }
    command.arg("-U").arg("-S").arg(root.join("lisp"));
}

/// The longest line of the child's output kept, in bytes; the rest of a longer one is
/// read and dropped, so that a line with no end never grows without bound.
const FORWARD_LINE_BYTES: usize = 16 * 1024;

/// Copy the child's output to our stderr, one line at a time, through the process's log
/// (spec/shell/app#R108): reading never stops while the child writes, whatever becomes of
/// our stderr, so the child never blocks on a full pipe, and nothing here can panic.
fn forward(stream: impl Read + Send + 'static, prefix: &'static str) {
    let spawned = thread::Builder::new()
        .name("edom-lisp-log".to_owned())
        .spawn(move || {
            forward_lines(stream, |line| {
                edom_protocol::log::line(format!("{prefix}{line}"))
            })
        });
    if let Err(error) = spawned {
        edom_protocol::say!("edom-lisp-host: cannot forward runtime output: {error}");
    }
}

/// Read `stream` to its end, handing each line (without its line end, at most
/// [`FORWARD_LINE_BYTES`] of it) to `say`.
fn forward_lines(stream: impl Read, mut say: impl FnMut(&str)) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut over = false;
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => break,
            Ok(chunk) => chunk,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let (part, ended) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (&chunk[..at], Some(at + 1)),
            None => (chunk, None),
        };
        let room = FORWARD_LINE_BYTES.saturating_sub(line.len());
        line.extend_from_slice(&part[..part.len().min(room)]);
        over |= part.len() > room;
        let used = ended.unwrap_or(chunk.len());
        reader.consume(used);
        if ended.is_some() {
            let text = String::from_utf8_lossy(&line);
            say(text.trim_end_matches('\r'));
            line.clear();
            over = false;
        }
    }
    if !line.is_empty() || over {
        say(String::from_utf8_lossy(&line).trim_end_matches('\r'));
    }
}

/// A runtime spawned and not yet connected: its process and the socket it is to connect
/// to. Dropping it kills the process and removes the socket.
pub(crate) struct Spawned {
    guard: ChildGuard,
    link: Link,
    timeout: Duration,
}

/// How the runtime reaches the core.
enum Link {
    /// It connects to a listening socket. The directory is kept until the connection is
    /// accepted: dropping it removes the socket file.
    Listening(UnixListener, SocketDir),
    /// A sandboxed runtime: the other end of this pair is its stdin (decision E10), so it
    /// needs no network at all.
    Inherited(UnixStream),
}

/// Spawn the runtime and return at once; [`Spawned::accept`] waits for it to connect. In
/// between the caller can do other work while the runtime starts (EN-0010).
///
/// A session's sandboxed runtime ([`Role::Sandbox`], SEC-0150) is told so: `--sandboxed`
/// (guarded code in any language, no default init file) and `--id-base` (its handlers,
/// advice and requests numbered from [`SANDBOX_ID_BASE`]). It is never started without the
/// sandbox (spec/security/broker.md#R49).
pub(crate) fn spawn(config: &HostConfig, role: Role) -> Result<Spawned, HostError> {
    if role.sandboxed() && config.sandbox.is_none() {
        return Err(HostError::Spawn(io::Error::other(match role {
            Role::Eval => "remote control's eval runs only in a sandboxed runtime of its own",
            _ => "the runtime of guarded packages runs only in the sandbox",
        })));
    }
    if let Some(program) = &config.program {
        return spawn_program(config, program, role);
    }
    let root = config
        .root
        .canonicalize()
        .unwrap_or_else(|_| config.root.clone());
    let (mut command, link, stdin) = match &config.sandbox {
        None => {
            let socket_dir = SocketDir::create().map_err(HostError::Spawn)?;
            let listener = UnixListener::bind(&socket_dir.socket).map_err(HostError::Spawn)?;
            listener.set_nonblocking(true).map_err(HostError::Spawn)?;
            let mut command = Command::new(&config.racket);
            runtime_environment(
                &mut command,
                &root,
                std::env::vars_os().map(|(name, _)| name),
            );
            command
                .arg(root.join("lisp/runtime/main.rkt"))
                .arg("--socket")
                .arg(&socket_dir.socket);
            command.env("EDOM_ROOT", &root);
            (
                command,
                Link::Listening(listener, socket_dir),
                Stdio::null(),
            )
        }
        Some(sandbox) => {
            let mut command = crate::sandbox::command(&config.racket, &root, sandbox)
                .map_err(HostError::Spawn)?;
            let (ours, theirs) = UnixStream::pair().map_err(HostError::Spawn)?;
            command
                .arg(root.join("lisp/runtime/main.rkt"))
                .arg("--socket-fd")
                .arg("0");
            if role.sandboxed() {
                command
                    .arg("--sandboxed")
                    .arg("--id-base")
                    .arg(role.id_base().to_string());
            }
            // Remote control's eval runtime loads its one module and nothing else (R71).
            if role == Role::Eval {
                command.arg("--remote-eval");
            }
            (
                command,
                Link::Inherited(ours),
                Stdio::from(std::os::fd::OwnedFd::from(theirs)),
            )
        }
    };
    // The eval runtime loads no file of anyone's; the owner's runtime no guarded package
    // (spec/security/principals.md#R70).
    if role != Role::Eval {
        for init in &config.init_files {
            command.arg("--init").arg(init);
        }
    }
    if role.holds_packages() {
        for package in &config.packages {
            command.arg("--package").arg(package);
        }
    }
    if let Some(dir) = config.owner_dir.as_ref().filter(|_| role == Role::Owner) {
        command.arg("--owner-dir").arg(dir);
        for (file, sha) in &config.owner_files {
            let mut value = std::ffi::OsString::from(format!("{sha}:"));
            value.push(file);
            command.arg("--owner-file").arg(value);
        }
        if let Some(cache) = &config.owner_cache {
            command.arg("--owner-cache").arg(cache);
        }
    }
    launch(command, stdin, link, config.startup_timeout, "[lisp] ")
}

/// Start `command`, its standard input `stdin`, its output forwarded to the log with
/// `prefix`.
fn launch(
    mut command: Command,
    stdin: Stdio,
    link: Link,
    timeout: Duration,
    prefix: &'static str,
) -> Result<Spawned, HostError> {
    command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A group of its own, as every program the core runs: a Control-C in the terminal edom
    // was started from goes to edom, whose quit then ends the runtime, and not to the
    // runtime first (spec/shell/app.md#R111).
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    // Only its standard streams: a descriptor this process inherited open (not one of
    // edom's, which are all close-on-exec) would reach the runtime past its sandbox
    // (spec/security/broker.md#R89).
    edom_core::close_inherited_on_exec().map_err(HostError::Spawn)?;
    let mut child = command.spawn().map_err(HostError::Spawn)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let guard = ChildGuard {
        child,
        reaped: false,
    };
    if let Some(stdout) = stdout {
        forward(stdout, prefix);
    }
    if let Some(stderr) = stderr {
        forward(stderr, prefix);
    }
    Ok(Spawned {
        guard,
        link,
        timeout,
    })
}

/// How long a program runtime has to say `hello` and `ready` (decision 0193): it loads
/// nothing before `ready`, so a program that has not by then is taken not to.
pub(crate) const PROGRAM_STARTUP: Duration = Duration::from_secs(10);

/// Spawn a package's program runtime (decision 0193): only as the runtime of a package of
/// its own, only in the sandbox, under the program's profile, connected by its standard
/// input. Its arguments are the core's first (`--socket-fd 0 --id-base N`), then its
/// manifest's, each one argument: nothing is read by a shell. Nothing else of the core's
/// reaches it: no init file, no owner directory, no `--package`; every descriptor but its
/// three standard streams is closed at exec (std opens every descriptor close-on-exec, and
/// [`launch`] marks those this process inherited).
fn spawn_program(
    config: &HostConfig,
    program: &crate::sandbox::ProgramLaunch,
    role: Role,
) -> Result<Spawned, HostError> {
    let Role::Powered(_) = role else {
        return Err(HostError::Spawn(io::Error::other(
            "a package's program runs only in a runtime of its own",
        )));
    };
    let Some(sandbox) = &config.sandbox else {
        return Err(HostError::Spawn(io::Error::other(
            "a package's program runs only in the sandbox",
        )));
    };
    let mut command =
        crate::sandbox::program_command(program, sandbox).map_err(HostError::Spawn)?;
    let (ours, theirs) = UnixStream::pair().map_err(HostError::Spawn)?;
    command
        .arg("--socket-fd")
        .arg("0")
        .arg("--id-base")
        .arg(role.id_base().to_string())
        .args(&program.args);
    launch(
        command,
        Stdio::from(std::os::fd::OwnedFd::from(theirs)),
        Link::Inherited(ours),
        config.startup_timeout.min(PROGRAM_STARTUP),
        "[program] ",
    )
}

impl Spawned {
    /// Accept the runtime's one connection, by `deadline`. The socket file is gone by the
    /// time this returns, whatever the result.
    pub(crate) fn accept(self, deadline: Instant) -> Result<(ChildGuard, UnixStream), HostError> {
        let Spawned {
            mut guard,
            link,
            timeout,
        } = self;
        let (listener, socket_dir) = match link {
            // Connected from the start; a runtime that exits before the handshake shows
            // as the end of the stream.
            Link::Inherited(stream) => return Ok((guard, stream)),
            Link::Listening(listener, socket_dir) => (listener, socket_dir),
        };
        // Poll: std has no accept with a timeout, and the child may exit instead of
        // connecting.
        let accepted = loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Only a process of this user, and only the first: the socket file goes
                    // below, so no second one connects (spec/security/broker.md#R45).
                    if let Err(why) = edom_core::net::peer_is_own_user(&stream) {
                        break Err(HostError::Handshake(format!(
                            "refused the runtime's connection: {why}"
                        )));
                    }
                    // And only the runtime this host started: another process of the user
                    // that connects first would be the runtime, with the owner's rights
                    // (spec/security/broker.md#R52).
                    if let Err(why) = edom_core::net::peer_is_process(&stream, guard.pid()) {
                        break Err(HostError::Handshake(format!(
                            "refused the runtime's connection: {why}"
                        )));
                    }
                    // An accepted socket can inherit the listener's non-blocking mode.
                    break stream
                        .set_nonblocking(false)
                        .map(|()| stream)
                        .map_err(HostError::Spawn);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(HostError::Spawn(e)),
            }
            if let Some(status) = guard.try_exit() {
                break Err(HostError::Exited(status));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Err(HostError::Handshake(format!(
                    "the runtime did not connect within {timeout:?}"
                )));
            }
            thread::sleep(remaining.min(STARTUP_POLL));
        };
        drop(socket_dir);
        drop(listener);
        accepted.map(|stream| (guard, stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: shell/app#R108
    #[test]
    fn the_runtimes_output_is_read_to_its_end_in_lines_of_bounded_length() {
        let mut output = b"one\r\ntwo\n".to_vec();
        output.extend(std::iter::repeat_n(b'x', FORWARD_LINE_BYTES * 3));
        output.extend(b"\nlast");
        let mut said = Vec::new();
        forward_lines(output.as_slice(), |line| said.push(line.to_owned()));
        assert_eq!(
            said.len(),
            4,
            "{:?}",
            said.iter().map(String::len).collect::<Vec<_>>()
        );
        assert_eq!(said[0], "one");
        assert_eq!(said[1], "two");
        assert_eq!(said[2].len(), FORWARD_LINE_BYTES);
        assert_eq!(said[3], "last");
    }

    // spec: security/broker#R45
    #[test]
    fn a_connection_is_taken_from_a_process_of_this_user() {
        // Another user's cannot be made here; this user's passes the check `accept` makes.
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert_eq!(edom_core::net::peer_is_own_user(&a), Ok(()));
    }

    // spec: lisp/runtime#R2, security/broker#R22
    #[test]
    fn socket_dirs_are_fresh_private_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let a = SocketDir::create().unwrap();
        let b = SocketDir::create().unwrap();
        assert_ne!(a.dir, b.dir);
        assert!(a.socket.as_os_str().len() <= MAX_SOCKET_PATH);
        let mode = fs::metadata(&a.dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let listener = UnixListener::bind(&a.socket).unwrap();
        let dir = a.dir.clone();
        drop(listener);
        drop(a);
        assert!(!dir.exists());
    }

    /// SEC-0085: what the user's environment says about Racket's collections does not
    /// reach the runtime; only edom's and the installation's collections are searched.
    // spec: lisp/runtime#R1, security/broker#R21
    #[test]
    fn the_runtime_sees_only_edoms_and_the_installations_collections() {
        let root = std::env::temp_dir().join(format!("edom-m1-{}", std::process::id()));
        let shadow = root.join("shadow");
        fs::create_dir_all(shadow.join("runtime")).unwrap();
        let mut command = Command::new("racket");
        // As if this process had them: a collection directory and an add-on directory
        // that would shadow `runtime/`.
        command
            .env("PLTCOLLECTS", format!("{}:", shadow.display()))
            .env("PLTADDONDIR", &shadow)
            .env("PLTUSERHOME", &shadow);
        let inherited = ["PLTCOLLECTS", "PLTADDONDIR", "PLTUSERHOME", "HOME"].map(OsString::from);
        runtime_environment(&mut command, &root, inherited.into_iter());
        let output = command
            .arg("-e")
            .arg(
                "(write (list (map path->string (current-library-collection-paths)) \
                 (use-user-specific-search-paths) (path->string (find-system-path 'addon-dir))))",
            )
            .output();
        let Ok(output) = output else {
            edom_test_support::skip("racket", "no racket on PATH");
            return;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(!text.contains("shadow"), "{text}");
        assert!(
            text.contains(&format!("{}", root.join("lisp").display())),
            "{text}"
        );
        assert!(text.contains("#f"), "user-specific paths are off: {text}");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            racket_variables(
                ["PLTX", "PATH", "PLT_CS_DEBUG"]
                    .map(OsString::from)
                    .into_iter()
            ),
            vec![OsString::from("PLTX"), OsString::from("PLT_CS_DEBUG")]
        );
    }
}
