//! Remote buffers (spec/platform/remote-files.md §4.6 to §4.9): a buffer that visits a
//! file on a host. It is made at once, holding nothing and read-only, and filled when the
//! text comes (R53 to R55); it is saved by handing its text to the connection's save
//! queue, after its auto-save file is written here (R61 to R64); a save whose answer was
//! lost is settled by the file's hash when the host is reached again, never marked saved
//! without that proof (R67, R68); the agent watches its file (R79, R80).
//!
//! A remote buffer is not in the editor's local visits: everything that takes a local
//! `Path` (`buffer_file`, the local watcher, packages) sees it as a buffer with no file
//! (R12). What it needs of saving, reverting and auto-saving is done here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, TxnSource, WireError};
use edom_terminal::ptyd::files::{FailKind, Precondition, Stat, WatchEvent, WriteMode};

use super::hub::{self, Connection, RemoteError, WatchFor};
use super::name::{Identity, RemoteName};
use super::AUTO_REVERT_REMOTE_FILES;
use crate::auto_revert::DiskState;
use crate::editor::Editor;
use crate::files::{LineEnding, FILE_ERROR};
use crate::minibuffer::AfterPrompt;
use crate::mode_line::SegmentText;

/// A remote buffer's state (R71).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBufferState {
    /// Restored from the session and not shown yet: nothing asked of the host (R107).
    NotRead,
    Reading,
    /// The host could not be reached: the buffer holds a placeholder, not its text.
    Unreachable(String),
    Loaded,
    /// A save was handed over and not answered yet; the buffer stays editable.
    Saving,
    /// The connection went after the commit was sent: the save may or may not have
    /// happened, which the file's hash will tell (R67, R68).
    SaveUnconfirmed,
}

impl RemoteBufferState {
    /// Whether the text may be edited (R71).
    pub fn editable(&self) -> bool {
        matches!(
            self,
            RemoteBufferState::Loaded
                | RemoteBufferState::Saving
                | RemoteBufferState::SaveUnconfirmed
        )
    }
}

/// What the file was when the buffer's text was read or saved: by the host's clock (R76).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemoteStamp {
    pub mtime_ns: i64,
    pub len: u64,
    pub hash: Option<u64>,
    pub host_time_ns: i64,
}

impl RemoteStamp {
    fn of(stat: &Stat, hash: Option<u64>) -> RemoteStamp {
        RemoteStamp {
            mtime_ns: stat.mtime_ns,
            len: stat.len,
            hash,
            host_time_ns: stat.host_time_ns,
        }
    }

    /// Taken within 2 s of the file's time by the host's clock: a later write could keep
    /// the stat, so the hash decides (R76).
    fn racy(&self) -> bool {
        self.host_time_ns.saturating_sub(self.mtime_ns) < crate::auto_revert::RACY_NS
    }

    fn same_stat(&self, stat: &Stat) -> bool {
        self.mtime_ns == stat.mtime_ns && self.len == stat.len
    }
}

/// A save sent and not confirmed: what was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    pub len: u64,
    pub hash: u64,
    pub state: Option<usize>,
    pub lines: usize,
}

/// A remote buffer's visit.
pub(crate) struct RemoteVisit {
    /// The name as visited; [`RemoteVisit::canonical`] once the host answered.
    pub visited: RemoteName,
    pub canonical: Option<RemoteName>,
    /// The canonical name with links resolved on the host (R56).
    pub resolved: Option<RemoteName>,
    pub identity: Option<Identity>,
    pub state: RemoteBufferState,
    pub disk: DiskState,
    pub line_ending: LineEnding,
    pub on_disk: bool,
    pub stamp: Option<RemoteStamp>,
    /// The save in flight or not confirmed.
    pub sent: Option<Sent>,
    pub watch: Option<u32>,
    /// The point to put once the text came (R108).
    pub pending_point: Option<usize>,
    /// The line (1-based) to put point at once the text came (R201): a visit at a line
    /// asked for before the text was read.
    pub pending_line: Option<usize>,
    /// The latest request's token: older answers are dropped.
    pub token: u64,
    /// Opened for the owner (find-file): a recent file once its canonical name is known.
    pub opened: bool,
}

impl RemoteVisit {
    pub(crate) fn name(&self) -> &RemoteName {
        self.canonical.as_ref().unwrap_or(&self.visited)
    }

    /// The local name on the host, as bytes for a request.
    fn path(&self) -> Option<Vec<u8>> {
        self.canonical
            .as_ref()
            .and_then(RemoteName::absolute)
            .map(|p| p.as_os_str().as_encoded_bytes().to_vec())
    }
}

/// What a read found.
pub(crate) struct ReadDone {
    identity: Identity,
    canonical: RemoteName,
    resolved: Option<RemoteName>,
    found: Option<(Stat, Vec<u8>, u64)>,
}

pub(crate) enum ReadFail {
    /// The connection: placeholder, try again on revert (R57).
    Unreachable(String),
    /// A directory: a remote dired buffer takes its place (R54).
    Directory(Identity, RemoteName),
    /// Refused as a local file would be (R54): the buffer goes.
    Refused(String),
}

/// The content hash the core uses (`spec/core/files.md` §2).
fn hash(bytes: &[u8]) -> u64 {
    crate::auto_revert::content_hash(bytes)
}

fn lines_of(rope: &ropey::Rope) -> usize {
    let breaks = rope.len_lines() - 1;
    let open = rope.len_chars() > 0 && rope.char(rope.len_chars() - 1) != '\n';
    breaks + usize::from(open)
}

/// Read `name` on its host (R54, R55, R56): its identity resolved, the files channel (an
/// owner's connect with `owner`), then `Read` and `Realpath` sent together (P3). A file
/// whose bytes changed while they came is read once more.
fn read_remote(
    hub: &hub::Hub,
    name: &RemoteName,
    owner: bool,
    limit: u64,
) -> Result<ReadDone, ReadFail> {
    let identity = hub.identity(&name.hops);
    let Some(conn) = hub.connection(&identity, &name.hops) else {
        return Err(ReadFail::Unreachable(
            "Too many hosts are connected (M-x tramp-cleanup-connection)".to_owned(),
        ));
    };
    let files = conn
        .files(owner)
        .map_err(|no| ReadFail::Unreachable(no.why))?;
    let home = PathBuf::from(String::from_utf8_lossy(&files.welcome().home).into_owned());
    let local = name.absolute_with(&home);
    let canonical = name.canonicalized(&identity, local.clone());
    let path = local.as_os_str().as_encoded_bytes().to_vec();
    let host = identity.host().to_owned();
    for attempt in 0..2 {
        let (read, real) = std::thread::scope(|scope| {
            let real = scope.spawn(|| files.realpath(&path));
            (files.read(&path, limit), real.join())
        });
        let resolved = match real {
            Ok(Ok((true, real))) => Some(
                canonical.with_local(PathBuf::from(String::from_utf8_lossy(&real).into_owned())),
            ),
            _ => None,
        };
        let shown = canonical.shown_with(|_| None, Some(&home));
        return match read {
            Ok((stat, bytes, got)) => {
                lock_cache_put(&conn, &path, &stat);
                Ok(ReadDone {
                    identity,
                    canonical,
                    resolved,
                    found: Some((stat, bytes, got)),
                })
            }
            Err(error) => match RemoteError::from(error) {
                RemoteError::Fail(FailKind::NotFound, _) => Ok(ReadDone {
                    identity,
                    canonical,
                    resolved,
                    found: None,
                }),
                RemoteError::Fail(FailKind::IsADirectory, _) => {
                    Err(ReadFail::Directory(identity, canonical))
                }
                RemoteError::Fail(FailKind::TooLarge, _) => Err(ReadFail::Refused(format!(
                    "{shown} exceeds the limit of {} for opening a file",
                    crate::files::mebibytes(limit)
                ))),
                RemoteError::Fail(FailKind::NotAFile, _) => {
                    Err(ReadFail::Refused(format!("{shown} is not a regular file")))
                }
                RemoteError::Fail(FailKind::Changed, _) if attempt == 0 => continue,
                RemoteError::Fail(FailKind::Changed, _) => Err(ReadFail::Refused(format!(
                    "the file on {host} changed while it was read"
                ))),
                RemoteError::Fail(FailKind::PermissionDenied, _) => {
                    Err(ReadFail::Refused(format!("Permission denied: {shown}")))
                }
                RemoteError::Fail(_, message) => Err(ReadFail::Refused(format!(
                    "{shown}: {}",
                    crate::unicode::shown_name(&message, 200)
                ))),
                RemoteError::Unreachable(why) => Err(ReadFail::Unreachable(why)),
            },
        };
    }
    Err(ReadFail::Refused(format!(
        "the file on {host} changed while it was read"
    )))
}

fn lock_cache_put(conn: &Arc<Connection>, path: &[u8], stat: &Stat) {
    conn.cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .put(path.to_vec(), stat.clone());
}

/// The name of a remote buffer's auto-save file in `dir` (R72, R126): always the hashed
/// form, `#H#` with H the FNV-1a hash of the canonical name, whose first line is `R ` and
/// the canonical name byte for byte. Two canonical names that differ in any byte never
/// name one local file, whatever the local volume folds.
pub(crate) fn auto_save_target(dir: &Path, canonical: &str) -> (PathBuf, String) {
    let header = format!("R {canonical}");
    let h = crate::undo_history::fnv1a(header.as_bytes());
    (dir.join(format!("#{h:016x}#")), header)
}

impl Editor {
    // ----- visiting --------------------------------------------------------------------

    /// The buffer visiting remote file `name`, made in the current workspace if none does
    /// (R53): at once, empty, read-only and `reading`; the text is read on a thread and
    /// fills it when it comes. It does not become current.
    pub fn visit_remote_file(&mut self, name: &RemoteName) -> Result<BufferId, WireError> {
        self.visit_remote_in(self.workspace, name, true)
    }

    /// [`Editor::visit_remote_file`] with point at line `line` (1-based, past the last
    /// line the last): at once when its text is here, else when it comes (R201).
    pub fn visit_remote_file_at_line(
        &mut self,
        name: &RemoteName,
        line: usize,
    ) -> Result<BufferId, WireError> {
        let buffer = self.visit_remote_file(name)?;
        let loaded = match self.remote.visits.get_mut(&buffer) {
            Some(visit) if visit.state == RemoteBufferState::Loaded => true,
            Some(visit) => {
                visit.pending_line = Some(line);
                visit.pending_point = None;
                false
            }
            None => true,
        };
        if loaded {
            self.remote_point_at_line(buffer, line);
        }
        Ok(buffer)
    }

    /// Put `buffer`'s point at the start of line `line` (1-based), the last line past it.
    fn remote_point_at_line(&mut self, buffer: BufferId, line: usize) {
        let Some(leaf) = self.buffer(buffer) else {
            return;
        };
        let line = line
            .saturating_sub(1)
            .min(leaf.len_lines().saturating_sub(1));
        let pos = leaf.line_start(line);
        let _ = self.set_point(buffer, pos);
    }

    /// [`Editor::visit_remote_file`], and make the buffer current: what find-file does with
    /// a remote name.
    pub fn open_remote_file(&mut self, name: &RemoteName) -> Result<BufferId, WireError> {
        // A name that ends at a directory (the home, `/ssh:h:/`) is listed (R83).
        if name.file_name().is_none_or(|n| n.is_empty()) {
            return self.remote_dired(name);
        }
        let buffer = self.visit_remote_file(name)?;
        self.switch_to_buffer(buffer)?;
        self.remote_note_opened(buffer);
        Ok(buffer)
    }

    /// [`Editor::open_remote_file`] for remote control (spec/platform/remote-control.md#R121):
    /// code held, and a buffer it made held too, so that it is not a recent file and does
    /// not reach the session until the owner acts in it.
    pub(crate) fn open_remote_held(&mut self, name: &RemoteName) -> Result<BufferId, WireError> {
        self.remote_control_hold_code(true);
        if name.file_name().is_none_or(|n| n.is_empty()) {
            return self.remote_dired(name);
        }
        let existed = self.remote_visiting(name).is_some();
        let buffer = self.visit_remote_file(name)?;
        self.switch_to_buffer(buffer)?;
        match existed {
            true => self.remote_note_opened(buffer),
            false => self.remote_control_hold_buffer(buffer),
        }
        Ok(buffer)
    }

    fn visit_remote_in(
        &mut self,
        workspace: crate::NodeId,
        name: &RemoteName,
        read: bool,
    ) -> Result<BufferId, WireError> {
        if let Some(buffer) = self.remote_visiting(name) {
            return Ok(buffer);
        }
        let base = name.file_name().filter(|n| !n.is_empty()).ok_or_else(|| {
            WireError::new(
                FILE_ERROR,
                format!("{} is a directory", self.shown_remote_name(name)),
            )
        })?;
        let buffer_name = self.remote_buffer_name(&base, name.host(), None);
        let buffer = self.create_text_node(workspace, &buffer_name, "")?;
        self.set_buffer_read_only(buffer, true)?;
        if let Some(local) = name.absolute() {
            self.set_language_for_path(buffer, local);
        } else if let Some(file) = name.file_name() {
            self.set_language_for_path(buffer, Path::new(&file));
        }
        self.remote.next_token += 1;
        let state = if read {
            RemoteBufferState::Reading
        } else {
            RemoteBufferState::NotRead
        };
        self.remote.visits.insert(
            buffer,
            RemoteVisit {
                visited: name.clone(),
                canonical: name.is_canonical().then(|| name.clone()),
                resolved: None,
                identity: name
                    .identity()
                    .or_else(|| self.remote.hub.identity_known(&name.hops)),
                state,
                disk: DiskState::InStep,
                line_ending: LineEnding::Lf,
                on_disk: false,
                stamp: None,
                sent: None,
                watch: None,
                pending_point: None,
                pending_line: None,
                token: self.remote.next_token,
                opened: false,
            },
        );
        self.note_session_change();
        if read {
            let owner = self.owner_key_effect();
            self.remote_start_read(buffer, owner);
        }
        Ok(buffer)
    }

    /// A buffer name for a file named `base` on `host`: `base`, or `base<HOST:>` when
    /// another buffer has it (R58), then `base<HOST:N>`.
    fn remote_buffer_name(&self, base: &str, host: &str, except: Option<BufferId>) -> String {
        let taken = |name: &str| self.find_buffer(name).is_some_and(|b| Some(b) != except);
        if !taken(base) {
            return base.to_owned();
        }
        let host = crate::unicode::shown_name(host, 64);
        let named = format!("{base}<{host}:>");
        if !taken(&named) {
            return named;
        }
        (2..)
            .map(|n| format!("{base}<{host}:{n}>"))
            .find(|name| !taken(name))
            .expect("some number is free")
    }

    /// The buffer visiting `name` by any of its names: as visited, canonical or resolved.
    fn remote_visiting(&self, name: &RemoteName) -> Option<BufferId> {
        let canonical = self.remote_canonical_now(name);
        let mut found: Vec<BufferId> = self
            .remote
            .visits
            .iter()
            .filter(|(_, v)| {
                v.visited == *name
                    || v.canonical.as_ref() == Some(name)
                    || v.resolved.as_ref() == Some(name)
                    || canonical.as_ref().is_some_and(|c| {
                        v.canonical.as_ref() == Some(c) || v.resolved.as_ref() == Some(c)
                    })
            })
            .map(|(b, _)| *b)
            .collect();
        found.sort_unstable();
        found.first().copied()
    }

    /// `name` canonical from what is known already (the hops' identities and the host's
    /// home), without asking anything.
    fn remote_canonical_now(&self, name: &RemoteName) -> Option<RemoteName> {
        if name.is_canonical() {
            return Some(name.clone());
        }
        let identity = self.remote.hub.identity_known(&name.hops)?;
        let home = self.remote.hub.existing(&identity)?.welcome()?.home;
        let home = PathBuf::from(String::from_utf8_lossy(&home).into_owned());
        Some(name.canonicalized(&identity, name.absolute_with(&home)))
    }

    /// Ask the host for `buffer`'s text on a thread (R54).
    fn remote_start_read(&mut self, buffer: BufferId, owner: bool) {
        let Some(visit) = self.remote.visits.get_mut(&buffer) else {
            return;
        };
        visit.state = RemoteBufferState::Reading;
        self.remote.next_token += 1;
        visit.token = self.remote.next_token;
        let (token, name) = (visit.token, visit.name().clone());
        self.remote_configure();
        let hub = self.remote.hub.clone();
        let limit = self.max_file_size();
        let started = hub::spawn("read", {
            let hub = hub.clone();
            move || {
                let result = read_remote(&hub, &name, owner, limit);
                hub.post(Box::new(move |ed: &mut Editor| {
                    ed.remote_read_arrived(buffer, token, result);
                }));
            }
        });
        if !started {
            self.remote_read_arrived(
                buffer,
                token,
                Err(ReadFail::Unreachable("no thread to reach it".to_owned())),
            );
        }
    }

    /// What a read brought (R54 to R57).
    fn remote_read_arrived(
        &mut self,
        buffer: BufferId,
        token: u64,
        result: Result<ReadDone, ReadFail>,
    ) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        if visit.token != token {
            return;
        }
        match result {
            Ok(done) => self.remote_fill(buffer, done),
            Err(ReadFail::Unreachable(why)) => {
                let host = visit.visited.host().to_owned();
                let shown = crate::unicode::shown_name(&why, 200);
                let placeholder = if shown.starts_with(&host) {
                    shown.clone()
                } else {
                    format!("{host} is unreachable: {shown}")
                };
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.state = RemoteBufferState::Unreachable(shown);
                }
                // The placeholder is not the buffer's text: not saved, not in undo (R57).
                if let Some(leaf) = self.buffer_raw_mut(buffer) {
                    leaf.replace_all(&format!("{placeholder}\n\nrevert-buffer tries again.\n"));
                }
                self.note_buffer_text(buffer);
                self.forget_buffer_undo(buffer);
                self.mark_saved(buffer);
                let _ = self.set_buffer_read_only(buffer, true);
                self.set_message(placeholder);
            }
            Err(ReadFail::Directory(identity, canonical)) => {
                let workspace = self.buffer_workspace(buffer).unwrap_or(self.workspace);
                let was_current = self.current_buffer() == buffer;
                self.remote.visits.remove(&buffer);
                let _ = self.remove_buffer(buffer);
                if let Ok(dir) = self.remote_dired_in(workspace, &canonical, Some(identity)) {
                    if was_current {
                        let _ = self.switch_to_buffer(dir);
                    }
                }
            }
            Err(ReadFail::Refused(message)) => {
                self.remote.visits.remove(&buffer);
                let _ = self.remove_buffer(buffer);
                self.set_message(message);
            }
        }
    }

    /// Fill `buffer` with what was read, as a local load is (R55): not a transaction,
    /// unmodified, its stamp the host's, its modes from the local name, its undo history
    /// read; or make it a new file when there is none (R54).
    fn remote_fill(&mut self, buffer: BufferId, done: ReadDone) {
        let ReadDone {
            identity,
            canonical,
            resolved,
            found,
        } = done;
        // Another buffer visits the same file under another name (R56): that one is it.
        let same = self.remote.visits.iter().find(|(b, v)| {
            **b != buffer
                && (v.canonical.as_ref() == Some(&canonical)
                    || (resolved.is_some() && (v.resolved == resolved || v.canonical == resolved)))
        });
        if let Some((other, _)) = same {
            let other = *other;
            let was_current = self.current_buffer() == buffer;
            let line = self
                .remote
                .visits
                .remove(&buffer)
                .and_then(|v| v.pending_line);
            let _ = self.remove_buffer(buffer);
            if was_current {
                let _ = self.switch_to_buffer(other);
            }
            if let Some(line) = line {
                self.remote_point_at_line(other, line);
            }
            return;
        }
        let shown = self.shown_remote_name(&canonical);
        let (text, line_ending, stamp, on_disk) = match found {
            Some((stat, bytes, got)) => match crate::files::decode(bytes) {
                Ok((text, line_ending)) => (
                    text,
                    line_ending,
                    Some(RemoteStamp::of(&stat, Some(got))),
                    true,
                ),
                Err(why) => {
                    self.remote.visits.remove(&buffer);
                    let _ = self.remove_buffer(buffer);
                    self.set_message(format!("{shown} is {why}"));
                    return;
                }
            },
            None => (String::new(), LineEnding::Lf, None, false),
        };
        if let Some(leaf) = self.buffer_raw_mut(buffer) {
            leaf.replace_all(&text);
        }
        self.note_buffer_text(buffer);
        self.forget_buffer_undo(buffer);
        self.mark_saved(buffer);
        let _ = self.set_buffer_read_only(buffer, false);
        let pending = {
            let Some(visit) = self.remote.visits.get_mut(&buffer) else {
                return;
            };
            visit.canonical = Some(canonical.clone());
            visit.resolved = resolved;
            visit.identity = Some(identity);
            visit.state = RemoteBufferState::Loaded;
            visit.disk = DiskState::InStep;
            visit.line_ending = line_ending;
            visit.on_disk = on_disk;
            visit.stamp = stamp;
            (
                visit.pending_point.take(),
                std::mem::take(&mut visit.opened),
                visit.pending_line.take(),
            )
        };
        let (pending, opened, line) = pending;
        if opened {
            self.remember_recent_file(PathBuf::from(canonical.to_string()));
        }
        if let Some(point) = pending {
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                leaf.set_point(point.min(leaf.len_chars()));
            }
        }
        if let Some(line) = line {
            self.remote_point_at_line(buffer, line);
        }
        if !on_disk {
            self.set_message("(New file)");
        }
        // The history is the file's here, keyed by its canonical name (R75).
        if on_disk && self.restore_undo_history(buffer) {
            self.set_message("Restored undo history");
        }
        // Its name, now that the host said what the file is called.
        if let Some(base) = canonical.file_name() {
            let name = self.remote_buffer_name(&base, canonical.host(), Some(buffer));
            if self.buffer_name(buffer) != Some(name.as_str()) {
                self.rename_node(buffer, &name);
            }
        }
        self.note_session_change();
        self.remote_watch(buffer);
        // Its project and repository on the host, for the pickers and version control (R86).
        if let Some(dir) = canonical.parent() {
            self.remote_look_for_roots(&dir);
        }
        // A recovery waited for the text (R74).
        if let Some(text) = self.remote.recover.remove(&buffer) {
            self.remote_apply_recovered(buffer, text);
        }
    }

    /// `recover-file` of remote name `name` (R166, R74): the auto-save file R72 and R126
    /// name, its first line compared with the canonical name byte for byte, its text put
    /// into the buffer visiting `name` once that buffer's text came, as one undoable edit
    /// that leaves it modified. `name` may be the canonical name, or a name the start's
    /// message shows (no user, no port), which names the one auto-save file of its host
    /// and path.
    pub(crate) fn recover_remote_file(
        &mut self,
        dir: &Path,
        name: &RemoteName,
    ) -> Result<BufferId, WireError> {
        let shown = self.shown_remote_name(name);
        let no_data = || WireError::new(FILE_ERROR, format!("No auto-save data for {shown}"));
        let files = self.broker.files().clone();
        let header_of = |file: &Path| -> Option<(String, Vec<u8>)> {
            let bytes = files.read(file, crate::auto_save::RECOVER_LIMIT).ok()?;
            let end = bytes.iter().position(|b| *b == b'\n')?;
            let header = std::str::from_utf8(&bytes[..end]).ok()?.to_owned();
            Some((header, bytes[end + 1..].to_vec()))
        };
        let mut found = None;
        // The canonical name, when it is known: its own file.
        for canonical in self
            .remote_canonical_now(name)
            .into_iter()
            .chain(name.is_canonical().then(|| name.clone()))
        {
            let (file, header) = auto_save_target(dir, &canonical.to_string());
            if let Some((first, text)) = header_of(&file) {
                if first == header {
                    found = Some((canonical, text));
                    break;
                }
            }
        }
        // Else the one auto-save file of the same host and path, any user and port the
        // name leaves out.
        if found.is_none() {
            let matches = |kept: &RemoteName| {
                kept.hops.len() == name.hops.len()
                    && kept.hops.iter().zip(&name.hops).all(|(k, n)| {
                        k.host == n.host
                            && n.user.as_ref().is_none_or(|u| k.user.as_ref() == Some(u))
                            && n.port.is_none_or(|p| k.port.unwrap_or(22) == p)
                    })
                    && name.absolute().is_some()
                    && kept.absolute() == name.absolute()
            };
            let entries = files.list(dir, 10_000).unwrap_or_default();
            let all: Vec<(RemoteName, PathBuf)> = entries
                .iter()
                .filter(|entry| entry.name.starts_with('#') && entry.name.ends_with('#'))
                .filter_map(|entry| {
                    // Its first line only, at most 4 KiB, as the start's check reads it.
                    let file = dir.join(&entry.name);
                    let bytes = files.read_prefix(&file, 4096 + 2).ok()?;
                    let end = bytes.iter().position(|b| *b == b'\n')?;
                    let canonical = std::str::from_utf8(&bytes[..end])
                        .ok()?
                        .strip_prefix("R ")?;
                    // The file is the one its first line names (R126).
                    if auto_save_target(dir, canonical).0 != file {
                        return None;
                    }
                    match super::FileName::parse(canonical) {
                        Ok(super::FileName::Remote(kept)) if matches(&kept) => Some((kept, file)),
                        _ => None,
                    }
                })
                .collect();
            if let [(kept, file)] = all.as_slice() {
                let header = format!("R {kept}");
                if let Some((first, text)) = header_of(file) {
                    if first == header {
                        found = Some((kept.clone(), text));
                    }
                }
            }
        }
        let (canonical, bytes) = found.ok_or_else(no_data)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| WireError::new(FILE_ERROR, "The auto-save data is not UTF-8"))?;
        let buffer = self.open_remote_file(&canonical)?;
        if self.remote_buffer_state(buffer) == Some(RemoteBufferState::Loaded) {
            self.remote_apply_recovered(buffer, text);
        } else {
            self.remote.recover.insert(buffer, text);
            let shown = self.shown_remote_name(&canonical);
            self.set_message(format!(
                "Recovering {shown}: its auto-save data goes in once its text comes"
            ));
        }
        Ok(buffer)
    }

    /// Put recovered `text` into remote buffer `buffer`, as one edit that can be undone.
    fn remote_apply_recovered(&mut self, buffer: BufferId, text: String) {
        let Ok(len) = self.buf(buffer).map(|b| b.len_chars() as u64) else {
            return;
        };
        let done = self.apply_ops(
            buffer,
            &[
                edom_protocol::Op::Delete { start: 0, end: len },
                edom_protocol::Op::Insert { pos: 0, text },
            ],
            TxnSource::Native,
            None,
        );
        let shown = self
            .remote
            .visits
            .get(&buffer)
            .map(|v| self.shown_remote_name(v.name()))
            .unwrap_or_default();
        match done {
            Ok(_) => self.set_message(format!(
                "Recovered {shown} from its auto-save data; save it to keep it"
            )),
            Err(error) => self.set_message(format!("Recovering {shown}: {}", error.message)),
        }
    }

    /// Restore a remote buffer of the session (R107): named, holding nothing, without
    /// connecting; it is read when one of its windows is first shown, with its point then.
    pub(crate) fn restore_remote_buffer(
        &mut self,
        workspace: crate::NodeId,
        name: &RemoteName,
        point: usize,
    ) -> Result<BufferId, WireError> {
        let buffer = self.visit_remote_in(workspace, name, false)?;
        if let Some(visit) = self.remote.visits.get_mut(&buffer) {
            visit.pending_point = Some(point);
        }
        Ok(buffer)
    }

    /// Read the `not-read` remote buffers that a window shows now (R107), as a background
    /// connect. Whether any was started.
    pub(crate) fn remote_read_shown(&mut self) -> bool {
        let waiting: Vec<BufferId> = self
            .remote
            .visits
            .iter()
            .filter(|(_, v)| v.state == RemoteBufferState::NotRead)
            .map(|(b, _)| *b)
            .collect();
        if waiting.is_empty() {
            return false;
        }
        let shown: Vec<BufferId> = self
            .windows()
            .into_iter()
            .filter_map(|w| self.window_buffer(w))
            .collect();
        let mut started = false;
        for buffer in waiting {
            if shown.contains(&buffer) || self.current_buffer() == buffer {
                self.remote_start_read(buffer, false);
                started = true;
            }
        }
        started
    }

    /// The state of remote buffer `buffer` (R71), `None` for another.
    pub fn remote_buffer_state(&self, buffer: BufferId) -> Option<RemoteBufferState> {
        self.remote.visits.get(&buffer).map(|v| v.state.clone())
    }

    /// How the file of remote buffer `buffer` stands against it, as last seen.
    pub fn remote_disk_state(&self, buffer: BufferId) -> Option<DiskState> {
        self.remote.visits.get(&buffer).map(|v| v.disk)
    }

    /// The remote buffers, in creation order.
    pub fn remote_buffers(&self) -> Vec<BufferId> {
        let mut all: Vec<BufferId> = self.remote.visits.keys().copied().collect();
        all.sort_unstable();
        all
    }

    /// Recent files keep canonical names (R86).
    pub(crate) fn remote_note_opened(&mut self, buffer: BufferId) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        // Only a canonical name is stored (R109): now, or once the host said it.
        match visit.canonical.clone() {
            Some(canonical) => self.remember_recent_file(PathBuf::from(canonical.to_string())),
            None => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.opened = true;
                }
            }
        }
    }

    // ----- saving ----------------------------------------------------------------------

    /// Save remote buffer `buffer` (R61): the checks from its stamp here, then its text
    /// handed to the connection's save queue, after its auto-save file is written (R62).
    /// Returns once it is handed over; `ask` says whether a changed file may be asked about
    /// (R65).
    pub(crate) fn remote_save(&mut self, buffer: BufferId, ask: bool) -> Result<(), WireError> {
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return Err(WireError::new(
                crate::files::NO_FILE,
                format!("Buffer {name} is not visiting a file"),
            ));
        };
        let host = crate::unicode::shown_name(visit.visited.host(), 200);
        match &visit.state {
            RemoteBufferState::NotRead | RemoteBufferState::Reading => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{name} is being read from {host}"),
                ));
            }
            RemoteBufferState::Unreachable(why) => {
                return Err(WireError::new(FILE_ERROR, format!("{name}: {why}")));
            }
            RemoteBufferState::Saving => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("A save of {name} to {host} is still being written"),
                ));
            }
            RemoteBufferState::Loaded | RemoteBufferState::SaveUnconfirmed => {}
        }
        let modified = self.buffer_modified(buffer);
        if !modified && visit.on_disk && visit.state == RemoteBufferState::Loaded {
            self.set_message("(No changes need to be saved)");
            return Ok(());
        }
        let precondition = match (visit.on_disk, visit.stamp) {
            (true, Some(stamp)) => Precondition::Stamp {
                mtime_ns: stamp.mtime_ns,
                len: stamp.len,
                hash: stamp.hash,
            },
            _ => Precondition::Absent,
        };
        self.remote_hand_over(buffer, precondition, ask)
    }

    /// Hand `buffer`'s text to its connection's save queue with `precondition`.
    fn remote_hand_over(
        &mut self,
        buffer: BufferId,
        precondition: Precondition,
        ask: bool,
    ) -> Result<(), WireError> {
        let owner = self.owner_key_effect();
        let auto_save = self.auto_save_dir();
        let files_here = self.broker.files().clone();
        let leaf = self.buf(buffer)?;
        let rope = leaf.rope().clone();
        let state = leaf.content_state();
        let Some(visit) = self.remote.visits.get_mut(&buffer) else {
            return Ok(());
        };
        let (Some(canonical), Some(identity), Some(path)) = (
            visit.canonical.clone(),
            visit.identity.clone(),
            visit.path(),
        ) else {
            return Err(WireError::new(
                FILE_ERROR,
                "the file's host has not answered yet",
            ));
        };
        let settle = (visit.state == RemoteBufferState::SaveUnconfirmed)
            .then_some(visit.sent)
            .flatten();
        let line_ending = visit.line_ending;
        visit.state = RemoteBufferState::Saving;
        self.remote.next_token += 1;
        visit.token = self.remote.next_token;
        let token = visit.token;
        let shown = self.shown_remote_name(&canonical);
        self.set_message(format!("Saving file {shown}..."));
        self.remote_configure();
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.connection(&identity, &canonical.hops) else {
            if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                visit.state = RemoteBufferState::Loaded;
            }
            return Err(WireError::new(
                FILE_ERROR,
                "Too many hosts are connected (M-x tramp-cleanup-connection)",
            ));
        };
        // Its auto-save file is written here first, as the auto-save writer writes it
        // (R62): a dropped link loses nothing.
        let auto_save = auto_save.map(|dir| {
            let (file, header) = auto_save_target(&dir, &canonical.to_string());
            (dir, file, header)
        });
        let secret = self.remote_is_secret(&canonical);
        let job_hub = hub.clone();
        conn.clone().queue(Box::new(move || {
            let mut auto_save_failed = None;
            if let (Some((dir, file, header)), false) = (&auto_save, secret) {
                let _ = files_here.create_private_dir_all(dir);
                let mut text = header.clone();
                text.push('\n');
                text.extend(rope.chunks());
                if let Err(error) = files_here.write_private_here(file, text.as_bytes()) {
                    auto_save_failed = Some(error.message);
                }
            }
            let outcome = save_remote(
                &conn,
                owner,
                &path,
                precondition,
                settle,
                &rope,
                line_ending,
            );
            job_hub.post(Box::new(move |ed: &mut Editor| {
                if let Some(why) = auto_save_failed {
                    ed.set_message(format!("Auto-saving before the save failed: {why}"));
                }
                ed.remote_saved(buffer, token, state, outcome, ask);
            }));
        }));
        Ok(())
    }

    /// What a save came to (R64 to R68).
    fn remote_saved(
        &mut self,
        buffer: BufferId,
        token: u64,
        state: Option<usize>,
        outcome: SaveOutcome,
        ask: bool,
    ) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        if visit.token != token {
            return;
        }
        let canonical = visit.name().clone();
        let host = crate::unicode::shown_name(canonical.host(), 200);
        let shown = self.shown_remote_name(&canonical);
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        // The save is over: a look or a settling started before its answer is of a request
        // that is over, and is dropped when it comes (R167).
        self.remote.next_token += 1;
        let next = self.remote.next_token;
        if let Some(visit) = self.remote.visits.get_mut(&buffer) {
            visit.token = next;
        }
        match outcome {
            SaveOutcome::Written { stat, sent } => {
                self.remote_mark_written(buffer, &stat, sent, state);
                self.set_message(format!(
                    "Wrote {shown}: {} lines, {} bytes",
                    sent.lines, sent.len
                ));
            }
            SaveOutcome::Changed => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.state = RemoteBufferState::Loaded;
                    visit.disk = DiskState::Changed;
                }
                if !ask {
                    self.set_message(format!("{name} has changed since visited or saved"));
                    return;
                }
                let _ = self.confirm(
                    &format!("{name} has changed since visited or saved. Save anyway?"),
                    move |ed| {
                        ed.remote_hand_over(buffer, Precondition::None, true)?;
                        Ok(AfterPrompt::Done)
                    },
                );
                if self.minibuffer().is_none() {
                    self.set_message("Not saved");
                }
            }
            SaveOutcome::Failed(why) => {
                // A save not confirmed stays so until it is settled (R168).
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.state = if visit.sent.is_some() {
                        RemoteBufferState::SaveUnconfirmed
                    } else {
                        RemoteBufferState::Loaded
                    };
                }
                self.set_message(format!("Saving {shown} failed: {why}"));
            }
            SaveOutcome::Unconfirmed(sent) => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.state = RemoteBufferState::SaveUnconfirmed;
                    // As of the content state handed over: what a confirmation marks saved.
                    visit.sent = Some(Sent { state, ..sent });
                }
                self.set_message(format!(
                    "Saving {shown} to {host} was not confirmed: the connection was lost; \
                     edom will check when it reconnects"
                ));
            }
        }
    }

    /// The save of `sent` (as of content state `state`) is on the host as `stat` (R64).
    fn remote_mark_written(
        &mut self,
        buffer: BufferId,
        stat: &Stat,
        sent: Sent,
        state: Option<usize>,
    ) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_saved_state(state);
        }
        let as_written = self
            .buffer(buffer)
            .is_some_and(|b| b.content_state() == state);
        if let Some(visit) = self.remote.visits.get_mut(&buffer) {
            visit.state = RemoteBufferState::Loaded;
            visit.disk = DiskState::InStep;
            visit.on_disk = true;
            visit.sent = None;
            visit.stamp = Some(RemoteStamp::of(stat, Some(sent.hash)));
        }
        self.remote_auto_save_forget(buffer);
        if as_written {
            self.save_undo_history(buffer);
        }
        self.remote_watch(buffer);
        self.packages_after_save(buffer);
    }

    /// Settle a save not confirmed (R68): `confirmed` when the file's length and hash are
    /// those of the text sent.
    fn remote_settle(&mut self, buffer: BufferId, confirmed: bool, stat: Option<Stat>) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        if visit.state != RemoteBufferState::SaveUnconfirmed {
            return;
        }
        let Some(sent) = visit.sent else {
            return;
        };
        let canonical = visit.name().clone();
        let host = crate::unicode::shown_name(canonical.host(), 200);
        let shown = self.shown_remote_name(&canonical);
        match (confirmed, stat) {
            (true, Some(stat)) => {
                self.remote_mark_written(buffer, &stat, sent, sent.state);
                self.set_message(format!("Saving {shown} to {host} was confirmed"));
            }
            _ => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.state = RemoteBufferState::Loaded;
                    visit.disk = DiskState::Changed;
                    visit.sent = None;
                }
                self.set_message(format!(
                    "The save of {shown} to {host} did not happen; it is still modified"
                ));
            }
        }
    }

    /// Whether `canonical`'s text may be kept here at all: a secret file's is kept nowhere
    /// but its own file (R72, as files R45 says of local ones).
    pub(crate) fn remote_is_secret(&self, canonical: &RemoteName) -> bool {
        let Some(local) = canonical.absolute() else {
            return false;
        };
        // The host's home, as its agent said it (R162); not known yet, every directory
        // above the file could be it.
        let home = canonical
            .identity()
            .and_then(|id| self.remote.hub.existing(&id))
            .and_then(|c| c.welcome())
            .map(|w| PathBuf::from(String::from_utf8_lossy(&w.home).into_owned()));
        match home {
            Some(home) => crate::undo_history::secret_file(local, Some(&home)),
            None => local
                .ancestors()
                .skip(1)
                .any(|home| crate::undo_history::secret_file(local, Some(home))),
        }
    }

    // ----- reverting -------------------------------------------------------------------

    /// `revert-buffer` in a remote buffer: read again (an owner's connect, R57), and replace
    /// the text when it came, as one undoable transaction of source `disk`.
    pub(crate) fn remote_revert(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return Ok(());
        };
        match &visit.state {
            RemoteBufferState::NotRead | RemoteBufferState::Unreachable(_) => {
                // Asked again at once, as the owner's connect: he asked (R57).
                self.remote_start_read(buffer, true);
                return Ok(());
            }
            RemoteBufferState::Reading | RemoteBufferState::Saving => {
                let name = self.buffer_name(buffer).unwrap_or("").to_owned();
                let host = crate::unicode::shown_name(visit.visited.host(), 200);
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{name} is being read from {host}"),
                ));
            }
            RemoteBufferState::Loaded | RemoteBufferState::SaveUnconfirmed => {}
        }
        let identity = visit.identity.clone();
        if let Some(conn) = identity.and_then(|id| self.remote.hub.existing(&id)) {
            if let Some(path) = visit.path() {
                conn.cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .forget(&path);
            }
        }
        self.remote_reread(buffer, true, true);
        Ok(())
    }

    /// Read `buffer`'s file again on a thread and apply it: always (a revert), or only when
    /// its stat says it changed (the watcher's look, R80).
    fn remote_reread(&mut self, buffer: BufferId, always: bool, owner: bool) -> bool {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return false;
        };
        let (Some(identity), Some(path), Some(canonical)) = (
            visit.identity.clone(),
            visit.path(),
            visit.canonical.clone(),
        ) else {
            return false;
        };
        let stamp = visit.stamp;
        let token = visit.token;
        let limit = self.max_file_size();
        self.remote_configure();
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.connection(&identity, &canonical.hops) else {
            return false;
        };
        hub::spawn("look", move || {
            let found = look_again(&conn, owner, &path, stamp, always, limit);
            hub.post(Box::new(move |ed: &mut Editor| {
                ed.remote_looked(buffer, token, found, always);
                // Events that came meanwhile: one more look (R136).
                if !always && ed.remote.looks.remove(&buffer) == Some(true) {
                    ed.remote_look_for_watch(buffer);
                }
            }));
        })
    }

    /// A look at `buffer`'s file for a watch event: at most one in flight, the events that
    /// come meanwhile making one more after it (R136).
    pub(crate) fn remote_look_for_watch(&mut self, buffer: BufferId) {
        if let Some(again) = self.remote.looks.get_mut(&buffer) {
            *again = true;
            return;
        }
        self.remote.looks.insert(buffer, false);
        if !self.remote_reread(buffer, false, false) {
            self.remote.looks.remove(&buffer);
        }
    }

    /// What a look at a remote buffer's file found (R80, R81).
    fn remote_looked(&mut self, buffer: BufferId, token: u64, found: Looked, revert: bool) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        // A save in flight or not confirmed: what is seen is that save (R81).
        if visit.token != token
            || matches!(
                visit.state,
                RemoteBufferState::Saving | RemoteBufferState::SaveUnconfirmed
            )
        {
            return;
        }
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        match found {
            Looked::Quiet => {}
            Looked::Gone => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.disk = DiskState::Deleted;
                    visit.on_disk = false;
                }
                if revert {
                    self.set_message(format!("{name}: the file is gone on its host"));
                }
            }
            // Older than the text the buffer has (the same host's clock): not applied (R167).
            Looked::Changed { stat, .. }
                if visit.stamp.is_some_and(|s| stat.mtime_ns < s.mtime_ns) => {}
            Looked::Changed { stat, bytes, got } => {
                let same = visit.stamp.is_some_and(|s| s.hash == Some(got));
                if same && !revert {
                    if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                        visit.stamp = Some(RemoteStamp::of(&stat, Some(got)));
                        visit.disk = DiskState::InStep;
                    }
                    return;
                }
                if self.buffer_modified(buffer) && !revert {
                    if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                        visit.disk = DiskState::Changed;
                    }
                    return;
                }
                let decoded = crate::files::decode(bytes);
                let Ok((text, line_ending)) = decoded else {
                    self.set_message(format!("{name} changed on its host and was not read again"));
                    return;
                };
                match self.replace_text_keeping_places(buffer, &text, TxnSource::Disk) {
                    Ok(changed) => {
                        self.mark_saved(buffer);
                        self.remote_auto_save_forget(buffer);
                        if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                            visit.stamp = Some(RemoteStamp::of(&stat, Some(got)));
                            visit.disk = DiskState::InStep;
                            visit.on_disk = true;
                            visit.line_ending = line_ending;
                        }
                        if changed {
                            self.save_undo_history(buffer);
                        }
                        let shown = self
                            .remote
                            .visits
                            .get(&buffer)
                            .map(|v| self.shown_remote_name(v.name()))
                            .unwrap_or_default();
                        if revert {
                            self.set_message(format!("Reverted buffer from {shown}"));
                        } else if changed {
                            self.set_message(format!("Reverted buffer {name}"));
                        }
                    }
                    Err(error) => self.set_message(error.message),
                }
            }
            Looked::Failed(why) => {
                if revert {
                    self.set_message(format!("{name}: {why}"));
                }
            }
        }
    }

    // ----- watches and the connection --------------------------------------------------

    /// Whether `buffer`'s file is watched (R79): `auto-revert-remote-files` and an
    /// auto-revert mode on for it.
    fn remote_watched(&self, buffer: BufferId) -> bool {
        self.setting_bool(AUTO_REVERT_REMOTE_FILES)
            && (self.global_auto_revert_mode() || self.auto_revert_mode(buffer))
    }

    /// Set the watch of `buffer`'s file if it should have one and has none (R79).
    fn remote_watch(&mut self, buffer: BufferId) {
        if !self.remote_watched(buffer) {
            return;
        }
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        if visit.watch.is_some() || visit.state != RemoteBufferState::Loaded {
            return;
        }
        let (Some(identity), Some(path)) = (visit.identity.clone(), visit.path()) else {
            return;
        };
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.existing(&identity) else {
            return;
        };
        let token = visit.token;
        hub::spawn("watch", move || {
            let Some(files) = conn.files_ready() else {
                return;
            };
            if let Ok(watch) = files.watch(&path) {
                conn.watches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(watch, WatchFor::File(path));
                hub.post(Box::new(move |ed: &mut Editor| {
                    if let Some(visit) = ed.remote.visits.get_mut(&buffer) {
                        if visit.token == token || visit.watch.is_none() {
                            visit.watch = Some(watch);
                        }
                    }
                }));
            }
        });
    }

    /// A watch said a file or directory changed (R80, R82).
    pub(crate) fn remote_watch_event(
        &mut self,
        identity: &Identity,
        target: &WatchFor,
        what: WatchEvent,
    ) {
        match target {
            WatchFor::File(path) => {
                let buffers: Vec<BufferId> = self
                    .remote
                    .visits
                    .iter()
                    .filter(|(_, v)| {
                        v.identity.as_ref() == Some(identity) && v.path().as_ref() == Some(path)
                    })
                    .map(|(b, _)| *b)
                    .collect();
                // A change, a removal (looked at before the buffer is said deleted) and an
                // overflow alike: the file is looked at (R80); an overflowed one again
                // every interval from now on (R187).
                let every = self.auto_revert_interval().max(Duration::from_secs(5));
                for buffer in buffers {
                    if what == WatchEvent::Overflow {
                        self.remote
                            .overflowed
                            .insert(buffer, Instant::now() + every);
                    }
                    self.remote_look_for_watch(buffer);
                }
            }
            WatchFor::Dir(path) => self.remote_dir_changed(identity, path),
        }
    }

    /// The connection of `buffer` was ready again (R23).
    pub(crate) fn remote_after_reconnect(&mut self, buffer: BufferId) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            if self.remote.dirs.contains_key(&buffer) {
                let _ = self.remote_dired_refresh(buffer);
            }
            return;
        };
        match visit.state {
            RemoteBufferState::SaveUnconfirmed => self.remote_settle_async(buffer),
            RemoteBufferState::Loaded => {
                if let Some(visit) = self.remote.visits.get_mut(&buffer) {
                    visit.watch = None;
                }
                self.remote_watch(buffer);
                self.remote_reread(buffer, false, false);
            }
            _ => {}
        }
    }

    /// Ask the host for the hash of `buffer`'s file to settle its unconfirmed save (R68).
    fn remote_settle_async(&mut self, buffer: BufferId) {
        let Some(visit) = self.remote.visits.get(&buffer) else {
            return;
        };
        let (Some(identity), Some(path), Some(sent)) =
            (visit.identity.clone(), visit.path(), visit.sent)
        else {
            return;
        };
        let token = visit.token;
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.existing(&identity) else {
            return;
        };
        hub::spawn("settle", move || {
            // Only over the connection that is up now: settling never connects by itself.
            let settled = conn
                .files_ready()
                .ok_or_else(|| RemoteError::Unreachable("not connected".to_owned()))
                // No longer than the text sent: a longer file is not that save, and is
                // never read into the relay's memory to say so (R139).
                .and_then(|files| files.hash(&path, sent.len).map_err(RemoteError::from));
            let outcome = match settled {
                Ok((len, hash, stat)) => Some((len == sent.len && hash == sent.hash, Some(stat))),
                Err(RemoteError::Fail(FailKind::NotFound | FailKind::TooLarge, _)) => {
                    Some((false, None))
                }
                Err(_) => None,
            };
            if let Some((confirmed, stat)) = outcome {
                hub.post(Box::new(move |ed: &mut Editor| {
                    // Only the settling of the buffer's latest request: a save handed over
                    // since is not settled by an earlier one's hash (R167).
                    if ed
                        .remote
                        .visits
                        .get(&buffer)
                        .is_some_and(|v| v.token == token)
                    {
                        ed.remote_settle(buffer, confirmed, stat);
                    }
                }));
            }
        });
    }

    /// The connection of `buffer` was lost (R25): a read in flight fails with the
    /// placeholder; a save's outcome comes from its own thread.
    pub(crate) fn remote_buffer_lost(&mut self, buffer: BufferId, _why: &str) {
        if let Some(visit) = self.remote.visits.get_mut(&buffer) {
            visit.watch = None;
        }
    }

    /// Forget remote buffer `buffer`: it is being killed.
    pub(crate) fn remote_forget_buffer(&mut self, buffer: BufferId) {
        self.remote.dirs.remove(&buffer);
        self.remote.recover.remove(&buffer);
        self.remote.looks.remove(&buffer);
        let Some(visit) = self.remote.visits.remove(&buffer) else {
            return;
        };
        if let (Some(identity), Some(watch)) = (visit.identity.clone(), visit.watch) {
            if let Some(conn) = self.remote.hub.existing(&identity) {
                hub::spawn("unwatch", move || {
                    conn.watches
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&watch);
                    if let Some(files) = conn.files_ready() {
                        let _ = files.unwatch(watch);
                    }
                });
            }
        }
        if let (Some(dir), Some(canonical)) = (self.auto_save_dir(), visit.canonical) {
            let (file, _) = auto_save_target(&dir, &canonical.to_string());
            let _ = self.broker.files().remove_file(&file);
        }
    }

    /// The auto-save file of remote buffer `buffer` goes (it was saved or reverted).
    fn remote_auto_save_forget(&mut self, buffer: BufferId) {
        let Some(canonical) = self
            .remote
            .visits
            .get(&buffer)
            .and_then(|v| v.canonical.clone())
        else {
            return;
        };
        if let Some(dir) = self.auto_save_dir() {
            let (file, _) = auto_save_target(&dir, &canonical.to_string());
            let _ = self.broker.files().remove_file(&file);
        }
        self.auto_save_saved_forget(buffer);
    }

    /// The text of remote buffer `buffer` to auto-save, and where: its auto-save file and
    /// header (R72). `None` when it is not to be auto-saved now.
    pub(crate) fn remote_auto_save_job(
        &self,
        buffer: BufferId,
        dir: &Path,
    ) -> Option<(PathBuf, String)> {
        let visit = self.remote.visits.get(&buffer)?;
        if !visit.state.editable() || !self.buffer_modified(buffer) {
            return None;
        }
        let canonical = visit.canonical.as_ref()?;
        if self.remote_is_secret(canonical) {
            return None;
        }
        Some(auto_save_target(dir, &canonical.to_string()))
    }

    /// The modified remote buffers: what auto-save, quitting and `kill-buffer` count.
    pub(crate) fn modified_remote_buffers(&self) -> Vec<BufferId> {
        let mut all: Vec<BufferId> = self
            .remote
            .visits
            .iter()
            .filter(|(b, v)| v.state.editable() && self.buffer_modified(**b))
            .map(|(b, _)| *b)
            .collect();
        all.sort_unstable();
        all
    }

    /// The canonical name of the file `buffer` visits, for its undo history and the
    /// session (R75, R107): canonical only (R109).
    pub(crate) fn remote_canonical(&self, buffer: BufferId) -> Option<String> {
        let visit = self.remote.visits.get(&buffer)?;
        match &visit.canonical {
            Some(canonical) => Some(canonical.to_string()),
            // A restored buffer not read yet keeps the name it was saved by (R107).
            None if visit.visited.is_canonical() => Some(visit.visited.to_string()),
            None => None,
        }
    }

    // ----- the mode line ----------------------------------------------------------------

    /// `@devbox`, and the state while the buffer is not loaded in step (R105).
    pub(crate) fn remote_mode_line(&self, buffer: BufferId) -> Vec<SegmentText> {
        let (name, state, disk, identity) = if let Some(v) = self.remote.visits.get(&buffer) {
            (
                v.name().clone(),
                Some(v.state.clone()),
                v.disk,
                v.identity.clone(),
            )
        } else if let Some(d) = self.remote.dirs.get(&buffer) {
            (d.name.clone(), None, DiskState::InStep, d.identity.clone())
        } else {
            return Vec::new();
        };
        let mut out = vec![SegmentText::new(format!("@{}", self.shown_host(&name)))
            .command("list-remote-connections")];
        let connection = identity
            .and_then(|id| self.remote.hub.existing(&id))
            .map(|c| c.state());
        let word = match (&state, &connection) {
            (_, Some(super::ConnectionState::Connecting { asking: true })) => Some("asking"),
            (Some(RemoteBufferState::Reading), Some(super::ConnectionState::Connecting { .. })) => {
                Some("connecting")
            }
            (Some(RemoteBufferState::Reading), _) => Some("reading"),
            (Some(RemoteBufferState::NotRead), _) => Some("not read"),
            (Some(RemoteBufferState::Unreachable(_)), _) => Some("unreachable"),
            (Some(RemoteBufferState::Saving), _) => Some("saving"),
            (Some(RemoteBufferState::SaveUnconfirmed), _) => Some("save unconfirmed"),
            (_, Some(super::ConnectionState::Lost(_))) => Some("lost"),
            (Some(RemoteBufferState::Loaded), _) => match disk {
                DiskState::Changed => Some("changed on host"),
                DiskState::Deleted => Some("deleted on host"),
                DiskState::InStep => None,
            },
            (None, _) => None,
        };
        if let Some(word) = word {
            let text = SegmentText::new(word);
            out.push(match word {
                "save unconfirmed" | "unreachable" | "lost" => text.face("mode-line-warning"),
                _ => text,
            });
        }
        out
    }
}

/// What a save on the host came to.
pub(crate) enum SaveOutcome {
    Written {
        stat: Stat,
        sent: Sent,
    },
    /// `Fail` 8: the file changed since it was visited (R65).
    Changed,
    /// Before the commit: the host's file is as it was (R66).
    Failed(String),
    /// After the commit, the answer lost (R67).
    Unconfirmed(Sent),
}

/// The save of `rope` to `path` on `conn` (R63), settling an unconfirmed one first (R68).
fn save_remote(
    conn: &Arc<Connection>,
    owner: bool,
    path: &[u8],
    precondition: Precondition,
    settle: Option<Sent>,
    rope: &ropey::Rope,
    line_ending: LineEnding,
) -> SaveOutcome {
    let files = match conn.files(owner) {
        Ok(files) => files,
        Err(no) => return SaveOutcome::Failed(no.why),
    };
    let mut precondition = precondition;
    if let Some(sent) = settle {
        // Bounded by the text sent, as the settling's (R139).
        match files.hash(path, sent.len) {
            Ok((len, hash, stat)) => {
                // The earlier save happened: this one goes over what it wrote. It did not:
                // this one goes with the visited stamp, as any save (R68, R168).
                if len == sent.len && hash == sent.hash {
                    precondition = Precondition::Stamp {
                        mtime_ns: stat.mtime_ns,
                        len: stat.len,
                        hash: Some(hash),
                    };
                }
            }
            // A file gone: the earlier save's file is not there; the visited stamp decides.
            Err(edom_terminal::ptyd::files_client::FilesError::Fail {
                kind: FailKind::NotFound | FailKind::TooLarge,
                ..
            }) => {}
            Err(error) => return SaveOutcome::Failed(error.to_string()),
        }
    }
    let bytes = crate::files::encode(rope, line_ending);
    let sent = Sent {
        len: bytes.len() as u64,
        hash: hash(&bytes),
        state: None,
        lines: lines_of(rope),
    };
    let committed = AtomicBool::new(false);
    let written = files.write(path, WriteMode::Target, precondition, &bytes, || {
        committed.store(true, Ordering::Release);
    });
    conn.cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .forget(path);
    match written {
        Ok(stat) => SaveOutcome::Written { stat, sent },
        Err(failure) => match failure.error {
            edom_terminal::ptyd::files_client::FilesError::Fail {
                kind: FailKind::Changed,
                ..
            } => SaveOutcome::Changed,
            edom_terminal::ptyd::files_client::FilesError::Fail { message, .. } => {
                SaveOutcome::Failed(crate::unicode::shown_name(&message, 200))
            }
            edom_terminal::ptyd::files_client::FilesError::Lost(why) => {
                if failure.committed {
                    SaveOutcome::Unconfirmed(sent)
                } else {
                    SaveOutcome::Failed(why)
                }
            }
        },
    }
}

/// What a look at a file found.
pub(crate) enum Looked {
    Quiet,
    Gone,
    Changed {
        stat: Stat,
        bytes: Vec<u8>,
        got: u64,
    },
    Failed(String),
}

/// `Stat` the file and, when it differs from `stamp` or the stamp is racy (or `always`),
/// read it (R80). Never from the cache (R77).
fn look_again(
    conn: &Arc<Connection>,
    owner: bool,
    path: &[u8],
    stamp: Option<RemoteStamp>,
    always: bool,
    limit: u64,
) -> Looked {
    let files = match conn.files(owner) {
        Ok(files) => files,
        Err(no) => return Looked::Failed(no.why),
    };
    match files.stat(path, true) {
        Ok(stat) => {
            let quiet = !always && stamp.is_some_and(|s| s.same_stat(&stat) && !s.racy());
            if quiet {
                return Looked::Quiet;
            }
            match files.read(path, limit) {
                Ok((stat, bytes, got)) => Looked::Changed { stat, bytes, got },
                Err(error) => match RemoteError::from(error) {
                    RemoteError::Fail(FailKind::NotFound, _) => Looked::Gone,
                    other => Looked::Failed(other.message().to_owned()),
                },
            }
        }
        Err(error) => match RemoteError::from(error) {
            RemoteError::Fail(FailKind::NotFound, _) => Looked::Gone,
            other => Looked::Failed(other.message().to_owned()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::FileName;
    use edom_terminal::ptyd::files::Kind;

    fn stat(len: u64, mtime_ns: i64) -> Stat {
        Stat {
            kind: Kind::File,
            len,
            mode: 0o644,
            links: 1,
            uid: 501,
            gid: 20,
            mtime_ns,
            host_time_ns: mtime_ns + 10_000_000_000,
            link_target: Vec::new(),
        }
    }

    /// A loaded remote buffer holding `text`, as read from its host, with no connection.
    fn remote_buffer(ed: &mut Editor, text: &str) -> BufferId {
        let buffer = ed.create_buffer("r.txt");
        ed.apply_ops(
            buffer,
            &[edom_protocol::Op::Insert {
                pos: 0,
                text: text.to_owned(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
        ed.mark_saved(buffer);
        let Ok(FileName::Remote(name)) = FileName::parse("/ssh:me@h#22:/home/me/r.txt") else {
            panic!("a remote name");
        };
        ed.remote.visits.insert(
            buffer,
            RemoteVisit {
                visited: name.clone(),
                canonical: Some(name),
                resolved: None,
                identity: None,
                state: RemoteBufferState::Loaded,
                disk: DiskState::InStep,
                line_ending: LineEnding::Lf,
                on_disk: true,
                stamp: Some(RemoteStamp::of(
                    &stat(text.len() as u64, 1_000),
                    Some(hash(text.as_bytes())),
                )),
                sent: None,
                watch: None,
                pending_point: None,
                pending_line: None,
                token: 1,
                opened: false,
            },
        );
        buffer
    }

    fn type_text(ed: &mut Editor, buffer: BufferId, text: &str) {
        ed.apply_ops(
            buffer,
            &[edom_protocol::Op::Insert {
                pos: 0,
                text: text.to_owned(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    }

    /// The save of `buffer` is handed over: its token, as `remote_hand_over` makes it.
    fn hand_over(ed: &mut Editor, buffer: BufferId) -> u64 {
        ed.remote.next_token += 1;
        let token = ed.remote.next_token;
        let visit = ed.remote.visits.get_mut(&buffer).unwrap();
        visit.state = RemoteBufferState::Saving;
        visit.token = token;
        token
    }

    fn sent_of(text: &str) -> Sent {
        Sent {
            len: text.len() as u64,
            hash: hash(text.as_bytes()),
            state: None,
            lines: 1,
        }
    }

    /// A look started while a save was in flight, whose answer (the file before the save)
    /// comes after the save's, is not applied: the saved text stays.
    // spec: platform/remote-files#R167
    #[test]
    fn a_look_started_during_a_save_is_dropped_after_it() {
        let mut ed = Editor::new();
        let buffer = remote_buffer(&mut ed, "old\n");
        type_text(&mut ed, buffer, "new ");
        let state = ed.buffer(buffer).unwrap().content_state();
        let token = hand_over(&mut ed, buffer);
        // The look starts now and captures what the buffer's latest request is.
        let look = ed.remote.visits[&buffer].token;
        ed.remote_saved(
            buffer,
            token,
            state,
            SaveOutcome::Written {
                stat: stat(8, 2_000),
                sent: sent_of("new old\n"),
            },
            true,
        );
        assert!(!ed.buffer_modified(buffer));
        ed.remote_looked(
            buffer,
            look,
            Looked::Changed {
                stat: stat(4, 1_000),
                bytes: b"old\n".to_vec(),
                got: hash(b"old\n"),
            },
            false,
        );
        assert_eq!(ed.buffer(buffer).unwrap().text(), "new old\n");
        assert!(!ed.buffer_modified(buffer));
    }

    /// A save of a buffer whose last save was not confirmed, failing before it could
    /// settle (the hash, the connection), leaves it unconfirmed with what was sent.
    // spec: platform/remote-files#R168
    #[test]
    fn a_failed_save_of_an_unconfirmed_buffer_keeps_it_unconfirmed() {
        let mut ed = Editor::new();
        let buffer = remote_buffer(&mut ed, "old\n");
        type_text(&mut ed, buffer, "new ");
        let sent = sent_of("new old\n");
        {
            let visit = ed.remote.visits.get_mut(&buffer).unwrap();
            visit.state = RemoteBufferState::SaveUnconfirmed;
            visit.sent = Some(sent);
        }
        let state = ed.buffer(buffer).unwrap().content_state();
        let token = hand_over(&mut ed, buffer);
        ed.remote_saved(
            buffer,
            token,
            state,
            SaveOutcome::Failed("h: the connection was lost".to_owned()),
            true,
        );
        let visit = &ed.remote.visits[&buffer];
        assert_eq!(visit.state, RemoteBufferState::SaveUnconfirmed);
        assert_eq!(visit.sent, Some(sent));
        assert!(ed.buffer_modified(buffer));
    }
}
