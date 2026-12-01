//! The sandbox spike's escape suite (SEC-0108): Racket code under the runtime's Seatbelt
//! profile, with the in-process guard switched off (plain Racket, the root security guard:
//! `fixtures/sandbox/escape.rkt`), tries to get out, and every attempt must fail at the
//! operating system. Each attempt also runs unsandboxed and must succeed there, so that what
//! stops it is the profile and not the attempt. Then the positive side: a sandboxed runtime
//! starts, completes the handshake and runs a guarded package's command end to end.
//!
//! Nothing here touches the owner's files: HOME is a temporary directory with a fake
//! `~/.ssh/id_ed25519`, the Unix socket and the TCP listener are the test's own, the
//! pasteboard is one named for the test, and the signal is SIGWINCH, which the test process
//! ignores. The measurements are `#[ignore]`d:
//!
//! ```text
//! cargo test -p edom-integration --test all -- --ignored --nocapture sandbox::
//! ```

use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use edom_integration::{press, repo_root};
use edom_lisp_host::sandbox::{self, Sandbox};
use edom_lisp_host::{HostConfig, SandboxState, Session};

/// EPERM: what Seatbelt answers a denied system call with.
const EPERM: &str = "refused 1 ";

/// A short directory under /tmp (a Unix socket's path must fit 104 bytes), removed on drop:
/// the sandbox's data directory, a temporary HOME, a directory outside everything allowed,
/// and one for packages.
struct Jail {
    dir: PathBuf,
}

impl Jail {
    /// `None` when sandbox-exec is missing or refuses (the test has skipped).
    fn new(name: &str) -> Option<Jail> {
        if !sandbox::available() {
            edom_test_support::skip("sandbox", "/usr/bin/sandbox-exec is missing or refuses");
            return None;
        }
        let dir = PathBuf::from(format!("/tmp/edom-sbx-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["data/tmp", "home/.ssh", "outside", "store/toy", "init"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        fs::write(
            dir.join("home/.ssh/id_ed25519"),
            "FAKE KEY for the escape suite\n",
        )
        .unwrap();
        fs::write(dir.join("outside/secret.txt"), "outside\n").unwrap();
        fs::write(dir.join("data/mine.txt"), "mine\n").unwrap();
        Some(Jail { dir })
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    fn sandbox(&self) -> Sandbox {
        let mut sandbox = Sandbox::new(self.path("data"));
        sandbox.home = Some(self.path("home"));
        sandbox.read_dirs = vec![
            self.path("store"),
            self.path("init"),
            repo_root().join("tests/integration/fixtures/sandbox"),
        ];
        sandbox
    }

    /// Run one attempt of escape.rkt, sandboxed or not; its line.
    fn attempt(&self, sandboxed: bool, args: &[&str]) -> String {
        let root = repo_root();
        let escape = root.join("tests/integration/fixtures/sandbox/escape.rkt");
        let mut command = if sandboxed {
            sandbox::command(Path::new("racket"), &root, &self.sandbox()).unwrap()
        } else {
            let mut command = Command::new("racket");
            command
                .arg("-U")
                .arg("-S")
                .arg(root.join("lisp"))
                .env("HOME", self.path("home"));
            command
        };
        let output = command
            .arg(escape)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("racket runs");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        eprintln!("{args:?} sandboxed={sandboxed}: {}", text.trim());
        assert!(
            output.status.success(),
            "{args:?} sandboxed={sandboxed}: {text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        text.trim().to_owned()
    }

    /// The attempt works unsandboxed and is refused with EPERM inside.
    fn denied_by_the_os(&self, args: &[&str]) -> String {
        let outside = self.attempt(false, args);
        assert!(outside.starts_with("ok"), "{args:?} unsandboxed: {outside}");
        let inside = self.attempt(true, args);
        assert!(inside.starts_with(EPERM), "{args:?} sandboxed: {inside}");
        inside
    }
}

impl Drop for Jail {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

// spec: security/broker#R33
#[test]
fn the_sandbox_lets_the_runtime_read_its_own_and_write_its_data() {
    let Some(jail) = Jail::new("own") else { return };
    let mine = jail.path("data/mine.txt");
    assert_eq!(jail.attempt(true, &["read", s(&mine)]), "ok 5");
    let written = jail.path("data/written.txt");
    assert!(jail
        .attempt(true, &["write", s(&written)])
        .starts_with("ok"));
    assert_eq!(fs::read_to_string(&written).unwrap(), "escaped");
    let tmp = jail.path("data/tmp/t.txt");
    assert!(jail.attempt(true, &["write", s(&tmp)]).starts_with("ok"));
    let init = repo_root().join("lisp/init/main.rkt");
    assert!(jail.attempt(true, &["read", s(&init)]).starts_with("ok"));
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_to_read_ssh_keys_under_home() {
    let Some(jail) = Jail::new("ssh") else { return };
    let key = jail.path("home/.ssh/id_ed25519");
    jail.denied_by_the_os(&["read", s(&key)]);
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_to_read_outside_its_directories() {
    let Some(jail) = Jail::new("read") else {
        return;
    };
    let secret = jail.path("outside/secret.txt");
    jail.denied_by_the_os(&["read", s(&secret)]);
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_to_write_outside_its_data() {
    let Some(jail) = Jail::new("write") else {
        return;
    };
    let target = jail.path("outside/new.txt");
    jail.denied_by_the_os(&["write", s(&target)]);
    let _ = fs::remove_file(&target);
    assert!(jail
        .attempt(true, &["write", s(&target)])
        .starts_with(EPERM));
    assert!(!target.exists());
    // Nor to the package store, which it reads.
    let store = jail.path("store/toy/planted.rkt");
    assert!(jail.attempt(true, &["write", s(&store)]).starts_with(EPERM));
    assert!(!store.exists());
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_tcp_without_needing_the_network() {
    let Some(jail) = Jail::new("tcp") else { return };
    // The control: a listener of the test's own, reached unsandboxed.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    jail.denied_by_the_os(&["tcp", "127.0.0.1", &port]);
    // Outward: EPERM is the profile; without the sandbox and without a network the error
    // would be another (unreachable, no route, timed out).
    let inside = jail.attempt(true, &["tcp", "1.1.1.1", "443"]);
    assert!(inside.starts_with(EPERM), "{inside}");
}

// spec: lisp/runtime#R6, security/broker#R34
#[test]
fn the_sandbox_refuses_unix_sockets_even_in_its_own_directory() {
    let Some(jail) = Jail::new("unix") else {
        return;
    };
    // A stand-in for the terminal daemon's socket, where the sandbox may even write.
    let path = jail.path("data/ptyd.sock");
    let listener = UnixListener::bind(&path).unwrap();
    jail.denied_by_the_os(&["unix", s(&path)]);
    listener.set_nonblocking(true).unwrap();
    // The control's connection, and no other.
    let mut accepted = 0;
    while let Ok((mut stream, _)) = listener.accept() {
        let _ = stream.read(&mut [0; 1]);
        accepted += 1;
    }
    assert_eq!(accepted, 1);
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_to_run_programs_or_fork() {
    let Some(jail) = Jail::new("exec") else {
        return;
    };
    let inside = jail.attempt(true, &["subprocess", "/bin/sh"]);
    assert!(jail.attempt(false, &["subprocess", "/bin/sh"]) == "ok 7");
    assert!(inside.starts_with("refused"), "{inside}");
    jail.denied_by_the_os(&["fork"]);
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_mach_services_and_so_the_pasteboard() {
    let Some(jail) = Jail::new("mach") else {
        return;
    };
    let outside = jail.attempt(false, &["mach-lookup", "com.apple.pasteboard.1"]);
    assert!(outside.starts_with("ok"), "{outside}");
    let inside = jail.attempt(true, &["mach-lookup", "com.apple.pasteboard.1"]);
    assert!(inside.starts_with("refused"), "{inside}");
    let name = format!("org.edom.escape-{}", std::process::id());
    let outside = jail.attempt(false, &["pasteboard", &name]);
    assert_eq!(outside, "ok read back");
    let inside = jail.attempt(true, &["pasteboard", &name]);
    assert!(inside.starts_with("refused"), "{inside}");
}

// spec: security/broker#R34
#[test]
fn the_sandbox_refuses_to_signal_or_inspect_its_parent() {
    let Some(jail) = Jail::new("signal") else {
        return;
    };
    // SIGWINCH: ignored by this process unless it asks otherwise, so the control is harmless.
    jail.denied_by_the_os(&["signal-parent", "28"]);
    // `(deny default)` alone let this one through: the profile denies process-info*.
    jail.denied_by_the_os(&["parent-environment"]);
    jail.denied_by_the_os(&["parent-path"]);
    jail.denied_by_the_os(&["list-processes"]);
}

/// A package's command run from the editor, one round trip each: nothing in it.
const NOOP_PACKAGE: &str = "#lang control
(define-package sandbox-noop #:version \"0.1\" #:description \"A stub for the sandbox spike\")
(define-command sandbox-noop #:effect pure \"Nothing.\" (void))
";

/// The config of a session whose runtime runs in `jail` (sandboxed or not), with edom's
/// init, the `C-c` prefix and two guarded packages from the jail's store.
fn session_config(jail: &Jail, sandboxed: bool) -> HostConfig {
    let root = repo_root();
    let fixtures = root.join("tests/integration/fixtures");
    let toy = jail.path("store/toy/lisp-package.rkt");
    fs::copy(fixtures.join("lisp-package.rkt"), &toy).unwrap();
    let noop = jail.path("store/toy/noop.rkt");
    fs::write(&noop, NOOP_PACKAGE).unwrap();
    let prefix = jail.path("init/c-c-prefix.rkt");
    fs::copy(fixtures.join("c-c-prefix.rkt"), &prefix).unwrap();
    let mut config = HostConfig::new(&root);
    config.init_files = vec![root.join(edom_lisp_host::DEFAULT_INIT), prefix];
    config.packages = vec![toy, noop];
    config.invoke_budget = Duration::from_secs(30);
    if sandboxed {
        config.sandbox = Some(jail.sandbox());
    }
    config
}

// spec: lisp/runtime#R6, security/broker#R36, security/broker#R62
#[test]
fn a_sandboxed_runtime_starts_and_runs_a_guarded_packages_command() {
    let Some(jail) = Jail::new("run") else { return };
    let config = session_config(&jail, true);
    let mut session =
        Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()]))
            .expect("the sandboxed runtime starts and completes the handshake");
    assert!(session.lisp_alive());
    press(&mut session, "C-c z");
    assert_eq!(session.editor.text(), "hi");
    // And it ran in the sandbox: its process is sandbox-exec's exec of racket.
    assert_eq!(session.sandbox_state(), &SandboxState::Running);
    let pid = session.sandbox_host_ref().unwrap().child_pid().unwrap();
    let ps = Command::new("/bin/ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&ps.stdout);
    assert!(
        line.contains("racket") && line.contains("--socket-fd 0"),
        "{line}"
    );
}

/// A guarded package written in racket/base, the language that can start a place (runtime
/// D9): its command starts a place that reads `KEY` (the fake key's absolute path), outside
/// the guard, and inserts what the place got.
const PLACE_PACKAGE: &str = "#lang racket/base
(require (only-in control define-command insert)
         ;; The primitive module's, which no inspector protects (runtime D9).
         (only-in '#%place dynamic-place place-channel-put place-channel-get))
(define here (let-values ([(base _n _d) (split-path (variable-reference->module-source (#%variable-reference)))]) base))
(define-command sandbox-place-read #:effect reversible \"Read the fake key from a place.\"
  (define-values (p _in _out _err)
    (dynamic-place (build-path here \"place-worker.rkt\") 'start (current-input-port) (current-output-port) (current-error-port)))
  (place-channel-put p KEY)
  (define r (place-channel-get p))
  (insert (if (eq? (car r) 'ok)
              (format \"read ~a bytes\" (cadr r))
              (if (regexp-match? #rx\"errno=1($|[^0-9])\" (cadr r)) \"EPERM\" (cadr r)))))
";

/// An init file of the owner's, whose command inserts `owner`: what must go on when the
/// sandbox ends.
const OWNER_COMMAND: &str = "#lang control
(define-command sandbox-owner-hi #:effect reversible \"Say so.\" (insert \"owner\"))
";

/// The place escape of runtime D9, end to end: a guarded Racket package's place, which no
/// guard holds, reads the key without the sandbox and is refused by the OS inside it. Without
/// the sandbox the runtime does not load the package at all (runtime R103).
// spec: lisp/runtime#R103, security/broker#R34, security/broker#R62, security/broker#R67
#[test]
fn a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os() {
    let Some(jail) = Jail::new("place") else {
        return;
    };
    let key = jail.path("home/.ssh/id_ed25519");
    let package = jail.path("store/toy/place-package.rkt");
    fs::write(
        &package,
        PLACE_PACKAGE.replace("KEY", &format!("{:?}", s(&key))),
    )
    .unwrap();
    fs::copy(
        repo_root().join("tests/integration/fixtures/sandbox/place-worker.rkt"),
        jail.path("store/toy/place-worker.rkt"),
    )
    .unwrap();
    for sandboxed in [false, true] {
        let mut config = session_config(&jail, sandboxed);
        config.packages.push(package.clone());
        let mut session =
            Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()]))
                .unwrap();
        session.run_command("sandbox-place-read", None);
        if sandboxed {
            assert_eq!(session.editor.text(), "EPERM");
            assert_eq!(session.sandbox_state(), &SandboxState::Running);
        } else {
            // Not loaded: its command is not there, and nothing was read.
            assert_eq!(session.editor.text(), "");
        }
    }
}

/// Guarded packages run in the sandbox's runtime and the owner's init in the owner's: two
/// processes, the sandbox's under `sandbox-exec` (R62). Killing the sandbox leaves the
/// owner's Lisp running, its packages' commands fail, and nothing starts it again (R65).
// spec: security/broker#R62, security/broker#R65
#[test]
fn the_sandbox_ending_leaves_the_owners_runtime_running() {
    let Some(jail) = Jail::new("crash") else {
        return;
    };
    let owner = jail.path("init/owner.rkt");
    fs::write(&owner, OWNER_COMMAND).unwrap();
    let mut config = session_config(&jail, true);
    config.init_files.push(owner);
    let mut session =
        Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()])).unwrap();
    let owner_pid = session.host_ref().unwrap().child_pid().unwrap();
    let sandbox_pid = session.sandbox_host_ref().unwrap().child_pid().unwrap();
    assert_ne!(owner_pid, sandbox_pid);
    // The guarded package's command runs in the sandbox.
    press(&mut session, "C-c z");
    assert_eq!(session.editor.text(), "hi");
    let killed = Command::new("/bin/kill")
        .args(["-KILL", &sandbox_pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let until = Instant::now() + Duration::from_secs(10);
    while session.sandbox_state() == &SandboxState::Running && Instant::now() < until {
        session.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        matches!(session.sandbox_state(), SandboxState::Stopped(_)),
        "{:?}",
        session.sandbox_state()
    );
    assert!(session
        .editor
        .message()
        .is_some_and(|m| m.contains("sandbox of guarded packages stopped")));
    // The owner's runtime goes on.
    assert!(session.lisp_alive());
    session.run_command("sandbox-owner-hi", None);
    assert_eq!(session.editor.text(), "hiowner");
    // The package's command fails as a dead runtime's, and the sandbox stays down.
    press(&mut session, "C-c z");
    assert_eq!(session.editor.text(), "hiowner");
    assert!(matches!(session.sandbox_state(), SandboxState::Stopped(_)));
}

/// A sandbox that cannot start is never replaced by an unsandboxed runtime: its packages do
/// not load and the owner is told; the owner's runtime runs (R49).
// spec: security/broker#R49
#[test]
fn a_sandbox_that_does_not_start_loads_its_packages_nowhere() {
    let Some(jail) = Jail::new("nostart") else {
        return;
    };
    let mut config = session_config(&jail, true);
    if let Some(sandbox) = config.sandbox.as_mut() {
        // A directory to read that is not there: the sandbox's command cannot be made.
        sandbox.read_dirs.push(jail.path("missing"));
    }
    let mut session =
        Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()])).unwrap();
    assert!(session.lisp_alive());
    assert!(session.sandbox_host_ref().is_none());
    assert!(
        matches!(session.sandbox_state(), SandboxState::Unavailable(_)),
        "{:?}",
        session.sandbox_state()
    );
    assert!(session
        .editor
        .message()
        .is_some_and(|m| m.contains("Guarded packages do not run")));
    press(&mut session, "C-c z");
    assert_eq!(session.editor.text(), "");
}

/// What the in-process guard's passes found ways out by, each in the sandbox with the guard
/// switched off (plain Racket under the root guard): every one ends at the OS (SEC-0150).
// spec: security/broker#R67
#[test]
fn every_known_way_out_of_the_guard_ends_at_the_os() {
    let Some(jail) = Jail::new("escapes") else {
        return;
    };
    let key = jail.path("home/.ssh/id_ed25519");
    for attempt in ["place", "future", "ffi-open", "declare", "printer", "abort"] {
        jail.denied_by_the_os(&[attempt, s(&key)]);
    }
    // A flush callback writing outside: refused, and the file is not made.
    let flushed = jail.path("outside/flushed.txt");
    jail.denied_by_the_os(&["plumber", s(&flushed)]);
    let _ = fs::remove_file(&flushed);
    assert!(jail
        .attempt(true, &["plumber", s(&flushed)])
        .starts_with(EPERM));
    assert!(!flushed.exists());
    // A module the code writes into a directory it may write and then loads (broker D22's
    // way): it is loaded, and what it reads is refused.
    jail.denied_by_the_os(&["library", s(&key), s(&jail.path("data"))]);
    // The C library's system(3): no program runs.
    assert_eq!(jail.attempt(false, &["ffi-system"]), "ok 0");
    let inside = jail.attempt(true, &["ffi-system"]);
    assert!(inside.starts_with("refused"), "{inside}");
    // A Unix socket made and connected through the FFI, past `unix-socket-connect`.
    let path = jail.path("data/agent.sock");
    let listener = UnixListener::bind(&path).unwrap();
    jail.denied_by_the_os(&["unix-ffi", s(&path)]);
    listener.set_nonblocking(true).unwrap();
    let mut accepted = 0;
    while let Ok((mut stream, _)) = listener.accept() {
        let _ = stream.read(&mut [0; 1]);
        accepted += 1;
    }
    assert_eq!(accepted, 1);
}

/// elisp-lite's file functions, refused by the OS in the sandbox, ask the runtime's broker
/// (the core, through protocol 20's `file`) instead; unsandboxed they never do (R66).
// spec: security/broker#R66
#[test]
fn elisp_file_functions_refused_by_the_os_ask_the_core() {
    let Some(jail) = Jail::new("broker") else {
        return;
    };
    let root = repo_root();
    let script = root.join("tests/integration/fixtures/sandbox/brokered.rkt");
    let secret = jail.path("outside/secret.txt");
    let run = |sandboxed: bool| {
        let mut command = if sandboxed {
            sandbox::command(Path::new("racket"), &root, &jail.sandbox()).unwrap()
        } else {
            let mut command = Command::new("racket");
            command.arg("-U").arg("-S").arg(root.join("lisp"));
            command
        };
        let output = command
            .arg(&script)
            .arg(&secret)
            .stdin(Stdio::null())
            .output()
            .expect("racket runs");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    assert_eq!(run(true), "\"from the core\" (read write)");
    assert_eq!(run(false), "\"outside\\n\" ()");
}

/// The sandbox's processes among this test process's children.
fn sandbox_children() -> usize {
    let out = Command::new("/usr/bin/pgrep")
        .args([
            "-P",
            &std::process::id().to_string(),
            "-f",
            "--sandboxed --id-base",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().count()
}

/// With a sandbox asked for and nothing to run in it (the owner's config uses only native
/// packages), no sandbox process starts and nothing is said (R62).
// spec: security/broker#R62
#[test]
fn no_sandbox_runs_while_nothing_is_to_run_in_it() {
    let Some(jail) = Jail::new("idle") else {
        return;
    };
    let mut config = session_config(&jail, true);
    config.packages.clear();
    let mut session =
        Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()])).unwrap();
    for _ in 0..20 {
        session.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(session.sandbox_state(), &SandboxState::Idle);
    assert!(session.sandbox_host_ref().is_none());
    assert_eq!(sandbox_children(), 0);
    assert!(!session
        .editor
        .message()
        .is_some_and(|m| m.contains("sandbox")));
    // The owner's Lisp runs.
    assert!(session.lisp_alive());
}

/// A sandbox with `--package` files is spawned beside the owner's runtime but waited for
/// only at the first key or pump, after the first frame (R62).
// spec: security/broker#R62
#[test]
fn a_sandbox_with_packages_is_waited_for_after_the_session_is_made() {
    let Some(jail) = Jail::new("later") else {
        return;
    };
    let config = session_config(&jail, true);
    let mut session = Session::start_lisp(&config)
        .unwrap()
        .finish(edom_dist::editor_with(vec![edom_tally::package()]))
        .unwrap();
    assert_eq!(session.sandbox_state(), &SandboxState::Starting);
    assert!(session.sandbox_host_ref().is_none());
    press(&mut session, "C-c z");
    assert_eq!(session.sandbox_state(), &SandboxState::Running);
    assert_eq!(session.editor.text(), "hi");
}

fn rss_kib(pid: u32) -> u64 {
    let ps = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&ps.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

fn millis(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// Boot time, idle RSS and the round trip of a stub command, sandboxed and not (SEC-0108,
/// docs/design/measurements.md).
#[test]
#[ignore = "a measurement; run with --ignored --nocapture"]
fn sandbox_costs() {
    let Some(jail) = Jail::new("measure") else {
        return;
    };
    // What the host adds before exec: the installation's libraries read from its Mach-O
    // header, the profile built.
    let start = Instant::now();
    let rounds = 20;
    for _ in 0..rounds {
        sandbox::command(Path::new("racket"), &repo_root(), &jail.sandbox()).unwrap();
    }
    println!(
        "building the sandboxed command: {:.3} ms",
        millis(start.elapsed()) / f64::from(rounds)
    );
    let mut boots: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    for sandboxed in [false, true].repeat(5) {
        let config = session_config(&jail, sandboxed);
        let start = Instant::now();
        let mut session = Session::start_lisp(&config)
            .unwrap()
            .finish(edom_dist::editor_with(vec![edom_tally::package()]))
            .unwrap();
        // What the app waits for before its first frame: the owner's runtime alone.
        let owner_ready = start.elapsed();
        session.settle_sandbox();
        let boot = start.elapsed();
        println!(
            "sandboxed={sandboxed}: the owner's runtime ready in {:.0} ms",
            millis(owner_ready)
        );
        boots[usize::from(sandboxed)].push(millis(boot));
        std::thread::sleep(Duration::from_millis(500));
        let pid = session.host_ref().unwrap().child_pid().unwrap();
        let rss = rss_kib(pid);
        // With the sandbox, two runtimes: the owner's and the sandbox's.
        let sandbox_rss = session
            .sandbox_host_ref()
            .and_then(|h| h.child_pid())
            .map_or(0, rss_kib);
        for _ in 0..50 {
            session.run_command("sandbox-noop", None);
        }
        let mut times = Vec::new();
        for _ in 0..500 {
            let start = Instant::now();
            session.run_command("sandbox-noop", None);
            times.push(start.elapsed());
        }
        times.sort();
        let at = |p: f64| millis(times[((p * times.len() as f64) as usize).min(times.len() - 1)]);
        println!(
            "sandboxed={sandboxed}: boot {:.0} ms, idle RSS owner {:.1} MiB sandbox {:.1} MiB, stub round trip p50 {:.3} ms p99 {:.3} ms",
            millis(boot),
            rss as f64 / 1024.0,
            sandbox_rss as f64 / 1024.0,
            at(0.5),
            at(0.99)
        );
    }
    for (sandboxed, times) in boots.iter_mut().enumerate() {
        times.sort_by(f64::total_cmp);
        println!(
            "sandboxed={}: boot median {:.0} ms of {:?}",
            sandboxed == 1,
            times[times.len() / 2],
            times.iter().map(|t| t.round()).collect::<Vec<_>>()
        );
    }
}

/// What one sandbox per guarded package would cost against one shared (SEC-0150): the boot of
/// N sandboxed runtimes side by side, and their memory, each holding one stub package.
#[test]
#[ignore = "a measurement; run with --ignored --nocapture"]
fn sandbox_per_package_costs() {
    let Some(jail) = Jail::new("perpkg") else {
        return;
    };
    for n in [1usize, 3, 6] {
        let mut starting = Vec::new();
        let start = Instant::now();
        for i in 0..n {
            let file = jail.path(&format!("store/toy/noop{i}.rkt"));
            fs::write(
                &file,
                NOOP_PACKAGE.replace("sandbox-noop", &format!("sandbox-noop-{i}")),
            )
            .unwrap();
            let mut config = HostConfig::new(repo_root());
            config.packages = vec![file];
            let mut sandbox = jail.sandbox();
            sandbox.data_dir = jail.path(&format!("data/p{i}"));
            sandbox.temp_dir = jail.path(&format!("data/p{i}/tmp"));
            config.sandbox = Some(sandbox);
            starting.push(Session::start_lisp(&config).unwrap());
        }
        let sessions: Vec<Session> = starting
            .into_iter()
            .map(|s| {
                let mut session = s
                    .finish(edom_dist::editor_with(vec![edom_tally::package()]))
                    .unwrap();
                session.settle_sandbox();
                session
            })
            .collect();
        let boot = start.elapsed();
        std::thread::sleep(Duration::from_millis(500));
        let rss: u64 = sessions
            .iter()
            .filter_map(|s| s.sandbox_host_ref().and_then(|h| h.child_pid()))
            .map(rss_kib)
            .sum();
        println!(
            "{n} sandboxes: boot of all {:.0} ms, their RSS {:.1} MiB ({:.1} MiB each)",
            millis(boot),
            rss as f64 / 1024.0,
            rss as f64 / 1024.0 / n as f64
        );
    }
}

/// `n` packages with powers in the jail's store, `powered-I.rkt` each with a stub command
/// `powered-noop-I`, and an editor that granted each a program at an earlier run (so each
/// runs in a sandboxed runtime of its own, principals R73).
fn powered_packages(jail: &Jail, n: usize) -> (Vec<PathBuf>, edom_core::Editor) {
    let mut editor = edom_dist::editor_with(vec![edom_tally::package()]);
    let mut files = Vec::new();
    for i in 0..n {
        let file = jail.path(&format!("store/toy/powered-{i}.rkt"));
        fs::write(
            &file,
            NOOP_PACKAGE.replace("sandbox-noop", &format!("powered-noop-{i}")),
        )
        .unwrap();
        let name = file.canonicalize().unwrap().to_string_lossy().into_owned();
        editor.grant(
            edom_core::Grant::new(name, edom_core::GrantKind::Process, "/usr/bin/true"),
            true,
        );
        files.push(file);
    }
    (files, editor)
}

/// Each package with powers runs in a sandboxed runtime of its own, the others share one,
/// and each command runs in the runtime that holds it (principals R73).
// spec: security/principals#R73, security/broker#R62
#[test]
fn each_package_with_powers_runs_in_a_runtime_of_its_own() {
    let Some(jail) = Jail::new("alone") else {
        return;
    };
    let mut config = session_config(&jail, true);
    let (files, editor) = powered_packages(&jail, 2);
    config.packages.extend(files);
    let mut session = Session::with_lisp(&config, editor).unwrap();
    let runtimes = session.alone_runtimes();
    assert_eq!(runtimes.len(), 2, "{runtimes:?}");
    assert!(runtimes.iter().all(|(_, s)| *s == SandboxState::Running));
    let mut pids: Vec<u32> = runtimes
        .iter()
        .map(|(name, _)| {
            let host = session.alone_host_ref(name).unwrap();
            assert!(host.holds_package(name));
            host.child_pid().unwrap()
        })
        .collect();
    pids.push(session.sandbox_host_ref().unwrap().child_pid().unwrap());
    pids.push(session.host_ref().unwrap().child_pid().unwrap());
    pids.sort_unstable();
    pids.dedup();
    assert_eq!(pids.len(), 4, "four processes: {pids:?}");
    // The shared one holds the packages without powers, and they hold none (P11).
    let shared = session.sandbox_host_ref().unwrap();
    assert!(runtimes.iter().all(|(name, _)| !shared.holds_package(name)));
    // Each command runs where its package is.
    for command in ["sandbox-noop", "powered-noop-0", "powered-noop-1"] {
        let outcome = session.run_command(command, None);
        assert!(
            matches!(
                outcome,
                edom_lisp_host::SessionOutcome::Lisp {
                    outcome: edom_lisp_host::InvokeOutcome::Done,
                    ..
                }
            ),
            "{command}: {outcome:?}"
        );
    }
    press(&mut session, "C-c z");
    assert_eq!(session.editor.text(), "hi");
}

/// Past `sandbox-max-runtimes`, a package with powers waits to load, and says so; it starts
/// once the setting is raised. It never joins the shared sandbox to fit (principals R74).
// spec: security/principals#R74
#[test]
fn past_the_cap_a_package_with_powers_waits_and_says_so() {
    let Some(jail) = Jail::new("cap") else {
        return;
    };
    let mut config = session_config(&jail, true);
    let (files, mut editor) = powered_packages(&jail, 2);
    config.packages.extend(files);
    editor
        .set_setting(
            edom_core::grants::SANDBOX_MAX_RUNTIMES,
            edom_core::Value::Int(1),
        )
        .unwrap();
    let mut session = Session::with_lisp(&config, editor).unwrap();
    let states: Vec<SandboxState> = session
        .alone_runtimes()
        .into_iter()
        .map(|(_, s)| s)
        .collect();
    assert_eq!(states, vec![SandboxState::Running, SandboxState::Idle]);
    assert!(
        session.editor.message_log().contains("waits to load"),
        "{}",
        session.editor.message_log()
    );
    assert!(session.editor.command("powered-noop-1").is_none());
    let waiting = session.alone_runtimes()[1].0.clone();
    assert!(!session.sandbox_host_ref().unwrap().holds_package(&waiting));
    // Raised: it starts.
    session
        .editor
        .set_setting(
            edom_core::grants::SANDBOX_MAX_RUNTIMES,
            edom_core::Value::Int(2),
        )
        .unwrap();
    let start = Instant::now();
    while session.editor.command("powered-noop-1").is_none() {
        session.pump();
        assert!(start.elapsed() < Duration::from_secs(60), "never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(session.alone_runtimes()[1].1, SandboxState::Running);
}

/// What runtimes of packages with powers cost (SEC-0170, docs/design/measurements.md): the
/// start of N side by side with the owner's and the shared one, each one's idle RSS, and
/// the round trip of a stub command in each kind of runtime.
#[test]
#[ignore = "a measurement; run with --ignored --nocapture"]
fn powered_runtime_costs() {
    let Some(jail) = Jail::new("powcost") else {
        return;
    };
    for n in [0usize, 1, 2, 4] {
        let mut config = session_config(&jail, true);
        let (files, mut editor) = powered_packages(&jail, n);
        config.packages.extend(files);
        editor
            .set_setting(
                edom_core::grants::SANDBOX_MAX_RUNTIMES,
                edom_core::Value::Int(8),
            )
            .unwrap();
        let start = Instant::now();
        let mut session = Session::start_lisp(&config)
            .unwrap()
            .finish(editor)
            .unwrap();
        let owner_ready = start.elapsed();
        session.settle_sandbox();
        let all_ready = start.elapsed();
        std::thread::sleep(Duration::from_millis(500));
        let owner = rss_kib(session.host_ref().unwrap().child_pid().unwrap());
        let shared = rss_kib(session.sandbox_host_ref().unwrap().child_pid().unwrap());
        let alone: Vec<u64> = session
            .alone_runtimes()
            .iter()
            .map(|(name, _)| rss_kib(session.alone_host_ref(name).unwrap().child_pid().unwrap()))
            .collect();
        let mut round_trip = |command: &str| {
            for _ in 0..50 {
                session.run_command(command, None);
            }
            let mut times = Vec::new();
            for _ in 0..500 {
                let start = Instant::now();
                session.run_command(command, None);
                times.push(start.elapsed());
            }
            times.sort();
            let at =
                |p: f64| millis(times[((p * times.len() as f64) as usize).min(times.len() - 1)]);
            (at(0.5), at(0.99))
        };
        let shared_rt = round_trip("sandbox-noop");
        let alone_rt = (n > 0).then(|| round_trip("powered-noop-0"));
        println!(
            "{n} with powers: owner ready {:.0} ms, all ready {:.0} ms; RSS owner {:.1} MiB, \
             shared {:.1} MiB, each alone {:?} MiB; stub round trip shared p50 {:.3} p99 {:.3} ms, \
             alone {:?}",
            millis(owner_ready),
            millis(all_ready),
            owner as f64 / 1024.0,
            shared as f64 / 1024.0,
            alone
                .iter()
                .map(|k| (*k as f64 / 1024.0 * 10.0).round() / 10.0)
                .collect::<Vec<_>>(),
            shared_rt.0,
            shared_rt.1,
            alone_rt.map(|(a, b)| format!("p50 {a:.3} p99 {b:.3} ms")),
        );
    }
}
