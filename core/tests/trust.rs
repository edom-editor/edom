//! Workspace trust (docs/design/decisions/security.md, SEC-0001 to SEC-0005): nothing that runs
//! code from a directory starts there until the owner has trusted it. A repository with a
//! `.git/config` whose `core.fsmonitor` writes a marker, an `.envrc` that writes one and a
//! "language server" that writes one is opened untrusted, and no marker appears; trusted,
//! all three do. Scripted programs (MemProcesses) check the questions, the answers and the
//! other features. Temporary directories only: the owner's trust file is never touched.

use edom_example_config as example_config;

use std::path::{Path, PathBuf};

use std::sync::Arc;
use std::time::Duration;

use edom_core::{Editor, FakePiped, FakeRun, KeyOutcome, KeySeq, MemFs, MemProcesses};

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

fn answer(ed: &mut Editor, answer: &str) {
    assert!(ed.minibuffer().is_some(), "a prompt is open");
    type_str(ed, answer);
    keys(ed, "RET");
}

fn prompt(ed: &Editor) -> Option<String> {
    ed.minibuffer().map(|m| m.prompt().to_owned())
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("edom-trust-test-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).expect("a fresh temporary directory");
        TempDir(path.canonicalize().expect("the directory exists"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scripted() -> (Editor, Arc<MemFs>, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/src/foo/.git");
    fs.add_file("/home/me/src/foo/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/src/foo/src/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/src/foo/src/lib.rs", "\n");
    fs.add_file("/home/me/src/foo/A.agda", "module A where\n");
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("rust-analyzer", |_| FakePiped::new(|_| Default::default()));
    processes.piped_program("agda", |_| FakePiped::new(|_| Default::default()));
    processes.program("git", |_| FakeRun::prints(""));
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes.clone());
    ed.set_evil(true);
    (ed, fs, processes)
}

/// Whether the trust file's text keeps `dir`: a line of it, its time after a tab
/// (spec/security/grants-trust.md#R64).
fn kept(text: &str, dir: &str) -> bool {
    text.lines().any(|line| {
        line.rsplit_once('\t')
            .is_some_and(|(name, time)| name == dir && time.parse::<i64>().is_ok())
    })
}

// spec: security/grants-trust#R28
#[test]
fn trust_directory_takes_no_directory_from_lisp() {
    let (mut ed, _, _) = scripted();
    let outcome = ed.menu_command(
        "trust-directory",
        None,
        vec![edom_core::Value::Str("/home/me/src/foo".to_owned())],
    );
    assert!(!matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    assert!(!ed.is_trusted(Path::new("/home/me/src/foo")));
    assert_eq!(prompt(&ed).as_deref(), Some("Trust directory: "));
}

/// A seal with generations kept across runs, as the app's (`Vault`) keeps them in the
/// Keychain: a file with no tag opens with `open` only while none of its purpose was ever
/// written (a file of an older build), never with `open_new`.
#[derive(Default)]
struct KeptSeal {
    newest: std::sync::Mutex<std::collections::HashMap<String, u64>>,
}

impl KeptSeal {
    fn newest(&self, purpose: &str) -> u64 {
        *self.newest.lock().unwrap().get(purpose).unwrap_or(&0)
    }

    fn open_tagged(&self, purpose: &str, bytes: &[u8], untagged: bool) -> Result<Vec<u8>, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_owned())?;
        let body_end = text
            .trim_end_matches('\n')
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let fields: Vec<&str> = text[body_end..].trim_end().split('\t').collect();
        let ["tag", tagged, generation, len] = fields[..] else {
            return if untagged && self.newest(purpose) == 0 {
                Ok(bytes.to_vec())
            } else {
                Err("it has no tag, and edom wrote it with one".to_owned())
            };
        };
        if tagged != purpose || len != body_end.to_string() {
            return Err("its tag does not match".to_owned());
        }
        let generation: u64 = generation.parse().map_err(|_| "bad tag".to_owned())?;
        if generation < self.newest(purpose) {
            return Err("it is an older copy".to_owned());
        }
        Ok(bytes[..body_end].to_vec())
    }
}

impl edom_core::FileSeal for KeptSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        let generation = self.newest(purpose) + 1;
        let mut out = body.to_vec();
        out.extend_from_slice(format!("tag\t{purpose}\t{generation}\t{}\n", body.len()).as_bytes());
        (out, generation)
    }

    fn written(&self, purpose: &str, generation: u64) {
        let mut newest = self.newest.lock().unwrap();
        let have = newest.entry(purpose.to_owned()).or_insert(0);
        *have = (*have).max(generation);
    }

    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, true)
    }

    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, false)
    }
}

/// One start of the app's: the trust file named once the seal is known to be coming, read
/// once it is in.
fn sealed_start(fs: &Arc<MemFs>, seal: &Arc<KeptSeal>, file: &Path) -> Editor {
    let (mut ed, _, _) = scripted();
    ed.set_file_system(fs.clone());
    ed.wait_for_trust_file();
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some(file.to_owned())).unwrap();
    assert!(ed.trust_file_unread());
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(!ed.trust_file_unread());
    ed
}

// spec: security/grants-trust#R36
#[test]
fn a_root_whose_name_cannot_be_kept_is_trusted_until_quit_and_never_written() {
    let file = PathBuf::from("/home/me/Library/Application Support/edom/trust");
    let seal = Arc::new(KeptSeal::default());
    let fs = {
        let (ed, fs, _) = scripted();
        drop(ed);
        fs
    };
    let mut ed = sealed_start(&fs, &seal, &file);
    for name in ["/home/me/x\n/home/me", "/home/me/y\r", "/home/me/z "] {
        fs.add_dir(name);
        let root = ed.trust_directory(Path::new(name), true).unwrap();
        assert!(ed.is_trusted(&root), "{name:?}");
        assert!(
            ed.trust().roots().contains(&(root.clone(), false)),
            "{name:?} is trusted for the session only"
        );
    }
    let saved = String::from_utf8(fs.file(&file).unwrap_or_default()).unwrap();
    assert!(!kept(&saved, "/home/me"), "{saved}");
    // The next run trusts none of them, and not the home directory.
    let again = sealed_start(&fs, &seal, &file);
    assert!(!again.is_trusted(Path::new("/home/me/src")));
    assert!(
        again.trust().roots().is_empty(),
        "{:?}",
        again.trust().roots()
    );
}

/// Two runs on one trust file (the one-edom lock could not be taken): what one stops
/// trusting is not written back by the other, which keeps its own changes and the other's
/// (spec/shell/app.md#R115, D43).
// spec: shell/app#R115
#[test]
fn a_run_writing_the_trust_file_keeps_what_another_run_changed_in_it() {
    let file = PathBuf::from("/home/me/Library/Application Support/edom/trust");
    let seal = Arc::new(KeptSeal::default());
    let fs = {
        let (ed, fs, _) = scripted();
        drop(ed);
        fs
    };
    for dir in ["/home/me/src/bar", "/home/me/src/baz"] {
        fs.add_dir(dir);
    }
    let mut first = sealed_start(&fs, &seal, &file);
    first
        .trust_directory(Path::new("/home/me/src/foo"), true)
        .unwrap();
    let mut second = sealed_start(&fs, &seal, &file);
    assert!(second.is_trusted(Path::new("/home/me/src/foo")));
    // The owner stops trusting foo in the first run; the second then trusts bar.
    assert!(first
        .untrust_directory(Path::new("/home/me/src/foo"))
        .unwrap());
    second
        .trust_directory(Path::new("/home/me/src/bar"), true)
        .unwrap();
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(!saved.contains("/home/me/src/foo"), "{saved}");
    assert!(kept(&saved, "/home/me/src/bar"), "{saved}");
    // The second run no longer trusts foo either.
    assert!(!second.is_trusted(Path::new("/home/me/src/foo")));
    // The first keeps bar when it writes next, and adds its own.
    first
        .trust_directory(Path::new("/home/me/src/baz"), true)
        .unwrap();
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(kept(&saved, "/home/me/src/bar"), "{saved}");
    assert!(kept(&saved, "/home/me/src/baz"), "{saved}");
    assert!(!saved.contains("/home/me/src/foo"), "{saved}");
    // A file that does not read when it is written (changed by hand) is written with what
    // this run trusts, as before.
    fs.add_file(&file, "/home/me/src/foo\n");
    second
        .trust_directory(Path::new("/home/me/src/baz"), true)
        .unwrap();
    let again = sealed_start(&fs, &seal, &file);
    assert!(!again.is_trusted(Path::new("/home/me/src/foo")));
    assert!(again.is_trusted(Path::new("/home/me/src/bar")));
    assert!(again.is_trusted(Path::new("/home/me/src/baz")));
}

/// A directory trusted that is not itself a project says what that covers
/// (spec/security/grants-trust.md#R64).
// spec: security/grants-trust#R64
#[test]
fn trusting_a_directory_that_is_not_a_project_says_so() {
    let (mut ed, fs, _) = scripted();
    fs.add_dir("/home/me/plain");
    assert!(!ed.trusted_or_ask(Path::new("/home/me/plain"), "a test would run its code"));
    ed.poll_background();
    answer(&mut ed, "yes");
    assert_eq!(
        ed.message(),
        Some(
            "Trusted ~/plain. It is not one project: the projects in it now may run their \
             code, and one put in it later is asked about first"
        )
    );
}

/// A project made below a trusted directory after it was trusted is not covered by it: it
/// is asked about on its own, the question saying where it is; one there before, and a
/// plain directory made later, are covered. A trust file of an older edom, without times,
/// is taken as trusted when read, and written again with them. Real directories and birth
/// times (spec/security/grants-trust.md#R64, D30). Seen failing first: the new project
/// was trusted with no question.
// spec: security/grants-trust#R64
#[test]
fn a_project_made_under_a_trusted_directory_later_is_asked_about() {
    let base = TempDir::new("later");
    let src = base.path("src");
    std::fs::create_dir_all(src.join("old/src")).unwrap();
    std::fs::write(src.join("old/Cargo.toml"), "[package]\n").unwrap();
    let born = |dir: &Path| -> i64 {
        std::fs::metadata(dir)
            .unwrap()
            .created()
            .expect("the file system keeps birth times")
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    };
    // Trusted when the old project was made; the new one is made a second later.
    let trusted_at = born(&src.join("old"));
    let file = base.path("trust");
    std::fs::write(&file, format!("# edom\n{}\t{trusted_at}\n", src.display())).unwrap();
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        <= trusted_at
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::create_dir_all(src.join("new/src")).unwrap();
    std::fs::write(src.join("new/Cargo.toml"), "[package]\n").unwrap();
    std::fs::create_dir_all(src.join("plain")).unwrap();
    assert!(born(&src.join("new")) > trusted_at);

    let seal = Arc::new(KeptSeal::default());
    let mut ed = example_config::editor();
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some(file.clone())).unwrap();
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(ed.is_trusted(&src.join("old/src")));
    assert!(ed.is_trusted(&src.join("plain")), "not a project");
    assert!(!ed.is_trusted(&src.join("new")));
    assert!(!ed.is_trusted(&src.join("new/src")));
    assert!(!ed.trusted_or_ask(&src.join("new/src"), "a test would run its code"));
    ed.poll_background();
    let question = prompt(&ed).expect("asked");
    let new = src.join("new");
    assert!(
        question.starts_with(&format!(
            "{} is not trusted: a test would run its code. It was made in {} after you \
             trusted that, so it is asked about on its own.",
            new.display(),
            src.display()
        )),
        "{question}"
    );
    answer(&mut ed, "yes");
    assert!(ed.is_trusted(&src.join("new/src")));
    let saved = String::from_utf8(std::fs::read(&file).unwrap()).unwrap();
    assert!(kept(&saved, &new.display().to_string()), "{saved}");
    assert!(
        saved.contains(&format!("{}\t{trusted_at}\n", src.display())),
        "the root keeps its time: {saved}"
    );

    // An older edom's file, no times: trusted from when it is read, and written with them.
    std::fs::write(&file, format!("{}\n", src.display())).unwrap();
    let fresh = Arc::new(KeptSeal::default());
    let mut again = example_config::editor();
    again.web_files_wait_for_seal();
    again.set_trust_file(Some(file.clone())).unwrap();
    again.set_web_file_seal(Ok(fresh as Arc<dyn edom_core::FileSeal>));
    assert!(
        again.is_trusted(&src.join("new/src")),
        "made before the read"
    );
    let saved = String::from_utf8(std::fs::read(&file).unwrap()).unwrap();
    assert!(kept(&saved, &src.display().to_string()), "{saved}");
}
