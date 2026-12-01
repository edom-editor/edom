//! Golden files for what the editor saves (decision 0153): each format, made by the
//! editor's public API on an in-memory file system, must be byte for byte the file under
//! `core/tests/golden/`, and that file must read back. A change of format (a header renamed,
//! a field reordered) cannot then go by unseen: it fails here until the golden is rewritten,
//! `EDOM_BLESS=1 cargo test -p edom-core --test all -- golden::`, and the diff is read.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::{Editor, Grant, GrantKind, MemFs, SavedSession};
use edom_test_support::{keys, type_str};

/// A fixed clock: what is saved with a time is the same on every run.
fn clock() -> u64 {
    1_800_000_000
}

fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta \"q\" λ 🦀\n");
    fs.add_dir("/home/me/proj/sub dir");
    let mut ed = edom_example_config::editor();
    ed.set_clock(clock);
    ed.set_file_system(fs.clone());
    (ed, fs)
}

/// The file at `path` on `fs`, as text.
fn read(fs: &MemFs, path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    String::from_utf8(
        fs.file(path)
            .unwrap_or_else(|| panic!("{} was written", path.display())),
    )
    .expect("saved files are UTF-8")
}

/// Compare `text` with the golden file `name`; `EDOM_BLESS=1` writes it instead.
fn golden(name: &str, text: &str) {
    let path: PathBuf = edom_test_support::manifest_dir!()
        .join("tests/golden")
        .join(name);
    if std::env::var_os("EDOM_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (EDOM_BLESS=1 writes it)", path.display()));
    assert!(
        text == want,
        "{name} is not what core/tests/golden/{name} says (EDOM_BLESS=1 rewrites it, and \
         the diff is then the change of format)\n--- golden\n{want}\n--- now\n{text}"
    );
}

#[test]
fn the_session_file() {
    let (mut ed, fs) = editor();
    type_str(&mut ed, "scratch text");
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "C-x 3");
    ed.save_session("/home/me/session.sexp").unwrap();
    let text = read(&fs, "/home/me/session.sexp");
    golden("session.sexp", &text);
    // It reads back as the session it was.
    assert_eq!(SavedSession::from_text(&text), Ok(ed.session()));
}

/// A seal that writes the body as it is, so that the golden files show the format; a run
/// with no seal writes neither the trust nor the grants file
/// (spec/security/grants-trust.md#R43).
struct PlainSeal;

impl edom_core::FileSeal for PlainSeal {
    fn seal(&self, _: &str, body: &[u8]) -> (Vec<u8>, u64) {
        (body.to_vec(), 1)
    }
    fn written(&self, _: &str, _: u64) {}
    fn open(&self, _: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(bytes.to_vec())
    }
    fn open_new(&self, _: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(bytes.to_vec())
    }
}

fn sealed(ed: &mut Editor) {
    ed.set_web_file_seal(Ok(Arc::new(PlainSeal) as Arc<dyn edom_core::FileSeal>));
}

#[test]
fn the_trust_file() {
    let (mut ed, fs) = editor();
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some("/home/me/edom/trust".into()))
        .unwrap();
    sealed(&mut ed);
    ed.trust_directory(Path::new("/home/me/proj"), true)
        .unwrap();
    ed.trust_directory(Path::new("/home/me/proj/sub dir"), true)
        .unwrap();
    // Each root's time is when the test ran (spec/security/grants-trust.md#R64): shown as
    // SECONDS.
    let text: String = read(&fs, "/home/me/edom/trust")
        .lines()
        .map(|line| match line.rsplit_once('\t') {
            Some((dir, time)) if time.parse::<i64>().is_ok() => format!("{dir}\tSECONDS\n"),
            _ => format!("{line}\n"),
        })
        .collect();
    golden("trust", &text);
}

#[test]
fn the_grants_file() {
    let (mut ed, fs) = editor();
    ed.web_files_wait_for_seal();
    ed.set_grants_file(Some("/home/me/edom/grants".into()));
    sealed(&mut ed);
    ed.grant(Grant::new("init.rkt", GrantKind::Process, "curl"), true);
    ed.grant(Grant::new("jot", GrantKind::Net, "example.org"), true);
    ed.grant(
        Grant::new("jot", GrantKind::File, "/home/me/proj/sub dir"),
        true,
    );
    // For one use only: not saved.
    ed.grant(Grant::new("jot", GrantKind::Net, "once.example"), false);
    golden("grants", &read(&fs, "/home/me/edom/grants"));
}

#[test]
fn the_picks_file() {
    let (mut ed, fs) = editor();
    ed.set_picks_file(Some("/home/me/edom/picks".into()))
        .unwrap();
    ed.record_pick("M-x", "find-file");
    ed.record_pick("M-x", "save-buffer");
    ed.record_pick("M-x", "find-file");
    ed.record_pick("buffers", "notes \"λ\".txt");
    ed.picks_flush();
    golden("picks", &read(&fs, "/home/me/edom/picks"));
}

#[test]
fn the_history_file() {
    let (mut ed, fs) = editor();
    ed.set_history_file(Some("/home/me/edom/history".into()))
        .unwrap();
    ed.history_record("https://a.test/", Some("A \"page\" λ".into()));
    ed.history_record("https://b.test/x?y=1#z", None);
    ed.history_record("https://a.test/", Some("A again".into()));
    ed.history_flush();
    golden("history", &read(&fs, "/home/me/edom/history"));
}

#[test]
fn the_undo_history_file() {
    let (mut ed, fs) = editor();
    ed.set_evil(true);
    ed.set_undo_history_dir(Some("/home/me/edom/undo-history".into()));
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "A");
    type_str(&mut ed, " one");
    keys(&mut ed, "ESC");
    keys(&mut ed, "A");
    type_str(&mut ed, " two");
    keys(&mut ed, "ESC u");
    keys(&mut ed, "C-x C-s");
    let path = ed
        .undo_history_file(Path::new("/home/me/proj/notes.txt"))
        .unwrap();
    assert!(
        path.starts_with("/home/me/edom/undo-history"),
        "{}",
        path.display()
    );
    golden("undo-history.sexp", &read(&fs, &path));
}

// ----- a session file the editor did not write ----------------------------------------------

/// The golden session, cut or with a character put in anywhere.
fn damaged_session() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let text = std::fs::read_to_string(
        edom_test_support::manifest_dir!().join("tests/golden/session.sexp"),
    )
    .expect("the golden session");
    let len = text.len();
    (0..=len, any::<char>(), any::<bool>()).prop_map(move |(at, c, cut)| {
        let mut at = at;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        if cut {
            text[..at].to_owned()
        } else {
            format!("{}{c}{}", &text[..at], &text[at..])
        }
    })
}

proptest::proptest! {
    /// Reading a session file never panics, whatever it holds (a file left half written,
    /// edited by hand, or not a session at all): it is a session or an error.
    #[test]
    fn a_session_file_of_any_text_is_read_or_refused(text in proptest::prelude::any::<String>()) {
        let _ = SavedSession::from_text(&text);
    }

    #[test]
    fn a_damaged_session_file_is_read_or_refused(text in damaged_session()) {
        if let Ok(session) = SavedSession::from_text(&text) {
            // What reads writes back and reads again as itself.
            proptest::prop_assert_eq!(SavedSession::from_text(&session.to_text()), Ok(session));
        }
    }
}
