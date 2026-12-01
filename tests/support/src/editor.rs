//! Driving an editor from a test: keys, typing, waiting for background work, and an editor
//! over an in-memory file system.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, MemFs};

/// Press the key sequence `seq` (`"C-x C-f"`, `"g g d w"`); the last chord's outcome.
pub fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq
        .parse()
        .unwrap_or_else(|e| panic!("{seq:?} is not a key sequence: {e:?}"));
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

/// Type `text` a character per key, a newline as `RET`.
pub fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        let chord = match c {
            '\n' => "RET".parse::<KeySeq>().expect("RET").chords()[0],
            c => KeyChord::char(c),
        };
        ed.handle_key(chord);
    }
}

/// What the editor's background waker sends: [`wait_until_woken`] sleeps on it.
pub struct Woken(Receiver<()>);

impl Woken {
    /// Wait for a wake for at most `time`; whether one came.
    pub fn wait(&self, time: Duration) -> bool {
        self.0.recv_timeout(time).is_ok()
    }
}

/// Install a background waker on `ed` and return what it wakes.
pub fn woken(ed: &mut Editor) -> Woken {
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    Woken(woken)
}

/// Apply background work, as a host does when the waker fires, until `done` holds. It
/// installs a waker of its own, so it sleeps until there is something to apply (or a timer
/// may be due) rather than spinning; a test with a waker of its own uses
/// [`wait_until_woken`]. Fails with `what` after [`crate::deadline`], which bounds a hang
/// and measures nothing.
pub fn wait_until(ed: &mut Editor, what: &str, done: impl FnMut(&Editor) -> bool) {
    let woken = woken(ed);
    wait_until_woken(ed, &woken, what, done);
}

/// [`wait_until`] with the waker the test installed ([`woken`]).
pub fn wait_until_woken(
    ed: &mut Editor,
    woken: &Woken,
    what: &str,
    mut done: impl FnMut(&Editor) -> bool,
) {
    let deadline = Instant::now() + crate::deadline();
    loop {
        ed.poll_background();
        if done(ed) {
            return;
        }
        let now = Instant::now();
        assert!(
            now < deadline,
            "timed out waiting for {what}; message {:?}",
            ed.message()
        );
        // Work that does not wake (a timer, a process's exit noticed by polling) is
        // picked up within a few milliseconds.
        let _ = woken.wait((deadline - now).min(Duration::from_millis(10)));
    }
}

/// An editor over an in-memory file system: `EditorBuilder::new().cwd("/home/me/proj")
/// .file("/home/me/proj/a.txt", "alpha\n").evil().build()`. Home is `/home/me` and the
/// working directory home unless set.
pub struct EditorBuilder {
    fs: Arc<MemFs>,
    evil: bool,
    editor: Option<Editor>,
}

impl Default for EditorBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorBuilder {
    pub fn new() -> EditorBuilder {
        let fs = Arc::new(MemFs::new());
        fs.set_home_dir("/home/me");
        fs.set_current_dir("/home/me");
        EditorBuilder {
            fs,
            evil: false,
            editor: None,
        }
    }

    /// Start from `editor` (one with packages registered, say) instead of a bare one.
    pub fn on(mut self, editor: Editor) -> EditorBuilder {
        self.editor = Some(editor);
        self
    }

    pub fn home(self, dir: &str) -> EditorBuilder {
        self.fs.set_home_dir(dir);
        self
    }

    pub fn cwd(self, dir: &str) -> EditorBuilder {
        self.fs.add_dir(dir);
        self.fs.set_current_dir(dir);
        self
    }

    pub fn file(self, path: &str, text: impl AsRef<[u8]>) -> EditorBuilder {
        self.fs.add_file(path, text);
        self
    }

    pub fn dir(self, path: &str) -> EditorBuilder {
        self.fs.add_dir(path);
        self
    }

    pub fn evil(mut self) -> EditorBuilder {
        self.evil = true;
        self
    }

    pub fn build(self) -> (Editor, Arc<MemFs>) {
        let mut ed = self.editor.unwrap_or_default();
        ed.set_file_system(self.fs.clone());
        if self.evil {
            ed.set_evil(true);
        }
        (ed, self.fs)
    }
}
