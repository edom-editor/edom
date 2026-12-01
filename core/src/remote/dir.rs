//! Remote directories (spec/platform/remote-files.md §4.10): a directory buffer over the
//! agent's `List` (R83), and the listings a file-name prompt completes from (R84, R85).
//!
//! A remote directory buffer appears at once with its header and `listing HOST...`, and
//! fills when the entries come; its lines are dired's long format, with the owner and group
//! names the host sent, cleaned (R117), and each time as the host's UTC shown in the local
//! zone with its date (R130: no comparison with the local clock decides how it is shown).
//! Its keys are dired's for what phase 1 does: RET visits, `^` and `-` go up, `g` lists
//! again, `+` makes a directory, `D` deletes after asking, `R` renames and `C` copies on the
//! same host; each is the agent's request, off the editor's thread.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, Value, WireError};
use edom_terminal::ptyd::files::{Entry, Kind, NAME_MAX_BYTES};

use super::hub::{self, RemoteError, WatchFor};
use super::name::{FileName, Hop, Identity, RemoteName};
use super::REMOTE_FILE_NAME_INHIBIT_CACHE;
use crate::command::Command;
use crate::editor::Editor;
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

/// The layer of remote directory buffers, and its states'.
pub const REMOTE_DIRED_LAYER: &str = "remote-dired";
pub const REMOTE_DIRED_NORMAL_LAYER: &str = "remote-dired/normal";
pub const REMOTE_DIRED_EMACS_LAYER: &str = "remote-dired/emacs";
/// The most entries listed (dired's `DIRED_MAX_ENTRIES`).
pub const REMOTE_DIRED_MAX: u32 = 100_000;
/// The most entries a prompt's listing takes (R84).
pub const COMPLETION_MAX: u32 = 10_000;

/// An entry as a remote directory buffer shows it.
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    /// The name, valid UTF-8 (R118).
    pub name: String,
    pub kind: Kind,
    pub is_link: bool,
    pub len: u64,
    pub mode: u32,
    pub links: u64,
    pub owner: String,
    pub group: String,
    pub mtime_ns: i64,
}

/// A remote directory buffer.
pub(crate) struct RemoteDir {
    pub name: RemoteName,
    pub identity: Option<Identity>,
    pub entries: Vec<Shown>,
    /// Where each entry's name starts on its line.
    columns: Vec<usize>,
    pub listing: bool,
    pub token: u64,
    pub watch: Option<u32>,
}

/// What a listing found: the entries kept, how many names were not UTF-8, whether there
/// were more.
pub(crate) struct Listed {
    identity: Identity,
    name: RemoteName,
    entries: Vec<Shown>,
    not_utf8: usize,
    truncated: bool,
}

/// The entries of a listing that may be shown (R118): no empty name, `.`, `..`, `/` or
/// NUL, none longer than [`NAME_MAX_BYTES`]; names not UTF-8 dropped and counted.
pub(crate) fn kept_entries(entries: Vec<Entry>) -> (Vec<Shown>, usize) {
    let mut not_utf8 = 0;
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries {
        let raw = &entry.name;
        if raw.is_empty()
            || raw == b"."
            || raw == b".."
            || raw.contains(&b'/')
            || raw.contains(&0)
            || raw.len() > NAME_MAX_BYTES
        {
            continue;
        }
        let Ok(name) = String::from_utf8(entry.name.clone()) else {
            not_utf8 += 1;
            continue;
        };
        let meta = entry.meta.clone();
        let clean = |bytes: &[u8]| {
            let text = crate::unicode::shown_name(&String::from_utf8_lossy(bytes), 32);
            if text.is_empty() {
                "?".to_owned()
            } else {
                text
            }
        };
        kept.push(Shown {
            name,
            kind: entry.kind,
            is_link: entry.is_link,
            len: meta.as_ref().map_or(0, |m| m.len),
            mode: meta.as_ref().map_or(0, |m| m.mode),
            links: meta.as_ref().map_or(0, |m| m.links),
            owner: meta
                .as_ref()
                .map_or_else(|| "?".to_owned(), |m| clean(&m.owner)),
            group: meta
                .as_ref()
                .map_or_else(|| "?".to_owned(), |m| clean(&m.group)),
            mtime_ns: meta.as_ref().map_or(0, |m| m.mtime_ns),
        });
    }
    kept.sort_by(|a, b| a.name.cmp(&b.name));
    (kept, not_utf8)
}

fn mode_string(entry: &Shown) -> String {
    let first = match (entry.is_link, entry.kind) {
        (true, _) | (false, Kind::Link) => 'l',
        (false, Kind::Dir) => 'd',
        (false, Kind::File) => '-',
        (false, Kind::Other) => '?',
    };
    let mut out = String::from(first);
    for shift in [6, 3, 0] {
        let bits = (entry.mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// A host's time (UTC nanoseconds) in the local zone, with its date (R130).
fn time_string(mtime_ns: i64) -> String {
    match edom_terminal::local_time(mtime_ns.div_euclid(1_000_000_000)) {
        Some(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute
        ),
        None => "????-??-?? ??:??".to_owned(),
    }
}

/// A name as a listing line shows it: as dired escapes them, one line each.
fn escaped(name: &str) -> String {
    let shown = crate::unicode::shown_name(name, 200);
    shown.replace('\n', "\\n")
}

impl RemoteDir {
    /// The buffer's text (R83): the directory, then a line per entry.
    fn text(&mut self, shown_dir: &str, host: &str) -> String {
        let mut out = format!("  {}:\n", escaped(shown_dir));
        self.columns.clear();
        if self.listing && self.entries.is_empty() {
            out.push_str(&format!(
                "  listing {}...\n",
                crate::unicode::shown_name(host, 200)
            ));
            return out;
        }
        let width = |of: &dyn Fn(&Shown) -> usize| self.entries.iter().map(of).max().unwrap_or(1);
        let size_width = width(&|e| e.len.to_string().len());
        let user_width = width(&|e| e.owner.chars().count());
        let group_width = width(&|e| e.group.chars().count());
        for entry in &self.entries {
            let head = format!(
                "  {}{:>3} {:<user_width$} {:<group_width$} {:>size_width$} {} ",
                mode_string(entry),
                entry.links,
                entry.owner,
                entry.group,
                entry.len,
                time_string(entry.mtime_ns),
            );
            self.columns.push(head.chars().count());
            out.push_str(&head);
            out.push_str(&escaped(&entry.name));
            out.push('\n');
        }
        out
    }
}

/// Listings for file-name prompts: by directory as typed, with when they came (R84).
/// Behind a lock: a prompt's completion source asks with the editor lent immutably.
#[derive(Default)]
pub(crate) struct Listings {
    inner: std::sync::Mutex<ListingsInner>,
}

#[derive(Default)]
struct ListingsInner {
    done: HashMap<String, (Instant, Option<Identity>, Vec<Candidate>)>,
    running: HashSet<String>,
    /// `~/.ssh/config`'s hosts, read on a thread the first time (R85).
    config_hosts: Option<Vec<String>>,
    reading_config: bool,
}

impl Listings {
    fn lock(&self) -> std::sync::MutexGuard<'_, ListingsInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn forget_identity(&self, identity: &Identity) {
        self.lock()
            .done
            .retain(|_, (_, id, _)| id.as_ref() != Some(identity));
    }
}

/// List `name` on its host: its identity, its files channel, `List` with metadata.
fn list_remote(
    hub: &hub::Hub,
    name: &RemoteName,
    owner: bool,
    max: u32,
    metadata: bool,
) -> Result<Listed, RemoteError> {
    let identity = hub.identity(&name.hops);
    let conn = hub.connection(&identity, &name.hops).ok_or_else(|| {
        RemoteError::Unreachable(
            "Too many hosts are connected (M-x tramp-cleanup-connection)".to_owned(),
        )
    })?;
    let files = conn.files(owner).map_err(RemoteError::from)?;
    let home = PathBuf::from(String::from_utf8_lossy(&files.welcome().home).into_owned());
    let local = name.absolute_with(&home);
    let canonical = name.canonicalized(&identity, local.clone());
    let path = local.as_os_str().as_encoded_bytes().to_vec();
    let (entries, truncated) = files
        .list(&path, max, metadata)
        .map_err(RemoteError::from)?;
    let (entries, not_utf8) = kept_entries(entries);
    Ok(Listed {
        identity,
        name: canonical,
        entries,
        not_utf8,
        truncated,
    })
}

impl Editor {
    // ----- remote directory buffers ----------------------------------------------------

    /// Show remote directory `name` in the current workspace, made current: at once, with
    /// `listing HOST...` until its entries come (R83).
    pub fn remote_dired(&mut self, name: &RemoteName) -> Result<BufferId, WireError> {
        let buffer = self.remote_dired_in(self.workspace, name, None)?;
        self.switch_to_buffer(buffer)?;
        Ok(buffer)
    }

    pub(crate) fn remote_dired_in(
        &mut self,
        workspace: crate::NodeId,
        name: &RemoteName,
        identity: Option<Identity>,
    ) -> Result<BufferId, WireError> {
        let existing = self
            .remote
            .dirs
            .iter()
            .filter(|(b, d)| d.name == *name && self.buffer_workspace(**b) == Some(workspace))
            .map(|(b, _)| *b)
            .min();
        if let Some(buffer) = existing {
            self.remote_dired_refresh(buffer)?;
            return Ok(buffer);
        }
        let base = name
            .file_name()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "/".to_owned());
        let host = crate::unicode::shown_name(name.host(), 64);
        let mut buffer_name = base.clone();
        let mut n = 2;
        while self.find_buffer(&buffer_name).is_some() {
            buffer_name = if n == 2 {
                format!("{base}<{host}:>")
            } else {
                format!("{base}<{host}:{n}>")
            };
            n += 1;
        }
        let buffer = self.create_text_node(workspace, &buffer_name, "")?;
        self.set_buffer_read_only(buffer, true)?;
        self.remote.dirs.insert(
            buffer,
            RemoteDir {
                name: name.clone(),
                identity: identity.or_else(|| self.remote.hub.identity_known(&name.hops)),
                entries: Vec::new(),
                columns: Vec::new(),
                listing: true,
                token: 0,
                watch: None,
            },
        );
        self.remote_dired_render(buffer, None);
        self.remote_dired_refresh(buffer)?;
        Ok(buffer)
    }

    /// List remote directory buffer `buffer` again (`g`, a watch event), keeping point on
    /// its entry.
    pub(crate) fn remote_dired_refresh(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let owner = self.owner_key_effect();
        let Some(dir) = self.remote.dirs.get_mut(&buffer) else {
            return Ok(());
        };
        dir.listing = true;
        self.remote.next_token += 1;
        dir.token = self.remote.next_token;
        let (token, name) = (dir.token, dir.name.clone());
        self.remote_configure();
        let hub = self.remote.hub.clone();
        hub::spawn("list", {
            let hub = hub.clone();
            move || {
                let listed = list_remote(&hub, &name, owner, REMOTE_DIRED_MAX, true);
                hub.post(Box::new(move |ed: &mut Editor| {
                    ed.remote_dired_listed(buffer, token, listed);
                }));
            }
        });
        Ok(())
    }

    fn remote_dired_listed(
        &mut self,
        buffer: BufferId,
        token: u64,
        listed: Result<Listed, RemoteError>,
    ) {
        let focus = self.remote_dired_entry_at_point(buffer);
        let Some(dir) = self.remote.dirs.get_mut(&buffer) else {
            return;
        };
        if dir.token != token {
            return;
        }
        dir.listing = false;
        match listed {
            Ok(listed) => {
                dir.name = listed.name;
                dir.identity = Some(listed.identity);
                dir.entries = listed.entries;
                let mut notes = Vec::new();
                if listed.not_utf8 > 0 {
                    notes.push(format!(
                        "{} names that are not UTF-8 are not shown",
                        listed.not_utf8
                    ));
                }
                if listed.truncated {
                    notes.push(format!(
                        "only the first {REMOTE_DIRED_MAX} entries are listed"
                    ));
                }
                if !notes.is_empty() {
                    self.set_message(notes.join("; "));
                }
                self.remote_dired_render(buffer, focus.as_deref());
                self.remote_dired_watch(buffer);
            }
            Err(error) => {
                self.remote_dired_render(buffer, focus.as_deref());
                let shown = crate::unicode::shown_name(error.message(), 200);
                self.set_message(shown);
            }
        }
    }

    fn remote_dired_render(&mut self, buffer: BufferId, focus: Option<&str>) {
        let Some(dir) = self.remote.dirs.get(&buffer) else {
            return;
        };
        let shown = self.shown_remote_name(&dir.name);
        let host = dir.name.host().to_owned();
        let Some(dir) = self.remote.dirs.get_mut(&buffer) else {
            return;
        };
        let text = dir.text(&shown, &host);
        let line = focus
            .and_then(|f| dir.entries.iter().position(|e| e.name == f))
            .map_or(1, |i| i + 1);
        let column = dir
            .columns
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(2);
        if let Some(leaf) = self.buffer_raw_mut(buffer) {
            leaf.replace_all(&text);
            let target = (leaf.line_start(line) + column).min(leaf.line_end(line));
            leaf.set_point(target);
        }
        self.note_buffer_text(buffer);
        self.forget_buffer_undo(buffer);
    }

    /// The entry on point's line in a remote directory buffer.
    fn remote_dired_entry_at_point(&self, buffer: BufferId) -> Option<String> {
        let dir = self.remote.dirs.get(&buffer)?;
        let leaf = self.buffer(buffer)?;
        let line = leaf.line_of(leaf.point());
        dir.entries
            .get(line.checked_sub(1)?)
            .map(|e| e.name.clone())
    }

    /// Watch a remote directory buffer's directory when it is watched (R82).
    fn remote_dired_watch(&mut self, buffer: BufferId) {
        let watched = (self.global_auto_revert_mode()
            && self.setting_bool("global-auto-revert-non-file-buffers"))
            || self.auto_revert_mode(buffer);
        if !watched || !self.setting_bool(super::AUTO_REVERT_REMOTE_FILES) {
            return;
        }
        let Some(dir) = self.remote.dirs.get(&buffer) else {
            return;
        };
        if dir.watch.is_some() {
            return;
        }
        let (Some(identity), Some(local)) = (dir.identity.clone(), dir.name.absolute()) else {
            return;
        };
        let path = local.as_os_str().as_encoded_bytes().to_vec();
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.existing(&identity) else {
            return;
        };
        hub::spawn("watch-dir", move || {
            let Some(files) = conn.files_ready() else {
                return;
            };
            if let Ok(watch) = files.watch(&path) {
                conn.watches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(watch, WatchFor::Dir(path));
                hub.post(Box::new(move |ed: &mut Editor| {
                    if let Some(dir) = ed.remote.dirs.get_mut(&buffer) {
                        dir.watch = Some(watch);
                    }
                }));
            }
        });
    }

    /// A watched remote directory changed: its buffers list it again (R82).
    pub(crate) fn remote_dir_changed(&mut self, identity: &Identity, path: &[u8]) {
        let buffers: Vec<BufferId> = self
            .remote
            .dirs
            .iter()
            .filter(|(_, d)| {
                d.identity.as_ref() == Some(identity)
                    && d.name.absolute().map(|p| p.as_os_str().as_encoded_bytes()) == Some(path)
            })
            .map(|(b, _)| *b)
            .collect();
        for buffer in buffers {
            let _ = self.remote_dired_refresh(buffer);
        }
    }

    /// The entry at point of remote directory buffer `buffer` as a remote name.
    fn remote_dired_target(&self, buffer: BufferId) -> Result<(RemoteName, Shown), WireError> {
        let dir = self
            .remote
            .dirs
            .get(&buffer)
            .ok_or_else(|| WireError::new(crate::FILE_ERROR, "Not a remote directory"))?;
        let name = self
            .remote_dired_entry_at_point(buffer)
            .ok_or_else(|| WireError::new(crate::FILE_ERROR, "No file on this line"))?;
        let entry = dir
            .entries
            .iter()
            .find(|e| e.name == name)
            .cloned()
            .ok_or_else(|| WireError::new(crate::FILE_ERROR, "No file on this line"))?;
        Ok((dir.name.join(&name), entry))
    }

    /// RET: visit the file at point, or list the directory.
    fn remote_dired_find(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let (name, entry) = self.remote_dired_target(buffer)?;
        if entry.kind == Kind::Dir {
            self.remote_dired(&name).map(|_| ())
        } else {
            self.open_remote_file(&name).map(|_| ())
        }
    }

    /// `^`: the directory above.
    fn remote_dired_up(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(dir) = self.remote.dirs.get(&buffer) else {
            return Ok(());
        };
        let here = dir.name.file_name();
        match dir.name.parent() {
            Some(up) if here.is_some() => self.remote_dired(&up).map(|_| ()),
            _ => {
                self.set_message("At the top of the host's file system");
                Ok(())
            }
        }
    }

    /// Run one agent request for a remote directory buffer, then list it again; the
    /// request says what it did, or why not.
    fn remote_dired_request(
        &mut self,
        buffer: BufferId,
        done: String,
        request: impl FnOnce(&edom_terminal::ptyd::files_client::FilesClient) -> Result<(), RemoteError>
            + Send
            + 'static,
    ) -> Result<(), WireError> {
        let Some(dir) = self.remote.dirs.get(&buffer) else {
            return Ok(());
        };
        let Some(identity) = dir.identity.clone() else {
            return Err(WireError::new(
                crate::FILE_ERROR,
                "the directory is still being listed",
            ));
        };
        let hub = self.remote.hub.clone();
        let Some(conn) = hub.existing(&identity) else {
            return Err(WireError::new(crate::FILE_ERROR, "not connected"));
        };
        let owner = self.owner_key_effect();
        hub::spawn("dired-op", move || {
            let result = conn
                .files(owner)
                .map_err(RemoteError::from)
                .and_then(|files| request(&files));
            conn.cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            hub.post(Box::new(move |ed: &mut Editor| {
                match result {
                    Ok(()) => ed.set_message(done),
                    Err(error) => ed.set_message(crate::unicode::shown_name(error.message(), 200)),
                }
                let _ = ed.remote_dired_refresh(buffer);
            }));
        });
        Ok(())
    }

    fn remote_dired_delete(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let (name, entry) = self.remote_dired_target(buffer)?;
        let host = crate::unicode::shown_name(name.host(), 200);
        let shown = crate::unicode::shown_name(&entry.name, 200);
        let recursive = entry.kind == Kind::Dir && !entry.is_link;
        let question = match recursive {
            true => format!("Delete {shown} and everything in it on {host}?"),
            false => format!("Delete {shown} on {host}?"),
        };
        self.confirm(&question, move |ed| {
            let path = local_bytes(&name);
            ed.remote_dired_request(buffer, format!("Deleted {shown}"), move |files| {
                files.remove(&path, recursive).map_err(RemoteError::from)
            })?;
            Ok(AfterPrompt::Done)
        })
    }

    fn remote_dired_mkdir(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(dir) = self.remote.dirs.get(&buffer).map(|d| d.name.clone()) else {
            return Ok(());
        };
        let prompt = Prompt::call("Create directory: ", move |ed, answer| {
            let answer = answer.trim();
            if answer.is_empty() || answer.contains('\0') {
                return Ok(AfterPrompt::Done);
            }
            let target = dir.join(answer);
            let path = local_bytes(&target);
            let shown = crate::unicode::shown_name(answer, 200);
            ed.remote_dired_request(buffer, format!("Made {shown}"), move |files| {
                files.mkdir(&path, true, 0o755).map_err(RemoteError::from)
            })?;
            Ok(AfterPrompt::Done)
        });
        self.prompt(prompt)
    }

    /// `R` (rename) and `C` (copy) on the same host: the target typed relative to the
    /// directory, or a remote name on the same identity.
    fn remote_dired_transfer(&mut self, buffer: BufferId, copy: bool) -> Result<(), WireError> {
        let (from, entry) = self.remote_dired_target(buffer)?;
        let Some(dir) = self
            .remote
            .dirs
            .get(&buffer)
            .map(|d| (d.name.clone(), d.identity.clone()))
        else {
            return Ok(());
        };
        let (dir_name, identity) = dir;
        let verb = if copy { "Copy" } else { "Rename" };
        let shown = crate::unicode::shown_name(&entry.name, 200);
        let recursive = entry.kind == Kind::Dir;
        let prompt = Prompt::call(format!("{verb} {shown} to: "), move |ed, answer| {
            let target = ed.expand_file_name(answer.trim(), &FileName::Remote(dir_name.clone()))?;
            let FileName::Remote(target) = target else {
                return Err(WireError::new(
                    crate::FILE_ERROR,
                    "Copying between this machine and a host comes in a later edom",
                ));
            };
            let same_host = identity
                .as_ref()
                .is_some_and(|id| ed.remote.hub.identity_known(&target.hops).as_ref() == Some(id))
                || target.hops == dir_name.hops;
            if !same_host {
                return Err(WireError::new(
                    crate::FILE_ERROR,
                    "Copying between two hosts comes in a later edom",
                ));
            }
            let (from_path, to_path) = (local_bytes(&from), local_bytes(&target));
            let done = format!("{}d {shown}", if copy { "Copie" } else { "Rename" });
            ed.remote_dired_request(buffer, done, move |files| {
                let done = if copy {
                    files.copy(&from_path, &to_path, false, recursive)
                } else {
                    files.rename(&from_path, &to_path, false)
                };
                done.map_err(RemoteError::from)
            })?;
            Ok(AfterPrompt::Done)
        });
        self.prompt(prompt)
    }

    // ----- completion ------------------------------------------------------------------

    /// Where a typed remote name's part being completed starts: after its last hop's `:`
    /// or `|` while the hops are being typed, else after its last `/` (R84, R85).
    pub(crate) fn remote_base_len(input: &str) -> Option<usize> {
        if !input.starts_with('/') || input.starts_with("/:") {
            return None;
        }
        let head_end = input[1..].find('/').map_or(input.len(), |at| at + 1);
        let head = &input[1..head_end];
        if !head.contains(':') {
            return None;
        }
        if head_end < input.len() {
            // The local name: after its last `/`.
            return input.rfind('/').map(|at| at + 1);
        }
        head.rfind([':', '|']).map(|at| at + 2)
    }

    /// The candidates of a remote `base` (what precedes the part being completed): the
    /// hosts after a method (R85), the start of a local name after a host, else the
    /// directory's entries from the cache or a listing started on a thread (R84).
    pub(crate) fn remote_completions_cached(&self, base: &str) -> Vec<Candidate> {
        let after_method = ["ssh:", "-:", "scp:", "sftp:", "rsync:", "sshx:"]
            .iter()
            .any(|m| base.ends_with(&format!("/{m}")) || base.ends_with(&format!("|{m}")));
        if after_method {
            return self.remote_host_candidates();
        }
        if base.ends_with(':') {
            return vec![Candidate::new("~/"), Candidate::new("/")];
        }
        let Ok(FileName::Remote(dir)) = FileName::parse_with(base, &self.tramp_default_method())
        else {
            return Vec::new();
        };
        let ttl = match self.setting_value(REMOTE_FILE_NAME_INHIBIT_CACHE) {
            Some(Value::Int(n)) if n > 0 => Some(Duration::from_secs(n as u64)),
            Some(Value::Bool(true)) => Some(Duration::ZERO),
            Some(Value::Int(_)) => Some(Duration::ZERO),
            _ => None,
        };
        let key = base.to_owned();
        if let Some((at, _, list)) = self.remote.listings.lock().done.get(&key) {
            let fresh = match ttl {
                Some(ttl) => !ttl.is_zero() && at.elapsed() <= ttl,
                None => true,
            };
            if fresh {
                return list.clone();
            }
        }
        let start = self.remote.listings.lock().running.insert(key.clone());
        if start {
            let owner = self.owner_key_effect();
            self.remote_configure();
            let hub = self.remote.hub.clone();
            hub::spawn("complete", {
                let hub = hub.clone();
                move || {
                    let listed = list_remote(&hub, &dir, owner, COMPLETION_MAX, false);
                    hub.post(Box::new(move |ed: &mut Editor| {
                        ed.remote_listed_for_prompt(key, listed)
                    }));
                }
            });
        }
        Vec::new()
    }

    fn remote_listed_for_prompt(&mut self, key: String, listed: Result<Listed, RemoteError>) {
        self.remote.listings.lock().running.remove(&key);
        let (identity, list) = match listed {
            Ok(listed) => {
                let mut list: Vec<Candidate> = listed
                    .entries
                    .into_iter()
                    .map(|e| match e.kind {
                        Kind::Dir => Candidate::new(format!("{}/", e.name)),
                        _ => Candidate::new(e.name),
                    })
                    .collect();
                list.sort_by(|a, b| {
                    (a.text.starts_with('.'), &a.text).cmp(&(b.text.starts_with('.'), &b.text))
                });
                (Some(listed.identity), list)
            }
            Err(error) => {
                self.set_message(crate::unicode::shown_name(error.message(), 200));
                (None, Vec::new())
            }
        };
        self.remote
            .listings
            .lock()
            .done
            .insert(key, (Instant::now(), identity, list));
        if self.minibuffer().is_some() {
            self.minibuffer_source_changed();
        }
    }

    /// Hosts to complete after a method (R85): those reached this run, the terminals'
    /// history, and `~/.ssh/config`'s, read on a thread the first time.
    fn remote_host_candidates(&self) -> Vec<Candidate> {
        let mut hosts: Vec<String> = self.remote.hosts.clone();
        hosts.extend(self.terminal_remote_history().iter().cloned());
        let mut listings = self.remote.listings.lock();
        let config = listings.config_hosts.clone();
        let read = config.is_none() && !std::mem::replace(&mut listings.reading_config, true);
        drop(listings);
        match config {
            Some(config) => hosts.extend(config),
            None if read => {
                let files = self.broker.files().clone();
                let hub = self.remote.hub.clone();
                hub::spawn("ssh-config", move || {
                    let hosts = crate::terminal::read_ssh_config_hosts(&files);
                    hub.post(Box::new(move |ed: &mut Editor| {
                        ed.remote.listings.lock().config_hosts = Some(hosts);
                        if ed.minibuffer().is_some() {
                            ed.minibuffer_source_changed();
                        }
                    }));
                });
            }
            None => {}
        }
        let mut seen = HashSet::new();
        hosts
            .into_iter()
            .filter(|h| Hop::host_completable(h))
            .filter(|h| seen.insert(h.clone()))
            .map(|h| Candidate::new(format!("{h}:")))
            .collect()
    }
}

impl Hop {
    /// Whether `text` may be offered as a hop's `[USER@]HOST` (R2's characters).
    fn host_completable(text: &str) -> bool {
        !text.is_empty()
            && !text.starts_with('-')
            && text.len() <= 253
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
    }
}

/// The local name of a canonical (or as-written absolute) remote name, as request bytes.
fn local_bytes(name: &RemoteName) -> Vec<u8> {
    name.absolute()
        .map(|p| p.as_os_str().as_encoded_bytes().to_vec())
        .unwrap_or_default()
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::External;
    for layer in [
        REMOTE_DIRED_LAYER,
        REMOTE_DIRED_NORMAL_LAYER,
        REMOTE_DIRED_EMACS_LAYER,
    ] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    let both = |key: &'static str| -> [(&'static str, &'static str); 2] {
        [
            (REMOTE_DIRED_NORMAL_LAYER, key),
            (REMOTE_DIRED_EMACS_LAYER, key),
        ]
    };
    ed.define_command(
        Command::new(
            "remote-dired-find-file",
            External,
            "In a remote directory, visit the file at point, or list the directory at point.",
            here!(),
        )
        .keys(&both("RET"))
        .run(|ed, inv| ed.remote_dired_find(inv.buffer)),
    );
    let up = both("^");
    ed.define_command(
        Command::new(
            "remote-dired-up-directory",
            External,
            "In a remote directory, list the directory above it.",
            here!(),
        )
        .keys(&[up[0], up[1], (REMOTE_DIRED_NORMAL_LAYER, "-")])
        .run(|ed, inv| ed.remote_dired_up(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "remote-dired-revert",
            External,
            "List the remote directory again.",
            here!(),
        )
        .keys(&[
            (REMOTE_DIRED_EMACS_LAYER, "g"),
            (REMOTE_DIRED_NORMAL_LAYER, "g r"),
        ])
        .run(|ed, inv| ed.remote_dired_refresh(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "remote-dired-create-directory",
            External,
            "Make a directory in the remote directory, its parents too.",
            here!(),
        )
        .keys(&both("+"))
        .run(|ed, inv| ed.remote_dired_mkdir(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "remote-dired-do-delete",
            External,
            "Delete the file at point on its host, after asking; a directory with everything in \
             it. A link is deleted, not what it leads to.",
            here!(),
        )
        .keys(&both("D"))
        .run(|ed, inv| ed.remote_dired_delete(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "remote-dired-do-rename",
            External,
            "Rename the file at point on its host; refuses a target that exists.",
            here!(),
        )
        .keys(&both("R"))
        .run(|ed, inv| ed.remote_dired_transfer(inv.buffer, false)),
    );
    ed.define_command(
        Command::new(
            "remote-dired-do-copy",
            External,
            "Copy the file at point on its host (a directory with what is in it, links as \
             links); refuses a target that exists.",
            here!(),
        )
        .keys(&both("C"))
        .run(|ed, inv| ed.remote_dired_transfer(inv.buffer, true)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use edom_terminal::ptyd::files::EntryMeta;

    fn entry(name: &[u8]) -> Entry {
        Entry {
            name: name.to_vec(),
            kind: Kind::File,
            is_link: false,
            meta: Some(EntryMeta {
                len: 1,
                mode: 0o644,
                links: 1,
                owner: b"me\x1b[31m".to_vec(),
                group: b"staff".to_vec(),
                mtime_ns: 0,
            }),
        }
    }

    // spec: platform/remote-files#R117, platform/remote-files#R118
    #[test]
    fn names_a_host_sends_are_kept_only_when_they_can_be_shown() {
        let (kept, not_utf8) = kept_entries(vec![
            entry(b"ok.txt"),
            entry(b""),
            entry(b"."),
            entry(b".."),
            entry(b"a/b"),
            entry(b"a\0b"),
            entry(&[b'x'; NAME_MAX_BYTES + 1]),
            entry(b"\xff\xfe"),
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "ok.txt");
        assert_eq!(not_utf8, 1);
        assert!(!kept[0].owner.contains('\x1b'), "{:?}", kept[0].owner);
    }

    // spec: platform/remote-files#R84, platform/remote-files#R85
    #[test]
    fn the_part_being_completed_starts_after_the_hops_or_the_last_slash() {
        assert_eq!(Editor::remote_base_len("/ssh:dev"), Some(5));
        assert_eq!(Editor::remote_base_len("/ssh:a|ssh:b"), Some(11));
        assert_eq!(Editor::remote_base_len("/ssh:devbox:"), Some(12));
        assert_eq!(Editor::remote_base_len("/ssh:devbox:/home/m"), Some(18));
        assert_eq!(Editor::remote_base_len("/usr/lo"), None);
        assert_eq!(Editor::remote_base_len("/:/ssh:x:"), None);
    }
}
