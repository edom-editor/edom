//! Remote files over an in-process host (spec/platform/remote-files.md): the editor's
//! transport is replaced by a pair of sockets whose far end runs the relay's mux 2 and the
//! agent's files service on threads of the test, on a temporary directory of the test's
//! own that stands for the host's file system (`/home/me` there is `ROOT/home/me`). `ssh -G`
//! is answered by the test. No ssh runs, no host is reached; the local side is a `MemFs`.
//!
//! Programs on the host (phase 2) are shell scripts of the test's in `ROOT/usr/bin`, which the
//! agent's exec service finds on its `PATH` (`/usr/bin:/bin`, taken under the root) and runs
//! on this machine in `ROOT/...`; the scripts' own commands (`cat`, `sleep`) are this
//! machine's. The editor's own programs are scripted (`MemProcesses`): what runs here is
//! seen, and nothing a remote directory names may be among it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::process::{Principal, ProcessCommand, ProcessErrorKind};
use edom_core::MemProcesses;
use edom_core::{
    BufferId, ConnectionState, Editor, FileName, HopIdentity, KeyChord, MemFs, Opened,
    RemoteBufferState, SavedSession, TransportFn, Value,
};
use edom_terminal::ptyd::agent::AgentOptions;
use edom_terminal::ptyd::mux::{
    serve_exec_in, serve_files, serve_services, SERVICE_EXEC, SERVICE_FILES,
};
use edom_terminal::ptyd::Pipe;

const WAIT: Duration = Duration::from_secs(10);
const DATA: &str = "/Users/me/Library/Application Support/edom";

/// The host: its files, whether it is down, the mux version its relay speaks, and the
/// streams of its connections (to drop them as a network does).
struct Host {
    root: PathBuf,
    down: Arc<AtomicBool>,
    mux: Arc<AtomicUsize>,
    connects: Arc<AtomicUsize>,
    /// Every ssh started, whether or not it reached the host.
    attempts: Arc<AtomicUsize>,
    streams: Arc<Mutex<Vec<UnixStream>>>,
    /// A relay of before `--mux=2`: it knows only `--mux`, and prints its usage and exits
    /// for anything else (R133).
    old_relay: Arc<AtomicBool>,
    /// The remote command of every ssh started.
    commands: Arc<Mutex<Vec<String>>>,
    /// An owner's ssh asks for a password through edom's askpass and then fails before
    /// anyone answers (R142).
    ask_then_fail: Arc<AtomicBool>,
    /// Cut the link when the agent's next `Written` would reach the editor (R67).
    cut_on_written: Arc<AtomicBool>,
    /// Put a broken files frame before the next frame the relay sends: the files channel
    /// ends, the transport lives (R135, R169).
    break_files: Arc<AtomicBool>,
    /// The agent's `SHELL` on the next connection, if any.
    shell: Arc<Mutex<Option<String>>>,
    /// The host has no `edom-ptyd`: the login works, and its shell says what this holds
    /// on standard error (R189).
    no_relay: Arc<AtomicBool>,
    no_relay_says: Arc<Mutex<String>>,
}

impl Host {
    fn start(name: &str) -> Host {
        let root = std::env::temp_dir().join(format!("edom-rf-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home/me/repo/src")).unwrap();
        std::fs::create_dir_all(root.join("home/me/repo/.git")).unwrap();
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        // `/bin/sh` on the host is this machine's (`:!` runs it by path).
        std::os::unix::fs::symlink("/bin/sh", root.join("bin/sh")).unwrap();
        Host {
            root: std::fs::canonicalize(&root).unwrap(),
            down: Arc::default(),
            mux: Arc::new(AtomicUsize::new(2)),
            connects: Arc::default(),
            attempts: Arc::default(),
            old_relay: Arc::default(),
            commands: Arc::default(),
            ask_then_fail: Arc::default(),
            streams: Arc::default(),
            cut_on_written: Arc::default(),
            break_files: Arc::default(),
            shell: Arc::default(),
            no_relay: Arc::default(),
            no_relay_says: Arc::new(Mutex::new("sh: edom-ptyd: command not found".into())),
        }
    }

    fn path(&self, host_path: &str) -> PathBuf {
        self.root.join(host_path.trim_start_matches('/'))
    }

    fn write(&self, host_path: &str, text: &str) {
        std::fs::write(self.path(host_path), text).unwrap();
    }

    fn read(&self, host_path: &str) -> String {
        std::fs::read_to_string(self.path(host_path)).unwrap_or_default()
    }

    /// A program on the host: a shell script at `/usr/bin/NAME` there. `ROOT` in `body`
    /// is the host's root on this machine (for the files a script leaves for the test).
    fn program(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.path(&format!("/usr/bin/{name}"));
        let body = body.replace("ROOT", &self.root.display().to_string());
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Wait until the file at host path `path` exists.
    fn wait_for(&self, path: &str) -> bool {
        let started = Instant::now();
        while !self.path(path).exists() {
            if started.elapsed() > WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// The network drops: every connection's stream ends.
    fn drop_links(&self) {
        for stream in self.streams.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn transport(&self) -> TransportFn {
        let (root, down, mux, connects, streams, cut) = (
            self.root.clone(),
            self.down.clone(),
            self.mux.clone(),
            self.connects.clone(),
            self.streams.clone(),
            self.cut_on_written.clone(),
        );
        let attempts = self.attempts.clone();
        let (old_relay, commands) = (self.old_relay.clone(), self.commands.clone());
        let ask_then_fail = self.ask_then_fail.clone();
        let broken = self.break_files.clone();
        let shell = self.shell.clone();
        let no_relay = self.no_relay.clone();
        let no_relay_says = self.no_relay_says.clone();
        Arc::new(move |spec| {
            assert!(
                spec.args.iter().any(|a| a == "--"),
                "ssh's arguments end its options"
            );
            attempts.fetch_add(1, Ordering::AcqRel);
            let env = |name: &str| {
                spec.env
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.clone())
            };
            if let (true, Some(socket), Some(token)) = (
                ask_then_fail.load(Ordering::Acquire),
                env("EDOM_ASKPASS_SOCKET"),
                env("EDOM_ASKPASS_TOKEN"),
            ) {
                // The helper asks, as edom-askpass would; ssh then gives up.
                std::thread::spawn(move || {
                    let Ok(mut helper) = UnixStream::connect(&socket) else {
                        return;
                    };
                    let _ =
                        helper.write_all(format!("{token}\n\nme@devbox's password: ").as_bytes());
                    let _ = helper.shutdown(std::net::Shutdown::Write);
                    let mut reply = Vec::new();
                    let _ = helper.read_to_end(&mut reply);
                });
                std::thread::sleep(Duration::from_millis(400));
                return Err(std::io::Error::other(
                    "ssh: Permission denied (publickey,password)",
                ));
            }
            let command = spec.args.last().cloned().unwrap_or_default();
            commands.lock().unwrap().push(command.clone());
            let version = if command.ends_with("--mux=2") { 2 } else { 1 };
            let no_edom = no_relay.load(Ordering::Acquire);
            if no_edom || old_relay.load(Ordering::Acquire) && !command.ends_with("--mux") {
                // Its usage on standard error, and nothing on standard output; or the
                // login shell's word that there is no such program.
                let said = if no_edom {
                    no_relay_says.lock().unwrap().clone()
                } else {
                    "usage: edom-ptyd [--dir DIR] [--idle-exit SECONDS | --stdio | --mux] | --version"
                        .to_owned()
                };
                let (near, far) = UnixStream::pair().unwrap();
                drop(far);
                let killer = near.try_clone().unwrap();
                return Ok(Opened {
                    pipe: Pipe {
                        reader: Box::new(near.try_clone().unwrap()),
                        writer: Box::new(near),
                        close: None,
                        describe: Some(Box::new(move || said.clone())),
                    },
                    kill: Arc::new(move || {
                        let _ = killer.shutdown(std::net::Shutdown::Both);
                    }),
                });
            }
            if down.load(Ordering::Acquire) {
                return Err(std::io::Error::other(
                    "ssh: connect to host devbox port 22: Connection refused",
                ));
            }
            connects.fetch_add(1, Ordering::AcqRel);
            let (near, far) = UnixStream::pair().unwrap();
            let (relay_side, proxy_side) = UnixStream::pair().unwrap();
            // The relay writes the highest version the editor said it reads (R133); an old
            // relay always its own.
            let version = if old_relay.load(Ordering::Acquire) {
                mux.load(Ordering::Acquire) as u16
            } else {
                (mux.load(Ordering::Acquire) as u16).min(version)
            };
            let mut env = vec![
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("HOME".to_owned(), "/home/me".to_owned()),
            ];
            if let Some(shell) = shell.lock().unwrap().clone() {
                env.push(("SHELL".to_owned(), shell));
            }
            let options = AgentOptions {
                root: Some(root.clone()),
                home: Some(PathBuf::from("/home/me")),
                poll: Duration::from_millis(100),
                env: Some(env),
            };
            // The relay: its output goes through the proxy, which may cut it.
            let relay_in = far.try_clone().unwrap();
            let relay_out = relay_side.try_clone().unwrap();
            std::thread::spawn(move || {
                // As the relay does: its programs are ended when it ends (R179, D56).
                let channels = edom_terminal::ptyd::exec::Channels::default();
                let serving = channels.clone();
                let _ = serve_services(
                    Box::new(relay_in),
                    Box::new(relay_out),
                    version,
                    move |channel, service| {
                        if service == SERVICE_FILES {
                            serve_files(channel, options.clone());
                        } else if service == SERVICE_EXEC {
                            serve_exec_in(channel, options.clone(), &serving);
                        } else {
                            channel.refuse("no daemon on this test's host");
                        }
                    },
                );
                channels.end_all();
            });
            let to_editor = far.try_clone().unwrap();
            let cut = cut.clone();
            let broken = broken.clone();
            let ends = (far.try_clone().unwrap(), relay_side);
            std::thread::spawn(move || proxy(proxy_side, to_editor, &cut, &broken, ends));
            streams.lock().unwrap().push(far);
            let killer = near.try_clone().unwrap();
            // As ssh does once its input ends: the relay's input ends with it.
            let closer = near.try_clone().unwrap();
            Ok(Opened {
                pipe: Pipe {
                    reader: Box::new(near.try_clone().unwrap()),
                    writer: Box::new(near),
                    close: Some(Box::new(move || {
                        let _ = closer.shutdown(std::net::Shutdown::Both);
                    })),
                    describe: None,
                },
                kill: Arc::new(move || {
                    let _ = killer.shutdown(std::net::Shutdown::Both);
                }),
            })
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.drop_links();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Copy the relay's output to the editor, mux frame by mux frame; with `cut` set, end the
/// link instead of passing on a files frame tagged `Written` (75), so that the host has
/// written and the editor never hears it.
fn proxy(
    mut from: UnixStream,
    mut to: UnixStream,
    cut: &AtomicBool,
    broken: &AtomicBool,
    ends: (UnixStream, UnixStream),
) {
    let mut preamble = [0u8; 16];
    if from.read_exact(&mut preamble).is_err() || to.write_all(&preamble).is_err() {
        return;
    }
    let mut pending: HashMap<u32, Vec<u8>> = HashMap::new();
    loop {
        let mut len = [0u8; 4];
        if from.read_exact(&mut len).is_err() {
            break;
        }
        let n = u32::from_be_bytes(len) as usize;
        let mut body = vec![0u8; n];
        if from.read_exact(&mut body).is_err() {
            break;
        }
        if body[0] == 2 && cut.load(Ordering::Acquire) {
            let channel = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            let buf = pending.entry(channel).or_default();
            buf.extend_from_slice(&body[5..]);
            let mut written = false;
            while buf.len() >= 5 {
                let flen = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                if buf.len() < 4 + flen {
                    break;
                }
                written |= buf[4] == 75;
                buf.drain(..4 + flen);
            }
            if written {
                cut.store(false, Ordering::Release);
                let _ = ends.0.shutdown(std::net::Shutdown::Both);
                let _ = ends.1.shutdown(std::net::Shutdown::Both);
                let _ = to.shutdown(std::net::Shutdown::Both);
                return;
            }
        }
        // A files frame of one byte whose tag no answer has, on the same channel.
        if body[0] == 2 && broken.swap(false, Ordering::AcqRel) {
            let mut bad = body[..5].to_vec();
            bad.extend_from_slice(&[0, 0, 0, 1, 0xee]);
            let bad_len = (bad.len() as u32).to_be_bytes();
            if to.write_all(&bad_len).is_err() || to.write_all(&bad).is_err() {
                break;
            }
        }
        if to.write_all(&len).is_err() || to.write_all(&body).is_err() {
            break;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

fn editor(host: &Host) -> (Editor, Receiver<()>, Arc<MemFs>) {
    editor_of(host, Editor::new())
}

/// The editor as the app has it (the packages and the example keys: `SPC g g`, evil), its
/// own programs scripted so that what runs here is seen.
fn app_editor(host: &Host) -> (Editor, Receiver<()>, Arc<MemProcesses>) {
    let (mut ed, woken, _) = editor_of(host, edom_example_config::editor());
    let here = Arc::new(MemProcesses::new());
    ed.set_process_runner(here.clone());
    (ed, woken, here)
}

/// Nothing a host's directory names, and none of the programs the host runs, ran here
/// (R87, R122, R163).
fn nothing_ran_here(here: &MemProcesses) {
    for command in here.spawned() {
        let remote = command
            .dir
            .as_deref()
            .and_then(|d| d.to_str())
            .is_some_and(FileName::looks_remote);
        assert!(!remote, "ran here for a host: {command:?}");
        assert!(
            !["git", "jj", "rg", "/bin/sh"].contains(&command.program.as_str()),
            "ran here: {command:?}"
        );
    }
}

/// The remote repository of the tests, as programs are given it.
const REPO: &str = "/ssh:me@devbox:/home/me/repo";

fn editor_of(host: &Host, ed: Editor) -> (Editor, Receiver<()>, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/Users/me");
    fs.add_dir(DATA);
    let mut ed = ed;
    // What the vc package's manifest grants when it is on (git and jj as `Core("vc")`).
    ed.grants().allow_core("vc", "git");
    ed.grants().allow_core("vc", "jj");
    ed.set_file_system(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    ed.set_remote_resolver(Some(Arc::new(|hop| {
        Some(HopIdentity {
            user: hop.user.clone().unwrap_or_else(|| "me".to_owned()),
            host: hop.host.clone(),
            port: hop.port.unwrap_or(22),
        })
    })));
    ed.set_remote_transport(Some(host.transport()));
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    (ed, woken, fs)
}

fn until(ed: &mut Editor, woken: &Receiver<()>, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > WAIT {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn text(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).map(|b| b.text()).unwrap_or_default()
}

fn state(ed: &Editor, buffer: BufferId) -> Option<RemoteBufferState> {
    ed.remote_buffer_state(buffer)
}

fn loaded(ed: &Editor, buffer: BufferId) -> bool {
    state(ed, buffer) == Some(RemoteBufferState::Loaded)
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) {
    let seq: edom_core::KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn open(ed: &mut Editor, woken: &Receiver<()>, name: &str) -> BufferId {
    let buffer = ed.open_file(name).expect("opened");
    assert!(
        until(ed, woken, |ed| loaded(ed, buffer)),
        "{:?}: {:?}",
        state(ed, buffer),
        ed.message()
    );
    buffer
}

// spec: platform/remote-files#R53, platform/remote-files#R54, platform/remote-files#R55
// spec: platform/remote-files#R12, platform/remote-files#R58, platform/remote-files#R105
// spec: platform/remote-files#R9, platform/remote-files#R10
#[test]
fn a_remote_file_opens_at_once_and_fills_when_its_text_comes() {
    let host = Host::start("visit");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, _) = editor(&host);
    let started = Instant::now();
    let buffer = ed.open_file("/ssh:devbox:~/repo/src/main.rs").unwrap();
    // At once: the editor's thread waited on nothing (P1).
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(state(&ed, buffer), Some(RemoteBufferState::Reading));
    assert!(ed.buffer(buffer).unwrap().is_read_only());
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)),
        "{:?}",
        ed.message()
    );
    assert_eq!(text(&ed, buffer), "fn main() {}\n");
    assert!(!ed.buffer(buffer).unwrap().is_read_only());
    assert!(!ed.buffer_modified(buffer));
    assert_eq!(ed.buffer_name(buffer), Some("main.rs"));
    // A package not taught about hosts sees no file (R12).
    assert_eq!(ed.buffer_file(buffer), None);
    let Some(FileName::Remote(name)) = ed.buffer_file_name(buffer) else {
        panic!("not remote");
    };
    assert_eq!(name.to_string(), "/ssh:me@devbox:/home/me/repo/src/main.rs");
    assert_eq!(
        ed.default_directory_name(buffer).to_string(),
        "/ssh:me@devbox:/home/me/repo/src"
    );
    // The mode line says the host.
    let segments = ed.mode_line_segments(buffer);
    assert!(
        segments.iter().any(|s| s.text.text == "@devbox"),
        "{segments:?}"
    );
    // The same file by another of its names is the same buffer.
    assert_eq!(
        ed.open_file("/ssh:me@devbox:/home/me/repo/src/main.rs")
            .unwrap(),
        buffer
    );
    assert_eq!(host.connects.load(Ordering::Acquire), 1, "one connection");
    // A file that is not there is a new file (R54).
    let new = open(&mut ed, &woken, "/ssh:devbox:/home/me/repo/new.txt");
    assert_eq!(text(&ed, new), "");
    assert_eq!(
        host.connects.load(Ordering::Acquire),
        1,
        "the same connection"
    );
}

// spec: platform/remote-files#R61, platform/remote-files#R63, platform/remote-files#R64
// spec: platform/remote-files#R40, platform/remote-files#R86
#[test]
fn saving_writes_the_host_atomically_and_marks_the_buffer_saved() {
    let host = Host::start("save");
    host.write("/home/me/repo/notes.txt", "one\n");
    let (mut ed, woken, _) = editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/notes.txt");
    ed.set_evil(false);
    type_str(&mut ed, "zero ");
    assert!(ed.buffer_modified(buffer));
    ed.save_buffer(buffer).unwrap();
    // Handed over: the buffer is saving, and stays editable.
    assert_eq!(state(&ed, buffer), Some(RemoteBufferState::Saving));
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)),
        "{:?}",
        ed.message()
    );
    assert_eq!(host.read("/home/me/repo/notes.txt"), "zero one\n");
    assert!(!ed.buffer_modified(buffer));
    assert!(
        ed.message()
            .unwrap_or("")
            .starts_with("Wrote /ssh:devbox:~/repo/notes.txt"),
        "{:?}",
        ed.message()
    );
    // Recent files keep the canonical name.
    assert!(ed
        .recent_files()
        .iter()
        .any(|p| p == Path::new("/ssh:me@devbox:/home/me/repo/notes.txt")));
    // A new file is created by its first save.
    let new = open(&mut ed, &woken, "/ssh:devbox:~/repo/fresh.txt");
    type_str(&mut ed, "fresh");
    ed.save_buffer(new).unwrap();
    assert!(until(&mut ed, &woken, |ed| loaded(ed, new)
        && !ed.buffer_modified(new)));
    assert_eq!(host.read("/home/me/repo/fresh.txt"), "fresh");
}

// spec: platform/remote-files#R65, platform/remote-files#R62, platform/remote-files#R72
// spec: platform/remote-files#R126
#[test]
fn a_file_changed_on_the_host_is_asked_about_and_its_text_kept_here_first() {
    let host = Host::start("changed");
    host.write("/home/me/a.txt", "mine\n");
    let (mut ed, woken, fs) = editor(&host);
    ed.set_global_auto_revert_mode(false);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/a.txt");
    ed.set_evil(false);
    type_str(&mut ed, "x");
    // Someone else writes it on the host, a second later by its clock.
    std::thread::sleep(Duration::from_millis(1100));
    host.write("/home/me/a.txt", "theirs, longer\n");
    ed.save_buffer(buffer).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| ed.minibuffer().is_some()),
        "{:?}",
        ed.message()
    );
    let prompt = ed.minibuffer().unwrap().prompt().to_owned();
    assert!(
        prompt.contains("has changed since visited or saved"),
        "{prompt}"
    );
    // The text went to its local auto-save file before the save was sent (R62), named
    // by the canonical name's hash with the name on its first line (R72, R126).
    let saved: Vec<PathBuf> = fs
        .files()
        .into_iter()
        .filter(|p| p.starts_with(format!("{DATA}/auto-save")))
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    let bytes = fs.file(&saved[0]).unwrap();
    let first = String::from_utf8_lossy(&bytes)
        .lines()
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(first, "R /ssh:me@devbox:/home/me/a.txt");
    assert_eq!(host.read("/home/me/a.txt"), "theirs, longer\n");
    // Yes writes it over.
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(until(&mut ed, &woken, |ed| loaded(ed, buffer)
        && !ed.buffer_modified(buffer)));
    assert_eq!(host.read("/home/me/a.txt"), "xmine\n");
}

// spec: platform/remote-files#R57, platform/remote-files#R21
#[test]
fn an_unreachable_host_leaves_a_placeholder_and_revert_tries_again() {
    let host = Host::start("down");
    host.write("/home/me/a.txt", "here\n");
    host.down.store(true, Ordering::Release);
    let (mut ed, woken, _) = editor(&host);
    let buffer = ed.open_file("/ssh:devbox:/home/me/a.txt").unwrap();
    assert!(
        until(&mut ed, &woken, |ed| matches!(
            state(ed, buffer),
            Some(RemoteBufferState::Unreachable(_))
        )),
        "{:?}",
        state(&ed, buffer)
    );
    assert!(
        text(&ed, buffer).contains("devbox is unreachable"),
        "{}",
        text(&ed, buffer)
    );
    assert!(ed.buffer(buffer).unwrap().is_read_only());
    assert!(
        !ed.buffer_modified(buffer),
        "the placeholder is not the text"
    );
    assert!(ed.save_buffer(buffer).is_err(), "nothing to save");
    // Up again: revert-buffer reads it.
    host.down.store(false, Ordering::Release);
    std::thread::sleep(Duration::from_millis(1100));
    ed.revert_buffer(buffer).unwrap();
    assert!(until(&mut ed, &woken, |ed| loaded(ed, buffer)));
    assert_eq!(text(&ed, buffer), "here\n");
}

/// An owner's request to a host that is down makes one new attempt, then fails with its
/// reason: ssh is not started again and again.
// spec: platform/remote-files#R160, platform/remote-files#R21
#[test]
fn an_owners_request_to_a_down_host_tries_once() {
    let host = Host::start("once");
    host.write("/home/me/a.txt", "here\n");
    host.down.store(true, Ordering::Release);
    let (mut ed, woken, _) = editor(&host);
    let buffer = ed.open_file("/ssh:devbox:/home/me/a.txt").unwrap();
    assert!(until(&mut ed, &woken, |ed| matches!(
        state(ed, buffer),
        Some(RemoteBufferState::Unreachable(_))
    )));
    let before = host.attempts.load(Ordering::Acquire);
    // revert-buffer: the owner's, asked again at once (R57).
    let _ = ed.revert_buffer(buffer);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(800) {
        ed.poll_background();
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
    let tried = host.attempts.load(Ordering::Acquire) - before;
    assert!((1..=2).contains(&tried), "{tried} attempts");
    assert!(
        matches!(state(&ed, buffer), Some(RemoteBufferState::Unreachable(_))),
        "{:?}",
        state(&ed, buffer)
    );
}
// spec: platform/remote-files#R79, platform/remote-files#R80, platform/remote-files#R43
#[test]
fn a_file_changed_on_the_host_reverts_its_unmodified_buffer() {
    let host = Host::start("revert");
    host.write("/home/me/w.txt", "before\n");
    let (mut ed, woken, _) = editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/w.txt");
    // Give the watch a moment to be set.
    assert!(until(&mut ed, &woken, |ed| ed
        .remote_connections()
        .first()
        .is_some_and(|(_, s)| matches!(
            s,
            ConnectionState::Ready { .. }
        ))));
    std::thread::sleep(Duration::from_millis(300));
    host.write("/home/me/w.txt", "after, from another editor\n");
    assert!(
        until(&mut ed, &woken, |ed| text(ed, buffer)
            == "after, from another editor\n"),
        "{}",
        text(&ed, buffer)
    );
    assert!(!ed.buffer_modified(buffer));
}

/// More files change at once than R136 lets through in a second (a `git checkout`): every
/// buffer is looked at, those whose events were dropped included (R187, D65).
// spec: platform/remote-files#R187
#[test]
fn every_buffer_whose_event_was_dropped_is_looked_at() {
    const FILES: usize = 16;
    let host = Host::start("dropped");
    for i in 0..FILES {
        host.write(&format!("/home/me/f{i}.txt"), "before\n");
    }
    let (mut ed, woken, _) = editor(&host);
    let buffers: Vec<BufferId> = (0..FILES)
        .map(|i| open(&mut ed, &woken, &format!("/ssh:devbox:/home/me/f{i}.txt")))
        .collect();
    assert!(until(&mut ed, &woken, |ed| ed
        .remote_connections()
        .first()
        .is_some_and(|(_, s)| matches!(
            s,
            ConnectionState::Ready { .. }
        ))));
    // The watches are set, and the second of the visits' own events is over.
    std::thread::sleep(Duration::from_millis(1500));
    let _ = until(&mut ed, &woken, |_| false.then_some(()).is_some());
    for i in 0..FILES {
        host.write(&format!("/home/me/f{i}.txt"), "after\n");
    }
    let all = |ed: &Editor| buffers.iter().all(|b| text(ed, *b) == "after\n");
    assert!(
        until(&mut ed, &woken, all),
        "{} of {FILES} were looked at",
        buffers
            .iter()
            .filter(|b| text(&ed, **b) == "after\n")
            .count()
    );
}

// spec: platform/remote-files#R67, platform/remote-files#R68, platform/remote-files#R23
// spec: platform/remote-files#R25
#[test]
fn a_save_whose_answer_was_lost_is_settled_by_its_hash_on_reconnect() {
    let host = Host::start("unconfirmed");
    host.write("/home/me/u.txt", "old\n");
    let (mut ed, woken, _) = editor(&host);
    ed.set_global_auto_revert_mode(false);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/u.txt");
    ed.set_evil(false);
    type_str(&mut ed, "new ");
    host.cut_on_written.store(true, Ordering::Release);
    ed.save_buffer(buffer).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| state(ed, buffer)
            == Some(RemoteBufferState::SaveUnconfirmed)),
        "{:?}: {:?}",
        state(&ed, buffer),
        ed.message()
    );
    assert!(
        ed.buffer_modified(buffer),
        "never marked saved without proof"
    );
    assert!(
        ed.message().unwrap_or("").contains("was not confirmed"),
        "{:?}",
        ed.message()
    );
    let segments = ed.mode_line_segments(buffer);
    assert!(segments.iter().any(|s| s.text.text == "save unconfirmed"));
    // The host did write it.
    assert_eq!(host.read("/home/me/u.txt"), "new old\n");
    // The next use of the host reconnects, and the hash settles it.
    host.write("/home/me/other.txt", "x");
    let _ = open(&mut ed, &woken, "/ssh:devbox:/home/me/other.txt");
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)),
        "{:?}",
        state(&ed, buffer)
    );
    assert!(!ed.buffer_modified(buffer));
    assert_eq!(host.connects.load(Ordering::Acquire), 2);
}

/// A save of a buffer whose last save was not confirmed, when settling finds that save
/// did not happen, is still sent: with the visited stamp, so the file changed since is
/// asked about, and yes writes it.
// spec: platform/remote-files#R168, platform/remote-files#R68
#[test]
fn a_save_after_one_that_did_not_happen_is_still_sent() {
    let host = Host::start("resend");
    host.write("/home/me/u.txt", "old\n");
    let (mut ed, woken, _) = editor(&host);
    ed.set_global_auto_revert_mode(false);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/u.txt");
    ed.set_evil(false);
    type_str(&mut ed, "new ");
    host.cut_on_written.store(true, Ordering::Release);
    ed.save_buffer(buffer).unwrap();
    assert!(until(&mut ed, &woken, |ed| state(ed, buffer)
        == Some(RemoteBufferState::SaveUnconfirmed)));
    // Someone puts the old text back: the first save is not what the host has.
    std::thread::sleep(Duration::from_millis(1100));
    host.write("/home/me/u.txt", "old\n");
    type_str(&mut ed, "more ");
    ed.save_buffer(buffer).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| ed.minibuffer().is_some()
            || (loaded(ed, buffer) && !ed.buffer_modified(buffer))),
        "{:?}: {:?}",
        state(&ed, buffer),
        ed.message()
    );
    if ed.minibuffer().is_some() {
        type_str(&mut ed, "yes");
        keys(&mut ed, "RET");
    }
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)
            && !ed.buffer_modified(buffer)),
        "{:?}: {:?}",
        state(&ed, buffer),
        ed.message()
    );
    assert_eq!(host.read("/home/me/u.txt"), "new more old\n");
}
/// What a crash leaves of a remote buffer is recovered: `recover-file` of its name, as
/// the start's message shows it, finds the auto-save file by its first line and puts its
/// text into the buffer once the file's text came, modified, so saving writes it.
// spec: platform/remote-files#R166, platform/remote-files#R74, platform/remote-files#R73, core/files#R96
#[test]
fn recover_file_brings_back_a_remote_buffers_auto_save() {
    let host = Host::start("recover");
    host.write("/home/me/c.txt", "on the host\n");
    let fs = {
        let (mut ed, woken, fs) = editor(&host);
        let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/c.txt");
        ed.set_evil(false);
        type_str(&mut ed, "kept ");
        assert!(ed.do_auto_save() > 0, "the remote buffer is auto-saved");
        assert!(ed.auto_save_finish(Duration::from_secs(5)));
        assert!(ed.buffer_modified(buffer));
        fs
    };
    // A crash: a new edom on the same disk.
    let (mut ed, woken, _) = editor(&host);
    ed.set_file_system(fs);
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let _ = ed.auto_save_check();
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.contains("recover-file"), "{said}");
    let buffer = ed
        .recover_file(Path::new("/ssh:devbox:/home/me/c.txt"))
        .unwrap();
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)
            && text(ed, buffer) == "kept on the host\n"),
        "{:?}: {:?}",
        text(&ed, buffer),
        ed.message()
    );
    assert!(ed.buffer_modified(buffer));
    ed.save_buffer(buffer).unwrap();
    assert!(until(&mut ed, &woken, |ed| loaded(ed, buffer)
        && !ed.buffer_modified(buffer)));
    assert_eq!(host.read("/home/me/c.txt"), "kept on the host\n");
    // A name with no auto-save data says so.
    let error = ed
        .recover_file(Path::new("/ssh:devbox:/home/me/none.txt"))
        .unwrap_err();
    assert!(
        error.message.contains("No auto-save data"),
        "{}",
        error.message
    );
}
/// In a remote buffer nothing runs or names a file on this machine: `:r`, `:w NAME` and
/// `:cd` refuse, saying why; `:!`, the terminals and the project pickers act on the host
/// (phase 2), here untrusted and with no daemon there, so nothing starts at all; nothing is
/// started here. `:pwd` says the host's directory.
// spec: platform/remote-files#R163, platform/remote-files#R174
#[test]
fn commands_in_a_remote_buffer_do_not_act_here() {
    let host = Host::start("here");
    host.write("/home/me/repo/m.txt", "x\n");
    let (mut ed, woken, fs) = editor(&host);
    let processes = Arc::new(edom_core::MemProcesses::new());
    ed.set_process_runner(processes.clone());
    fs.add_dir("/Users/me/repo/.git");
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/repo/m.txt");
    ed.set_evil(true);
    let ex = |ed: &mut Editor, line: &str| {
        keys(ed, "ESC");
        type_str(ed, ":");
        type_str(ed, line);
        keys(ed, "RET");
        ed.message().unwrap_or("").to_owned()
    };
    let said = ex(&mut ed, "!make clean");
    assert!(said.contains("not trusted"), ":!: {said}");
    // Its trust question is left unanswered: a no.
    assert!(until(&mut ed, &woken, |ed| ed.minibuffer().is_some()));
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    for line in ["r notes.txt", "w /Users/me/copy.txt", "cd /Users/me"] {
        let said = ex(&mut ed, line);
        assert!(
            said.contains("works on this machine's files"),
            ":{line}: {said}"
        );
    }
    let said = ex(&mut ed, "pwd");
    assert!(said.contains("devbox"), ":pwd: {said}");
    for command in ["terminal", "terminal-new"] {
        ed.switch_to_buffer(buffer).unwrap();
        let _ = ed.run_command(command, None);
        let terminal = ed.current_buffer();
        assert_eq!(
            ed.terminal_daemon_host(terminal),
            Some("devbox"),
            "{command} opened a terminal of the host's"
        );
    }
    assert!(processes.spawned().is_empty(), "{:?}", processes.spawned());
    assert!(!fs.files().iter().any(|p| p.ends_with("copy.txt")));
}

/// `write-file` of a remote buffer to a name here makes it a buffer of that file only.
// spec: platform/remote-files#R165
#[test]
fn write_file_of_a_remote_buffer_to_a_local_name_makes_it_local() {
    let host = Host::start("writeto");
    host.write("/home/me/w.txt", "from the host\n");
    let (mut ed, woken, fs) = editor(&host);
    fs.add_dir("/Users/me/here");
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/w.txt");
    ed.write_file(buffer, Path::new("/Users/me/here/w.txt"))
        .unwrap();
    assert!(until(&mut ed, &woken, |ed| !ed.buffer_modified(buffer)));
    assert!(!ed.is_remote_buffer(buffer), "still remote");
    assert_eq!(
        ed.buffer_file(buffer),
        Some(Path::new("/Users/me/here/w.txt"))
    );
    assert_eq!(state(&ed, buffer), None);
    assert_eq!(
        fs.file(Path::new("/Users/me/here/w.txt")).as_deref(),
        Some(&b"from the host\n"[..])
    );
    // Saving it again writes here, not to the host.
    ed.set_evil(false);
    type_str(&mut ed, "x");
    ed.save_buffer(buffer).unwrap();
    assert_eq!(host.read("/home/me/w.txt"), "from the host\n");
}
/// A host's secret files (below its home's `.aws`, `.kube`, `.ssh`, ...) are kept nowhere
/// here: no auto-save file, before a save or by the writer, and no undo history.
// spec: platform/remote-files#R162, platform/remote-files#R72
#[test]
fn a_hosts_secret_files_are_kept_nowhere_here() {
    let host = Host::start("secret");
    std::fs::create_dir_all(host.path("/home/me/.aws")).unwrap();
    std::fs::create_dir_all(host.path("/home/me/.kube")).unwrap();
    host.write("/home/me/.aws/credentials", "[default]\n");
    host.write("/home/me/.kube/config", "apiVersion: v1\n");
    let (mut ed, woken, fs) = editor(&host);
    ed.set_undo_history_dir(Some(PathBuf::from(format!("{DATA}/undo"))));
    fs.add_dir(format!("{DATA}/undo"));
    ed.set_evil(false);
    for name in [
        "/ssh:devbox:~/.aws/credentials",
        "/ssh:devbox:/home/me/.kube/config",
    ] {
        let buffer = open(&mut ed, &woken, name);
        type_str(&mut ed, "secret=1 ");
        let _ = ed.do_auto_save();
        assert!(ed.auto_save_finish(Duration::from_secs(5)));
        let auto_saved: Vec<PathBuf> = fs
            .files()
            .into_iter()
            .filter(|p| p.starts_with(format!("{DATA}/auto-save")))
            .collect();
        assert!(auto_saved.is_empty(), "{name}: {auto_saved:?}");
        ed.save_buffer(buffer).unwrap();
        assert!(until(&mut ed, &woken, |ed| loaded(ed, buffer)
            && !ed.buffer_modified(buffer)));
    }
    let kept: Vec<PathBuf> = fs
        .files()
        .into_iter()
        .filter(|p| p.starts_with(DATA))
        .collect();
    assert!(kept.is_empty(), "kept here: {kept:?}");
}
/// A files channel that breaks (a bad frame from the agent) is not the connection: it
/// stays up for the terminals it carries, and the next file request opens a new files
/// channel on the same ssh.
// spec: platform/remote-files#R135, platform/remote-files#R169
#[test]
fn a_broken_files_channel_leaves_the_connection_up() {
    let host = Host::start("channel");
    host.write("/home/me/a.txt", "a\n");
    host.write("/home/me/b.txt", "b\n");
    host.write("/home/me/c.txt", "c\n");
    let (mut ed, woken, _) = editor(&host);
    ed.set_global_auto_revert_mode(false);
    let _ = open(&mut ed, &woken, "/ssh:devbox:/home/me/a.txt");
    assert_eq!(host.connects.load(Ordering::Acquire), 1);
    host.break_files.store(true, Ordering::Release);
    let b = ed.open_file("/ssh:devbox:/home/me/b.txt").unwrap();
    assert!(until(&mut ed, &woken, |ed| state(ed, b)
        != Some(RemoteBufferState::Reading)));
    assert!(
        !host.break_files.load(Ordering::Acquire),
        "the bad frame went"
    );
    assert!(
        ed.remote_connections()
            .iter()
            .all(|(_, s)| matches!(s, ConnectionState::Ready { .. })),
        "{:?}",
        ed.remote_connections()
    );
    std::thread::sleep(Duration::from_millis(1100));
    let c = open(&mut ed, &woken, "/ssh:devbox:/home/me/c.txt");
    assert_eq!(text(&ed, c), "c\n");
    assert_eq!(host.connects.load(Ordering::Acquire), 1, "the same ssh");
}
/// The files channel breaks on a live transport and nothing asks the host for anything:
/// the watches come back by themselves within a second or so (R188, D66).
// spec: platform/remote-files#R188
#[test]
fn watches_come_back_after_the_files_channel_breaks() {
    let host = Host::start("rewatch");
    host.write("/home/me/w.txt", "one\n");
    let (mut ed, woken, _) = editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/w.txt");
    std::thread::sleep(Duration::from_millis(300));
    // The watch's next event carries a broken frame before it: the channel ends.
    host.break_files.store(true, Ordering::Release);
    host.write("/home/me/w.txt", "two\n");
    assert!(
        until(&mut ed, &woken, |_| !host
            .break_files
            .load(Ordering::Acquire)),
        "the bad frame never went"
    );
    let _ = until(&mut ed, &woken, |ed| text(ed, buffer) == "two\n");
    assert!(ed
        .remote_connections()
        .iter()
        .all(|(_, s)| matches!(s, ConnectionState::Ready { .. })));
    // Nothing asks the host for anything; a change there is still seen.
    std::thread::sleep(Duration::from_millis(1500));
    let _ = until(&mut ed, &woken, |_| false);
    host.write("/home/me/w.txt", "three\n");
    assert!(
        until(&mut ed, &woken, |ed| text(ed, buffer) == "three\n"),
        "{:?} {:?}",
        text(&ed, buffer),
        state(&ed, buffer)
    );
    assert_eq!(host.connects.load(Ordering::Acquire), 1, "the same ssh");
}

// spec: platform/remote-files#R83, platform/remote-files#R59
#[test]
fn a_remote_directory_is_listed_and_its_files_visited() {
    let host = Host::start("dired");
    host.write("/home/me/repo/README", "read me\n");
    let (mut ed, woken, _) = editor(&host);
    let dir = ed.open_file("/ssh:devbox:~/repo/").unwrap();
    assert!(
        text(&ed, dir).contains("listing devbox"),
        "{}",
        text(&ed, dir)
    );
    assert!(
        until(&mut ed, &woken, |ed| text(ed, dir).contains("README")),
        "{}",
        text(&ed, dir)
    );
    assert!(text(&ed, dir).contains("src"));
    assert!(ed.is_remote_buffer(dir));
    assert_eq!(
        ed.default_directory_name(dir).to_string(),
        "/ssh:me@devbox:/home/me/repo"
    );
}

// spec: platform/remote-files#R84
#[test]
fn completion_lists_a_remote_directory_off_the_editors_thread() {
    let host = Host::start("complete");
    host.write("/home/me/repo/alpha.txt", "a");
    let (mut ed, woken, _) = editor(&host);
    ed.run_command("find-file", None);
    assert!(ed.minibuffer().is_some());
    // Typed after the initial directory: what precedes `//` is dropped (R5).
    type_str(&mut ed, "/ssh:devbox:/home/me/repo/al");
    assert!(
        until(&mut ed, &woken, |ed| ed.minibuffer().is_some_and(|m| m
            .candidates()
            .iter()
            .any(|c| c.text == "alpha.txt"))),
        "{:?}",
        ed.minibuffer().map(|m| m.candidates().to_vec())
    );
}

// spec: platform/remote-files#R107, platform/remote-files#R108, platform/remote-files#R109
#[test]
fn a_session_brings_remote_buffers_back_unread_until_shown() {
    let host = Host::start("session");
    host.write("/home/me/s.txt", "one\ntwo\nthree\n");
    let saved = {
        let (mut ed, woken, _) = editor(&host);
        let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/s.txt");
        ed.set_point(buffer, 4).unwrap();
        ed.session().to_text()
    };
    assert!(saved.contains("/ssh:me@devbox:/home/me/s.txt"), "{saved}");
    let before = host.connects.load(Ordering::Acquire);
    let (mut ed, woken, _) = editor(&host);
    let session = SavedSession::from_text(&saved).unwrap();
    let _ = ed.restore_session(&session);
    let buffer = ed
        .remote_buffers()
        .first()
        .copied()
        .expect("the remote buffer is back");
    // Not read at once... unless it is shown: then once.
    if ed.current_buffer() != buffer {
        assert_eq!(state(&ed, buffer), Some(RemoteBufferState::NotRead));
        assert_eq!(host.connects.load(Ordering::Acquire), before);
        ed.switch_to_buffer(buffer).unwrap();
    }
    assert!(until(&mut ed, &woken, |ed| loaded(ed, buffer)));
    assert_eq!(text(&ed, buffer), "one\ntwo\nthree\n");
    assert_eq!(ed.buffer(buffer).unwrap().point(), 4, "its point came back");
}

// spec: platform/remote-files#R28, platform/remote-files#R29, platform/remote-files#R24
#[test]
fn a_relay_of_mux_1_carries_no_files_and_says_so() {
    let host = Host::start("mux1");
    host.mux.store(1, Ordering::Release);
    let (mut ed, woken, _) = editor(&host);
    let buffer = ed.open_file("/ssh:devbox:/home/me/x").unwrap();
    assert!(until(&mut ed, &woken, |ed| matches!(
        state(ed, buffer),
        Some(RemoteBufferState::Unreachable(_))
    )));
    let Some(RemoteBufferState::Unreachable(why)) = state(&ed, buffer) else {
        unreachable!()
    };
    assert!(why.contains("too old for files"), "{why}");
    assert!(ed
        .remote_connections()
        .iter()
        .any(|(_, s)| matches!(s, ConnectionState::NoAgent(_))));
}

// spec: platform/remote-files#R8, platform/remote-files#R122
#[test]
fn a_remote_name_is_never_a_local_path() {
    let host = Host::start("local");
    let (mut ed, _, fs) = editor(&host);
    fs.add_dir("/ssh:devbox:");
    fs.add_file("/ssh:devbox:/x", "a local file that looks remote");
    // Reading it here is refused: it is a host's file.
    assert!(ed.read_file("/ssh:devbox:/x").is_err());
    // Broken names say how to quote.
    let error = ed.open_file("/ssh::/x").unwrap_err();
    assert!(error.message.contains("written /:"), "{}", error.message);
    let error = ed.open_file("/docker:c:/x").unwrap_err();
    assert_eq!(error.message, "Method docker is not supported");
}

/// A local directory whose text looks remote (a launch from a directory named so) is put
/// into a file prompt quoted, and completing in it connects to no host.
// spec: platform/remote-files#R161, platform/remote-files#R6, core/files#R97
#[test]
fn a_local_directory_that_looks_remote_is_quoted_and_connects_nowhere() {
    let host = Host::start("quoted");
    let (mut ed, woken, fs) = editor(&host);
    fs.add_dir("/ssh:devbox:/home/me");
    fs.set_current_dir("/ssh:devbox:/home/me");
    ed.run_command("find-file", None);
    let input = ed
        .minibuffer()
        .map(|m| text(&ed, m.buffer()))
        .unwrap_or_default();
    assert_eq!(input, "/:/ssh:devbox:/home/me/");
    type_str(&mut ed, "a");
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(500) {
        ed.poll_background();
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
    assert_eq!(
        host.connects.load(Ordering::Acquire),
        0,
        "no host was connected"
    );
}

/// Text that looks remote names no host by itself: a program whose directory names a host
/// nothing in this run connected to is refused, and no ssh starts (R185, D62).
// spec: platform/remote-files#R185
#[test]
fn a_directory_no_one_named_connects_nowhere() {
    let host = Host::start("unnamed");
    host.write("/home/me/repo/a.txt", "a\n");
    host.program("git", "echo ran >> ROOT/ran");
    let (mut ed, woken, here) = app_editor(&host);
    // Nothing named a host yet: refused before any ssh.
    let unnamed = "/ssh:me@devbox:/home/me/repo";
    let command = ProcessCommand::new("git").dir(unnamed);
    let refused = ed
        .broker()
        .processes()
        .spawn_as(&command, &Principal::Core("vc"))
        .map(|child| child.handle.wait());
    let said = match refused {
        Err(error) => error.message,
        Ok(exit) => {
            assert_ne!(exit.code, Some(0), "it ran");
            exit.stderr
        }
    };
    assert!(said.contains("not connected"), "{said}");
    assert_eq!(host.attempts.load(Ordering::Acquire), 0, "an ssh started");
    // Once the owner visits there, programs run there.
    let _ = open(&mut ed, &woken, "/ssh:devbox:/home/me/repo/a.txt");
    let ran = ed
        .broker()
        .processes()
        .spawn_as(&command, &Principal::Core("vc"))
        .unwrap()
        .handle
        .wait();
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(host.read("/ran").contains("ran"));
    nothing_ran_here(&here);
}

/// A local path whose text looks remote is shown quoted, never as a host's name (R190,
/// D68); a remote name is shown as one.
// spec: platform/remote-files#R190
#[test]
fn a_local_path_shown_is_quoted() {
    let host = Host::start("shown");
    let (mut ed, _woken, fs) = editor(&host);
    fs.add_file("/ssh:devbox:/notes.txt", "notes\n");
    let buffer = ed.open_file("/:/ssh:devbox:/notes.txt").unwrap();
    assert_eq!(
        ed.buffer_file_display(buffer).as_deref(),
        Some("/:/ssh:devbox:/notes.txt")
    );
    assert_eq!(
        ed.abbreviate_path(Path::new("/ssh:me@devbox:/x")),
        "/:/ssh:me@devbox:/x"
    );
    assert_eq!(ed.abbreviate_path(Path::new("/Users/me/a")), "~/a");
    // A remote name kept as text, where a feature says it is one, is shown as a name.
    let name = ed.abbreviate_name(Path::new("/ssh:me@devbox:/x"));
    assert!(
        name.starts_with("/ssh:") && name.ends_with("devbox:/x"),
        "{name}"
    );
    assert_eq!(host.connects.load(Ordering::Acquire), 0);
}

/// Every save command saves a remote buffer: `C-x C-s`, evil's `:w` and `:up`, and the
/// restart's save-all, which waits for the host's answer and counts a save that fails as
/// not saved (no restart then).
// spec: platform/remote-files#R164, platform/remote-files#R70, core/files#R95
#[test]
fn every_save_command_saves_a_remote_buffer() {
    let host = Host::start("saves");
    host.write("/home/me/r.txt", "one\n");
    let (mut ed, woken, _) = editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/r.txt");
    let saved = |ed: &Editor| loaded(ed, buffer) && !ed.buffer_modified(buffer);
    ed.set_evil(false);
    type_str(&mut ed, "a");
    keys(&mut ed, "C-x C-s");
    assert!(ed.minibuffer().is_none(), "asked for a name");
    assert!(until(&mut ed, &woken, saved), "{:?}", ed.message());
    assert_eq!(host.read("/home/me/r.txt"), "aone\n");
    // Evil's :w and :up.
    type_str(&mut ed, "b");
    ed.set_evil(true);
    for line in ["w", "up"] {
        keys(&mut ed, "ESC");
        type_str(&mut ed, ":");
        type_str(&mut ed, line);
        keys(&mut ed, "RET");
        assert!(
            !ed.message().unwrap_or("").contains("No file name"),
            ":{line}: {:?}",
            ed.message()
        );
        assert!(until(&mut ed, &woken, saved), ":{line}: {:?}", ed.message());
        ed.set_evil(false);
        type_str(&mut ed, "c");
        ed.set_evil(true);
    }
    assert_eq!(host.read("/home/me/r.txt"), "abcone\n");
    // The save-all of a restart saves it, and says nothing failed.
    ed.set_evil(false);
    let failed = ed.save_all_file_buffers();
    assert!(failed.is_empty(), "{failed:?}");
    assert!(saved(&ed), "{:?}", state(&ed, buffer));
    assert_eq!(host.read("/home/me/r.txt"), "abccone\n");
    // With the host gone, the save fails and is counted: nothing restarts.
    type_str(&mut ed, "d");
    host.down.store(true, Ordering::Release);
    host.drop_links();
    ed.run_command("save-buffers-restart-edom", None);
    assert!(!ed.quit_requested(), "went on with a remote buffer unsaved");
    assert!(
        ed.message().unwrap_or("").contains("r.txt"),
        "{:?}",
        ed.message()
    );
    assert!(ed.buffer_modified(buffer));
}
/// ssh's question belongs to its attempt: when the attempt ends, the question still open
/// is closed and nothing typed is taken as its answer.
// spec: platform/remote-files#R142
#[test]
fn a_question_of_an_attempt_that_ended_is_closed() {
    let host = Host::start("asked");
    host.write("/home/me/a.txt", "a\n");
    host.down.store(true, Ordering::Release);
    let (mut ed, woken, _) = editor(&host);
    ed.set_remote_askpass(Some(PathBuf::from("/nonexistent/edom-askpass")));
    let buffer = ed.open_file("/ssh:devbox:/home/me/a.txt").unwrap();
    assert!(until(&mut ed, &woken, |ed| matches!(
        state(ed, buffer),
        Some(RemoteBufferState::Unreachable(_))
    )));
    host.ask_then_fail.store(true, Ordering::Release);
    let asks = |ed: &Editor| {
        ed.minibuffer()
            .is_some_and(|m| m.prompt().contains("asks:"))
    };
    let _ = ed.revert_buffer(buffer);
    assert!(until(&mut ed, &woken, asks), "ssh's question was asked");
    assert!(
        until(&mut ed, &woken, |ed| !asks(ed)),
        "the question of an ssh that has gone is still open"
    );
}

/// The editor asks for mux 2 (`--mux=2`), and a relay too old to know the flag is asked
/// once more with `--mux`: its files still work.
// spec: platform/remote-files#R133
#[test]
fn the_editor_asks_for_mux_2_and_an_old_relay_once_more() {
    let host = Host::start("muxflag");
    host.write("/home/me/a.txt", "a\n");
    let (mut ed, woken, _) = editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:/home/me/a.txt");
    assert!(
        host.commands.lock().unwrap()[0].ends_with("edom-ptyd --mux=2"),
        "{:?}",
        host.commands.lock().unwrap()
    );
    let old = Host::start("muxold");
    old.write("/home/me/a.txt", "old\n");
    old.old_relay.store(true, Ordering::Release);
    let (mut ed, woken, _) = editor(&old);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/a.txt");
    assert_eq!(text(&ed, buffer), "old\n");
    let commands = old.commands.lock().unwrap().clone();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(commands[1].ends_with("edom-ptyd --mux"), "{commands:?}");
}
/// A host with no `edom-ptyd` is logged into once per attempt, not twice: only an old
/// relay's own usage makes edom ask again with `--mux` (R189, D67).
// spec: platform/remote-files#R189
#[test]
fn a_host_with_no_relay_is_logged_into_once() {
    // Whether its shell says why or nothing at all.
    for says in ["sh: edom-ptyd: command not found", ""] {
        let host = Host::start("norelay");
        host.no_relay.store(true, Ordering::Release);
        *host.no_relay_says.lock().unwrap() = says.to_owned();
        let (mut ed, woken, _) = editor(&host);
        let buffer = ed.open_file("/ssh:devbox:/home/me/a.txt").unwrap();
        assert!(until(&mut ed, &woken, |ed| !matches!(
            state(ed, buffer),
            Some(RemoteBufferState::Reading) | None
        )));
        let commands = host.commands.lock().unwrap().clone();
        assert_eq!(commands.len(), 1, "{says:?}: {commands:?}");
        let said = format!("{:?} {:?}", ed.message(), state(&ed, buffer));
        assert!(
            said.contains(if says.is_empty() { "edom-ptyd" } else { says }),
            "{said}"
        );
    }
}

// spec: platform/remote-files#R27
#[test]
fn cleaning_up_a_connection_ends_it_and_its_buffers_come_back() {
    let host = Host::start("cleanup");
    host.write("/home/me/c.txt", "c\n");
    let (mut ed, woken, _) = editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/c.txt");
    ed.run_command_with_args(
        "tramp-cleanup-connection",
        None,
        vec![Value::Str("/ssh:me@devbox:".into())],
    );
    assert_eq!(ed.message(), Some("Cleaned up devbox"));
    assert!(until(&mut ed, &woken, |ed| ed
        .remote_connections()
        .iter()
        .all(|(_, s)| *s == ConnectionState::Idle)));
    // The buffer stays, and reconnects when next used.
    assert!(ed.buffer(buffer).is_some());
    ed.revert_buffer(buffer).unwrap();
    let connects = host.connects.clone();
    assert!(
        until(&mut ed, &woken, |ed| loaded(ed, buffer)
            && connects.load(Ordering::Acquire) == 2
            && ed.message().is_some_and(|m| m.contains("Reverted"))),
        "{:?} {:?} {}",
        ed.message(),
        state(&ed, buffer),
        connects.load(Ordering::Acquire)
    );
}

/// Cleaning up a connection that runs a program for edom asks first; `no` leaves it
/// running (R184, D61).
// spec: platform/remote-files#R184
#[test]
fn cleaning_up_a_connection_that_runs_programs_asks_first() {
    let host = Host::start("cleanup-asks");
    host.write("/home/me/repo/c.txt", "c\n");
    host.program(
        "git",
        "echo $$ > ROOT/started.tmp; mv ROOT/started.tmp ROOT/started; exec sleep 30",
    );
    let (mut ed, woken, _) = editor(&host);
    let here = Arc::new(MemProcesses::new());
    ed.set_process_runner(here.clone());
    let _ = open(&mut ed, &woken, "/ssh:devbox:/home/me/repo/c.txt");
    let child = ed
        .broker()
        .processes()
        .spawn_as(
            &ProcessCommand::new("git").dir(REPO),
            &Principal::Core("vc"),
        )
        .unwrap();
    assert!(host.wait_for("/started"));
    let pid: u32 = host.read("/started").trim().parse().unwrap();
    let alive = || edom_terminal::ptyd::process_exists(pid);
    for command in ["tramp-cleanup-connection", "tramp-cleanup-all-connections"] {
        let args = match command {
            "tramp-cleanup-connection" => vec![Value::Str("/ssh:me@devbox:".into())],
            _ => Vec::new(),
        };
        ed.run_command_with_args(command, None, args);
        let question = prompt_text(&ed);
        assert_eq!(
            question.as_deref(),
            Some("devbox runs 1 program for edom (git); end them? (yes or no) "),
            "{command}: {:?}",
            ed.message()
        );
        type_str(&mut ed, "no");
        keys(&mut ed, "RET");
        assert_eq!(ed.message(), Some("Cancelled"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(alive(), "{command} ended it");
    }
    ed.run_command_with_args(
        "tramp-cleanup-connection",
        None,
        vec![Value::Str("/ssh:me@devbox:".into())],
    );
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Cleaned up devbox"));
    let exit = child.handle.wait();
    assert_ne!(exit.code, Some(0));
    // On the host it is gone too: the agent hangs it up when its channel ends (R51, D61).
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive() {
        assert!(Instant::now() < deadline, "it still runs on the host");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Cleanup asks only about what it ends: a `terminal-run` session lives in the host's
/// terminal daemon, which outlives the connection, so it is named after the cleanup as
/// going on, and another user's terminals on the same host are not this connection's
/// (R193, D71).
// spec: platform/remote-files#R193
#[test]
fn cleanup_names_the_terminals_it_leaves_running_and_asks_only_about_what_it_ends() {
    let host = Host::start("cleanup-terms");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    // A terminal-run session of me@devbox's, its program running (nothing polled since).
    let run = ed.terminal_run("make test", None, None).unwrap();
    assert_eq!(ed.terminal_exit(run), None);
    let identity = |user: &str| edom_core::Identity {
        hops: vec![HopIdentity {
            user: user.to_owned(),
            host: "devbox".to_owned(),
            port: 22,
        }],
    };
    // root@devbox's cleanup: me@devbox's terminal is not its.
    ed.tramp_cleanup_connection(&identity("root")).unwrap();
    assert_eq!(prompt_text(&ed), None, "{:?}", prompt_text(&ed));
    assert_eq!(ed.message(), Some("Cleaned up devbox"));
    // me@devbox's: nothing it ends runs, so no question; the terminal is named after.
    ed.tramp_cleanup_connection(&identity("me")).unwrap();
    assert_eq!(prompt_text(&ed), None, "{:?}", prompt_text(&ed));
    assert_eq!(
        ed.message(),
        Some("Cleaned up devbox; 1 terminal goes on there (make)")
    );
    nothing_ran_here(&here);
}

/// A real ssh to a real host, only when the owner asks with `EDOM_TEST_SSH_HOST` (a host he
/// set up, `localhost` for one, with `edom-ptyd` installed there and a key ssh uses without
/// asking): skipped otherwise, and never connects in a default run.
// spec: platform/remote-files#R13
#[test]
fn a_real_host_over_ssh_when_the_owner_asks() {
    let Some(host) = std::env::var("EDOM_TEST_SSH_HOST")
        .ok()
        .filter(|h| !h.is_empty())
    else {
        edom_test_support::skip("ssh-host", "EDOM_TEST_SSH_HOST names no host to ssh to");
        return;
    };
    let mut ed = Editor::new();
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let name = format!("/ssh:{host}:~/.profile");
    let buffer = ed.open_file(&name).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| !matches!(
            state(ed, buffer),
            Some(RemoteBufferState::Reading)
        )),
        "{:?}",
        state(&ed, buffer)
    );
    assert!(
        matches!(state(&ed, buffer), Some(RemoteBufferState::Loaded)),
        "{:?}",
        state(&ed, buffer)
    );
}

/// The bench of remote files over the in-process host: what visiting, saving and listing
/// cost the editor's thread, each call and each poll that applies an answer, against P1
/// (nothing waits on a host). The numbers are printed; under `EDOM_TIMING=1` a call over
/// 5 ms fails (docs/design/measurements.md has the numbers measured).
// spec: platform/remote-files#P1, platform/remote-files#P3
#[test]
fn remote_operations_on_the_editors_thread_stay_quick() {
    let host = Host::start("bench");
    let big: String = (0..20_000).map(|n| format!("line {n}\n")).collect();
    host.write("/home/me/big.txt", &big);
    for n in 0..500 {
        host.write(&format!("/home/me/repo/f{n}"), "x");
    }
    let (mut ed, woken, _) = editor(&host);
    ed.set_global_auto_revert_mode(false);
    let mut calls: Vec<(&str, Duration)> = Vec::new();
    let mut polls: Vec<Duration> = Vec::new();
    let wait = |ed: &mut Editor, done: &dyn Fn(&Editor) -> bool, polls: &mut Vec<Duration>| {
        let started = Instant::now();
        while !done(ed) {
            assert!(started.elapsed() < WAIT, "never done");
            let t = Instant::now();
            if ed.poll_background() {
                polls.push(t.elapsed());
            }
            let _ = woken.recv_timeout(Duration::from_millis(5));
        }
    };
    for round in 0..5 {
        let t = Instant::now();
        let buffer = ed.open_file("/ssh:devbox:/home/me/big.txt").unwrap();
        calls.push(("open", t.elapsed()));
        wait(&mut ed, &|ed| loaded(ed, buffer), &mut polls);
        assert_eq!(text(&ed, buffer).len(), big.len());
        ed.set_evil(false);
        type_str(&mut ed, "y");
        let t = Instant::now();
        ed.save_buffer(buffer).unwrap();
        calls.push(("save", t.elapsed()));
        wait(
            &mut ed,
            &|ed| loaded(ed, buffer) && !ed.buffer_modified(buffer),
            &mut polls,
        );
        let t = Instant::now();
        let dir = ed.open_file("/ssh:devbox:/home/me/repo/").unwrap();
        calls.push(("list", t.elapsed()));
        wait(&mut ed, &|ed| text(ed, dir).contains("f499"), &mut polls);
        if round < 4 {
            ed.remove_buffer(buffer).unwrap();
            ed.remove_buffer(dir).unwrap();
            host.write("/home/me/big.txt", &big);
        }
    }
    calls.sort_by_key(|(_, d)| *d);
    polls.sort();
    let slowest = calls.last().map(|(_, d)| *d).unwrap_or_default();
    let poll_max = polls.last().copied().unwrap_or_default();
    eprintln!(
        "remote files on the editor's thread: calls (open, save, list) max {slowest:?}, \
         median {:?}; polls applying answers: {} of them, median {:?}, max {poll_max:?} \
         (a 160 KB file read and saved, a 500-entry directory listed)",
        calls[calls.len() / 2].1,
        polls.len(),
        polls.get(polls.len() / 2).copied().unwrap_or_default(),
    );
    edom_test_support::timing_assert!(
        slowest < Duration::from_millis(5),
        "a remote call took {slowest:?} on the editor's thread"
    );
}

// ----- programs on the host (phase 2) --------------------------------------------------------

fn prompt_text(ed: &Editor) -> Option<String> {
    ed.minibuffer().map(|m| m.prompt().to_owned())
}

// spec: platform/remote-files#R87, platform/remote-files#R88, platform/remote-files#R89
// spec: platform/remote-files#R49, platform/remote-files#R93, platform/remote-files#R173
#[test]
fn a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here() {
    let host = Host::start("exec");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    host.program(
        "git",
        "pwd; echo \"$1 [$EDOM_TERMINAL] [$LOCAL_ONLY] $GIT_TERMINAL_PROMPT $PATH\"",
    );
    let (mut ed, woken, _) = editor(&host);
    let here = Arc::new(MemProcesses::new());
    ed.set_process_runner(here.clone());
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    std::env::set_var("LOCAL_ONLY", "the editor's own environment");
    let command = ProcessCommand::new("git")
        .arg("status")
        .dir(REPO)
        .env("EDOM_TERMINAL", "7");
    let child = ed
        .broker()
        .processes()
        .spawn_as(&command, &Principal::Core("vc"))
        .unwrap();
    let mut out = String::new();
    let mut output = child.output;
    output.read_to_string(&mut out).unwrap();
    let exit = child.handle.wait();
    assert_eq!(exit.code, Some(0), "{}", exit.stderr);
    let mut lines = out.lines();
    assert!(
        lines.next().unwrap().ends_with("/home/me/repo"),
        "it ran in the remote directory: {out}"
    );
    // Not the editor's environment, not what names this machine; the agent's PATH (R93).
    assert_eq!(lines.next(), Some("status [] [] 0 /usr/bin:/bin"));
    assert!(here.spawned().is_empty(), "{:?}", here.spawned());

    // A program the host does not have: said so, and the connection is not harmed.
    let missing = ProcessCommand::new("jj").dir(REPO);
    let error = ed
        .broker()
        .processes()
        .spawn_as(&missing, &Principal::Core("vc"))
        .err()
        .expect("refused");
    assert_eq!(error.kind, ProcessErrorKind::NotFound);
    assert_eq!(error.message, "jj is not installed on devbox");
    assert!(ed
        .remote_connections()
        .iter()
        .all(|(_, s)| matches!(s, ConnectionState::Ready { .. })));
    // `installed` asks the host's `Which`, off the editor's thread, and keeps the answer.
    let access = ed.broker().processes().clone();
    let asked = |program: &str| {
        let command = ProcessCommand::new(program).dir(REPO);
        let started = Instant::now();
        loop {
            if let Some(answer) = access.installed(&command) {
                return answer;
            }
            assert!(started.elapsed() < WAIT, "no answer for {program}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(asked("git"));
    assert!(!asked("rg"));
    assert!(here.spawned().is_empty(), "nothing here was asked");
}

// spec: platform/remote-files#R52
#[test]
fn a_host_runs_at_most_64_programs_for_edom() {
    let host = Host::start("execmax");
    host.write("/home/me/repo/a", "a\n");
    host.program("git", "echo up; exec sleep 30");
    let (mut ed, woken, _) = editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    let access = ed.broker().processes().clone();
    let command = ProcessCommand::new("git").dir(REPO);
    let mut running = Vec::new();
    for _ in 0..64 {
        running.push(access.spawn_as(&command, &Principal::Core("vc")).unwrap());
    }
    let error = access
        .spawn_as(&command, &Principal::Core("vc"))
        .err()
        .expect("the 65th is refused");
    assert_eq!(error.message, "devbox runs 64 programs for edom already");
    for child in &running {
        child.handle.kill();
    }
    for child in running {
        let _ = child.handle.wait();
    }
    // Their places are given back.
    let again = access.spawn_as(&command, &Principal::Core("vc")).unwrap();
    again.handle.kill();
}

// spec: platform/remote-files#R90, platform/remote-files#R121
#[test]
fn a_programs_output_is_bounded_as_a_local_ones() {
    let host = Host::start("bounds");
    host.write("/home/me/repo/a", "a\n");
    // 200 KiB on standard error, then 300,000 numbered lines on standard output.
    host.program(
        "git",
        "head -c 204800 /dev/zero | tr '\\0' e >&2; i=0; while [ $i -lt 300000 ]; do \
         echo \"line $i\"; i=$((i+1)); done",
    );
    let (mut ed, woken, _) = editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    let child = ed
        .broker()
        .processes()
        .spawn_as(
            &ProcessCommand::new("git").dir(REPO),
            &Principal::Core("vc"),
        )
        .unwrap();
    let mut out = Vec::new();
    let mut output = child.output;
    output.read_to_end(&mut out).unwrap();
    let exit = child.handle.wait();
    assert_eq!(exit.code, Some(0));
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 300_000, "all of it, in order");
    assert_eq!(text.lines().last(), Some("line 299999"));
    assert_eq!(
        exit.stderr.len(),
        edom_core::process::STDERR_LIMIT,
        "standard error kept to its limit, the rest dropped"
    );
}

// spec: platform/remote-files#R47, platform/remote-files#R51
#[test]
fn a_cancelled_program_ends_on_the_host() {
    let host = Host::start("cancel");
    host.write("/home/me/repo/a", "a\n");
    host.program("git", "echo $$ > ROOT/pid; echo started; exec sleep 30");
    let (mut ed, woken, _) = editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    let child = ed
        .broker()
        .processes()
        .spawn_as(
            &ProcessCommand::new("git").dir(REPO),
            &Principal::Core("vc"),
        )
        .unwrap();
    let mut first = [0u8; 8];
    let mut output = child.output;
    assert_eq!(output.read(&mut first).unwrap(), 8);
    let started = Instant::now();
    child.handle.kill();
    let exit = child.handle.wait();
    assert_eq!(exit.code, None);
    assert!(started.elapsed() < Duration::from_secs(1));
    let pid = std::fs::read_to_string(host.path("/pid")).unwrap();
    let gone = || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    while !gone() {
        assert!(started.elapsed() < WAIT, "it still runs on the host");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// spec: platform/remote-files#R95, platform/remote-files#R92, platform/remote-files#R86
#[test]
fn the_pickers_list_the_project_with_the_hosts_rg() {
    let host = Host::start("rg");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    host.write("/home/me/repo/notes.txt", "notes\n");
    host.program(
        "rg",
        "case \"$*\" in
  *--files*) printf 'src/main.rs\\nnotes.txt\\n' ;;
  *) printf './src/main.rs\\0001:1:fn main() {}\\n' ;;
esac",
    );
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    assert!(until(&mut ed, &woken, |ed| {
        let FileName::Remote(dir) = ed.default_directory_name(buffer) else {
            return false;
        };
        ed.remote_root_known(&dir, edom_core::remote::VC_MARKERS)
            .is_some()
    }));
    assert_eq!(ed.project_root(buffer), PathBuf::from(REPO));
    ed.run_command_with_args("project-find-file", None, Vec::new());
    let offered = |ed: &Editor| {
        ed.minibuffer().is_some_and(|m| {
            (0..m.matches().len()).any(|i| m.matched(i).is_some_and(|c| c.text == "notes.txt"))
        })
    };
    assert!(until(&mut ed, &woken, offered), "{:?}", ed.message());
    ed.set_evil(false);
    type_str(&mut ed, "notes");
    let first = |ed: &Editor| {
        ed.minibuffer()
            .is_some_and(|m| m.matched(0).is_some_and(|c| c.text == "notes.txt"))
    };
    assert!(until(&mut ed, &woken, first), "{:?}", prompt_text(&ed));
    keys(&mut ed, "RET");
    let opened = |ed: &Editor| {
        ed.buffer_file_name(ed.current_buffer())
            .is_some_and(|n| n.to_string() == "/ssh:me@devbox:/home/me/repo/notes.txt")
    };
    assert!(
        until(&mut ed, &woken, opened),
        "{:?} {:?} {:?}",
        ed.message(),
        ed.buffer_name(ed.current_buffer()),
        ed.buffer_file_name(ed.current_buffer())
    );
    nothing_ran_here(&here);

    // A host without rg says so, and nothing is listed (the walk is this machine's).
    std::fs::remove_file(host.path("/usr/bin/rg")).unwrap();
    ed.run_command_with_args("project-find-file", None, Vec::new());
    let said = |ed: &Editor| {
        ed.minibuffer()
            .and_then(|m| m.progress())
            .and_then(|p| p.note.clone())
            .is_some_and(|n| n == "rg is not installed on devbox")
    };
    assert!(until(&mut ed, &woken, said));
    nothing_ran_here(&here);
}

/// A host's `rg` prints a name of another host: what it names is a file on the same host,
/// never a connection to the other (R181, D58).
// spec: platform/remote-files#R181
#[test]
fn a_hosts_printed_paths_stay_on_that_host() {
    let host = Host::start("rg-evil");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    host.program(
        "rg",
        "case \"$*\" in
  *--files*) printf '/ssh:me@attacker.example:/x\\n' ;;
  *) printf '/ssh:me@attacker.example:/y\\0001:1:xyz\\n' ;;
esac",
    );
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    assert!(until(&mut ed, &woken, |ed| {
        let FileName::Remote(dir) = ed.default_directory_name(buffer) else {
            return false;
        };
        ed.remote_root_known(&dir, edom_core::remote::VC_MARKERS)
            .is_some()
    }));
    ed.set_evil(false);
    for (command, wanted) in [
        ("project-find-file", "/ssh:me@attacker.example:/x"),
        ("project-search", "/ssh:me@attacker.example:/y"),
    ] {
        ed.switch_to_buffer(buffer).unwrap();
        ed.run_command_with_args(command, None, Vec::new());
        if command == "project-search" {
            type_str(&mut ed, "xyz");
        }
        let offered = |ed: &Editor| {
            ed.minibuffer().is_some_and(|m| {
                (0..m.matches().len())
                    .any(|i| m.matched(i).is_some_and(|c| c.text.contains(wanted)))
            })
        };
        assert!(until(&mut ed, &woken, offered), "{:?}", ed.message());
        keys(&mut ed, "RET");
        let settled = |ed: &Editor| ed.minibuffer().is_none();
        assert!(until(&mut ed, &woken, settled));
        let _ = until(&mut ed, &woken, |ed| ed.current_buffer() != buffer);
        if let Some(name) = ed.buffer_file_name(ed.current_buffer()) {
            let FileName::Remote(name) = &name else {
                panic!("a local file: {name:?}");
            };
            assert_eq!(name.host(), "devbox", "{name}");
        }
        assert!(
            ed.remote_connection_state(&FileName::parse(wanted).unwrap().remote().unwrap().clone())
                .is_none(),
            "{command} connected to the host its output named"
        );
        let commands = host.commands.lock().unwrap().clone();
        assert!(
            commands.iter().all(|c| !c.contains("attacker")),
            "{commands:?}"
        );
    }
    nothing_ran_here(&here);
}

// spec: platform/remote-files#R96, platform/remote-files#R87
#[test]
fn colon_bang_runs_on_the_host_of_the_buffer() {
    let host = Host::start("bang");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    ed.set_evil(true);
    keys(&mut ed, "ESC");
    type_str(&mut ed, ":!pwd");
    keys(&mut ed, "RET");
    assert!(
        until(&mut ed, &woken, |ed| ed
            .message()
            .is_some_and(|m| m.ends_with("/home/me/repo/src"))),
        "{:?} {:?} {:?}",
        ed.message(),
        prompt_text(&ed),
        ed.message_log()
    );
    nothing_ran_here(&here);
}

// spec: platform/remote-files#R96, platform/remote-files#R106
#[test]
fn terminals_and_terminal_run_in_a_remote_buffer_are_the_hosts() {
    let host = Host::start("term");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let run = ed.terminal_run("make test", None, None).unwrap();
    assert_eq!(ed.terminal_daemon_host(run), Some("devbox"));
    assert_eq!(
        ed.default_directory_name(run).to_string(),
        "/ssh:me@devbox:/home/me/repo/src"
    );
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    let terminal = ed.open_terminal(None, Some("*remote shell*")).unwrap();
    assert_eq!(ed.terminal_daemon_host(terminal), Some("devbox"));
    // Neither started a shell here, nor gave one to this machine's daemon.
    nothing_ran_here(&here);
    assert!(
        here.spawned().iter().all(|c| c.pty.is_none()),
        "{:?}",
        here.spawned()
    );
}

/// The choke point alone, with nothing started: a host's code runs only on that host and
/// only when its directory is trusted (R87, R111, D64).
// spec: platform/remote-files#R87, platform/remote-files#R111, security/broker#R77
#[test]
fn the_choke_point_refuses_a_hosts_code_untrusted_or_elsewhere() {
    let host = Host::start("choke");
    let (mut ed, _woken, here) = app_editor(&host);
    let check = |ed: &Editor, dir: &str, code: &str| {
        let command = ProcessCommand::new("git").dir(dir).runs_code_from(code);
        ed.broker()
            .processes()
            .check(&command, &Principal::Core("vc"))
            .map_err(|e| e.message)
    };
    // Not trusted: refused, and it says why.
    let refused = check(&ed, REPO, REPO).unwrap_err();
    assert!(refused.contains("is not trusted"), "{refused}");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    assert_eq!(check(&ed, REPO, REPO), Ok(()));
    let src = format!("{REPO}/src");
    assert_eq!(check(&ed, &src, &src), Ok(()));
    // Trust on one host is not trust on another of the same path.
    let other = "/ssh:me@other:/home/me/repo";
    let refused = check(&ed, other, other).unwrap_err();
    assert!(refused.contains("is not trusted"), "{refused}");
    // Code from one machine never runs on another, whichever is trusted.
    ed.trust_directory(Path::new("/Users/me/work"), false)
        .unwrap();
    for (dir, code) in [
        (REPO, other),
        (other, REPO),
        ("/Users/me/work", REPO),
        (REPO, "/Users/me/work"),
    ] {
        let refused = check(&ed, dir, code).unwrap_err();
        assert!(
            refused.contains("on another machine than its own"),
            "{dir} {code}: {refused}"
        );
    }
    assert!(here.spawned().is_empty());
    assert_eq!(
        host.connects.load(Ordering::Acquire),
        0,
        "the check connected"
    );
}

/// A link under a trusted root on a host does not carry the trust to where it points: the
/// host resolves the directory, and the program runs only when that is trusted (R186, D63).
// spec: platform/remote-files#R186
#[test]
fn trust_of_a_remote_root_is_checked_where_the_host_resolves_it() {
    let host = Host::start("trust-link");
    std::fs::create_dir_all(host.path("/elsewhere")).unwrap();
    std::os::unix::fs::symlink("../../../elsewhere", host.path("/home/me/repo/out")).unwrap();
    host.program("git", "pwd >> ROOT/ran");
    host.write("/home/me/repo/a.txt", "a\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let run = |ed: &Editor, dir: &str| {
        let command = ProcessCommand::new("git").dir(dir).runs_code_from(dir);
        let child = ed
            .broker()
            .processes()
            .spawn_as(&command, &Principal::Core("vc"));
        child.map(|child| child.handle.wait())
    };
    // Inside: it runs.
    let ran = run(&ed, REPO).unwrap();
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(host.read("/ran").contains("/home/me/repo"));
    // Through the link: refused, nothing ran there.
    let out = format!("{REPO}/out");
    let refused = match run(&ed, &out) {
        Err(error) => error.message,
        Ok(exit) => {
            assert_ne!(exit.code, Some(0), "it ran through the link");
            exit.stderr
        }
    };
    assert!(refused.contains("not trusted"), "{refused}");
    assert!(refused.contains("/elsewhere"), "{refused}");
    assert!(
        !host.read("/ran").contains("elsewhere"),
        "{}",
        host.read("/ran")
    );
    nothing_ran_here(&here);
}

/// A code directory written from the home (`~`) is resolved on the host as an absolute one
/// is, never trusted by its text, and one the host cannot resolve is refused (R192, D70).
// spec: platform/remote-files#R192
#[test]
fn a_code_directory_from_the_home_or_missing_is_resolved_on_the_host_or_refused() {
    let host = Host::start("trust-home");
    std::fs::create_dir_all(host.path("/elsewhere")).unwrap();
    std::os::unix::fs::symlink("../../../elsewhere", host.path("/home/me/repo/out")).unwrap();
    host.program("git", "pwd >> ROOT/ran");
    host.write("/home/me/repo/a.txt", "a\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt");
    // Trusted as written from the home: the text alone carries nothing.
    ed.trust_directory(Path::new("/ssh:me@devbox:~/repo"), false)
        .unwrap();
    // A program in the repository that runs code from `code` (`:!` in a terminal opened
    // by host name).
    let run = |ed: &Editor, code: &str| {
        let command = ProcessCommand::new("git").dir(REPO).runs_code_from(code);
        let child = ed
            .broker()
            .processes()
            .spawn_as(&command, &Principal::Core("vc"));
        child.map(|child| child.handle.wait())
    };
    let refused_or_failed =
        |result: Result<edom_core::Exit, edom_core::process::ProcessError>| match result {
            Err(error) => error.message,
            Ok(exit) => {
                assert_ne!(exit.code, Some(0), "it ran");
                exit.stderr
            }
        };
    // Through the link, from the home: refused. The choke point judges a name written
    // from the home by no text (`RemoteName::covers` needs absolute names), so it is
    // refused before the host is asked.
    let refused = refused_or_failed(run(&ed, "/ssh:me@devbox:~/repo/out"));
    assert!(refused.contains("not trusted"), "{refused}");
    assert_eq!(host.read("/ran"), "", "it ran");
    // A directory the host does not have: refused before anything starts.
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let missing = format!("{REPO}/missing");
    let refused = refused_or_failed(run(&ed, &missing));
    assert!(
        refused.contains("cannot be resolved on devbox"),
        "{refused}"
    );
    // From the home, even inside the root trusted by its absolute name: still refused by
    // its text, never run on it (R192's "never passed on with its text trusted alone").
    assert_eq!(host.read("/ran"), "", "it ran");
    let refused = refused_or_failed(run(&ed, "/ssh:me@devbox:~/repo"));
    assert!(refused.contains("not trusted"), "{refused}");
    // By its absolute name it runs, in the directory the host resolves.
    let ran = run(&ed, REPO).unwrap();
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        host.read("/ran").contains("/home/me/repo"),
        "{}",
        host.read("/ran")
    );
    nothing_ran_here(&here);
}

/// `terminal-run` on a host: the directory its command line runs code from is resolved on
/// the host before the session is created, and a link out of a trusted root starts nothing
/// (R192, D70).
// spec: platform/remote-files#R192
#[test]
fn terminal_run_on_a_host_is_trusted_where_the_host_resolves_its_directory() {
    let host = Host::start("term-link");
    std::fs::create_dir_all(host.path("/elsewhere")).unwrap();
    std::os::unix::fs::symlink("../../../elsewhere", host.path("/home/me/repo/out")).unwrap();
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let out = format!("{REPO}/out");
    // Its text is under the trusted root: the editor's own check passes.
    let run = ed.terminal_run("make test", Some(&out), None).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| ed
            .message()
            .is_some_and(|m| m.contains("not started"))),
        "{:?} {:?}",
        ed.message(),
        ed.message_log()
    );
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("not trusted"), "{said}");
    assert!(said.contains("/elsewhere"), "{said}");
    assert!(
        text(&ed, run).contains("[Not started: "),
        "{}",
        text(&ed, run)
    );
    assert_eq!(ed.terminal_exit(run), Some(None));
    nothing_ran_here(&here);
}

/// A terminal on a host passes the choke point as one here does: the policy, the grants and
/// the principal see it, and a refusal starts nothing there (R176, D54).
// spec: platform/remote-files#R176, security/broker#R77
#[test]
fn a_terminal_on_a_host_passes_the_choke_point() {
    use edom_core::process::{ProcessError, ProcessRequest};
    let host = Host::start("term-check");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    /// What the policy saw: the program, its directory, where its code is from, for whom.
    type Seen = (String, Option<PathBuf>, Option<PathBuf>, String);
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    ed.set_process_policy(Some(Arc::new(
        move |request: &ProcessRequest<'_>| -> Result<(), ProcessError> {
            log.lock().unwrap().push((
                request.command.program.clone(),
                request.command.dir.clone(),
                request.command.code_from.clone(),
                request.principal.to_string(),
            ));
            Err(ProcessError::new(ProcessErrorKind::Denied, "not this one"))
        },
    )));
    let terminals = ed.terminals().len();
    let refused = ed.terminal_run("make test", None, None).unwrap_err();
    assert_eq!(refused.message, "not this one");
    let refused = ed.open_terminal(None, Some("*remote shell*")).unwrap_err();
    assert_eq!(refused.message, "not this one");
    assert_eq!(ed.terminals().len(), terminals, "a terminal was made");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    let src = PathBuf::from("/ssh:me@devbox:/home/me/repo/src");
    // terminal-run runs the host's code; a shell alone runs none.
    assert_eq!(seen[0].1.as_ref(), Some(&src), "{seen:?}");
    assert_eq!(seen[0].2.as_ref(), Some(&src), "{seen:?}");
    assert_eq!(seen[1].1.as_ref(), Some(&src), "{seen:?}");
    assert_eq!(seen[1].2, None, "{seen:?}");
    assert!(seen.iter().all(|s| s.3.contains("terminal")), "{seen:?}");
    nothing_ran_here(&here);
}

/// A login shell that never ends (a `.profile` that starts a daemon holding its output)
/// costs one connect timeout, once for the connection: programs then start with no `PATH`
/// of its (R182, D59).
// spec: platform/remote-files#R182
#[test]
fn the_login_shells_path_is_waited_for_within_the_timeout_once() {
    let host = Host::start("own-path");
    host.write("/home/me/repo/a.txt", "a\n");
    host.program("hang-shell", "echo ran >> ROOT/shells; exec sleep 30");
    host.program("git", "echo \"$PATH\"");
    *host.shell.lock().unwrap() = Some("/usr/bin/hang-shell".to_owned());
    let (mut ed, woken, _) = editor(&host);
    let here = Arc::new(MemProcesses::new());
    ed.set_process_runner(here.clone());
    ed.set_setting("tramp-connection-timeout", Value::Int(2))
        .unwrap();
    ed.set_setting(
        "tramp-remote-path",
        Value::List(vec![
            Value::Str("tramp-own-remote-path".into()),
            Value::Str("tramp-default-remote-path".into()),
        ]),
    )
    .unwrap();
    let buffer = open(&mut ed, &woken, "/ssh:devbox:/home/me/repo/a.txt");
    // The settings reach the hub as a program for the buffer is started.
    let _ = ed.process_directory(buffer);
    let processes = ed.broker().processes().clone();
    let started = Instant::now();
    let runs: Vec<_> = (0..3)
        .map(|_| {
            let processes = processes.clone();
            std::thread::spawn(move || {
                let mut child = processes
                    .spawn_as(
                        &ProcessCommand::new("git").dir(REPO),
                        &Principal::Core("vc"),
                    )
                    .unwrap();
                let mut out = String::new();
                child.output.read_to_string(&mut out).unwrap();
                child.handle.wait();
                out
            })
        })
        .collect();
    for run in runs {
        let out = run.join().unwrap();
        assert_eq!(out.trim(), "/usr/bin:/bin", "{out}");
    }
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
    // One login shell for the connection, not one per program.
    assert_eq!(
        host.read("/shells").lines().count(),
        1,
        "{}",
        host.read("/shells")
    );
}

// spec: platform/remote-files#R115
#[test]
fn a_guarded_package_runs_nothing_on_a_host() {
    let host = Host::start("guarded");
    host.write("/home/me/repo/a", "a\n");
    host.program("git", "echo ran > ROOT/ran");
    let (mut ed, woken, _) = editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let principal = Principal::lisp("someones-package", None);
    let error = ed
        .start_process(&ProcessCommand::new("git").dir(REPO), &principal)
        .expect_err("refused");
    assert!(
        error.message.contains("another machine"),
        "{}",
        error.message
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(!host.path("/ran").exists());
}

// ----- version control's files on a host (remote vc gaps, decision 0174) ----------------------

/// Remote control's `open` of a remote name, sent through its socket, holds the buffer it
/// makes as a local open does: not a recent file until the owner acts in it, and code held
/// (spec/platform/remote-control.md D34, remote-files D78).
// spec: platform/remote-control#R121, platform/remote-files#R128
#[test]
fn remote_controls_open_of_a_remote_file_is_held() {
    let host = Host::start("rc-open");
    host.write("/home/me/repo/a", "a\n");
    host.write("/home/me/repo/b", "b\n");
    let (mut ed, woken, _) = editor(&host);
    // The owner's own open brings the connection up.
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    let dir = edom_test_support::TempDir::new("rc-open-socket");
    let rc = dir.path().join("rc");
    ed.set_remote_control_dir(Some(rc.clone()));
    ed.set_remote_control(true).unwrap();
    let recent_before = ed.recent_files().len();
    let (send, answer) = channel();
    std::thread::spawn(move || {
        let params = edom_core::remote_json!({"path": "/ssh:devbox:~/repo/b"});
        let _ = send.send(edom_core::remote_control_call(
            &rc,
            "open",
            params,
            Duration::from_secs(30),
        ));
    });
    let started = Instant::now();
    let answer = loop {
        while let Some(_work) = ed.remote_control_next() {}
        ed.poll_background();
        if let Ok(answer) = answer.try_recv() {
            break answer.expect("an answer");
        }
        assert!(started.elapsed() < Duration::from_secs(30), "no answer");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(answer["ok"], edom_core::remote_json!(true), "{answer}");
    let opened = ed.current_buffer();
    assert!(ed.remote_control_holds(opened), "the buffer is held");
    assert_eq!(
        ed.recent_files().len(),
        recent_before,
        "not a recent file yet"
    );
}
