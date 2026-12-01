//! The boundaries a guarded principal crosses, for the tests of the security rules
//! (spec/security/principals.md D28, decision SEC-0166): a rule about what a guarded
//! package or remote control may do is tested by having one do it through the boundary it
//! uses, never by naming the principal inside the core, which is where the host decides it.
//!
//! - [`guarded_session`], [`load_path_session`]: the real owner's runtime holding a guarded
//!   package, its code given as control Lisp: loaded with `--package`, or from a directory
//!   of the owner's (`use-package NAME #:load-path DIR`, broker R62) trusted by his typed
//!   answer. Its commands, hook functions, timers and threads make their requests through
//!   the Racket runtime and the Lisp host as they would in edom.
//! - [`Remote`]: remote control's socket in a private directory, its token read from
//!   there, and requests sent as a client sends them (`edom-ctl`'s calls), the session
//!   pumped until the answer comes.
//! - [`pump_until`], [`messages`], [`prompt`]: what the tests look at.
//!
//! A fake runtime (`edom_lisp_host::testing::FakePeer` over `LispHost`) is the boundary of
//! the host's unit tests; this module is for the real runtime.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use edom_core::{remote_control_call, RemoteJson as Json, Value};
use edom_lisp_host::{HostConfig, Session};

use crate::{example_init_files, press, repo_root, type_text, TempDir};

/// How long a test waits for anything.
pub const WAIT: Duration = Duration::from_secs(60);

/// Pump until `done` holds, or panic after [`WAIT`] saying `what`, the text and the log.
pub fn pump_until(session: &mut Session, what: &str, mut done: impl FnMut(&Session) -> bool) {
    let start = Instant::now();
    while !done(session) {
        session.pump();
        assert!(
            start.elapsed() < WAIT,
            "never: {what}\ntext: {:?}\nprompt: {:?}\n{}",
            session.editor.text(),
            prompt(session),
            messages(session)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Pump for `time` whatever happens.
pub fn pump_for(session: &mut Session, time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        session.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What `*Messages*` holds.
pub fn messages(session: &Session) -> String {
    session.editor.message_log()
}

/// The open prompt's text, as shown (a principal's says whose it is: `[NAME] ...`).
pub fn prompt(session: &Session) -> String {
    session
        .editor
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

/// A session with the real runtime, the default init, the examples, every package enabled,
/// `init` (control Lisp) as the owner's own init file, and `packages` (control Lisp files)
/// given with `--package`, guarded, in the owner's runtime; invoke budget `budget`.
pub fn session_with(tmp: &TempDir, init: &str, packages: &[PathBuf], budget: Duration) -> Session {
    session_prepared(tmp, init, packages, budget, |_| {})
}

/// [`session_with`], `prepare` done to the editor before the runtimes start (what the
/// owner granted at an earlier run, say).
pub fn session_prepared(
    tmp: &TempDir,
    init: &str,
    packages: &[PathBuf],
    budget: Duration,
    prepare: impl FnOnce(&mut edom_core::Editor),
) -> Session {
    let file = tmp.path().join("init.rkt");
    std::fs::write(&file, format!("#lang control\n{init}\n")).unwrap();
    let mut config = HostConfig::new(repo_root());
    config.init_files = example_init_files();
    config.init_files.push(file);
    config.packages = packages.to_vec();
    config.invoke_budget = budget;
    // Guarded packages run only in the sandbox, and remote control's eval in one of its
    // own (spec/security/principals.md#R70, R71); the sandbox reads the store.
    let store = tmp.path().join("store");
    config.sandbox = Some(crate::test_sandbox(
        "boundary",
        std::slice::from_ref(&store),
    ));
    let mut editor = crate::editor();
    editor.set_package_store(Some(store)).unwrap();
    // The tests' working directory, where a guarded program with no directory runs:
    // trusted, as a project edom was started in (broker D47).
    editor
        .trust_directory(&std::env::current_dir().unwrap(), false)
        .unwrap();
    prepare(&mut editor);
    let mut session = Session::with_lisp(&config, editor)
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    crate::example_config::enable_all_packages(&mut session.editor);
    crate::example_config::bind(&mut session.editor);
    session
}

/// Write guarded package `name` (control Lisp `code` after its `#lang` line and its
/// `define-package`) into its own directory below `tmp`; returns its file.
pub fn guarded_package(tmp: &TempDir, name: &str, code: &str) -> PathBuf {
    let dir = tmp.path().join("src").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{name}.rkt"));
    std::fs::write(
        &file,
        format!("#lang control\n(define-package {name} #:version \"1\")\n{code}\n"),
    )
    .unwrap();
    file
}

/// A session whose owner's runtime holds guarded package `name` (`code`, as for
/// [`guarded_package`]), loaded with `--package`: guarded code in the owner's runtime, as
/// a `#:load-path` package is (broker R62). `init` is the owner's init file.
pub fn guarded_session(
    tmp: &TempDir,
    name: &str,
    code: &str,
    init: &str,
    budget: Duration,
) -> Session {
    let file = guarded_package(tmp, name, code);
    session_with(tmp, init, &[file], budget)
}

/// As [`guarded_session`], the package holding `grants` from before the session starts, as
/// a package the owner granted something at an earlier run: a package with powers, which
/// runs in a sandboxed runtime of its own (spec/security/principals.md#R73).
pub fn powered_session(
    tmp: &TempDir,
    name: &str,
    code: &str,
    init: &str,
    budget: Duration,
    grants: &[(edom_core::GrantKind, &str)],
) -> Session {
    let file = guarded_package(tmp, name, code);
    // The name the runtime gives a `--package` file outside the repository: its path.
    let package = file.canonicalize().unwrap().to_string_lossy().into_owned();
    session_prepared(tmp, init, &[file], budget, |editor| {
        for (kind, target) in grants {
            editor.grant(
                edom_core::Grant::new(package.as_str(), *kind, *target),
                true,
            );
        }
    })
}

/// As [`guarded_session`], the package loaded the way the owner's init file loads one from
/// a directory of his: `use-package NAME #:load-path DIR #:demand #t`, trusted by his typed
/// `yes`. Returns once it has loaded.
pub fn load_path_session(
    tmp: &TempDir,
    name: &str,
    code: &str,
    init: &str,
    budget: Duration,
) -> Session {
    let file = guarded_package(tmp, name, code);
    let dir = file.parent().unwrap();
    let init = format!(
        "(use-package {name} #:load-path {:?} #:demand #t)\n{init}",
        dir.display()
    );
    let mut session = session_with(tmp, &init, &[], budget);
    pump_until(&mut session, "the trust question", |s| {
        prompt(s).starts_with(&format!("Trust package {name}"))
    });
    type_text(&mut session, "yes");
    press(&mut session, "RET");
    assert!(
        session.editor.package_trusted(name),
        "{}",
        messages(&session)
    );
    pump_until(&mut session, "the package loaded", |s| {
        s.editor
            .fetched_info(name)
            .is_some_and(|info| info.state == "loaded")
    });
    session
}

/// Remote control's socket, listening in a private directory, and a client of it.
pub struct Remote {
    pub dir: PathBuf,
}

impl Remote {
    /// Turn remote control on in `session`, in a directory below `tmp`, with
    /// `remote-control-reads` as `reads` (off by default, SEC-0104).
    pub fn listen(session: &mut Session, tmp: &TempDir, reads: bool) -> Remote {
        let dir = tmp.path().join("rc");
        session.editor.set_remote_control_dir(Some(dir.clone()));
        session
            .editor
            .set_setting("remote-control-mode", Value::Bool(true))
            .unwrap();
        assert!(session.editor.remote_control_socket().is_some());
        session
            .editor
            .package_set("remote-control", "reads", Value::Bool(reads))
            .unwrap();
        Remote { dir }
    }

    /// Send `method` with `params` from a client on a thread of its own; the answer comes
    /// on the receiver once the session has been pumped enough ([`Remote::wait`]).
    pub fn start(&self, method: &str, params: Json) -> Receiver<Result<Json, String>> {
        start_request(&self.dir, method, params)
    }

    /// Send `method` and pump `session` until it is answered.
    pub fn call(&self, session: &mut Session, method: &str, params: Json) -> Json {
        let answer = self.start(method, params);
        wait(session, &answer)
    }
}

fn start_request(dir: &Path, method: &str, params: Json) -> Receiver<Result<Json, String>> {
    let (send, receive) = channel();
    let dir = dir.to_owned();
    let method = method.to_owned();
    std::thread::spawn(move || {
        let _ = send.send(remote_control_call(&dir, &method, params, WAIT));
    });
    receive
}

/// Pump `session` until the request's answer comes.
pub fn wait(session: &mut Session, answer: &Receiver<Result<Json, String>>) -> Json {
    let deadline = Instant::now() + WAIT;
    loop {
        session.pump();
        if let Ok(answer) = answer.try_recv() {
            return answer.expect("an answer");
        }
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(2));
    }
}
