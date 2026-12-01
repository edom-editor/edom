//! Auto-saving (FILES-0018): the text of buffers with unsaved changes to their files, kept
//! where a crash does not take it, and found again at the next start.
//!
//! As in Emacs (manual, "Auto-Saving"): with `auto-save-default` on, a buffer that visits a
//! file and has changes not saved to it is auto-saved after `auto-save-timeout` seconds
//! without input, and after `auto-save-interval` keys. The auto-save file is not the
//! file: it is `#!path!to!file#` in the directory `auto-save/` beside the session
//! (`~/Library/Application Support/edom/auto-save/`, as Emacs's
//! `auto-save-file-name-transforms` would put it), only the owner may read it, and it is
//! written by a thread of its own: the editor's thread copies a rope (which shares its
//! text) and goes on. Saving the buffer, or killing it, removes its auto-save file.
//!
//! At start, [`Editor::auto_save_check`] looks for auto-save files newer than their files
//! and says so; `recover-file`, `recover-this-file` and `recover-session` bring their text
//! back into the buffer, as an edit that can be undone and is not saved until the owner
//! saves it. An auto-save is written whatever else is paused after an internal error
//! (SHELL-0002): it never writes over a file of the owner's.

use std::collections::HashMap;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, Op, TxnSource, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::files::FILE_ERROR;
use crate::fs::FileAccess;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::package::SettingKind;

pub const AUTO_SAVE_DEFAULT: &str = "auto-save-default";
pub const AUTO_SAVE_INTERVAL: &str = "auto-save-interval";
pub const AUTO_SAVE_TIMEOUT: &str = "auto-save-timeout";

/// The directory of auto-save files, under the user's data directory.
pub const AUTO_SAVE_DIR: &str = "auto-save";

/// An auto-save file longer than this is not read back.
pub(crate) const RECOVER_LIMIT: u64 = 256 * 1024 * 1024;

/// What the writer is asked to do. A write's header is the first line of the file, before
/// the text: the path of a file whose name is a hash (R57).
enum Job {
    Write(PathBuf, Option<String>, ropey::Rope),
    Remove(PathBuf),
}

/// The longest file name the file system takes, in bytes (APFS): a longer auto-save name is
/// a hash instead (spec/core/files.md#R57).
const NAME_MAX: usize = 255;

/// The writes that failed on the writer's thread, for the editor to say
/// ([`Editor::auto_save_poll`]): the auto-save file and why.
type Failures = std::sync::Arc<std::sync::Mutex<Vec<(PathBuf, crate::fs::FsError)>>>;

/// The editor's auto-save state.
#[derive(Default)]
pub(crate) struct AutoSave {
    /// Each buffer's content state when it was last auto-saved.
    saved: HashMap<BufferId, Option<usize>>,
    /// Keys since the last auto-save.
    inputs: u64,
    /// When input last arrived, if it has since the last auto-save.
    last_input: Option<Instant>,
    writer: Option<Sender<Job>>,
    /// The writer's thread, which [`Editor::auto_save_finish`] waits for.
    thread: Option<std::thread::JoinHandle<()>>,
    /// The files whose auto-save is newer than they are, found at start.
    recoverable: Vec<PathBuf>,
    /// What the writer could not write, not said yet.
    failures: Failures,
    /// The failures said already, by buffer and kind: each is said once (R59).
    said: std::collections::HashSet<(BufferId, crate::fs::FsErrorKind)>,
    /// Buffers of no file that are auto-saved all the same, under a name a package gave
    /// ([`Editor::set_buffer_auto_save_name`]): a commit message being written.
    named: HashMap<BufferId, String>,
}

/// The longest text read back from a named auto-save ([`Editor::auto_saved_text`]).
const NAMED_READ_LIMIT: u64 = 1024 * 1024;

/// `path` with `/` made `!` and `!`, `%`, control characters and bytes that are not UTF-8
/// written `%XX`, so that two paths never give one name (spec/core/files.md#R58; Emacs's
/// doubling of `!` is not one-to-one).
fn flatten(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '/' => out.push('!'),
                '!' | '%' => out.push_str(&format!("%{:02X}", c as u32)),
                c if c.is_control() => {
                    for b in c.encode_utf8(&mut [0; 4]).bytes() {
                        out.push_str(&format!("%{b:02X}"));
                    }
                }
                c => out.push(c),
            }
        }
        for b in chunk.invalid() {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// [`flatten`] backwards.
fn unflatten(flat: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(flat.len());
    let mut rest = flat.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        match b {
            b'!' => {
                bytes.push(b'/');
                rest = tail;
            }
            b'%' => {
                let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
                bytes.push(u8::from_str_radix(hex, 16).ok()?);
                rest = &tail[2..];
            }
            b => {
                bytes.push(b);
                rest = tail;
            }
        }
    }
    if bytes.first() != Some(&b'/') {
        return None;
    }
    // The bytes came from a path's own encoded bytes, as `flatten` read them.
    let os = std::ffi::OsString::from_vec(bytes);
    Some(PathBuf::from(os))
}

/// The hashed name of `file`'s auto-save: `#H#`, H the 16 hex digits of the FNV-1a hash of
/// its path (R57).
fn hashed_name(file: &Path) -> String {
    let hash = crate::undo_history::fnv1a(file.as_os_str().as_encoded_bytes());
    format!("#{hash:016x}#")
}

/// Where `file`'s auto-save goes in `dir`, and the header its first line holds: `#FLAT#`
/// with no header, or, when that name is longer than the file system takes, `#H#` with the
/// flattened path as the header (R57).
fn auto_save_target(dir: &Path, file: &Path) -> (PathBuf, Option<String>) {
    let flat = flatten(file);
    let name = format!("#{flat}#");
    if name.len() <= NAME_MAX {
        return (dir.join(name), None);
    }
    (dir.join(hashed_name(file)), Some(flat))
}

/// The auto-save file of `file` in `dir`: its path with `/` made `!` (and `!`, `%` and
/// control characters escaped as `%XX`), between `#`s, as Emacs's transforms name it; a
/// name too long for the file system is a hash of the path (R57).
pub fn auto_save_name(dir: &Path, file: &Path) -> PathBuf {
    auto_save_target(dir, file).0
}

/// The file an auto-save file's name stands for ([`auto_save_name`] backwards), for a name
/// that is not a hash.
pub fn auto_saved_file(name: &str) -> Option<PathBuf> {
    let flat = name.strip_prefix('#')?.strip_suffix('#')?;
    unflatten(flat)
}

/// Whether `name` is a hashed auto-save name (R57).
fn is_hashed_name(name: &str) -> bool {
    name.len() == 18
        && name.starts_with('#')
        && name.ends_with('#')
        && name[1..17].bytes().all(|b| b.is_ascii_hexdigit())
}

/// The text of an auto-save file read back for `file`: its bytes without the header line a
/// hashed one has, which must name `file` (R58). `None` when it names another.
fn auto_saved_text(file: &Path, header: bool, bytes: Vec<u8>) -> Option<Vec<u8>> {
    if !header {
        return Some(bytes);
    }
    let end = bytes.iter().position(|b| *b == b'\n')?;
    let named = std::str::from_utf8(&bytes[..end])
        .ok()
        .and_then(unflatten)?;
    (named == file).then(|| bytes[end + 1..].to_vec())
}

/// The writer: a thread of its own, and the handle [`Editor::auto_save_finish`] waits on.
fn start_writer(
    files: FileAccess,
    dir: PathBuf,
    failures: Failures,
) -> (Sender<Job>, Option<std::thread::JoinHandle<()>>) {
    let (jobs, queue) = channel::<Job>();
    let spawned = std::thread::Builder::new()
        .name("edom-auto-save".to_owned())
        .spawn(move || {
            let mut made = false;
            while let Ok(job) = queue.recv() {
                // Of what piled up, only the newest text of each file is written.
                let mut pending: Vec<Job> = vec![job];
                while let Ok(more) = queue.try_recv() {
                    pending.push(more);
                }
                let mut last: HashMap<PathBuf, Option<(Option<String>, ropey::Rope)>> =
                    HashMap::new();
                let mut order = Vec::new();
                for job in pending {
                    let (path, rope) = match job {
                        Job::Write(path, header, rope) => (path, Some((header, rope))),
                        Job::Remove(path) => (path, None),
                    };
                    if !last.contains_key(&path) {
                        order.push(path.clone());
                    }
                    last.insert(path, rope);
                }
                for path in order {
                    let job = last.remove(&path).flatten();
                    // A write that fails, or panics, is a failure said and tried again at
                    // the next auto-save; the writer goes on (spec/shell/app#R108).
                    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        write_job(&files, &dir, &mut made, &path, job)
                    }));
                    let failed = match done {
                        Ok(result) => result.err(),
                        Err(_) => Some(crate::fs::FsError::new(
                            crate::fs::FsErrorKind::Other,
                            "the auto-save writer failed",
                        )),
                    };
                    if let Some(error) = failed {
                        edom_protocol::say!("edom: auto-save of {}: {error}", path.display());
                        failures
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((path, error));
                    }
                }
            }
        });
    match spawned {
        Ok(handle) => (jobs, Some(handle)),
        Err(error) => {
            edom_protocol::say!("edom: no auto-save writer: {error}");
            (jobs, None)
        }
    }
}

/// Write one file's auto-save (`job` its header and text) or remove it (`None`).
fn write_job(
    files: &FileAccess,
    dir: &Path,
    made: &mut bool,
    path: &Path,
    job: Option<(Option<String>, ropey::Rope)>,
) -> Result<(), crate::fs::FsError> {
    let Some((header, rope)) = job else {
        let _ = files.remove_file(path);
        return Ok(());
    };
    if !*made {
        *made = files.create_private_dir_all(dir).is_ok();
    }
    let mut bytes = String::new();
    if let Some(header) = header {
        bytes.push_str(&header);
        bytes.push('\n');
    }
    bytes.extend(rope.chunks());
    files.write_private_here(path, bytes.as_bytes())
}

impl Editor {
    /// The directory auto-save files go in, if this run auto-saves: under the user's data
    /// directory.
    pub fn auto_save_dir(&self) -> Option<PathBuf> {
        self.user_data_dir().map(|dir| dir.join(AUTO_SAVE_DIR))
    }

    fn auto_save_on(&self) -> bool {
        let off = match self.setting_value(AUTO_SAVE_DEFAULT) {
            Some(Value::Bool(on)) => !on,
            Some(Value::List(list)) => list.is_empty(),
            _ => false,
        };
        !off && self.auto_save_dir().is_some()
    }

    /// `auto-save-timeout` as a duration: a whole number of seconds or a decimal one (kept
    /// as a string, as `auto-revert-interval` is); 0 or less turns the idle auto-save off.
    fn auto_save_seconds(&self) -> Option<Duration> {
        let secs = match self.setting_value(AUTO_SAVE_TIMEOUT) {
            Some(Value::Int(n)) => n as f64,
            Some(Value::Str(s)) => s.trim().parse::<f64>().unwrap_or(30.0),
            _ => 30.0,
        };
        // Cut to what the clock holds: `Instant + Duration` panics past 2^63 seconds.
        (secs.is_finite() && secs > 0.0)
            .then(|| Duration::from_secs_f64(secs.min(crate::timers::MAX_TIMER_SECONDS as f64)))
    }

    fn auto_save_keys(&self) -> Option<u64> {
        match self.setting_value(AUTO_SAVE_INTERVAL) {
            Some(Value::Int(n)) if n > 0 => Some(n.unsigned_abs()),
            Some(Value::Int(_)) => None,
            _ => Some(300),
        }
    }

    /// A key or a click arrived at `now`: it counts toward `auto-save-interval`, and the
    /// idle time of `auto-save-timeout` starts again.
    pub fn auto_save_note_input(&mut self, now: Instant) {
        self.auto_save.inputs += 1;
        self.auto_save.last_input = Some(now);
    }

    /// When [`Editor::auto_save_tick`] has something to do, if it may.
    pub fn auto_save_deadline(&self) -> Option<Instant> {
        let last = self.auto_save.last_input?;
        if !self.auto_save_on() {
            return None;
        }
        if self
            .auto_save_keys()
            .is_some_and(|keys| self.auto_save.inputs >= keys)
        {
            return Some(last);
        }
        self.auto_save_seconds().map(|idle| last + idle)
    }

    /// It is `now`: auto-save the buffers that are due ([`Editor::auto_save_deadline`]).
    /// Returns how many were handed to the writer.
    pub fn auto_save_tick(&mut self, now: Instant) -> usize {
        if self.auto_save_deadline().is_none_or(|at| now < at) {
            return 0;
        }
        self.auto_save.inputs = 0;
        self.auto_save.last_input = None;
        self.do_auto_save()
    }

    /// Auto-save `buffer`, which visits no file, as `name` in the auto-save directory
    /// (0600) from now on, whenever its text has changed since (as a file's buffer is), and
    /// remove that file when the buffer is killed; `None` stops it, leaving the file. For a
    /// package's unsaved work (spec/packages/vc.md#R61). `name` is one file name: no
    /// directory, at most 200 bytes.
    pub fn set_buffer_auto_save_name(
        &mut self,
        buffer: BufferId,
        name: Option<String>,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        match name {
            Some(name) => {
                if name.is_empty()
                    || name.len() > 200
                    || name.contains('/')
                    || name.starts_with('.')
                    || name.chars().any(char::is_control)
                {
                    return Err(WireError::new(
                        BAD_INPUT,
                        "an auto-save name is one file name of at most 200 bytes",
                    ));
                }
                // Not written until it changes from here.
                let state = self.buffer(buffer).and_then(|b| b.content_state());
                self.auto_save.saved.insert(buffer, state);
                self.auto_save.named.insert(buffer, format!("named-{name}"));
            }
            None => {
                self.auto_save.named.remove(&buffer);
                self.auto_save.saved.remove(&buffer);
            }
        }
        Ok(())
    }

    /// The text kept under auto-save name `name` by a run that did not finish with it, if
    /// there is any (at most 1 MiB is read).
    pub fn auto_saved_text(&self, name: &str) -> Option<String> {
        let dir = self.auto_save_dir()?;
        let bytes = self
            .broker
            .files()
            .read(&dir.join(format!("named-{name}")), NAMED_READ_LIMIT)
            .ok()?;
        String::from_utf8(bytes).ok()
    }

    /// Remove what is kept under auto-save name `name` (the owner chose not to use it).
    pub fn auto_saved_text_forget(&mut self, name: &str) {
        self.auto_save_remove_named(&format!("named-{name}"));
    }

    fn auto_save_remove_named(&mut self, file: &str) {
        let Some(dir) = self.auto_save_dir() else {
            return;
        };
        let path = dir.join(file);
        match &self.auto_save.writer {
            Some(writer) => {
                let _ = writer.send(Job::Remove(path));
            }
            None => {
                let _ = self.broker.files().remove_file(&path);
            }
        }
    }

    /// Auto-save every buffer with changes not saved to its file and not auto-saved yet
    /// (`do-auto-save`). How many were handed to the writer.
    pub fn do_auto_save(&mut self) -> usize {
        let Some(dir) = self.auto_save_dir() else {
            return 0;
        };
        let mut sent = 0;
        // The named buffers of no file first (a commit message being written).
        let named: Vec<(BufferId, String)> = self
            .auto_save
            .named
            .iter()
            .map(|(id, name)| (*id, name.clone()))
            .collect();
        for (id, name) in named {
            let Some(buffer) = self.buffer(id) else {
                continue;
            };
            let state = buffer.content_state();
            if self.auto_save.saved.get(&id) == Some(&state) {
                continue;
            }
            let job = Job::Write(dir.join(&name), None, buffer.rope().clone());
            if self.auto_save.writer.is_none() {
                let files = self.broker.files().clone();
                let failures = self.auto_save.failures.clone();
                let (writer, thread) = start_writer(files, dir.clone(), failures);
                self.auto_save.writer = Some(writer);
                self.auto_save.thread = thread;
            }
            if self
                .auto_save
                .writer
                .as_ref()
                .is_some_and(|writer| writer.send(job).is_ok())
            {
                self.auto_save.saved.insert(id, state);
                sent += 1;
            }
        }
        // Remote buffers here, under their canonical names (spec/platform/remote-files.md
        // R72, R126).
        for id in self.modified_remote_buffers() {
            let Some((path, header)) = self.remote_auto_save_job(id, &dir) else {
                continue;
            };
            let Some(buffer) = self.buffer(id) else {
                continue;
            };
            let state = buffer.content_state();
            if self.auto_save.saved.get(&id) == Some(&state) {
                continue;
            }
            let job = Job::Write(path, Some(header), buffer.rope().clone());
            if self.auto_save.writer.is_none() {
                let files = self.broker.files().clone();
                let failures = self.auto_save.failures.clone();
                let (writer, thread) = start_writer(files, dir.clone(), failures);
                self.auto_save.writer = Some(writer);
                self.auto_save.thread = thread;
            }
            if self
                .auto_save
                .writer
                .as_ref()
                .is_some_and(|writer| writer.send(job).is_ok())
            {
                self.auto_save.saved.insert(id, state);
                sent += 1;
            }
        }
        for id in self.modified_file_buffers() {
            let Some(buffer) = self.buffer(id) else {
                continue;
            };
            let state = buffer.content_state();
            if self.auto_save.saved.get(&id) == Some(&state) {
                continue;
            }
            let Some(file) = self.buffer_file(id) else {
                continue;
            };
            // A secret's text is kept nowhere but its own file: no auto-save, as no undo
            // history (P-10, SEC-0115).
            let Some(canonical) = self.buffer_canonical_file(id) else {
                continue;
            };
            if self.undo_history_denied_at(file, canonical) {
                continue;
            }
            let (path, header) = auto_save_target(&dir, canonical);
            let job = Job::Write(path, header, buffer.rope().clone());
            let files = self.broker.files().clone();
            let failures = self.auto_save.failures.clone();
            if self.auto_save.writer.is_none() {
                let (writer, thread) = start_writer(files, dir.clone(), failures);
                self.auto_save.writer = Some(writer);
                self.auto_save.thread = thread;
            }
            let sent_job = self
                .auto_save
                .writer
                .as_ref()
                .is_some_and(|writer| writer.send(job).is_ok());
            if sent_job {
                self.auto_save.saved.insert(id, state);
                sent += 1;
            }
        }
        sent
    }

    /// Let the writer finish what it was handed, waiting at most `limit`: at a quit, so that
    /// the auto-saves a quit the system asked for made are on disk before the process ends
    /// (spec/shell/app#R106, R107). Whether it finished. A later auto-save starts a writer
    /// again.
    pub fn auto_save_finish(&mut self, limit: Duration) -> bool {
        self.auto_save.writer = None;
        let Some(thread) = self.auto_save.thread.take() else {
            return true;
        };
        let until = Instant::now() + limit;
        while !thread.is_finished() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = thread.join();
        true
    }

    /// Say the auto-saves that failed since the last call, once per buffer and kind of
    /// failure (`Auto-saving NAME...error: WHY`, as Emacs says), and let the next auto-save
    /// try them again (spec/core/files.md#R59). Whether anything was said.
    pub fn auto_save_poll(&mut self) -> bool {
        let failed = std::mem::take(
            &mut *self
                .auto_save
                .failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if failed.is_empty() {
            return false;
        }
        let Some(dir) = self.auto_save_dir() else {
            return false;
        };
        let mut said = false;
        for (path, error) in failed {
            let buffer = self.modified_file_buffers().into_iter().find(|id| {
                self.buffer_canonical_file(*id)
                    .is_some_and(|file| auto_save_name(&dir, file) == path)
            });
            let Some(buffer) = buffer else {
                continue;
            };
            // Not auto-saved: the next auto-save writes it again.
            self.auto_save.saved.remove(&buffer);
            if self.auto_save.said.insert((buffer, error.kind)) {
                let name = self.buffer_name(buffer).unwrap_or_default().to_owned();
                self.set_message(format!("Auto-saving {name}...error: {}", error.message));
                said = true;
            }
        }
        said
    }

    /// `buffer`'s auto-save is not this run's to remember any more: a remote buffer saved
    /// or reverted, whose file the remote side removed.
    pub(crate) fn auto_save_saved_forget(&mut self, buffer: BufferId) {
        self.auto_save.saved.remove(&buffer);
    }

    /// `buffer` was saved to its file, read from it again, or is going: the auto-save
    /// file this run wrote for it goes, and with `earlier` (the owner saved it) one an
    /// earlier run left too. One left by an earlier run otherwise stays, to be recovered.
    pub(crate) fn auto_save_forget(&mut self, buffer: BufferId, earlier: bool) {
        if let Some(name) = self.auto_save.named.remove(&buffer) {
            self.auto_save.saved.remove(&buffer);
            self.auto_save_remove_named(&name);
            return;
        }
        let Some(file) = self.buffer_file(buffer).map(Path::to_owned) else {
            self.auto_save.saved.remove(&buffer);
            return;
        };
        self.auto_save_forget_at(buffer, &file, earlier);
    }

    /// [`Editor::auto_save_forget`] for the auto-save file of `file`, the path `buffer`
    /// visited: a moved file's old path (R77).
    pub(crate) fn auto_save_forget_at(&mut self, buffer: BufferId, file: &Path, earlier: bool) {
        let had = self.auto_save.saved.remove(&buffer).is_some();
        if !had && !earlier {
            return;
        }
        let Some(dir) = self.auto_save_dir() else {
            return;
        };
        let file = file.to_owned();
        let path = auto_save_name(&dir, &self.canonical_of(&file));
        self.auto_save.recoverable.retain(|f| *f != file);
        match &self.auto_save.writer {
            Some(writer) => {
                let _ = writer.send(Job::Remove(path));
            }
            None => {
                let _ = self.broker.files().remove_file(&path);
            }
        }
    }

    /// Look for auto-save files newer than their files (or whose files are gone), say how
    /// many there are and how to recover them, and return them. Called at start, after the
    /// session is restored.
    pub fn auto_save_check(&mut self) -> Vec<PathBuf> {
        let Some(dir) = self.auto_save_dir() else {
            return Vec::new();
        };
        let files = self.broker.files().clone();
        let Ok(entries) = files.list(&dir, 10_000) else {
            return Vec::new();
        };
        // A hashed name holds its path on its first line (R57), which must hash to it.
        let hashed = entries
            .iter()
            .filter(|entry| is_hashed_name(&entry.name))
            .filter_map(|entry| {
                // Its first line only, at most 4 KiB: not every entry whole, on the
                // editor's thread at start (R76).
                let bytes = files.read_prefix(&dir.join(&entry.name), 4096).ok()?;
                let end = bytes.iter().position(|b| *b == b'\n')?;
                let file = std::str::from_utf8(&bytes[..end])
                    .ok()
                    .and_then(unflatten)?;
                (hashed_name(&file) == entry.name).then_some(file)
            });
        let mut found: Vec<PathBuf> = entries
            .iter()
            .filter_map(|entry| auto_saved_file(&entry.name))
            .chain(hashed.collect::<Vec<_>>())
            .filter(|file| {
                let saved = files
                    .metadata(&auto_save_name(&dir, file))
                    .ok()
                    .and_then(|m| m.modified_ns);
                let original = files.metadata(file).ok().and_then(|m| m.modified_ns);
                // A file stamped later than now (a clock that was ahead, a copy from a
                // machine whose clock was) is not trusted over its auto-save data: it is
                // offered (spec/core/files.md#R90).
                let now = files.now_ns();
                match (saved, original) {
                    (Some(saved), Some(original)) => saved > original || original > now,
                    (Some(_), None) => true,
                    _ => false,
                }
            })
            .collect();
        found.sort();
        // Remote buffers' auto-saves are kept whatever the host's file is: its time is not
        // known at start, and is never compared with this machine's (R73, R130).
        let remote: Vec<String> = entries
            .iter()
            .filter(|entry| is_hashed_name(&entry.name))
            .filter_map(|entry| {
                let bytes = files.read_prefix(&dir.join(&entry.name), 4096 + 2).ok()?;
                let end = bytes.iter().position(|b| *b == b'\n')?;
                let header = std::str::from_utf8(&bytes[..end]).ok()?;
                let canonical = header.strip_prefix("R ")?;
                // The name is checked byte for byte against the file's own (R126).
                let (path, _) = crate::remote::visit::auto_save_target(&dir, canonical);
                (path == dir.join(&entry.name)).then(|| canonical.to_owned())
            })
            .collect();
        for canonical in &remote {
            if let Ok(crate::remote::FileName::Remote(name)) =
                crate::remote::FileName::parse(canonical)
            {
                let shown = self.shown_remote_name(&name);
                let host = crate::unicode::shown_name(name.host(), 200);
                let note = format!(
                    "Auto-save data of {shown} on {host} is kept: M-x recover-file brings it back"
                );
                let before = self.message().map(str::to_owned);
                self.set_message(match before {
                    Some(before) if !before.is_empty() => format!("{before}; {note}"),
                    _ => note,
                });
            }
        }
        self.auto_save.recoverable.clone_from(&found);
        if !found.is_empty() {
            let shown = match found.as_slice() {
                [one] => self.abbreviate_path(one),
                many => format!("{} files", many.len()),
            };
            let note = format!(
                "Auto-save data is newer than {shown}: M-x recover-session (or recover-file) \
                 brings it back"
            );
            let before = self.message().map(str::to_owned);
            self.set_message(match before {
                Some(before) if !before.is_empty() => format!("{before}; {note}"),
                _ => note,
            });
        }
        found
    }

    /// The files whose auto-save data is newer than they are, as found at start and not
    /// recovered or saved since.
    pub fn auto_save_recoverable(&self) -> &[PathBuf] {
        &self.auto_save.recoverable
    }

    /// Visit `file` and replace its buffer's text with its auto-save data, as one edit that
    /// can be undone; the buffer is then modified, and saving it writes the recovered text.
    pub fn recover_file(&mut self, file: &Path) -> Result<BufferId, WireError> {
        let Some(dir) = self.auto_save_dir() else {
            return Err(WireError::new(
                FILE_ERROR,
                "This run keeps no auto-save files",
            ));
        };
        // A file on a host: its auto-save file is named by its canonical name
        // (spec/platform/remote-files.md#R166).
        if let Some(name) = self.remote_target(file)? {
            return self.recover_remote_file(&dir, &name);
        }
        let file = self.absolute(file);
        // A save in flight lands first (R73).
        self.saves_wait()?;
        let (saved, header) = auto_save_target(&dir, &self.canonical_of(&file));
        let no_data = |ed: &Editor| {
            WireError::new(
                FILE_ERROR,
                format!("No auto-save data for {}", ed.abbreviate_path(&file)),
            )
        };
        let bytes = self
            .broker
            .files()
            .read(&saved, RECOVER_LIMIT)
            .map_err(|_| no_data(self))?;
        let bytes = auto_saved_text(&file, header.is_some(), bytes).ok_or_else(|| no_data(self))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| WireError::new(FILE_ERROR, "The auto-save data is not UTF-8"))?;
        let buffer = self.open_file(&file)?;
        let len = self.buf(buffer)?.len_chars() as u64;
        self.apply_ops(
            buffer,
            &[
                Op::Delete { start: 0, end: len },
                Op::Insert { pos: 0, text },
            ],
            TxnSource::Native,
            None,
        )?;
        self.auto_save.recoverable.retain(|f| *f != file);
        self.set_message(format!(
            "Recovered {} from its auto-save data; save it to keep it",
            self.abbreviate_path(&file)
        ));
        Ok(buffer)
    }
}

fn recover_named(ed: &mut Editor, answer: &str) -> Result<AfterPrompt, WireError> {
    let path = ed.expand_path(answer.trim(), Path::new("/"));
    match unsaved_question(ed, &path) {
        Some(question) => ed.confirm(&question, move |ed| {
            ed.recover_file(&path)?;
            Ok(AfterPrompt::Done)
        })?,
        None => {
            ed.recover_file(&path)?;
        }
    }
    Ok(AfterPrompt::Done)
}

/// The question to ask before recovery replaces unsaved changes in `file`'s buffer, if it
/// has any: undo could take it back, but the question is the owner's chance not to need
/// to (R78).
fn unsaved_question(ed: &Editor, file: &Path) -> Option<String> {
    let buffer = ed.find_file_buffer(file)?;
    ed.buffer_modified(buffer).then(|| {
        format!(
            "{} has unsaved changes; replace them with the auto-save data?",
            ed.buffer_name(buffer).unwrap_or("")
        )
    })
}

/// Ask whether to recover `file`'s auto-save data, and do.
fn confirm_recover(ed: &mut Editor, file: PathBuf) -> Result<(), WireError> {
    let shown = ed.abbreviate_path(&file);
    let question = unsaved_question(ed, &file)
        .unwrap_or_else(|| format!("Recover auto-save data of {shown}?"));
    ed.confirm(&question, move |ed| {
        ed.recover_file(&file)?;
        Ok(AfterPrompt::Done)
    })
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Reversible};
    ed.define_core_setting(
        crate::settings::spec(
            AUTO_SAVE_DEFAULT,
            SettingKind::Bool,
            Value::Bool(true),
            "When #t (the default), buffers that visit files are auto-saved: their text, when \
             it has changes not saved to the file, is written to an auto-save file in \
             ~/Library/Application Support/edom/auto-save/ after auto-save-timeout seconds \
             idle or auto-save-interval keys, and found again at the next start \
             (recover-session). Saving or killing the buffer removes it (FILES-0018).",
        ),
        None,
    );
    ed.define_core_setting(
        crate::settings::spec(
            AUTO_SAVE_INTERVAL,
            SettingKind::Int,
            Value::Int(300),
            "How many keys between auto-saves; 0 auto-saves only after auto-save-timeout. \
             300, as in Emacs.",
        ),
        None,
    );
    ed.define_core_setting(
        crate::settings::spec(
            AUTO_SAVE_TIMEOUT,
            SettingKind::Number,
            Value::Int(30),
            "How many seconds without input before buffers are auto-saved; 0 auto-saves \
             only after auto-save-interval keys. 30, as in Emacs.",
        ),
        None,
    );
    ed.define_command(
        Command::new(
            "do-auto-save",
            External,
            "Auto-save every buffer with changes not saved to its file, now (FILES-0018).",
            here!(),
        )
        .run(|ed, _| {
            let n = ed.do_auto_save();
            ed.set_message(match n {
                0 => "No buffer needed auto-saving".to_owned(),
                1 => "Auto-saved 1 buffer".to_owned(),
                n => format!("Auto-saved {n} buffers"),
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "recover-file",
            Reversible,
            "Visit a file and replace its text with its auto-save data, after asking: what a \
             crash left unsaved. The buffer is then modified; save it to keep what was \
             recovered, or undo. Reads the file's name in the minibuffer, or takes it as an \
             argument.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(path)) => {
                let path = ed.expand_path(path, Path::new("/"));
                confirm_recover(ed, path)
            }
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("recover-file takes a file name, not {other:?}"),
            )),
            None => {
                let candidates: Vec<Candidate> = ed
                    .auto_save_recoverable()
                    .iter()
                    .map(|f| Candidate::new(f.to_string_lossy().into_owned()))
                    .collect();
                let prompt = Prompt::call("Recover file: ", recover_named);
                ed.prompt(prompt.candidates(candidates))
            }
        }),
    );
    ed.define_command(
        Command::new(
            "recover-this-file",
            Reversible,
            "Replace the current buffer's text with its file's auto-save data, after asking.",
            here!(),
        )
        .run(|ed, inv| {
            let Some(file) = ed.buffer_file(inv.buffer).map(Path::to_owned) else {
                return Err(WireError::new(FILE_ERROR, "This buffer visits no file"));
            };
            confirm_recover(ed, file)
        }),
    );
    ed.define_command(
        Command::new(
            "recover-session",
            Reversible,
            "Recover the auto-save data a crash left: choose a file whose auto-save data is \
             newer than it is, or \"all\" for every one. Each file's buffer is then modified, \
             with the recovered text, until it is saved.",
            here!(),
        )
        .run(|ed, _| {
            let files = ed.auto_save_recoverable().to_vec();
            if files.is_empty() {
                ed.set_message("No auto-save data is newer than its file");
                return Ok(());
            }
            let mut candidates = vec![Candidate::new("all")];
            candidates.extend(
                files
                    .iter()
                    .map(|f| Candidate::new(f.to_string_lossy().into_owned())),
            );
            let prompt = Prompt::call("Recover (a file, or all): ", move |ed, answer| {
                if answer.trim() != "all" {
                    return recover_named(ed, answer);
                }
                let mut failed = Vec::new();
                for file in &files {
                    if let Err(error) = ed.recover_file(file) {
                        failed.push(error.message);
                    }
                }
                ed.set_message(if failed.is_empty() {
                    format!("Recovered {} files; save them to keep them", files.len())
                } else {
                    failed.join("; ")
                });
                Ok(AfterPrompt::Done)
            });
            ed.prompt(prompt.candidates(candidates).require_match(true))
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/files#R44, core/files#R45, core/files#R46, core/files#R47, core/files#R48
    #[test]
    fn auto_save_names_go_both_ways() {
        let dir = Path::new("/support/auto-save");
        let file = Path::new("/Users/me/notes!/a.txt");
        let name = auto_save_name(dir, file);
        assert_eq!(
            name,
            Path::new("/support/auto-save/#!Users!me!notes%21!a.txt#")
        );
        let base = name.file_name().unwrap().to_str().unwrap();
        assert_eq!(auto_saved_file(base).as_deref(), Some(file));
        assert_eq!(auto_saved_file("notes.txt"), None);
    }
}
