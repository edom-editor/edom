//! Helpers for the headless end-to-end tests in `tests/`.

use std::path::PathBuf;

use edom_core::KeySeq;
use edom_lisp_host::{Session, SessionOutcome};

pub mod boundary;

/// The repository root.
pub fn repo_root() -> PathBuf {
    // The edom checkout, whichever repository's tests use this crate (a distribution's
    // too, decision 0182).
    edom_test_support::edom_root()
}

/// Feed a key sequence in protocol syntax (`"C-c u"`); returns the last chord's outcome.
pub fn press(session: &mut Session, keys: &str) -> SessionOutcome {
    let seq: KeySeq = keys.parse().expect("valid key sequence");
    let mut last = None;
    for chord in seq.chords() {
        last = Some(session.key(*chord));
    }
    last.expect("key sequences are non-empty")
}

/// Type text one character per keystroke.
pub fn type_text(session: &mut Session, text: &str) {
    for c in text.chars() {
        let chord = match c {
            '\n' => "RET".parse().expect("RET"),
            c => edom_core::KeyChord::char(c),
        };
        session.key(chord);
    }
}

/// An example init file's keys, bound from Rust (decision 0127), for tests that drive edom
/// through them.
pub use edom_example_config as example_config;

/// A distribution's list of packages, as a function of no arguments.
pub type PackageList = fn() -> Vec<edom_dist::edom_api::package::NativePackage>;

static PACKAGES: std::sync::OnceLock<PackageList> = std::sync::OnceLock::new();

/// Make the sessions of these helpers with `list` beside the core's packages: edom's own
/// tests name none, a distribution's tests name theirs before they make a session
/// (decision 0182). The first list named holds for the process.
pub fn use_packages(list: PackageList) {
    let _ = PACKAGES.set(list);
}

/// A new editor with the core's packages and those [`use_packages`] named.
pub fn editor() -> edom_core::Editor {
    edom_dist::editor_with(PACKAGES.get().map(|list| list()).unwrap_or_default())
}

/// A session with the real Racket runtime, the default init (`lisp/init/main.rkt`) and the
/// examples tests use (`lisp/examples/main.rkt`, decision 0129), every package enabled, and
/// the example keys (`s-j`, `M-h` ...) bound as an init file binds them.
///
/// The invoke budget is wide so that results do not depend on how fast Racket answers; the
/// tests that are about budgets set their own.
pub fn lisp_session() -> Session {
    let mut config = edom_lisp_host::HostConfig::new(repo_root());
    config.init_files = example_init_files();
    config.invoke_budget = std::time::Duration::from_secs(30);
    // Remote control's eval runs in a sandboxed runtime of its own, started at the first
    // `eval` (spec/security/principals.md#R71).
    config.sandbox = Some(test_sandbox("lisp", &[]));
    let mut session = Session::with_lisp(&config, editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    example_config::enable_all_packages(&mut session.editor);
    example_config::bind(&mut session.editor);
    session
}

/// edom's default init and the examples the tests use (`upcase-word-at-point` on `C-c u`, the
/// s.el and dash.el commands, the page commands' `C-c` keys; decision 0129).
pub fn example_init_files() -> Vec<PathBuf> {
    let root = repo_root();
    vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join(edom_lisp_host::EXAMPLE_INIT),
    ]
}

/// Press a key sequence bound to a Lisp command and wait until the command has finished,
/// whether or not it fit in the invoke budget. Panics if the command fails.
pub fn press_lisp(session: &mut Session, keys: &str) {
    use edom_lisp_host::InvokeOutcome;
    match press(session, keys) {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => {}
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            command,
        } => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id)
                {
                    result.unwrap_or_else(|e| panic!("{command} failed in the background: {e}"));
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{command} never finished"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        other => panic!("{keys} did not run a Lisp command to completion: {other:?}"),
    }
}

/// Press undo `times` times.
pub fn undo(session: &mut Session, times: usize) {
    for _ in 0..times {
        press(session, "C-/");
    }
}

/// A directory under the system's temporary directory, removed when dropped. Tests that
/// touch the real file system stay inside one.
pub use edom_test_support::TempDir;

/// The sandbox of guarded packages for a test's session, in a fresh directory below `/tmp`
/// (short, for the profile's paths), reading `reads` besides the packages' own directories:
/// guarded packages run only there, never in the owner's runtime (SEC-0168 step 1,
/// spec/security/principals.md#R70), and remote control's eval in a sandbox of its own
/// beside it (R71).
pub fn test_sandbox(name: &str, reads: &[PathBuf]) -> edom_lisp_host::sandbox::Sandbox {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(format!(
        "/tmp/edom-it-{}-{name}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data/tmp")).expect("the sandbox's directory");
    let dir = dir.canonicalize().expect("the sandbox's directory");
    let mut sandbox = edom_lisp_host::sandbox::Sandbox::new(dir.join("data"));
    sandbox.read_dirs = reads
        .iter()
        .map(|r| {
            let _ = std::fs::create_dir_all(r);
            r.canonicalize().unwrap_or_else(|_| r.clone())
        })
        .collect();
    sandbox
}
