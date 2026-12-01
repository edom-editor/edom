//! A session's sandboxed runtimes of guarded packages (SEC-0150, SEC-0170): the one the
//! packages without powers share, and one for each package with powers
//! (spec/security/principals.md#R73). Each starts only when something is to run in it
//! (spec/security/broker.md#R62), is never replaced by an unsandboxed runtime (R49), and its
//! end ends no other runtime (R65).

use std::path::PathBuf;
use std::sync::mpsc;

use edom_core::{Editor, PackageLoad, WireError};

use crate::route::{Mail, Role};
use crate::{sandbox, HostConfig, HostError, LispHost, StartingHost, Waker};

/// How a sandboxed runtime of guarded packages is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxState {
    /// None was asked for ([`HostConfig::sandbox`] is `None`): guarded packages do not run
    /// (spec/security/principals.md#R70).
    Off,
    /// Asked for, with nothing to run in it yet, or (a package with powers' runtime) waiting
    /// for room under `sandbox-max-runtimes`: no process runs. It starts when the first
    /// package it is to hold loads (spec/security/broker.md#R62).
    Idle,
    /// Spawned and not yet connected and loaded: what it is to load waits for it.
    Starting,
    /// It runs.
    Running,
    /// It was asked for and did not start: why. The guarded packages it was to hold do not
    /// load (spec/security/broker.md#R49).
    Unavailable(String),
    /// It ran and ended: why. Its packages' commands fail until `restart-lisp`; it is not
    /// started again by itself (spec/security/broker.md#R65).
    Stopped(String),
}

/// A runtime started and not yet in the session.
pub(crate) enum Pending {
    /// Spawned with `--package` files to load: its handshake serves what they define, so
    /// it is finished on the editor's thread, at the first key or pump (after the first
    /// frame).
    Start(Box<StartingHost>),
    /// Spawned with nothing to load, for the first package that loads: it connects on a
    /// thread of its own and is taken when it is ready.
    Boot(mpsc::Receiver<Result<LispHost, HostError>>),
}

/// Why the sandbox cannot run here, if it cannot: `sandbox-exec` is missing or refuses.
pub(crate) fn sandbox_unavailable() -> Option<String> {
    (!sandbox::available())
        .then(|| format!("{} is missing or refuses a profile", sandbox::SANDBOX_EXEC))
}

/// A load sent to a runtime: as the package itself, or (`copy`) as the library of the
/// package with powers whose runtime it is (R73).
pub(crate) type Load = (PackageLoad, bool);

/// One sandboxed runtime of guarded packages.
pub(crate) struct Sandboxed {
    pub(crate) role: Role,
    /// The package with powers it is the runtime of; `None` for the shared one.
    pub(crate) package: Option<String>,
    /// Its side of the queues, kept until its host is made.
    pub(crate) mail: Option<Mail>,
    pub(crate) host: Option<LispHost>,
    pub(crate) pending: Option<Pending>,
    pub(crate) state: SandboxState,
    /// Loads that wait for it to be ready.
    pub(crate) loads: Vec<Load>,
    /// How it starts: the configuration with its `--package` files; `None` with no sandbox.
    pub(crate) config: Option<HostConfig>,
    /// The packages of its `--package` files, for the message if it does not start.
    pub(crate) files: Vec<String>,
    /// It was said to wait for room under `sandbox-max-runtimes`.
    pub(crate) said_waiting: bool,
}

impl Sandboxed {
    /// No sandbox: guarded packages do not run.
    pub(crate) fn off() -> Sandboxed {
        Sandboxed {
            role: Role::Sandbox,
            package: None,
            mail: None,
            host: None,
            pending: None,
            state: SandboxState::Off,
            loads: Vec::new(),
            config: None,
            files: Vec::new(),
            said_waiting: false,
        }
    }

    /// A runtime that starts with `config` (its `--package` files in it) when asked to.
    pub(crate) fn idle(
        role: Role,
        package: Option<String>,
        mail: Mail,
        config: HostConfig,
        files: Vec<String>,
    ) -> Sandboxed {
        Sandboxed {
            role,
            package,
            mail: Some(mail),
            host: None,
            pending: None,
            state: SandboxState::Idle,
            loads: Vec::new(),
            config: Some(config),
            files,
            said_waiting: false,
        }
    }

    /// A runtime already connected (fake peers in tests).
    pub(crate) fn running(role: Role, package: Option<String>, host: LispHost) -> Sandboxed {
        Sandboxed {
            role,
            package,
            mail: None,
            host: Some(host),
            pending: None,
            state: SandboxState::Running,
            loads: Vec::new(),
            config: None,
            files: Vec::new(),
            said_waiting: false,
        }
    }

    /// Whether it counts against `sandbox-max-runtimes`: starting or running.
    pub(crate) fn live(&self) -> bool {
        matches!(self.state, SandboxState::Starting | SandboxState::Running)
    }

    /// Whether it has something to start for.
    pub(crate) fn wanted(&self) -> bool {
        !self.files.is_empty() || !self.loads.is_empty()
    }

    /// How it is named in what is said.
    fn named(&self) -> String {
        match &self.package {
            Some(package) => format!("the runtime of {package}"),
            None => "the sandbox of guarded packages".to_owned(),
        }
    }

    /// Spawn it (it is idle): with `--package` files it is finished on the editor's thread
    /// at the next key or pump; with none it connects on a thread of its own.
    pub(crate) fn spawn(&mut self, editor: &mut Editor) {
        if self.state != SandboxState::Idle {
            return;
        }
        let (Some(config), Some(mail)) = (self.config.clone(), self.mail.clone()) else {
            return;
        };
        if let Some(why) = sandbox_unavailable() {
            self.failed(editor, why);
            return;
        }
        mail.join();
        let starting = match &self.package {
            Some(package) => LispHost::start_alone(&config, mail, package),
            None => LispHost::start_as(&config, mail),
        };
        let starting = match starting {
            Ok(starting) => starting,
            Err(error) => {
                self.failed(editor, error.to_string());
                return;
            }
        };
        self.state = SandboxState::Starting;
        if !config.packages.is_empty() {
            self.pending = Some(Pending::Start(Box::new(starting)));
            return;
        }
        let (send, ready) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("edom-sandbox-start".to_owned())
            .spawn(move || {
                let _ = send.send(starting.finish_bare());
            });
        match spawned {
            Ok(_) => self.pending = Some(Pending::Boot(ready)),
            Err(error) => self.failed(editor, error.to_string()),
        }
    }

    /// Finish a start with `--package` files, on the editor's thread.
    pub(crate) fn settle(&mut self, editor: &mut Editor, waker: Option<&Waker>) {
        if !matches!(self.pending, Some(Pending::Start(_))) {
            return;
        }
        let Some(Pending::Start(starting)) = self.pending.take() else {
            return;
        };
        match starting.finish(editor) {
            Ok(host) => self.take(editor, host, waker),
            Err(error) => self.failed(editor, error.to_string()),
        }
    }

    /// Take a runtime that started on a thread of its own, once it is ready.
    pub(crate) fn poll(&mut self, editor: &mut Editor, waker: Option<&Waker>) {
        let Some(Pending::Boot(ready)) = &self.pending else {
            return;
        };
        let got = match ready.try_recv() {
            Ok(got) => got,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(HostError::Handshake(format!(
                "the start of {} ended without a word",
                self.named()
            ))),
        };
        self.pending = None;
        match got {
            Ok(host) => self.take(editor, host, waker),
            Err(error) => self.failed(editor, error.to_string()),
        }
    }

    /// It is ready: it runs, and what waited for it is sent.
    fn take(&mut self, editor: &mut Editor, mut host: LispHost, waker: Option<&Waker>) {
        if let Some(waker) = waker {
            host.set_waker(waker.clone());
        }
        // In the order they came: a package's libraries before it.
        for (load, copy) in std::mem::take(&mut self.loads) {
            host.load_packages_as(editor, vec![load], copy);
        }
        self.host = Some(host);
        self.state = SandboxState::Running;
    }

    /// It did not start: say why, once, and refuse what waited for it (R49).
    pub(crate) fn failed(&mut self, editor: &mut Editor, why: String) {
        if let Some(mail) = &self.mail {
            mail.leave();
        }
        let mut named = self.files.clone();
        named.extend(
            self.loads
                .iter()
                .filter(|(_, copy)| !copy)
                .map(|(load, _)| load.name.clone()),
        );
        editor.set_message(match &self.package {
            None => unavailable_message(&why, &named),
            Some(package) => format!(
                "{package} does not run: its sandboxed runtime did not start: {why}; edom never \
                 runs it outside one"
            ),
        });
        self.state = SandboxState::Unavailable(why.clone());
        for (load, copy) in std::mem::take(&mut self.loads) {
            if copy {
                continue;
            }
            editor.package_loaded(
                &load.name,
                Err(WireError::new(
                    "load-failed",
                    format!("guarded packages run only in a sandboxed runtime: {why}"),
                )),
            );
        }
    }

    /// Send `loads` to it, or keep them until it is ready; `true` when it is idle and is to
    /// be started for them. A runtime that did not start, or ended, refuses them (R49, R65).
    pub(crate) fn load(&mut self, editor: &mut Editor, loads: Vec<Load>) -> bool {
        if loads.is_empty() {
            return false;
        }
        if let Some(host) = self
            .host
            .as_mut()
            .filter(|_| self.state == SandboxState::Running)
        {
            for (load, copy) in loads {
                host.load_packages_as(editor, vec![load], copy);
            }
            return false;
        }
        match &self.state {
            SandboxState::Idle | SandboxState::Starting => {
                self.loads.extend(loads);
                self.state == SandboxState::Idle
            }
            state => {
                let why = match state {
                    SandboxState::Unavailable(why) | SandboxState::Stopped(why) => why.clone(),
                    _ => format!("{} is not running", self.named()),
                };
                for (load, copy) in loads {
                    if copy {
                        continue;
                    }
                    editor.package_loaded(
                        &load.name,
                        Err(WireError::new(
                            "load-failed",
                            format!("guarded packages run only in a sandboxed runtime: {why}"),
                        )),
                    );
                }
                false
            }
        }
    }

    /// It has just been found dead: say so once, and route nothing more to it (R65). The
    /// owner's runtime goes on; nothing restarts it but `restart-lisp` and `reload-init`.
    /// Whether it ended now.
    pub(crate) fn notice_end(&mut self, editor: &mut Editor, mail: Option<&Mail>) -> bool {
        if self.state != SandboxState::Running {
            return false;
        }
        let Some(host) = self.host.as_ref() else {
            return false;
        };
        if host.is_alive() {
            return false;
        }
        let why = host
            .death_reason()
            .unwrap_or("its connection closed")
            .to_owned();
        self.state = SandboxState::Stopped(why.clone());
        if let Some(mail) = mail {
            mail.leave_role(self.role);
        }
        editor.set_message(match &self.package {
            None => format!(
                "The sandbox of guarded packages stopped ({why}); their commands do not run \
                 until restart-lisp. Your own Lisp goes on."
            ),
            Some(package) => format!(
                "The runtime of {package} stopped ({why}); its commands do not run until \
                 restart-lisp. Your own Lisp goes on."
            ),
        });
        true
    }
}

/// What the echo area says of a sandbox that did not start, with the packages that do not
/// load because of it (R49): said only on failure.
pub(crate) fn unavailable_message(why: &str, packages: &[String]) -> String {
    let named = match packages.is_empty() {
        true => String::new(),
        false => format!(" ({} not loaded)", packages.join(", ")),
    };
    format!(
        "Guarded packages do not run: the sandbox of guarded packages did not start: \
         {why}{named}; edom never runs them outside it"
    )
}

/// `name` as a file name: letters, digits, `-` and `_`, the rest `_`.
pub(crate) fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The configuration of the runtime of package `package`, which holds powers, from the
/// shared sandbox's `template`: a data directory of its own beside the sandbox's (no
/// package reads or plants another's files), named by the package and a digest of its
/// name, and its `--package` `files`.
pub(crate) fn alone_config(
    template: &HostConfig,
    package: &str,
    files: Vec<PathBuf>,
) -> HostConfig {
    let mut config = template.clone();
    config.packages = files;
    config.init_files.clear();
    if let Some(sb) = config.sandbox.as_mut() {
        let name = sb
            .data_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sandbox".to_owned());
        let digest = edom_core::sha256_hex(package.as_bytes());
        let mut short = safe_name(package);
        short.truncate(40);
        sb.data_dir = sb
            .data_dir
            .with_file_name(format!("{name}-pkg-{short}-{}", &digest[..12]));
        sb.temp_dir = sb.data_dir.join("tmp");
        crate::session::add_package_reads(
            sb,
            &config.packages,
            crate::session::home_dir().as_deref(),
        );
    }
    config
}
