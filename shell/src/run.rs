//! The edom window's program: what `edom-shell` (the core alone) and a distribution's
//! binary (`edom_dist::main!`, the core and its packages) run, with the list of native
//! packages to register (decision 0182).

use std::process::ExitCode;
use std::time::Duration;

use crate::app::{self, BenchOptions, FrameHook, Options, Report};
use crate::stats::Summary;
use petra::root::{find_lisp_root, ROOT_ENV};
use petra::{
    Engine, FrameTiming, HostConfig, KeyChord, KeySeq, PresentMode, RenderTimings, Renderer,
    Session, StartingSession,
};

const USAGE: &str = "\
usage: edom-shell [options] [file...]

  file...                   files to open; the last one is shown

  --no-lisp                 do not start the Lisp runtime
  --dev-lisp                in an application bundle, run the checkout's Lisp
                            ($EDOM_ROOT) instead of the bundle's own; such a run, like a
                            scripted one, never opens the cookie jars with the Keychain's
                            key
  --emacs                   start with evil (vim-style modal editing) off, Emacs's
                            keys only; an init file's (evil-mode 1) or (evil-mode -1)
                            has the last word, and M-x evil-mode toggles it
  --exit-after-ms <N>       close the window N milliseconds after it first opened
  --titlebar                show macOS's title bar; without it the window has none
                            and the text reaches the top, the window buttons over
                            the top-left window (decision 0023)
  --vsync                   present in step with the display (FIFO) instead of
                            immediately; adds up to one refresh of latency
  --frame-log               print the timing of every frame to stderr
  --bench-keys <N>          inject N synthetic key chords, print a JSON summary of
                            input-to-present latency on stdout, and exit
  --bench-script \"<keys>\"   the chords to inject, in key syntax, cycled
                            (default: \"h e l l o SPC w o r l d RET\")
  --bench-interval-ms <N>   wait N ms after each frame before the next key
                            (default: inject as soon as the frame is presented)
                            Bench runs leave evil off, so the script types text.
  --no-session              do not restore the last session and do not save this one
  --safe                    start in safe mode (as with Option held at launch in a run
                            with a session, or after a start that did not reach its
                            first frame): the session is not restored until M-x
                            session-restore, and not saved over until then
  --no-ptyd                 run terminals' programs in edom, so that they end with it,
                            instead of in the daemon edom-ptyd, where they keep
                            running and are attached again at the next start
  --ptyd-dir <DIR>          the daemon's directory instead of
                            ~/Library/Application Support/edom/ptyd; a measured,
                            scripted or timed run has no daemon without it
  --remote-ptyd <COMMAND>   what terminal-remote runs on the other machine, `--mux`
                            after it (default: edom-ptyd, on the remote PATH)
  --session-file <PATH>     keep the session in PATH instead of
                            ~/Library/Application Support/edom/session.sexp; saved
                            files' undo histories go in undo-history/ beside it, and
                            a run without a session keeps none
  --no-web                  show web pages with the built-in renderer (HTML and CSS
                            only), not in the system's web view
  --web-ephemeral           keep the web views' cookies and site data in memory only:
                            no cookie jar is read or written
  --web-dir <PATH>          keep the profiles' encrypted cookie jars in PATH instead of
                            ~/Library/Application Support/edom/web
  --web-test-key <HEX>      for tests: seal the jars with this key (64 hexadecimal
                            digits) instead of the one in the Keychain
  --web-keep-site-data      keep the default profile's site data (local storage,
                            IndexedDB, ...) sealed in the web directory between runs,
                            as the owner's plain run does, in a run that is measured,
                            scripted or timed
  --trust-file <PATH>       keep the directories trusted to run code (trust-directory) in
                            PATH instead of ~/Library/Application Support/edom/trust;
                            a measured, scripted or timed run without it keeps them in
                            memory only. Nothing is trusted until the owner says so
  --package-dir <PATH>      keep the packages use-package fetches in PATH instead of
                            ~/Library/Application Support/edom/packages; a measured,
                            scripted or timed run without it fetches nothing
  --downloads-dir <PATH>    keep what web pages download in PATH instead of ~/Downloads;
                            a measured, scripted or timed run without it keeps none
  --history-file <PATH>     keep the browsing history in PATH instead of
                            ~/Library/Application Support/edom/history; a measured,
                            scripted or timed run without it keeps it in memory only
  --web-inspectable         let Safari's Web Inspector attach to the web views (off
                            otherwise); such a run, like a scripted one, never opens
                            the saved cookies with the Keychain's key
  --web-extension-apps <DIR>
                            for test scripts: look for Safari web extensions in the
                            applications in DIR instead of /Applications and
                            ~/Applications, and accept ones signed ad hoc
  --no-clipboard            keep the kill ring apart from the system clipboard
  --key-repeat <D,I>        outside insert state, repeat a held key after D ms and then
                            every I ms; \"off\" (the default) uses the system's repeat.
                            An init file can set it: (setopt key-repeat '(D I))
  --no-init                 do not load the owner's init file (~/.edom/init.rkt)
  --init-home <DIR>         load DIR/.edom/init.rkt (or DIR/Library/Application
                            Support/edom/init.rkt) instead of the home directory's; a
                            measured, scripted or timed run loads none without it
  --init-cache <DIR>        keep the compiled init files in DIR instead of
                            ~/Library/Caches/edom/init, keyed by their checked digests;
                            a run with --init-home, measured, scripted or timed keeps
                            none without it and compiles them at every start
  --no-blocker              do not block ads and trackers in web pages in this run
  --blocker-dir <PATH>      keep the blocker's filter lists, settings and compiled rules
                            in PATH instead of
                            ~/Library/Application Support/edom/blocker
  --no-activate             do not take the keyboard when the window opens, nor when
                            another launch hands this one its files
  --invisible-window        never show the window, nor activate the application, nor
                            put it in the Dock: for tests that must not disturb the
                            screen (WV-0058). EDOM_TEST_INVISIBLE=1 does the same
  --instance-lock <PATH>    take the one-edom lock at PATH, whatever else this run is
                            given: a second launch with the same PATH hands its files and
                            URLs to this one and exits. Without it only the owner's real
                            run takes a lock, ~/Library/Application Support/edom/
                            instance.lock (decision 0036); scripted, measured and timed
                            runs and runs with --session-file or --web-dir take none
  --new-frame               if edom is running, ask it for another frame (an OS window
                            of the same edom, WIN-0019) and exit; else start as usual
  --script <FILE>          run the steps in FILE (see shell/src/script.rs), print what
                            each did, and exit; non-zero if a step failed. Its keys,
                            clicks and commands answer no question only you answer
  --script-answers          let the --script steps answer the questions only you answer
                            (trust, grants, uploads, downloads), as edom's own windowed
                            tests do; needs --script
  -h, --help                show this help";

/// The most milliseconds `--exit-after-ms` and `--bench-interval-ms` take: one day (R66).
const MAX_FLAG_MS: u64 = 86_400_000;

/// The most keys `--bench-keys` sends (R66).
const MAX_BENCH_KEYS: u64 = 10_000_000;

// See spec/shell/app#R66.
/// `--key-repeat D,I` or `off`: D in 1..=10,000 ms, I in 1..=1,000 ms.
fn parse_key_repeat(text: &str) -> Result<Option<(u64, u64)>, String> {
    if text.trim() == "off" {
        return Ok(None);
    }
    let parsed = text
        .split_once(',')
        .and_then(|(d, i)| Some((d.trim().parse().ok()?, i.trim().parse().ok()?)))
        .filter(|&(d, i): &(u64, u64)| (1..=10_000).contains(&d) && (1..=1_000).contains(&i));
    parsed.map(Some).ok_or_else(|| {
        format!(
            "--key-repeat: {text:?} is not DELAY,INTERVAL in ms (1 to 10000, 1 to 1000) \
             or off"
        )
    })
}

const DEFAULT_BENCH_SCRIPT: &str = "h e l l o SPC w o r l d RET";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Args {
    no_lisp: bool,
    dev_lisp: bool,
    emacs: bool,
    help: bool,
    frame_log: bool,
    vsync: bool,
    exit_after: Option<Duration>,
    bench_keys: Option<usize>,
    bench_script: Option<Vec<KeyChord>>,
    bench_interval: Option<Duration>,
    no_session: bool,
    /// Start in safe mode (SHELL-0003).
    safe: bool,
    no_ptyd: bool,
    ptyd_dir: Option<String>,
    remote_ptyd: Option<String>,
    session_file: Option<String>,
    no_web: bool,
    web_ephemeral: bool,
    web_dir: Option<String>,
    web_test_key: Option<String>,
    web_keep_site_data: bool,
    trust_file: Option<String>,
    package_dir: Option<String>,
    downloads_dir: Option<String>,
    history_file: Option<String>,
    no_blocker: bool,
    blocker_dir: Option<String>,
    no_activate: bool,
    invisible_window: bool,
    /// Ask the running edom for another frame (WIN-0019).
    new_frame: bool,
    instance_lock: Option<String>,
    no_clipboard: bool,
    web_inspectable: bool,
    titlebar: bool,
    web_extension_apps: Option<String>,
    /// `Some(None)` for "off".
    key_repeat: Option<Option<(u64, u64)>>,
    no_init: bool,
    init_home: Option<String>,
    init_cache: Option<String>,
    script: Option<String>,
    script_answers: bool,
    files: Vec<String>,
}

impl Args {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            // Accept both `--flag value` and `--flag=value`.
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => {
                    (flag.to_owned(), Some(value.to_owned()))
                }
                _ => (arg, None),
            };
            // Whether the flag took its value: one that takes none given one inline
            // (`--safe=no`) is refused, never taken as the flag (spec/shell/app#R96).
            let took_value = std::cell::Cell::new(false);
            let mut value = || {
                took_value.set(true);
                inline
                    .clone()
                    .or_else(|| args.next())
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            // See spec/shell/app#R66.
            let number = |text: String, max: u64| {
                text.parse::<u64>()
                    .ok()
                    .filter(|n| *n <= max)
                    .ok_or_else(|| {
                        format!("{flag}: {text:?} is not a non-negative integer up to {max}")
                    })
            };
            match flag.as_str() {
                "--no-lisp" => parsed.no_lisp = true,
                "--dev-lisp" => parsed.dev_lisp = true,
                "--emacs" => parsed.emacs = true,
                "--frame-log" => parsed.frame_log = true,
                "--vsync" => parsed.vsync = true,
                "--no-session" => parsed.no_session = true,
                "--safe" => parsed.safe = true,
                "--no-ptyd" => parsed.no_ptyd = true,
                "--ptyd-dir" => parsed.ptyd_dir = Some(value()?),
                "--remote-ptyd" => parsed.remote_ptyd = Some(value()?),
                "--session-file" => parsed.session_file = Some(value()?),
                "--no-web" => parsed.no_web = true,
                "--web-ephemeral" => parsed.web_ephemeral = true,
                "--web-dir" => parsed.web_dir = Some(value()?),
                "--web-test-key" => parsed.web_test_key = Some(value()?),
                "--web-keep-site-data" => parsed.web_keep_site_data = true,
                "--trust-file" => parsed.trust_file = Some(value()?),
                "--package-dir" => parsed.package_dir = Some(value()?),
                "--downloads-dir" => parsed.downloads_dir = Some(value()?),
                "--history-file" => parsed.history_file = Some(value()?),
                "--no-blocker" => parsed.no_blocker = true,
                "--blocker-dir" => parsed.blocker_dir = Some(value()?),
                "--no-activate" => parsed.no_activate = true,
                "--invisible-window" => parsed.invisible_window = true,
                "--new-frame" => parsed.new_frame = true,
                "--instance-lock" => parsed.instance_lock = Some(value()?),
                "--no-clipboard" => parsed.no_clipboard = true,
                "--web-inspectable" => parsed.web_inspectable = true,
                "--titlebar" => parsed.titlebar = true,
                "--web-extension-apps" => parsed.web_extension_apps = Some(value()?),
                "--key-repeat" => parsed.key_repeat = Some(parse_key_repeat(&value()?)?),
                "--script" => parsed.script = Some(value()?),
                "--script-answers" => parsed.script_answers = true,
                "--no-init" => parsed.no_init = true,
                "--init-home" => parsed.init_home = Some(value()?),
                "--init-cache" => parsed.init_cache = Some(value()?),
                "-h" | "--help" => parsed.help = true,
                "--exit-after-ms" => {
                    parsed.exit_after = Some(Duration::from_millis(number(value()?, MAX_FLAG_MS)?));
                }
                "--bench-keys" => {
                    parsed.bench_keys = Some(number(value()?, MAX_BENCH_KEYS)? as usize);
                }
                "--bench-interval-ms" => {
                    parsed.bench_interval =
                        Some(Duration::from_millis(number(value()?, MAX_FLAG_MS)?));
                }
                "--bench-script" => parsed.bench_script = Some(parse_script(&value()?)?),
                file if !file.starts_with('-') => parsed.files.push(file.to_owned()),
                other => return Err(format!("unknown option {other}")),
            }
            if inline.is_some() && !took_value.get() {
                return Err(format!("{flag} takes no value"));
            }
        }
        // A path flag given an empty value is refused, not taken as a path (R96).
        for (flag, path) in [
            ("--session-file", &parsed.session_file),
            ("--web-dir", &parsed.web_dir),
            ("--trust-file", &parsed.trust_file),
            ("--package-dir", &parsed.package_dir),
            ("--downloads-dir", &parsed.downloads_dir),
            ("--history-file", &parsed.history_file),
            ("--blocker-dir", &parsed.blocker_dir),
            ("--ptyd-dir", &parsed.ptyd_dir),
            ("--instance-lock", &parsed.instance_lock),
            ("--init-home", &parsed.init_home),
            ("--init-cache", &parsed.init_cache),
            ("--script", &parsed.script),
            ("--web-extension-apps", &parsed.web_extension_apps),
        ] {
            if path.as_deref() == Some("") {
                return Err(format!("{flag} needs a path, not an empty value"));
            }
        }
        // A test key never opens the owner's web directory, nor the files sealed with the
        // cookie key there (spec/shell/app#R94).
        if parsed.web_test_key.is_some() && parsed.web_dir.is_none() {
            return Err("--web-test-key needs --web-dir".to_owned());
        }
        // A development bundle (`make-app.sh --dev-lisp`) says so in its environment, which
        // carries no arguments. Whoever sets it gets what `--dev-lisp` gives: the
        // checkout's Lisp, and no Keychain key for the jars.
        if std::env::var_os("EDOM_DEV_LISP").is_some_and(|v| v == "1") {
            parsed.dev_lisp = true;
        }
        if parsed.script_answers && parsed.script.is_none() {
            return Err("--script-answers is for test scripts: it needs --script".to_owned());
        }
        if parsed.web_extension_apps.is_some() && parsed.script.is_none() {
            return Err("--web-extension-apps is for test scripts: it needs --script".to_owned());
        }
        if parsed.bench_keys.is_none()
            && (parsed.bench_script.is_some() || parsed.bench_interval.is_some())
        {
            return Err("--bench-script and --bench-interval-ms need --bench-keys".to_owned());
        }
        Ok(parsed)
    }

    /// Whether the editor starts with evil on: by default, but not with `--emacs` and not in
    /// a bench run, whose scripts are written for the Emacs bindings.
    fn evil(&self) -> bool {
        !self.emacs && self.bench_keys.is_none()
    }

    /// The directory the owner's init file is looked for in (decision 0035): the home
    /// directory, or `--init-home`. A run that is measured, scripted or timed loads none
    /// unless it is told where, so that it does not depend on the owner's configuration.
    fn init_home(&self) -> Option<std::path::PathBuf> {
        if self.no_lisp || self.no_init {
            return None;
        }
        if let Some(dir) = &self.init_home {
            return Some(dir.into());
        }
        if self.bench_keys.is_some() || self.script.is_some() || self.exit_after.is_some() {
            return None;
        }
        crate::home_dir()
    }

    /// Where the compiled forms of the owner's init files are kept (decision 0052):
    /// `--init-cache`, else, in the owner's real run only, `~/Library/Caches/edom/init`.
    /// The directory is made and checked when the runtime starts.
    fn init_cache(&self) -> Option<std::path::PathBuf> {
        if let Some(dir) = &self.init_cache {
            return Some(dir.into());
        }
        if self.init_home.is_some()
            || self.bench_keys.is_some()
            || self.script.is_some()
            || self.exit_after.is_some()
        {
            return None;
        }
        crate::home_dir().map(|home| home.join("Library/Caches/edom/init"))
    }

    /// Where the sealed digest of the owner's init files is kept (SEC-0072): beside the
    /// session file, not in `~/.edom`, which the owner versions. Only the owner's real run
    /// keeps one.
    fn init_record(&self) -> Option<std::path::PathBuf> {
        if self.init_home.is_some() || self.init_cache.is_some() || !self.default_paths() {
            return None;
        }
        crate::session::default_path()
            .and_then(|session| Some(session.parent()?.join("init.rkt.digest")))
    }

    /// Where this run keeps its session, if it has one. A run that is measured, scripted
    /// or timed starts from nothing and leaves nothing behind, and so does one that was
    /// asked to.
    fn session(&self) -> Option<std::path::PathBuf> {
        if self.no_session
            || self.bench_keys.is_some()
            || self.script.is_some()
            || self.exit_after.is_some()
        {
            return None;
        }
        match &self.session_file {
            Some(path) => Some(path.into()),
            None if self.default_paths() => crate::session::default_path(),
            None => None,
        }
    }

    /// Whether this run reads and writes the files at their default paths in the data
    /// directory: only the run that takes the owner's one-edom lock by itself. A run that
    /// is measured, scripted or timed, or that keeps its session or cookies in a place of
    /// its own, takes no lock (R10), so it shares none of the owner's files: each comes
    /// from its flag or is none (spec/shell/app#R93).
    fn default_paths(&self) -> bool {
        !self.measured() && self.session_file.is_none() && self.web_dir.is_none()
    }

    /// The directory of the daemon of terminal sessions this run's terminals live in
    /// (TERM-0028): beside the session file, or where `--ptyd-dir` says. A run that is
    /// measured, scripted or timed has none unless told where, so that it never starts
    /// programs in the owner's daemon; `--no-ptyd` has none.
    fn ptyd_dir(&self) -> Option<std::path::PathBuf> {
        if self.no_ptyd {
            return None;
        }
        if let Some(dir) = &self.ptyd_dir {
            return Some(dir.into());
        }
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("ptyd")))
    }

    /// Where this run keeps the undo histories of the files it saves: beside its session
    /// file, so a run without a session reads and writes none (UT-0002).
    fn undo_history(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|session| Some(session.parent()?.join("undo-history")))
    }

    /// Where the Agda input method's table read from the installed Agda is cached: edom's
    /// Application Support directory, beside the session file. A run without a session
    /// keeps none.
    fn input_method_cache(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|session| Some(session.parent()?.to_owned()))
    }

    /// Where this run's blocker keeps its lists, if it has a blocker. A run that is
    /// measured, scripted or timed has one only if it is told where: it must not depend
    /// on what is in the user's directory, nor fetch lists from the network on its own.
    fn blocker(&self) -> Option<std::path::PathBuf> {
        if self.no_blocker || self.no_web {
            return None;
        }
        if let Some(dir) = &self.blocker_dir {
            return Some(dir.into());
        }
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("blocker")))
    }

    /// Where this run keeps what the owner granted Lisp packages (SEC-0066): beside the
    /// session file. A run that is measured, scripted or timed keeps the grants in memory
    /// only, so that it neither reads nor changes the owner's.
    fn grants_file(&self) -> Option<std::path::PathBuf> {
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("grants")))
    }

    /// Where `use-package` keeps what it fetches (decision 0065): beside the session, as
    /// `packages/`, never in the owner's configuration. A run that is measured, scripted or
    /// timed fetches nothing unless told where.
    fn package_dir(&self) -> Option<std::path::PathBuf> {
        if let Some(dir) = &self.package_dir {
            return Some(dir.into());
        }
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("packages")))
    }

    /// The sandbox of guarded packages (SEC-0150): the packages `use-package` fetched run in
    /// a runtime of their own under Seatbelt, reading the store and writing only
    /// `sandbox/` beside it. A run with no store fetches nothing, and has none.
    fn lisp_sandbox(&self) -> Option<petra::edom_lisp_host::sandbox::Sandbox> {
        let store = self.package_dir()?;
        let parent = store.parent()?.to_path_buf();
        // The store must exist for the sandbox to read it.
        std::fs::create_dir_all(&store).ok()?;
        let mut sandbox = petra::edom_lisp_host::sandbox::Sandbox::new(parent.join("sandbox"));
        sandbox.read_dirs = vec![store];
        Some(sandbox)
    }

    /// Where this run keeps the directories the owner trusts to run code from (SEC-0001):
    /// beside the session file, or where `--trust-file` says. A run that is measured,
    /// scripted or timed keeps them only if it is told where, so that it neither reads nor
    /// changes the owner's list.
    fn trust_file(&self) -> Option<std::path::PathBuf> {
        if let Some(file) = &self.trust_file {
            return Some(file.into());
        }
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("trust")))
    }

    /// Where this run keeps what the owner picks from lists (decision 0049): beside the
    /// session file. A run that is measured, scripted or timed, or has no session, keeps
    /// them in memory only.
    fn picks_file(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|session| Some(session.parent()?.join("picks")))
    }

    /// Where this run keeps the minibuffer's histories while `savehist-mode` is on (decision
    /// MB-0008): beside the session file, as the picks are.
    fn savehist_file(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|session| Some(session.parent()?.join("minibuffer-history")))
    }

    /// Where the owner's themes are read from (decision 0033): beside the session file, in
    /// `themes/`. A run that is measured, scripted or timed reads none.
    fn themes_dir(&self) -> Option<std::path::PathBuf> {
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("themes")))
    }

    /// Whether this run keeps the core's secrets (the bookmark sync's password and
    /// passphrase) in the Keychain (SEC-0078): only the owner's plain run, for the same
    /// reasons as the cookie key (SEC-0067). Every other run keeps them in memory.
    fn keychain_secrets(&self) -> bool {
        !(self.measured()
            || self.web_inspectable
            || self.web_extension_apps.is_some()
            || self.dev_lisp
            || self.lisp_chosen_by_caller())
    }

    /// Whether this run is measured, scripted or timed: not a session the owner sees
    /// (the editor's `noninteractive`, decision 0151), and one that keeps nothing.
    fn measured(&self) -> bool {
        self.bench_keys.is_some() || self.script.is_some() || self.exit_after.is_some()
    }

    /// Whether the caller chose the Lisp that runs as the owner, unguarded: init files from
    /// another home or their compiled forms from another cache (decision 0052). Such a run
    /// is handed over as `--dev-lisp`'s is (spec/shell/app#R95).
    fn lisp_chosen_by_caller(&self) -> bool {
        self.init_home.is_some() || self.init_cache.is_some()
    }

    /// Where this run keeps what it remembers (the editor's `user-emacs-directory`,
    /// decision 0151): the directory of the session file, `~/Library/Application
    /// Support/edom`, where the packages keep their files unless a setting says otherwise
    /// (the bookmarks, jinx's words). A run that is measured, scripted or timed keeps
    /// nothing.
    fn user_data_dir(&self) -> Option<std::path::PathBuf> {
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.to_owned()))
    }

    /// Where this run keeps what web pages download (WV-0053): `~/Downloads`, or where
    /// `--downloads-dir` says. A run that is measured, scripted or timed keeps nothing
    /// unless it is told where.
    fn downloads_dir(&self) -> Option<std::path::PathBuf> {
        if let Some(dir) = &self.downloads_dir {
            return Some(dir.into());
        }
        if self.bench_keys.is_some() || self.script.is_some() || self.exit_after.is_some() {
            return None;
        }
        crate::home_dir().map(|home| home.join("Downloads"))
    }

    /// Where this run keeps its browsing history (WV-0048): beside the session file, or
    /// where `--history-file` says. A run that is measured, scripted or timed keeps it
    /// only if it is told where, so that it neither reads nor changes the owner's.
    fn history_file(&self) -> Option<std::path::PathBuf> {
        if let Some(file) = &self.history_file {
            return Some(file.into());
        }
        if !self.default_paths() {
            return None;
        }
        crate::session::default_path().and_then(|session| Some(session.parent()?.join("history")))
    }

    /// Where this run keeps the web views' cookies (WV-0024). A run that is measured,
    /// scripted or timed keeps them only if it is told where, and only the owner's real
    /// run moves edom's old plain stores into the jar (WV-0027).
    fn web_data(&self) -> app::WebData {
        if self.web_ephemeral || self.no_web {
            return app::WebData::default();
        }
        let scripted =
            self.bench_keys.is_some() || self.script.is_some() || self.exit_after.is_some();
        // The Keychain's key opens the owner's jars only in a run that no argument hands
        // to something else: not one a script drives, not one Safari's Web Inspector may
        // attach to, not one with extensions from a directory of the caller's. Any program
        // of the owner can start the signed binary with those (SEC-0067). Such a run
        // keeps cookies in memory unless it brings its own key (`--web-test-key`).
        // Nor one whose Lisp is not the bundle's own (`--dev-lisp`, SEC-0073).
        let handed_over = scripted
            || self.web_inspectable
            || self.web_extension_apps.is_some()
            || self.dev_lisp
            || self.lisp_chosen_by_caller();
        if handed_over && self.web_test_key.is_none() {
            return app::WebData::default();
        }
        // A test key comes with a directory of its own (`Args::parse`), never the owner's
        // default one (spec/shell/app#R94); a run with its own session file has none.
        let dir = match &self.web_dir {
            Some(dir) => Some(dir.into()),
            None if !self.default_paths() || self.web_test_key.is_some() => None,
            None => crate::session::default_path()
                .and_then(|session| Some(session.parent()?.join("web"))),
        };
        let legacy_home = if self.default_paths() {
            crate::home_dir()
        } else {
            None
        };
        // The default profile's site data is kept, sealed, beside the jars (WV-0059): in
        // the plain run, and in another only when it asks for it.
        let site_data = dir.is_some() && (!scripted || self.web_keep_site_data);
        app::WebData {
            dir,
            test_key: self.web_test_key.clone(),
            legacy_home,
            site_data,
        }
    }

    /// Which Safari web extensions this run looks for (WV-0035): those of the installed
    /// applications in the owner's real run, with their storage on disk; in a run that is
    /// measured, scripted or timed only those of `--web-extension-apps`, which may be
    /// signed ad hoc, with storage in memory; none without the web view.
    fn web_extensions(&self) -> app::WebExtensionOptions {
        if self.no_web {
            return app::WebExtensionOptions::default();
        }
        if let Some(dir) = &self.web_extension_apps {
            return app::WebExtensionOptions {
                dirs: vec![dir.into()],
                allow_ad_hoc: true,
                persistent: false,
            };
        }
        let scripted =
            self.bench_keys.is_some() || self.script.is_some() || self.exit_after.is_some();
        if scripted {
            return app::WebExtensionOptions::default();
        }
        let mut dirs = vec![std::path::PathBuf::from("/Applications")];
        if let Some(home) = crate::home_dir() {
            dirs.push(home.join("Applications"));
        }
        app::WebExtensionOptions {
            dirs,
            allow_ad_hoc: false,
            persistent: !self.web_ephemeral,
        }
    }

    /// Where this run takes the one-edom lock (decision 0036): where `--instance-lock`
    /// says; otherwise only the owner's real run takes one, in Application Support (or
    /// at `$EDOM_INSTANCE_LOCK`, for tests). A run that is measured, scripted or timed, or
    /// that keeps its session or cookies in its own place, uses its own state and takes
    /// none.
    fn instance_lock(&self) -> Option<std::path::PathBuf> {
        if let Some(path) = &self.instance_lock {
            return Some(path.into());
        }
        if self.bench_keys.is_some()
            || self.script.is_some()
            || self.exit_after.is_some()
            || self.session_file.is_some()
            || self.web_dir.is_some()
        {
            return None;
        }
        if let Some(path) = std::env::var_os(crate::instance::LOCK_ENV) {
            return Some(path.into());
        }
        crate::session::default_path()
            .and_then(|session| Some(session.parent()?.join(crate::instance::LOCK_NAME)))
    }

    fn bench(&self) -> Option<BenchOptions> {
        let keys = self.bench_keys?;
        let script = self
            .bench_script
            .clone()
            .unwrap_or_else(|| parse_script(DEFAULT_BENCH_SCRIPT).expect("default script parses"));
        Some(BenchOptions {
            keys,
            script,
            interval: self.bench_interval,
            ..BenchOptions::default()
        })
    }
}

fn parse_script(text: &str) -> Result<Vec<KeyChord>, String> {
    let keys: KeySeq = text
        .trim()
        .parse()
        .map_err(|error| format!("--bench-script: {error}"))?;
    Ok(keys.chords().to_vec())
}

/// Make `dir` if it is missing and let only its owner in (mode 0700).
fn private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let made = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)));
    if let Err(error) = made {
        crate::say!("edom-shell: cannot make {} private: {error}", dir.display());
    }
}

/// A new directory of this process's own under the temporary directory: an unpredictable
/// name, created exclusively with mode 0700, so that nothing planted there before (a
/// directory, a link) is used (security audit A-22).
fn fresh_private_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    for attempt in 0u32..16 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "edom-{}-{:08x}",
            std::process::id(),
            nanos ^ attempt.wrapping_mul(0x9e37_79b9)
        ));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Some(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

/// The directory of the editor server when terminals outlive edom (TERM-0031): a fixed
/// one, so that a shell started by an earlier edom still reaches the server, unless it is
/// not private or another edom's server answers there.
fn lasting_edit_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("edom-edit");
    petra::edom_core::ptyd::private_dir(&dir).ok()?;
    if std::os::unix::net::UnixStream::connect(dir.join("edit.sock")).is_ok() {
        return None;
    }
    Some(dir)
}

/// Start the editor server for `edom-edit` and name the client in the terminals' `EDITOR`
/// (TERM-0025): a directory of this process's own under the temporary directory (short,
/// for the socket's path limit, and without spaces, since programs split `EDITOR`), with
/// the socket and the zsh shim; with `lasting`, the fixed `edom-edit` directory there if
/// it can be had (TERM-0031). Returns the directory to remove at exit, if any, and
/// whether the server runs; `false`, with a message, when the server cannot start. When
/// the client is not beside this program the server runs but terminals are not told.
fn start_edit_server(
    editor: &mut petra::edom_core::Editor,
    lasting: bool,
) -> (Option<std::path::PathBuf>, bool) {
    let Some(client) = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("edom-edit"))
    else {
        return (None, false);
    };
    // Without the client the server still listens: a second launch of edom hands its
    // files over through it (decision 0036).
    let client = if client.is_file() {
        Some(client)
    } else {
        crate::say!(
            "edom-shell: {} is not there (cargo build -p edom-shell --bin edom-edit): \
             EDITOR in terminals is left as it is",
            client.display()
        );
        None
    };
    let (dir, remove) = match lasting.then(lasting_edit_dir).flatten() {
        Some(dir) => (dir, false),
        None => match fresh_private_dir() {
            Some(dir) => (dir, true),
            None => {
                crate::say!("edom-shell: cannot make a private directory for the editor server");
                return (None, false);
            }
        },
    };
    let removed = |dir: &std::path::Path| {
        if remove {
            let _ = std::fs::remove_dir_all(dir);
        }
    };
    let shim = dir.join("zsh");
    if let Err(error) = petra::edom_core::write_zsh_shim(&shim) {
        crate::say!("edom-shell: cannot make {}: {error}", dir.display());
        removed(&dir);
        return (None, false);
    }
    let socket = dir.join("edit.sock");
    if let Err(error) = editor.start_edit_server(&socket) {
        crate::say!("edom-shell: {}", error.message);
        removed(&dir);
        return (None, false);
    }
    if let Some(client) = client {
        editor.set_terminal_editor(Some(petra::edom_core::TerminalEditor {
            client,
            socket,
            zsh_shim: Some(shim),
        }));
    }
    (remove.then_some(dir), true)
}

/// Keep the terminals' programs in the daemon of terminal sessions at `dir` (TERM-0026):
/// `edom-ptyd` beside this program, started when the first terminal opens. Closing a
/// terminal buffer asks whether to detach or kill it, detach first.
fn use_ptyd(editor: &mut petra::edom_core::Editor, dir: std::path::PathBuf) {
    let Some(daemon) = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("edom-ptyd"))
    else {
        return;
    };
    if !daemon.is_file() {
        crate::say!(
            "edom-shell: {} is not there (cargo build -p edom-terminal --bin edom-ptyd): \
             terminals end with edom",
            daemon.display()
        );
        return;
    }
    editor.set_ptyd(Some(petra::edom_core::PtydConfig { dir, daemon }));
    editor.set_terminal_close_asks(true);
    editor.set_terminal_close_default(petra::edom_core::TerminalClose::Detach);
}

/// The owner's init files to load this run, found and checked (SEC-0072, decision 0035)
/// below `home`, and what *Messages* says about them: which was found, or why none is
/// loaded.
fn owner_init(
    home: Option<&std::path::Path>,
) -> (Option<petra::edom_core::OwnerInit>, Option<String>) {
    let Some(home) = home else {
        return (None, None);
    };
    match petra::edom_core::find_owner_init(home, petra::edom_core::current_uid()) {
        Ok(Some(owner)) => {
            let shown = match owner.shown.strip_prefix(home) {
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => owner.shown.display().to_string(),
            };
            let message = if owner.fallback {
                format!("Init: {shown} (there is no ~/.edom/init.rkt)")
            } else if owner.dir != owner.shown.parent().unwrap_or(home) {
                format!("Init: {shown} (in {})", owner.dir.display())
            } else {
                format!("Init: {shown}")
            };
            (Some(owner), Some(message))
        }
        Ok(None) => (None, None),
        Err(why) => (None, Some(format!("init.rkt was not loaded: {why}"))),
    }
}

/// How to start the runtime: edom's own Lisp, then the owner's init if there is one,
/// whose compiled forms are kept in `cache` if that directory passes its checks (decision
/// 0052).
fn lisp_config(
    root: &std::path::Path,
    owner: Option<&petra::edom_core::OwnerInit>,
    cache: Option<&std::path::Path>,
    sandbox: Option<petra::edom_lisp_host::sandbox::Sandbox>,
) -> HostConfig {
    let mut config = HostConfig::new(root);
    config.sandbox = sandbox;
    let Some(owner) = owner else {
        return config;
    };
    let cache = cache.and_then(|dir| {
        petra::edom_core::prepare_init_cache(dir, petra::edom_core::current_uid())
            .map_err(|why| crate::say!("edom-shell: the init files are not cached: {why}"))
            .ok()
    });
    config.with_owner_init(owner).with_owner_cache(cache)
}

/// Spawn the Lisp runtime if possible, without waiting for it: [`finish_session`] does.
/// `None` runs without Lisp. The owner's init files go in only if they passed
/// [`owner_init`]. Returns the root the runtime runs from too.
fn start_lisp(
    no_lisp: bool,
    dev_lisp: bool,
    owner: Option<&petra::edom_core::OwnerInit>,
    cache: Option<&std::path::Path>,
    sandbox: Option<petra::edom_lisp_host::sandbox::Sandbox>,
) -> Result<Option<(StartingSession, std::path::PathBuf)>, String> {
    if no_lisp {
        return Ok(None);
    }
    let Some(root) = find_lisp_root(dev_lisp) else {
        let why = format!(
            "cannot find the repository root (no lisp/runtime above the executable; set \
             {ROOT_ENV})"
        );
        crate::say!("edom-shell: {why}; running without Lisp");
        return Err(why);
    };
    match Session::start_lisp(&lisp_config(&root, owner, cache, sandbox)) {
        Ok(starting) => Ok(Some((starting, root))),
        Err(error) => {
            crate::say!("edom-shell: running without Lisp: {error}");
            Err(error.to_string())
        }
    }
}

/// The session: with the runtime [`start_lisp`] spawned once it is ready, otherwise
/// without. The bool says which.
/// Start edom again once this process has gone (`restart-edom`): a shell waits for this
/// process to exit, so the new one finds the one-edom lock free and LaunchServices does not
/// take `open` for "bring the running edom forward", then opens the app bundle this binary is
/// in (first putting a newer build staged beside it, `edom-next.app`, in its place), or runs
/// this binary again with the same arguments outside a bundle.
fn relaunch() {
    let Ok(exe) = std::env::current_exe() else {
        crate::say!("edom-shell: restart: cannot tell which edom is running");
        return;
    };
    let bundle = exe
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        .map(std::path::Path::to_path_buf);
    let pid = std::process::id().to_string();
    let wait = "while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done; shift";
    let mut command = std::process::Command::new("/bin/sh");
    match bundle {
        Some(app) => {
            // A build made while this edom ran waits beside it as NAME-next.app
            // (scripts/make-app.sh): moved into place once this process has gone, the old
            // bundle put back if the move fails (R126).
            // A bundle's files are read-only: made writable before they are removed, and
            // nothing goes ahead while an old one is still there, so that no move lands a
            // bundle inside another.
            let swap = "next=\"${1%.app}-next.app\"; old=\"$1.old\"; \
                        gone() { [ ! -e \"$1\" ] || { chmod -R u+w \"$1\" && rm -rf \"$1\"; }; }; \
                        if [ -d \"$next\" ] && gone \"$old\" && [ ! -e \"$old\" ]; then \
                        if mv \"$1\" \"$old\"; then \
                        if mv \"$next\" \"$1\"; then gone \"$old\"; \
                        else mv \"$old\" \"$1\"; fi; fi; fi";
            command
                .arg("-c")
                .arg(format!("{wait}; {swap}; exec /usr/bin/open \"$1\""))
                .arg("sh")
                .arg(&pid)
                .arg(app);
        }
        None => {
            command
                .arg("-c")
                .arg(format!("{wait}; exec \"$@\""))
                .arg("sh")
                .arg(&pid)
                .arg(&exe)
                .args(std::env::args_os().skip(1));
        }
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(error) = command.spawn() {
        crate::say!("edom-shell: restart: {error}");
    }
}

fn finish_session(
    starting: Option<StartingSession>,
    editor: impl Fn() -> petra::edom_core::Editor,
) -> (Session, bool) {
    let Some(starting) = starting else {
        return (Session::headless(editor()), false);
    };
    match starting.finish(editor()) {
        Ok(session) => (session, true),
        Err(error) => {
            crate::say!("edom-shell: running without Lisp: {error}");
            // Said where the owner looks too: an app opened from the Finder has no stderr.
            let mut session = Session::headless(editor());
            session.editor.set_message(format!(
                "Running without Lisp (no init, no Lisp commands): {error}"
            ));
            (session, false)
        }
    }
}

fn read_script(path: &str) -> Result<Vec<crate::script::Step>, String> {
    let source = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    crate::script::parse(&source).map_err(|error| format!("{path}: {error}"))
}

fn frame_logger() -> FrameHook {
    let mut frame = 0u64;
    Box::new(move |timing: FrameTiming| {
        frame += 1;
        let cpu = timing.render.as_micros();
        match timing.input_to_present() {
            Some(latency) => crate::trace!(
                "frame {frame}: cpu {cpu} us, input to present {} us",
                latency.as_micros()
            ),
            None => crate::trace!("frame {frame}: cpu {cpu} us"),
        }
    })
}

fn bench_json(args: &Args, report: &Report, lisp: bool) -> Option<String> {
    let bench = report.bench.as_ref()?;
    let script = args
        .bench()?
        .script
        .iter()
        .map(KeyChord::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let part = |pick: fn(&RenderTimings) -> Duration| {
        Summary::of(&bench.frames.iter().map(pick).collect::<Vec<_>>())
    };
    let refresh_hz = match report.refresh_millihertz {
        Some(millihertz) => format!("{}", f64::from(millihertz) / 1000.0),
        None => "null".to_owned(),
    };
    let fields = [
        // Injection to the frame being handed to the window system.
        Summary::of(&bench.input_to_present).json_fields(""),
        // Injection to the GPU having finished the frame.
        Summary::of(&bench.input_to_gpu_done).json_fields("gpu_done_"),
        // Injection to the start of rendering.
        Summary::of(&bench.queue).json_fields("queue_"),
        part(|t| t.scene).json_fields("scene_"),
        part(|t| t.submit).json_fields("submit_"),
        part(|t| t.acquire).json_fields("acquire_"),
        part(|t| t.present).json_fields("present_"),
    ];
    Some(format!(
        "{{\"bench\":\"keystroke-to-present\",\"keys\":{},\"script\":\"{}\",\"lisp\":{lisp},\
         \"adapter\":\"{}\",\"present_mode\":\"{}\",\"refresh_hz\":{refresh_hz},\
         \"width\":{},\"height\":{},\"scale\":{},{}}}",
        args.bench_keys.unwrap_or(0),
        json_escape(&script),
        json_escape(&report.adapter),
        report.present_mode.name(),
        report.size.0,
        report.size.1,
        report.scale_factor,
        fields.join(","),
    ))
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The file in an application bundle's `Contents/Resources` that names the directories of
/// the tools edom runs by name (racket, rg, helia, jj), one `PATH` string, written and sealed
/// by `scripts/make-app.sh`.
const BUNDLE_TOOLS_PATH: &str = "tools-path";

/// Inside an application bundle, put the bundle's tool directories first on `PATH`.
/// macOS does not always give an application its `LSEnvironment` (an application opened
/// with `open` from another program, as a window manager does, may start with launchd's
/// bare `PATH`), and then the Lisp runtime's `racket` is not found (os error 2). The file
/// is inside the signed bundle, so it is as trusted as the executable. Runs first in
/// `main`, before any thread is started.
fn use_bundle_tools() {
    let Some(resources) = std::env::current_exe()
        .ok()
        .and_then(|exe| petra::root::bundle_root(&exe))
    else {
        return;
    };
    let Ok(tools) = std::fs::read_to_string(resources.join(BUNDLE_TOOLS_PATH)) else {
        return;
    };
    let tools = tools.trim();
    if tools.is_empty() {
        return;
    }
    let path = match std::env::var("PATH") {
        Ok(path) if !path.is_empty() => format!("{tools}:{path}"),
        _ => format!("{tools}:/usr/bin:/bin:/usr/sbin:/sbin"),
    };
    std::env::set_var("PATH", path);
}

/// Run edom with `packages`, the native packages of this app (the core's own and a
/// distribution's): registered with the editor after what each needs, then the window.
pub fn run(packages: Vec<petra::edom_core::NativePackage>) -> ExitCode {
    let code = run_main(packages);
    // The last messages are queued (spec/shell/app#R109): say them before going, for at
    // most a moment.
    crate::flush_log();
    code
}

fn run_main(packages: Vec<petra::edom_core::NativePackage>) -> ExitCode {
    crate::install_panic_log();
    // launchd gives an app 256 open files; edom's processes, ptys, servers and watches
    // need more (spec/platform/processes.md#R78).
    let file_limit = petra::edom_terminal::raise_open_file_limit();
    use_bundle_tools();
    // Run by the shell itself to compile one rule list of the blocker and exit.
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some(crate::web::COMPILE_RULE_LIST) {
        return crate::web::compile_rule_list(raw);
    }
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            crate::say!("edom-shell: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // One edom per user (decision 0036): before anything is read or written, take the
    // lock, or hand the files and URLs to the edom that holds it and leave.
    let mut instance_lock = None;
    if let Some(path) = args.instance_lock() {
        let cwd = std::env::current_dir().ok();
        let (mut request, refused) = crate::instance::request_for(&args.files, cwd.as_deref());
        request.frame = args.new_frame;
        match crate::instance::claim(&path, &request) {
            Ok(crate::instance::Claim::First(lock)) => instance_lock = Some(lock),
            Ok(crate::instance::Claim::Forwarded) => {
                for refused in &refused {
                    crate::say!("edom-shell: {refused}");
                }
                crate::say!("edom-shell: edom is running already; it was handed this request");
                return if refused.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Ok(crate::instance::Claim::Unlocked(why)) => crate::lost_state(
                "lock",
                format!("edom-shell: running without the one-edom lock: {why}"),
                format!(
                    "edom runs without the one-edom lock ({why}): another edom started now \
                     runs beside this one, and each writes the same session over the other's"
                ),
            ),
            Err(error) => {
                crate::say!("edom-shell: {error}");
                return ExitCode::FAILURE;
            }
        }
    }

    let script = match args.script.as_deref().map(read_script) {
        Some(Ok(steps)) => Some(steps),
        Some(Err(error)) => {
            crate::say!("edom-shell: {error}");
            return ExitCode::from(2);
        }
        None => None,
    };
    crate::startup_mark("main");
    // A start that did not finish, Option held, or --safe: safe mode (SHELL-0003). Only a
    // run with a session has a marker, beside the session file.
    let (start_marker, last_start) = match args.session() {
        Some(session) => match session.parent() {
            Some(dir) => {
                private_dir(dir);
                let (marker, last) = crate::startup::Marker::begin(dir);
                (Some(marker), last)
            }
            None => (None, None),
        },
        None => (None, None),
    };
    // Option is asked again once the init files have loaded (R29): a launch from a shortcut
    // that has Option in it (aerospace's alt-c) lets go long before then, while an owner who
    // holds it to ask for safe mode is still holding it.
    #[cfg(target_os = "macos")]
    let option_at_launch = args.session().is_some() && edom_webview::option_key_held();
    #[cfg(not(target_os = "macos"))]
    let option_at_launch = false;
    let mut safe = crate::startup::choose(last_start, args.safe, false);
    if let Some(why) = &safe.why {
        crate::say!("edom-shell: safe mode: {why}");
    }
    // The owner's init files are found and checked before they are handed to the runtime
    // (SEC-0072, decision 0035).
    let init_home = args.init_home();
    // Left out in safe mode when the last start stopped while loading them.
    let (owner, init_message) = if safe.skip_init {
        (None, None)
    } else {
        owner_init(init_home.as_deref())
    };
    // The Lisp runtime starts in its own process while the renderer is made here: fonts,
    // the GPU and the style engine take about as long as the runtime's start (EN-0010).
    let init_cache = args.init_cache();
    let started = start_lisp(
        args.no_lisp,
        args.dev_lisp,
        owner.as_ref(),
        init_cache.as_deref(),
        args.lisp_sandbox(),
    );
    let (starting, lisp_failure) = match started {
        Ok(starting) => (starting, None),
        Err(why) => (None, Some(why)),
    };
    let root = starting.as_ref().map(|(_, root)| root.clone());
    let starting = starting.map(|(starting, _)| starting);
    crate::startup_mark("lisp spawned");
    // Fails here, without opening a window, if there is no usable GPU.
    let renderer = match Renderer::try_new() {
        Ok(renderer) => renderer,
        Err(error) => {
            crate::say!("edom-shell: {error}");
            return ExitCode::FAILURE;
        }
    };
    crate::startup_mark("renderer made");
    // The composition root (decision 0151): the editor, what kind of session it is and
    // where it keeps its files, then the packages compiled in, which read both as they are
    // enabled. What the init files do while they load sees the owner's themes.
    let data_dir = args.user_data_dir();
    if let Some(dir) = &data_dir {
        private_dir(dir);
    }
    let trust_file = args.trust_file();
    if let Some(dir) = trust_file.as_deref().and_then(std::path::Path::parent) {
        private_dir(dir);
    }
    let editor = || {
        let mut editor = petra::edom_core::Editor::new();
        editor.set_noninteractive(args.measured());
        editor.set_user_data_dir(data_dir.clone());
        // Code from a directory runs only once the owner has trusted it (SEC-0001). The
        // list is sealed like the grants and read once the seal is (SEC-0109), when the
        // window has opened; until then nothing saved is trusted, so what the packages
        // start as they are enabled waits for it. It is never seeded.
        if trust_file.is_some() {
            editor.wait_for_trust_file();
            // The Elisp libraries approved to run as the owner, beside it (R72 of
            // spec/security/principals.md): read with the seal too.
            editor.wait_for_library_approvals_file();
        }
        editor.register_packages(packages.clone());
        if let Some(dir) = args.themes_dir() {
            editor.set_themes_dir(dir);
        }
        // `--emacs` sets evil-mode's value before the init files run, which may turn it on
        // or off again (`(evil-mode -1)`, decision 0143); typing is undone 20 characters at
        // a time outside evil, as Emacs's.
        crate::startup::editing_defaults(&mut editor, args.evil());
        editor
    };
    let (mut session, lisp) = finish_session(starting, editor);
    crate::startup_mark(if owner.is_some() && lisp {
        "lisp ready, personal keys bound"
    } else {
        "lisp ready"
    });
    if let Some(message) = &init_message {
        crate::say!("edom-shell: {message}");
    }
    // Said where the owner looks too: an app opened from the Finder has no stderr. Safe
    // mode is said last, so that it is what the echo area shows (SHELL-0003); the others
    // stay in *Messages*.
    #[cfg(target_os = "macos")]
    let option_still_held = option_at_launch && edom_webview::option_key_held();
    #[cfg(not(target_os = "macos"))]
    let option_still_held = option_at_launch;
    if safe.why.is_none() && option_still_held {
        safe = crate::startup::choose(None, false, true);
        if let Some(why) = &safe.why {
            crate::say!("edom-shell: safe mode: {why}");
        }
    }
    session.editor.set_safe_mode(safe.why.clone());
    match &file_limit {
        Ok(limit) if limit.now < 1_024 => session.editor.set_message(format!(
            "edom can have only {} files open at once (the system's limit): programs and \
             terminals may fail to start",
            limit.now
        )),
        Ok(_) => {}
        Err(error) => session.editor.set_message(format!(
            "edom could not raise its limit of open files: {error}"
        )),
    }
    for message in crate::startup::start_messages(init_message, lisp_failure.as_deref(), &safe) {
        session.editor.set_message(message);
    }
    let init_record = args.init_record();
    // reload-init finds and checks the init files again (decision 0035).
    if let (true, Some(root)) = (lisp, root) {
        let home = init_home.clone();
        let record = init_record.clone();
        let cache = init_cache.clone();
        let sandbox = args.lisp_sandbox();
        session.set_reconfigure(Box::new(move |editor| {
            let (owner, message) = owner_init(home.as_deref());
            if let Some(message) = message {
                editor.set_message(message);
            }
            if let (Some(owner), Some(record)) = (&owner, &record) {
                editor.set_init_file_digest(
                    owner.shown.clone(),
                    owner.digest(),
                    Some(record.clone()),
                );
            }
            Ok(lisp_config(
                &root,
                owner.as_ref(),
                cache.as_deref(),
                sandbox.clone(),
            ))
        }));
    }
    // edom's own repeat for held keys outside insert state (EV-0017): the flag wins, then an
    // init file's `(setopt key-repeat '(D I))` (or M-x set-key-repeat); otherwise the
    // system's (decision 0035).
    match args.key_repeat {
        Some(Some((delay, interval))) => {
            session
                .editor
                .set_key_repeat(Some(petra::edom_core::KeyRepeat::from_millis(
                    delay, interval,
                )))
        }
        Some(None) => session.editor.set_key_repeat(None),
        None => {}
    }
    // Project environments from direnv are off unless the init file turns them on
    // (`(setopt envrc-global-mode #t)`, decision 0035).
    // The bookmark sync's secrets (WV-0055): the Keychain in the owner's plain run.
    #[cfg(target_os = "macos")]
    if args.keychain_secrets() {
        session
            .editor
            .set_secrets(std::sync::Arc::new(crate::secrets::KeychainSecrets));
    }
    if let Some(file) = args.history_file() {
        if let Some(dir) = file.parent() {
            private_dir(dir);
        }
        // A run that keeps cookies sealed keeps the history encrypted with the same key:
        // it is read when the key is (spec/web/browser-security.md#R48).
        if args.web_data().dir.is_some() {
            session.editor.history_wait_for_seal();
        }
        if let Err(error) = session.editor.set_history_file(Some(file)) {
            crate::say!("edom-shell: {error}");
            session.editor.set_message(error.message);
        }
    }
    if let Some(file) = args.picks_file() {
        if let Some(dir) = file.parent() {
            private_dir(dir);
        }
        if let Err(error) = session.editor.set_picks_file(Some(file)) {
            crate::say!("edom-shell: {error}");
        }
    }
    if let Some(file) = args.savehist_file() {
        if let Some(dir) = file.parent() {
            private_dir(dir);
        }
        if let Err(error) = session.editor.set_savehist_file(Some(file)) {
            crate::say!("edom-shell: {error}");
        }
    }
    // Spell checking with the system's checker, as jinx does (decision 0030); not in runs
    // that are measured or scripted, whose screens must not depend on the dictionaries.
    #[cfg(target_os = "macos")]
    if args.bench_keys.is_none() && args.script.is_none() {
        session.editor.set_spell_checker(Some(std::sync::Arc::new(
            crate::spell::SystemSpell::default(),
        )));
    }
    // The owner's themes, before the session names one of them. The directory is read,
    // never written.
    if let Some(dir) = args.themes_dir() {
        session.editor.set_themes_dir(dir);
    }
    session.editor.set_downloads_dir(args.downloads_dir());
    // With a session the files are opened after it is restored, when the window exists.
    let session_file = args.session();
    session.editor.set_undo_history_dir(args.undo_history());
    // Written off the editor's thread (M7, round-3 audit); flushed at quit.
    if session.editor.undo_history_dir().is_some() {
        session.editor.set_undo_history_writer(true);
    }
    // Saves too, in a run with a session (FILES-0020); finished at quit. Scripted runs
    // without one save on the editor's thread, so that a file is written when they look.
    if session_file.is_some() {
        session.editor.set_save_writer(true);
    }
    // The Agda input method's table is read from the installed Agda when an Agda file is
    // first opened (docs/design/decisions/agda.md); off in tests and benches.
    session.editor.set_input_method_autoload(true);
    session
        .editor
        .set_input_method_cache_dir(args.input_method_cache());
    // $EDITOR in edom's terminals opens files in edom (TERM-0025); not in benches.
    // Terminals' programs outlive edom in the daemon of terminal sessions (TERM-0026).
    if let Some(dir) = args.ptyd_dir() {
        use_ptyd(&mut session.editor, dir);
    }
    // Terminals on other machines (TERM-0035).
    if let Some(command) = &args.remote_ptyd {
        session.editor.set_terminal_remote_command(command.clone());
    }
    let edit_dir = if args.bench_keys.is_none() {
        let lasting = session.editor.ptyd().is_some();
        start_edit_server(&mut session.editor, lasting).0
    } else {
        None
    };
    // The owner's one edom may be driven from outside (decision 0070) once they turn it on
    // with (use-package remote-control) and (setopt remote-control-mode #t): it listens in $TMPDIR/edom-ctl. Other runs never.
    if instance_lock.is_some() {
        session
            .editor
            .set_remote_control_dir(Some(petra::edom_core::default_remote_control_dir()));
    }
    // Say where a second launch finds this edom (decision 0036).
    if let Some(lock) = instance_lock.as_mut() {
        match session
            .editor
            .edit_server_socket()
            .map(std::path::Path::to_owned)
        {
            Some(socket) => {
                if let Err(error) = lock.set_socket(&socket) {
                    crate::say!("edom-shell: {}: {error}", lock.path().display());
                }
            }
            None => crate::say!(
                "edom-shell: the editor server is not running: another launch of edom \
                 cannot hand its files to this one"
            ),
        }
    }
    // URLs are opened once the window knows whether it has web views.
    let (urls, files): (Vec<String>, Vec<String>) = args
        .files
        .iter()
        .cloned()
        .partition(|arg| crate::instance::is_url(arg));
    if session_file.is_none() {
        for file in &files {
            if let Err(error) = session.editor.open_file(file) {
                crate::say!("edom-shell: {error}");
            }
        }
    }
    // The windowed tests set the variable for every shell they start, the second launches
    // of the one-edom tests included (WV-0058).
    let invisible = args.invisible_window
        || std::env::var_os("EDOM_TEST_INVISIBLE").is_some_and(|value| value == "1");
    let options = Options {
        exit_after: args.exit_after,
        present_mode: if args.vsync {
            PresentMode::Vsync
        } else {
            PresentMode::Immediate
        },
        bench: args.bench(),
        web: !args.no_web,
        web_data: args.web_data(),
        web_extensions: args.web_extensions(),
        web_inspectable: args.web_inspectable,
        titlebar: args.titlebar,
        blocker: args.blocker(),
        activate: !args.no_activate && !invisible,
        invisible,
        // A run that is measured, scripted or timed leaves the clipboard alone.
        clipboard: !(args.no_clipboard
            || args.bench_keys.is_some()
            || args.script.is_some()
            || args.exit_after.is_some()),
        script,
        script_answers: args.script_answers,
        files: match session_file {
            Some(_) => args.files.clone(),
            None => urls,
        },
        safe_mode: safe.why.clone(),
        start_marker,
        session: session_file,
        grants: args.grants_file(),
        trust: trust_file.clone(),
        package_dir: args.package_dir(),
        init_file: match (&owner, init_record) {
            (Some(owner), Some(record)) if lisp => {
                Some((owner.shown.clone(), owner.digest(), record))
            }
            _ => None,
        },
        ..Options::default()
    };
    let hook = args.frame_log.then(frame_logger);
    let mut engine = Engine::with_renderer(session, renderer);
    crate::startup_mark("engine made");
    let report = app::run(&mut engine, options, hook);
    // The programs still running are asked to end as the editor goes, and given 2 s in all
    // before what is left is killed (spec/platform/processes.md#R84).
    drop(engine);
    petra::edom_core::process::wait_for_ending_programs(std::time::Duration::from_millis(2100));
    if let Some(dir) = edit_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    // Held to here: the session and the cookies are saved by now.
    drop(instance_lock);
    let report = match report {
        Ok(report) => report,
        Err(error) => {
            crate::say!("edom-shell: {error}");
            return ExitCode::FAILURE;
        }
    };

    if report.restart {
        relaunch();
    }
    // A quit signal's status: 130 for SIGINT (spec/shell/app#R107).
    if let Some(status) = report.exit_status.filter(|status| *status != 0) {
        return ExitCode::from(status);
    }
    if let Some(failure) = &report.script_failure {
        crate::say!("edom-shell: the script failed: {failure}");
        return ExitCode::FAILURE;
    }
    if let Some(json) = bench_json(&args, &report, lisp) {
        // A standard output that cannot take the report fails the run (R90), rather than
        // panic as `println!` does.
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{json}").and_then(|()| out.flush()).is_err() {
            crate::say!("edom-shell: the bench's report could not be written");
            return ExitCode::FAILURE;
        }
        let measured = report.bench.map_or(0, |b| b.input_to_present.len());
        if Some(measured) != args.bench_keys {
            crate::say!(
                "edom-shell: bench ended early: {measured} of {} keys measured",
                args.bench_keys.unwrap_or(0)
            );
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    // spec: shell/app#R1, shell/app#R2
    /// `--script-answers` lets a script stand for the owner, and only a script
    /// (grants-trust R47).
    // spec: security/grants-trust#R47
    #[test]
    fn script_answers_needs_a_script() {
        let parse = |args: &[&str]| Args::parse(args.iter().map(|s| (*s).to_owned()));
        assert!(parse(&["--script-answers"])
            .unwrap_err()
            .contains("needs --script"));
        let both = parse(&["--script", "s.txt", "--script-answers"]).unwrap();
        assert!(both.script_answers);
        assert!(!parse(&["--script", "s.txt"]).unwrap().script_answers);
    }

    #[test]
    fn key_repeat_takes_delay_and_interval_or_off() {
        assert_eq!(super::parse_key_repeat("180,20"), Ok(Some((180, 20))));
        assert_eq!(super::parse_key_repeat(" 150 , 15 "), Ok(Some((150, 15))));
        assert_eq!(super::parse_key_repeat("off"), Ok(None));
        assert!(super::parse_key_repeat("fast").is_err());
    }

    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(|s| (*s).to_owned()))
    }

    // spec: shell/app#R3
    #[test]
    fn no_arguments_is_the_plain_window() {
        let args = parse(&[]).unwrap();
        assert_eq!(args, Args::default());
        assert!(args.bench().is_none());
    }

    /// Only the owner's real run takes the one-edom lock by itself; measured, scripted and
    /// timed runs and runs with their own session file or cookie directory take none,
    /// unless --instance-lock names one (decision 0036). Nothing is locked here.
    // spec: shell/app#R10
    #[test]
    fn only_a_plain_run_takes_the_instance_lock() {
        let plain = parse(&["notes.txt", "--no-session"]).unwrap();
        if std::env::var_os(crate::instance::LOCK_ENV).is_none() {
            if let Some(path) = plain.instance_lock() {
                assert!(path.ends_with("Library/Application Support/edom/instance.lock"));
            }
        }
        assert!(plain.instance_lock().is_some() || std::env::var_os("HOME").is_none());
        for args in [
            &["--bench-keys", "10"][..],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
            &["--session-file", "/tmp/s.sexp"],
            &["--web-dir", "/tmp/web"],
        ] {
            assert_eq!(parse(args).unwrap().instance_lock(), None, "{args:?}");
            let named = [args, &["--instance-lock", "/tmp/l"][..]].concat();
            assert_eq!(
                parse(&named).unwrap().instance_lock(),
                Some(std::path::PathBuf::from("/tmp/l")),
                "{named:?}"
            );
        }
    }

    /// Only the owner's real run caches its compiled init files by itself (decision 0052);
    /// a run with another init home, measured, scripted or timed, does only when told
    /// where. Nothing is made here.
    // spec: shell/app#R9
    #[test]
    fn only_a_plain_run_caches_the_compiled_init() {
        let plain = parse(&["notes.txt"]).unwrap();
        if std::env::var_os("HOME").is_some_and(|h| !h.is_empty()) {
            let dir = plain.init_cache().unwrap();
            assert!(dir.ends_with("Library/Caches/edom/init"), "{dir:?}");
        }
        for args in [
            &["--bench-keys", "10"][..],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
            &["--init-home", "/tmp/home"],
        ] {
            assert_eq!(parse(args).unwrap().init_cache(), None, "{args:?}");
            let named = [args, &["--init-cache", "/tmp/c"][..]].concat();
            assert_eq!(
                parse(&named).unwrap().init_cache(),
                Some(std::path::PathBuf::from("/tmp/c")),
                "{named:?}"
            );
        }
    }

    /// A run that is measured, scripted or timed has no session, and neither has one that
    /// was asked not to. No test opens a window, so none reads or writes the real file.
    // spec: shell/app#R6
    #[test]
    fn only_a_plain_run_has_a_session() {
        let plain = parse(&["notes.txt"]).unwrap();
        if let Some(path) = plain.session() {
            assert!(path.ends_with("Library/Application Support/edom/session.sexp"));
        }
        let elsewhere = parse(&["--session-file", "/tmp/elsewhere.sexp"]).unwrap();
        assert_eq!(
            elsewhere.session(),
            Some(std::path::PathBuf::from("/tmp/elsewhere.sexp"))
        );
        let file = ["--session-file", "/tmp/elsewhere.sexp"];
        for args in [
            &["--no-session"][..],
            &["--bench-keys", "10"],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            let args = [args, &file[..]].concat();
            assert_eq!(parse(&args).unwrap().session(), None, "{args:?}");
            assert_eq!(parse(&args).unwrap().undo_history(), None, "{args:?}");
            assert_eq!(parse(&args).unwrap().picks_file(), None, "{args:?}");
        }
        // So are the picks (decision 0049).
        assert_eq!(
            elsewhere.picks_file(),
            Some(std::path::PathBuf::from("/tmp/picks"))
        );
        // File histories are kept beside the session.
        assert_eq!(
            elsewhere.undo_history(),
            Some(std::path::PathBuf::from("/tmp/undo-history"))
        );
        if let Some(dir) = plain.undo_history() {
            assert!(dir.ends_with("Library/Application Support/edom/undo-history"));
        }
    }

    /// SEC-0067: the Keychain's key is used by the owner's plain run only. A run that a
    /// script drives, that the Web Inspector may attach to, or that loads extensions from a
    /// directory of the caller's never opens the jars, even when told where they are,
    /// unless it brings its own key.
    // spec: shell/app#R11
    #[test]
    fn only_the_owners_plain_run_opens_the_jars_with_the_keychains_key() {
        let plain = parse(&[]).unwrap().web_data();
        if std::env::var_os("HOME").is_some() {
            assert!(plain.dir.is_some());
            assert_eq!(plain.test_key, None);
        }
        let dir = [
            "--web-dir",
            "/Users/me/Library/Application Support/edom/web",
        ];
        for args in [
            &["--script", "steps.txt"][..],
            &["--bench-keys", "10"],
            &["--exit-after-ms", "100"],
            &["--web-inspectable"],
            // (--web-extension-apps needs --script.)
            &["--script", "s.txt", "--web-extension-apps", "/tmp/apps"],
        ] {
            let told = [args, &dir[..]].concat();
            assert_eq!(
                parse(&told).unwrap().web_data(),
                app::WebData::default(),
                "{told:?}"
            );
            let key = "ab".repeat(32);
            let keyed = [&told[..], &["--web-test-key", key.as_str()]].concat();
            let data = parse(&keyed).unwrap().web_data();
            assert!(data.dir.is_some() && data.test_key.is_some(), "{keyed:?}");
            assert_eq!(data.legacy_home, None);
        }
    }

    /// WV-0059: the plain run keeps the default profile's site data; a run that a script
    /// drives only when it asks, and a run without a web directory never.
    // spec: shell/app#R11
    #[test]
    fn site_data_is_kept_by_the_plain_run_and_by_a_script_that_asks() {
        if std::env::var_os("HOME").is_some() {
            assert!(parse(&[]).unwrap().web_data().site_data);
        }
        let key = "ab".repeat(32);
        let scripted = [
            "--script",
            "s.txt",
            "--web-dir",
            "/tmp/web",
            "--web-test-key",
            key.as_str(),
        ];
        assert!(!parse(&scripted).unwrap().web_data().site_data);
        let asked = [&scripted[..], &["--web-keep-site-data"]].concat();
        assert!(parse(&asked).unwrap().web_data().site_data);
        // Without a directory (no key of its own, or ephemeral) nothing is kept.
        assert!(
            !parse(&["--script", "s.txt", "--web-keep-site-data"])
                .unwrap()
                .web_data()
                .site_data
        );
        assert!(!parse(&["--web-ephemeral"]).unwrap().web_data().site_data);
    }

    /// A plain run keeps its trusted directories beside the session; a run that is
    /// measured, scripted or timed only where it is told.
    // spec: shell/app#R7
    #[test]
    fn a_plain_run_keeps_its_trust_and_a_scripted_one_only_with_a_file() {
        if let Some(file) = parse(&[]).unwrap().trust_file() {
            assert!(file.ends_with("Library/Application Support/edom/trust"));
        }
        for args in [
            &["--bench-keys", "10"][..],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            assert_eq!(parse(args).unwrap().trust_file(), None, "{args:?}");
            let told = [args, &["--trust-file", "/tmp/t"][..]].concat();
            assert_eq!(
                parse(&told).unwrap().trust_file(),
                Some(std::path::PathBuf::from("/tmp/t")),
                "{told:?}"
            );
        }
    }

    /// A plain run keeps fetched packages beside the session; a run that is measured,
    /// scripted or timed only where it is told.
    // spec: shell/app#R7
    #[test]
    fn a_plain_run_keeps_packages_and_a_scripted_one_only_with_a_directory() {
        if let Some(dir) = parse(&[]).unwrap().package_dir() {
            assert!(dir.ends_with("Library/Application Support/edom/packages"));
        }
        for args in [
            &["--bench-keys", "10"][..],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            assert_eq!(parse(args).unwrap().package_dir(), None, "{args:?}");
            let told = [args, &["--package-dir", "/tmp/p"][..]].concat();
            assert_eq!(
                parse(&told).unwrap().package_dir(),
                Some(std::path::PathBuf::from("/tmp/p")),
                "{told:?}"
            );
        }
    }

    /// A plain run keeps its history beside the session; a run that is measured,
    /// scripted or timed only where it is told.
    // spec: shell/app#R7
    #[test]
    fn a_plain_run_keeps_its_history_and_a_scripted_one_only_with_a_file() {
        if let Some(file) = parse(&[]).unwrap().history_file() {
            assert!(file.ends_with("Library/Application Support/edom/history"));
        }
        for args in [
            &["--bench-keys", "10"][..],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            assert_eq!(parse(args).unwrap().history_file(), None, "{args:?}");
            let told = [args, &["--history-file", "/tmp/h"][..]].concat();
            assert_eq!(
                parse(&told).unwrap().history_file(),
                Some(std::path::PathBuf::from("/tmp/h")),
                "{told:?}"
            );
        }
    }

    /// The blocker is on by default in a plain run, in the user's directory. A run that is
    /// measured, scripted or timed has it only where it is told to keep its lists.
    // spec: shell/app#R7
    #[test]
    fn a_plain_run_has_the_blocker_and_a_scripted_one_only_with_a_directory() {
        if let Some(dir) = parse(&[]).unwrap().blocker() {
            assert!(dir.ends_with("Library/Application Support/edom/blocker"));
        }
        for args in [
            &["--no-blocker"][..],
            &["--no-web"],
            &["--no-blocker", "--blocker-dir", "/tmp/b"],
            &["--bench-keys", "10"],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            assert_eq!(parse(args).unwrap().blocker(), None, "{args:?}");
        }
        assert_eq!(
            parse(&["--script", "steps.txt", "--blocker-dir=/tmp/b"])
                .unwrap()
                .blocker(),
            Some(std::path::PathBuf::from("/tmp/b"))
        );
    }

    /// Terminals live in the owner's daemon only in a plain run (TERM-0028).
    // spec: shell/app#R7
    #[test]
    fn a_plain_run_has_the_daemon_and_a_scripted_one_only_with_a_directory() {
        if let Some(dir) = parse(&[]).unwrap().ptyd_dir() {
            assert!(dir.ends_with("Library/Application Support/edom/ptyd"));
        }
        for args in [
            &["--no-ptyd"][..],
            &["--no-ptyd", "--ptyd-dir", "/tmp/p"],
            &["--bench-keys", "10"],
            &["--exit-after-ms", "100"],
            &["--script", "steps.txt"],
        ] {
            assert_eq!(parse(args).unwrap().ptyd_dir(), None, "{args:?}");
        }
        assert_eq!(
            parse(&["--script", "s", "--ptyd-dir", "/tmp/p"])
                .unwrap()
                .ptyd_dir(),
            Some(std::path::PathBuf::from("/tmp/p"))
        );
    }

    // spec: shell/app#R5
    #[test]
    fn evil_is_on_unless_asked_otherwise_or_benching() {
        assert!(parse(&[]).unwrap().evil());
        assert!(parse(&["--no-lisp"]).unwrap().evil());
        assert!(!parse(&["--emacs"]).unwrap().evil());
        assert!(!parse(&["--bench-keys", "10"]).unwrap().evil());
    }

    // spec: shell/app#R4
    #[test]
    fn bench_flags() {
        let args = parse(&[
            "--bench-keys",
            "200",
            "--bench-script",
            "a C-b RET",
            "--bench-interval-ms=5",
            "--exit-after-ms",
            "9000",
        ])
        .unwrap();
        let bench = args.bench().unwrap();
        assert_eq!(bench.keys, 200);
        assert_eq!(
            bench.script,
            ["a", "C-b", "RET"].map(|k| k.parse::<KeyChord>().unwrap())
        );
        assert_eq!(bench.interval, Some(Duration::from_millis(5)));
        assert_eq!(args.exit_after, Some(Duration::from_secs(9)));
    }

    // spec: shell/app#R4
    #[test]
    fn bench_script_defaults() {
        let bench = parse(&["--bench-keys=3"]).unwrap().bench().unwrap();
        assert_eq!(bench.keys, 3);
        assert_eq!(bench.script.len(), 12);
        assert_eq!(bench.interval, None);
    }

    /// A run that takes no lock because it keeps its session or cookies elsewhere uses
    /// none of the owner's files at their default paths: each comes from its flag or is
    /// none. Nothing is read or written here.
    // spec: shell/app#R93
    #[test]
    fn a_run_without_the_lock_shares_none_of_the_owners_files() {
        for args in [
            &["--session-file", "/tmp/s/session.sexp"][..],
            &["--web-dir", "/tmp/web"],
        ] {
            let run = parse(args).unwrap();
            assert_eq!(run.instance_lock(), None, "{args:?}");
            assert_eq!(run.grants_file(), None, "{args:?}");
            assert_eq!(run.trust_file(), None, "{args:?}");
            assert_eq!(run.history_file(), None, "{args:?}");
            assert_eq!(run.package_dir(), None, "{args:?}");
            assert_eq!(run.blocker(), None, "{args:?}");
            assert_eq!(run.ptyd_dir(), None, "{args:?}");
            assert_eq!(run.themes_dir(), None, "{args:?}");
            assert_eq!(run.user_data_dir(), None, "{args:?}");
            assert_eq!(run.init_record(), None, "{args:?}");
            // What its flags name, it keeps.
            let told = [
                args,
                &["--trust-file", "/tmp/t", "--history-file", "/tmp/h"][..],
            ]
            .concat();
            let told = parse(&told).unwrap();
            assert_eq!(told.trust_file(), Some("/tmp/t".into()));
            assert_eq!(told.history_file(), Some("/tmp/h".into()));
        }
        // Its own session, and beside it the picks and undo histories; no web directory.
        let session = parse(&["--session-file", "/tmp/s/session.sexp"]).unwrap();
        assert_eq!(session.session(), Some("/tmp/s/session.sexp".into()));
        assert_eq!(session.picks_file(), Some("/tmp/s/picks".into()));
        assert_eq!(session.web_data().dir, None);
        // Its own cookies, and no session (so no marker either).
        let web = parse(&["--web-dir", "/tmp/web"]).unwrap();
        assert_eq!(web.session(), None);
        assert_eq!(web.web_data().dir, Some("/tmp/web".into()));
        assert_eq!(web.web_data().legacy_home, None);
    }

    /// A test key never opens the owner's web directory (R94); init files chosen by the
    /// caller hand the run over as --dev-lisp does (R95).
    // spec: shell/app#R94, shell/app#R95
    #[test]
    fn a_test_key_needs_its_own_directory_and_chosen_init_files_hand_the_run_over() {
        let key = "ab".repeat(32);
        assert!(parse(&["--web-test-key", key.as_str()]).is_err());
        assert!(parse(&["--web-test-key", key.as_str(), "--web-dir", "/tmp/web"]).is_ok());
        for args in [
            &["--init-home", "/tmp/home"][..],
            &["--init-cache", "/tmp/cache"],
        ] {
            let run = parse(args).unwrap();
            assert!(!run.keychain_secrets(), "{args:?}");
            assert_eq!(run.web_data(), app::WebData::default(), "{args:?}");
            assert_eq!(run.init_record(), None, "{args:?}");
        }
        if std::env::var_os("HOME").is_some() {
            assert!(parse(&[]).unwrap().keychain_secrets());
        }
    }

    // spec: shell/app#R96
    #[test]
    fn a_switch_given_a_value_and_an_empty_path_are_refused() {
        for args in [
            &["--safe=no"][..],
            &["--no-session=false"],
            &["--help=1"],
            &["--session-file="],
            &["--web-dir", ""],
            &["--trust-file="],
            &["--instance-lock="],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(parse(&["--session-file=/tmp/s"]).is_ok());
        assert!(parse(&["--safe"]).unwrap().safe);
    }

    // spec: shell/app#R1, shell/app#R2
    // spec: shell/app#R66, shell/app#R98
    #[test]
    fn bad_arguments_are_rejected() {
        // Past their bounds (R66).
        assert!(parse(&["--exit-after-ms", "18446744073709551615"]).is_err());
        assert!(parse(&["--exit-after-ms", "86400001"]).is_err());
        assert!(parse(&["--exit-after-ms", "86400000"]).is_ok());
        assert!(parse(&["--bench-keys", "10000001"]).is_err());
        assert!(parse(&["--bench-keys", "5", "--bench-interval-ms", "86400001"]).is_err());
        assert!(parse(&["--key-repeat", "0,0"]).is_err());
        assert!(parse(&["--key-repeat", "180,0"]).is_err());
        assert!(parse(&["--key-repeat", "10001,20"]).is_err());
        assert!(parse(&["--key-repeat", "180,1001"]).is_err());
        assert!(parse(&["--key-repeat", "10000,1000"]).is_ok());
        assert!(parse(&["--bench-keys"]).is_err());
        assert!(parse(&["--bench-keys", "many"]).is_err());
        assert!(parse(&["--bench-keys", "5", "--bench-script", "C-"]).is_err());
        assert!(parse(&["--bench-keys", "5", "--bench-script", ""]).is_err());
        assert!(parse(&["--bench-script", "a"]).is_err());
        assert!(parse(&["--frobnicate"]).is_err());
    }

    // spec: shell/app#R64
    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_escape(r#"C-" \ a"#), r#"C-\" \\ a"#);
        assert_eq!(json_escape("\n"), "\\u000a");
    }
}
