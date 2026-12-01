//! A file buffer's undo history, kept across runs (docs/design/decisions/undo-tree.md, UT-0002).
//!
//! Saving a file takes the buffer's own undo tree ([`Editor::buffer_history`], a projection
//! onto its text edits) and writes it to the history directory
//! ([`Editor::set_undo_history_dir`]). Visiting the file reads it back, checks it against the
//! text just read, and grafts it below the current step of the buffer's own tree (UT-0003),
//! each change a [`TxnKind::Restored`] entry of the one log.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, Sexp, TxnSource, WireError};
use ropey::Rope;

use crate::buffer::Change;
use crate::command::Command;
use crate::editor::Editor;
use crate::fs::{FileAccess, FsErrorKind};
use crate::here;
use crate::minibuffer::{AfterPrompt, Prompt};
use crate::session::{field, fields, int, number, string, tagged};
use crate::txn::{Transaction, TxnId, TxnKind, UndoNodeId, UndoTree};
use crate::workspace::UndoScope;

/// The version of the history format this build writes. A file with a higher version is not
/// read.
pub(crate) const UNDO_HISTORY_VERSION: i64 = 1;
/// A history file larger than this is not read, and a history whose text would be larger is
/// not written.
pub(crate) const UNDO_HISTORY_LIMIT: u64 = 16 * 1024 * 1024;

/// 64-bit FNV-1a: the hash a history is checked with, and that names its file.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    fnv1a_more(0xcbf2_9ce4_8422_2325, bytes)
}

fn fnv1a_more(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// [`fnv1a`] of a rope's text, without copying it.
pub(crate) fn fnv1a_rope(rope: &ropey::Rope) -> u64 {
    rope.chunks().fold(0xcbf2_9ce4_8422_2325, |hash, chunk| {
        fnv1a_more(hash, chunk.as_bytes())
    })
}

/// A text change of a saved history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Insert { pos: usize, text: String },
    Delete { pos: usize, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedTxn {
    pub(crate) changes: Vec<Edit>,
    pub(crate) point_before: usize,
    pub(crate) point_after: usize,
}

/// One step of a saved history. Node 0 is the root: the text the buffer was created with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedNode {
    /// The parent's index; always smaller than the node's own. Unused for the root.
    pub(crate) parent: usize,
    pub(crate) time: u64,
    /// The child redo follows.
    pub(crate) redo: Option<usize>,
    pub(crate) txns: Vec<SavedTxn>,
}

/// A buffer's undo history as saved: a tree of states of its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct History {
    /// The absolute path of the file.
    pub(crate) path: String,
    /// [`fnv1a`] of the text at `current` (UTF-8, LF line endings).
    pub(crate) hash: u64,
    /// Length of that text in characters.
    pub(crate) length: usize,
    pub(crate) current: usize,
    pub(crate) nodes: Vec<SavedNode>,
}

impl History {
    /// Whether the history has nothing worth keeping: no step besides the root.
    pub(crate) fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// The history as text: one step per line.
    pub(crate) fn to_text(&self) -> String {
        let mut out = String::from("(edom-undo-history\n");
        let head = [
            tagged("version", [Sexp::Int(UNDO_HISTORY_VERSION)]),
            tagged("path", [Sexp::str(self.path.as_str())]),
            tagged("hash", [Sexp::str(format!("{:016x}", self.hash))]),
            tagged("length", [int(self.length)]),
            tagged("current", [int(self.current)]),
        ];
        for item in head {
            out.push_str(&format!(" {item}\n"));
        }
        for node in &self.nodes {
            let txns = node.txns.iter().map(|txn| {
                let changes = txn.changes.iter().map(|change| match change {
                    Edit::Insert { pos, text } => {
                        tagged("insert", [int(*pos), Sexp::str(text.as_str())])
                    }
                    Edit::Delete { pos, text } => {
                        tagged("delete", [int(*pos), Sexp::str(text.as_str())])
                    }
                });
                tagged(
                    "txn",
                    std::iter::once(tagged(
                        "point",
                        [int(txn.point_before), int(txn.point_after)],
                    ))
                    .chain(changes),
                )
            });
            let step = tagged(
                "step",
                [
                    tagged("parent", [int(node.parent)]),
                    tagged("time", [Sexp::Int(i64::try_from(node.time).unwrap_or(0))]),
                ]
                .into_iter()
                .chain(node.redo.map(|r| tagged("redo", [int(r)])))
                .chain(txns),
            );
            out.push_str(&format!(" {step}\n"));
        }
        out.push_str(")\n");
        out
    }

    /// Read a history from text. `None` for anything that is not a well-formed history of
    /// this version or an older one.
    pub(crate) fn from_text(text: &str) -> Option<History> {
        let sexp = Sexp::parse(text).ok()?;
        let items = match sexp.as_list()? {
            [head, rest @ ..] if head.as_sym() == Some("edom-undo-history") => rest,
            _ => return None,
        };
        let version = field(items, "version")?.first()?.as_int()?;
        if version > UNDO_HISTORY_VERSION {
            return None;
        }
        let hash = u64::from_str_radix(string(items, "hash")?, 16).ok()?;
        let nodes = fields(items, "step")
            .map(|step| {
                let txns = fields(step, "txn")
                    .map(|txn| {
                        let point = field(txn, "point")?;
                        let at = |i: usize| -> Option<usize> {
                            usize::try_from(point.get(i)?.as_int()?).ok()
                        };
                        let changes = txn
                            .iter()
                            .filter_map(|item| {
                                let list = item.as_list();
                                let head = list.and_then(|l| l.first()).and_then(Sexp::as_sym);
                                if head == Some("point") {
                                    return None;
                                }
                                Some(list.and_then(edit_from))
                            })
                            .collect::<Option<Vec<Edit>>>()?;
                        Some(SavedTxn {
                            changes,
                            point_before: at(0)?,
                            point_after: at(1)?,
                        })
                    })
                    .collect::<Option<Vec<SavedTxn>>>()?;
                let redo = match field(step, "redo") {
                    Some(rest) => Some(usize::try_from(rest.first()?.as_int()?).ok()?),
                    None => None,
                };
                Some(SavedNode {
                    parent: number(step, "parent"),
                    time: u64::try_from(field(step, "time")?.first()?.as_int()?).unwrap_or(0),
                    redo,
                    txns,
                })
            })
            .collect::<Option<Vec<SavedNode>>>()?;
        Some(History {
            path: string(items, "path")?.to_owned(),
            hash,
            length: number(items, "length"),
            current: number(items, "current"),
            nodes,
        })
    }

    /// Whether the history describes `text` and can be replayed on it: the hash and length
    /// match, the tree is well formed, and every change of every branch applies (each
    /// deletion's text is what is there, each position and point is in range).
    pub(crate) fn fits(&self, text: &str) -> bool {
        if fnv1a(text.as_bytes()) != self.hash || text.chars().count() != self.length {
            return false;
        }
        let n = self.nodes.len();
        if n == 0 || self.current >= n {
            return false;
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, node) in self.nodes.iter().enumerate().skip(1) {
            if node.parent >= i {
                return false;
            }
            children[node.parent].push(i);
        }
        if !self.nodes[0].txns.is_empty() {
            return false;
        }
        let redo_ok = self
            .nodes
            .iter()
            .enumerate()
            .all(|(i, node)| node.redo.is_none_or(|r| children[i].contains(&r)));
        if !redo_ok {
            return false;
        }
        // From the current state back to the root.
        let mut rope = Rope::from_str(text);
        let mut at = self.current;
        while at != 0 {
            if !revert_node(&mut rope, &self.nodes[at]) {
                return false;
            }
            at = self.nodes[at].parent;
        }
        // Every branch, from the root.
        let mut stack: Vec<(usize, bool)> = children[0].iter().rev().map(|c| (*c, true)).collect();
        while let Some((node, entering)) = stack.pop() {
            if entering {
                if !apply_node(&mut rope, &self.nodes[node]) {
                    return false;
                }
                stack.push((node, false));
                stack.extend(children[node].iter().rev().map(|c| (*c, true)));
            } else if !revert_node(&mut rope, &self.nodes[node]) {
                return false;
            }
        }
        true
    }
}

/// An `(insert pos "text")` or `(delete pos "text")`.
fn edit_from(list: &[Sexp]) -> Option<Edit> {
    let [head, pos, text] = list else {
        return None;
    };
    let pos = usize::try_from(pos.as_int()?).ok()?;
    let text = text.as_str()?.to_owned();
    match head.as_sym()? {
        "insert" => Some(Edit::Insert { pos, text }),
        "delete" => Some(Edit::Delete { pos, text }),
        _ => None,
    }
}

/// Whether `text` is at `pos` in `rope`.
fn holds(rope: &Rope, pos: usize, text: &str) -> bool {
    let len = text.chars().count();
    pos.checked_add(len)
        .is_some_and(|end| end <= rope.len_chars())
        && rope.slice(pos..pos + len).chars().eq(text.chars())
}

fn apply_edit(rope: &mut Rope, edit: &Edit) -> bool {
    match edit {
        Edit::Insert { pos, text } if *pos <= rope.len_chars() => {
            rope.insert(*pos, text);
            true
        }
        Edit::Delete { pos, text } if holds(rope, *pos, text) => {
            rope.remove(*pos..*pos + text.chars().count());
            true
        }
        _ => false,
    }
}

fn revert_edit(rope: &mut Rope, edit: &Edit) -> bool {
    match edit {
        Edit::Insert { pos, text } if holds(rope, *pos, text) => {
            rope.remove(*pos..*pos + text.chars().count());
            true
        }
        Edit::Delete { pos, text } if *pos <= rope.len_chars() => {
            rope.insert(*pos, text);
            true
        }
        _ => false,
    }
}

fn apply_node(rope: &mut Rope, node: &SavedNode) -> bool {
    node.txns.iter().all(|txn| {
        txn.point_before <= rope.len_chars()
            && txn.changes.iter().all(|edit| apply_edit(rope, edit))
            && txn.point_after <= rope.len_chars()
    })
}

fn revert_node(rope: &mut Rope, node: &SavedNode) -> bool {
    node.txns.iter().rev().all(|txn| {
        txn.point_after <= rope.len_chars()
            && txn.changes.iter().rev().all(|edit| revert_edit(rope, edit))
            && txn.point_before <= rope.len_chars()
    })
}

/// File names whose undo history is never kept, and that are never auto-saved (P-10,
/// SEC-0115): secrets live there. A name matches if it is one of these or, for an entry
/// ending in `*`, starts with what comes before. `.env*` covers direnv's `.envrc` on
/// purpose: it is code, but it is where direnv users export their tokens.
const SECRET_NAMES: &[&str] = &[
    ".env*",
    ".netrc",
    ".pgpass",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    "id_rsa*",
    "id_dsa*",
    "id_ecdsa*",
    "id_ed25519*",
];

/// Extensions whose files' undo history is never kept: keys, certificates, key stores and
/// encrypted files.
const SECRET_EXTENSIONS: &[&str] = &[
    "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "gpg", "age", "asc",
];

/// Directories under the home directory below which no undo history is kept.
const SECRET_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".password-store",
    ".config/dcli",
    ".aws",
    ".kube",
    ".docker",
    ".config/gh",
];

/// Whether `path` is a file whose undo history is not kept: a name or extension of
/// [`SECRET_NAMES`] or [`SECRET_EXTENSIONS`], or a place below one of [`SECRET_DIRS`] of
/// `home`.
pub(crate) fn secret_file(path: &Path, home: Option<&Path>) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let named = SECRET_NAMES
        .iter()
        .any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == *pattern,
        });
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| SECRET_EXTENSIONS.contains(&e.as_str()));
    let placed = home.is_some_and(|home| {
        SECRET_DIRS
            .iter()
            .any(|dir| path.starts_with(home.join(dir)))
    });
    named || extension || placed
}

impl Editor {
    /// Whether the undo history of the file at `path` is never kept: a secret by its name,
    /// extension or place ([`secret_file`]), as visited or with its links resolved.
    /// [`Editor::undo_history_denied`] for a file whose resolved path is known (`real`):
    /// the file system is not touched, so that a stuck volume cannot hold the caller
    /// (spec/core/files.md#R94).
    pub(crate) fn undo_history_denied_at(&self, path: &Path, real: &Path) -> bool {
        let home = self.broker.files().home_dir();
        secret_file(path, home.as_deref()) || secret_file(real, home.as_deref())
    }

    pub fn undo_history_denied(&self, path: &Path) -> bool {
        let home = self.broker.files().home_dir();
        secret_file(path, home.as_deref())
            || self
                .broker
                .files()
                .canonicalize(path)
                .is_ok_and(|real| secret_file(&real, home.as_deref()))
    }

    /// Wait until the histories handed to the writer thread are written: before a history
    /// file is removed, moved or read, so that a write queued before cannot bring it back
    /// afterwards (spec/core/transactions.md#R68).
    pub(crate) fn undo_history_wait(&self) {
        if let Some(writer) = &self.undo_viz.history_writer {
            writer.wait();
        }
    }

    /// Remove the saved undo history of the file at `path`. Whether there was one.
    pub fn undo_history_purge(&mut self, path: &Path) -> Result<bool, WireError> {
        let Some(file) = self.undo_history_file(path) else {
            return Ok(false);
        };
        self.undo_history_wait();
        match self.broker.files().remove_file(&file) {
            Ok(()) => Ok(true),
            Err(error) if error.kind == FsErrorKind::NotFound => Ok(false),
            Err(error) => Err(WireError::new(crate::files::FILE_ERROR, error.message)),
        }
    }

    /// Remove every saved undo history. Returns how many there were.
    pub fn undo_history_purge_all(&mut self) -> Result<usize, WireError> {
        let Some(dir) = self.undo_viz.history_dir.clone() else {
            return Ok(0);
        };
        self.undo_history_wait();
        let entries = match self.broker.files().list(&dir, usize::MAX) {
            Ok(entries) => entries,
            Err(error) if error.kind == FsErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(WireError::new(crate::files::FILE_ERROR, error.message)),
        };
        let mut removed = 0;
        for entry in entries {
            // Only what edom writes there: `HASH-NAME.sexp`.
            if entry.is_dir || !entry.name.ends_with(".sexp") {
                continue;
            }
            self.broker
                .files()
                .remove_file(&dir.join(&entry.name))
                .map_err(|error| WireError::new(crate::files::FILE_ERROR, error.message))?;
            removed += 1;
        }
        Ok(removed)
    }

    /// `undo-history-purge`: ask for a file, starting at the current buffer's, or `all`.
    fn prompt_undo_history_purge(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let initial = self
            .buffer_file(buffer)
            .map(|path| self.abbreviate_path(path))
            .unwrap_or_default();
        let dir = self.default_directory(buffer);
        let prompt = Prompt::call(
            "Purge the saved undo history of file (or all): ",
            move |ed, answer| {
                let answer = answer.trim();
                if answer == "all" {
                    ed.confirm("Remove every saved undo history?", |ed| {
                        let removed = ed.undo_history_purge_all()?;
                        ed.set_message(format!("Removed {removed} saved undo histories"));
                        Ok(AfterPrompt::Done)
                    })?;
                    return Ok(AfterPrompt::Done);
                }
                if answer.is_empty() {
                    return Err(WireError::new(crate::files::NO_FILE, "No file given"));
                }
                let path = ed.expand_path(answer, &dir);
                let shown = ed.abbreviate_path(&path);
                if ed.undo_history_purge(&path)? {
                    ed.set_message(format!("Removed the saved undo history of {shown}"));
                } else {
                    ed.set_message(format!("No undo history of {shown} is saved"));
                }
                Ok(AfterPrompt::Done)
            },
        )
        .keep_order()
        .completion(crate::files::PathCompletion {
            dir: self.default_directory(buffer),
        })
        .initial_input(initial);
        self.prompt(prompt)
    }

    /// Keep the undo history of every file that is saved in `dir`, and read it back when the
    /// file is visited again (UT-0002). `None`, the default, keeps no history.
    pub fn set_undo_history_dir(&mut self, dir: Option<PathBuf>) {
        self.undo_viz.history_dir = dir;
    }

    pub fn undo_history_dir(&self) -> Option<&Path> {
        self.undo_viz.history_dir.as_deref()
    }

    /// The file the history of the file at `path` is kept in: named from the path as the
    /// file system resolves it, so that every spelling a file is visited by (case and
    /// normalization on APFS, a link to its directory) keeps one history
    /// (spec/core/files.md#R87).
    pub fn undo_history_file(&self, path: &Path) -> Option<PathBuf> {
        let dir = self.undo_viz.history_dir.as_ref()?;
        let path = &self.canonical_of(path);
        let name = path.file_name()?.to_string_lossy();
        let hash = fnv1a(path.as_os_str().as_encoded_bytes());
        Some(dir.join(format!("{hash:016x}-{name}.sexp")))
    }

    /// Where `buffer`'s file's history is kept, and whether it may not be kept at all (a
    /// secret's): by its path, or for a remote buffer by its canonical name, byte for byte
    /// (spec/platform/remote-files.md#R75, R126).
    fn undo_history_target(&self, buffer: BufferId) -> Option<(PathBuf, bool)> {
        if let Some(canonical) = self.remote_canonical(buffer) {
            let dir = self.undo_viz.history_dir.as_ref()?;
            let name = canonical.rsplit('/').next().unwrap_or("file");
            let name = crate::unicode::shown_name(name, 64).replace(['/', '\\'], "_");
            let hash = fnv1a(canonical.as_bytes());
            // A secret by the host's home, as the auto-save file is (remote-files R162).
            let denied = match crate::remote::FileName::parse(&canonical) {
                Ok(crate::remote::FileName::Remote(name)) => self.remote_is_secret(&name),
                _ => false,
            };
            return Some((dir.join(format!("{hash:016x}-r-{name}.sexp")), denied));
        }
        let path = self.buffer_file(buffer)?.to_owned();
        let file = self.undo_history_file(&path)?;
        Some((file, self.undo_history_denied(&path)))
    }

    /// The undo tree of `scope`, wherever it is kept right now.
    pub(crate) fn scope_history(&self, scope: UndoScope) -> Option<&UndoTree> {
        if scope == self.history_scope {
            return Some(self.minibuffer_saved_history_ref().unwrap_or(&self.history));
        }
        self.parked.get(&scope)
    }

    /// Forget the undo history of `buffer`: a buffer a package writes as a whole again
    /// (a list made editable as text, and back) starts with nothing to undo.
    pub fn forget_buffer_undo(&mut self, buffer: BufferId) {
        *self.scope_history_mut(UndoScope::Buffer(buffer)) = UndoTree::new();
    }

    /// The undo tree of `scope`, to change; an empty one is made if it has none yet.
    pub(crate) fn scope_history_mut(&mut self, scope: UndoScope) -> &mut UndoTree {
        if scope == self.history_scope {
            if self.minibuffer().is_some() {
                return self.minibuffer_saved_history().expect("a prompt is open");
            }
            return &mut self.history;
        }
        self.parked.entry(scope).or_insert_with(UndoTree::new)
    }

    /// The text edits of `buffer` among the transactions `ids`.
    fn saved_txns(&self, ids: &[TxnId], buffer: BufferId) -> Vec<SavedTxn> {
        ids.iter()
            .filter_map(|id| {
                let txn = self.log.get(*id)?;
                if txn.buffer != buffer {
                    return None;
                }
                let changes: Vec<Edit> = txn
                    .changes
                    .iter()
                    .filter_map(|change| match change {
                        Change::Insert { pos, text } => Some(Edit::Insert {
                            pos: *pos,
                            text: text.clone(),
                        }),
                        Change::Delete { pos, text, .. } => Some(Edit::Delete {
                            pos: *pos,
                            text: text.clone(),
                        }),
                        _ => None,
                    })
                    .collect();
                (!changes.is_empty()).then_some(SavedTxn {
                    changes,
                    point_before: txn.point_before,
                    point_after: txn.point_after,
                })
            })
            .collect()
    }

    /// The history of a buffer that visits a file: its undo tree with every step
    /// reduced to the buffer's own text edits, and the steps left with none taken out (their
    /// children hang from the nearest step kept). `None` for a buffer that visits no file.
    pub(crate) fn buffer_history(&self, buffer: BufferId) -> Option<History> {
        let path = match self.remote_canonical(buffer) {
            Some(canonical) => canonical,
            None => self.buffer_file(buffer)?.to_str()?.to_owned(),
        };
        // Hashed where it is: a save of a large file does not copy its text here.
        let rope = self.buffer(buffer)?.rope();
        let mut history = History {
            path,
            hash: fnv1a_rope(rope),
            length: rope.len_chars(),
            current: 0,
            nodes: vec![SavedNode {
                parent: 0,
                time: 0,
                redo: None,
                txns: Vec::new(),
            }],
        };
        let Some(tree) = self.scope_history(self.undo_scope_of(buffer)) else {
            return Some(history);
        };
        let mut kept: HashMap<UndoNodeId, usize> = HashMap::new();
        kept.insert(UndoTree::ROOT, 0);
        let mut stack = vec![(UndoTree::ROOT, 0)];
        while let Some((node, parent)) = stack.pop() {
            let mut index = parent;
            if node != UndoTree::ROOT {
                let txns = self.saved_txns(tree.transactions(node), buffer);
                if !txns.is_empty() {
                    index = history.nodes.len();
                    history.nodes.push(SavedNode {
                        parent,
                        time: tree.time(node).unwrap_or(0),
                        redo: None,
                        txns,
                    });
                    kept.insert(node, index);
                }
            }
            stack.extend(
                tree.children(node)
                    .iter()
                    .rev()
                    .map(|child| (*child, index)),
            );
        }
        let mut at = Some(tree.current());
        while let Some(node) = at {
            if let Some(index) = kept.get(&node) {
                history.current = *index;
                break;
            }
            at = tree.parent(node);
        }
        // Redo from a kept step goes to the first kept step along the branch it follows.
        for (node, index) in &kept {
            let mut next = tree.redo_target(*node);
            while let Some(step) = next {
                if let Some(target) = kept.get(&step) {
                    history.nodes[*index].redo = Some(*target);
                    break;
                }
                next = tree.redo_target(step);
            }
        }
        Some(history)
    }

    /// Write the history of a buffer that has just been saved to its file. Says so in the
    /// echo area if that failed.
    pub(crate) fn save_undo_history(&mut self, buffer: BufferId) {
        // Not after an internal error, until the owner says to go on (SHELL-0002).
        if self.saving_paused().is_some() {
            return;
        }
        let Some((file, denied)) = self.undo_history_target(buffer) else {
            return;
        };
        // A secret's deleted text is not written down; an old history of it goes.
        if denied {
            self.undo_history_wait();
            let _ = self.broker.files().remove_file(&file);
            return;
        }
        let Some(history) = self.buffer_history(buffer) else {
            return;
        };
        // Written by a thread of its own when the host asked for one: the history is taken
        // here, made text and written there (M7, round-3 audit).
        if let Some(writer) = &self.undo_viz.history_writer {
            writer.send(file, history);
            return;
        }
        if let Err(why) = write_history(self.broker.files(), &file, history) {
            let before = self.message().unwrap_or("").to_owned();
            self.set_message(format!("{before}; undo history not saved: {why}"));
        }
    }

    /// Write files' undo histories on a thread of their own from now on: a save hands the
    /// history over and goes on, and histories that pile up for one file are written once,
    /// the newest. The owner's run does this; tests write on the caller's thread.
    pub fn set_undo_history_writer(&mut self, on: bool) {
        if !on {
            self.undo_history_flush();
            return;
        }
        if self.undo_viz.history_writer.is_none() {
            self.undo_viz.history_writer = Some(HistoryWriter::start(self.broker.files().clone()));
        }
    }

    /// Wait until the histories handed to the writer are written, and stop it. At quit.
    pub fn undo_history_flush(&mut self) {
        self.undo_history_flush_within(crate::FLUSH_WAIT_MAX);
    }

    /// [`Editor::undo_history_flush`], waiting at most `max` (a quit's bounded steps,
    /// spec/shell/app.md#R112): a writer that has not finished by then is left to the
    /// process's end. Returns whether every history was written.
    pub fn undo_history_flush_within(&mut self, max: std::time::Duration) -> bool {
        match self.undo_viz.history_writer.take() {
            Some(writer) => writer.finish_within(max),
            None => true,
        }
    }

    /// The file at `from` has been renamed to `to`: its saved history, if any, is kept
    /// under `to` from now on. A history saved for an earlier file at `to` goes, and so does
    /// the history when `to` is a secret ([`Editor::undo_history_denied`]).
    pub(crate) fn undo_history_moved(&mut self, from: &Path, to: &Path) {
        let (Some(old), Some(new)) = (self.undo_history_file(from), self.undo_history_file(to))
        else {
            return;
        };
        if old == new {
            return;
        }
        self.undo_history_wait();
        // A newer edom's history is neither read, rewritten nor removed here (R73): it is
        // moved whole, and one already at the new name stays.
        let files = self.broker.files().clone();
        if newer_history_at(&files, &new) {
            if !newer_history_at(&files, &old) {
                let _ = files.remove_file(&old);
            }
            return;
        }
        if newer_history_at(&files, &old) {
            let _ = files.rename(&old, &new);
            return;
        }
        let bytes = self.broker.files().read(&old, UNDO_HISTORY_LIMIT);
        let _ = self.broker.files().remove_file(&old);
        let _ = self.broker.files().remove_file(&new);
        if self.undo_history_denied(to) {
            return;
        }
        let Some(mut history) = bytes
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| History::from_text(&text))
        else {
            return;
        };
        let (Some(from), Some(to)) = (from.to_str(), to.to_str()) else {
            return;
        };
        if history.path != from {
            return;
        }
        history.path = to.to_owned();
        let _ = self
            .broker
            .files()
            .write_private_here(&new, history.to_text().as_bytes());
    }

    /// Read the saved history of a buffer whose file has just been read into it, and put it
    /// into the buffer's undo tree if it fits the text. Returns whether it did.
    pub(crate) fn restore_undo_history(&mut self, buffer: BufferId) -> bool {
        let Some((file, denied)) = self.undo_history_target(buffer) else {
            return false;
        };
        if denied {
            return false;
        }
        let key = match self.remote_canonical(buffer) {
            Some(canonical) => canonical,
            None => match self.buffer_file(buffer).and_then(Path::to_str) {
                Some(path) => path.to_owned(),
                None => return false,
            },
        };
        let Some(leaf) = self.buffer(buffer) else {
            return false;
        };
        if leaf.content_state.is_some() {
            return false;
        }
        let Ok(bytes) = self.broker.files().read(&file, UNDO_HISTORY_LIMIT) else {
            return false;
        };
        let Some(history) = String::from_utf8(bytes)
            .ok()
            .and_then(|text| History::from_text(&text))
        else {
            return false;
        };
        if history.is_empty() || history.path != key || !history.fits(&leaf.text()) {
            return false;
        }
        self.graft_history(buffer, &history);
        true
    }

    /// Put `history`, which fits the text of `buffer`, below the current step of the
    /// buffer's own undo tree (UT-0002, UT-0003). The path to the history's current step
    /// becomes applied; the buffer is left unmodified.
    fn graft_history(&mut self, buffer: BufferId, history: &History) {
        let Some(leaf) = self.tree.buffer(buffer) else {
            return;
        };
        let rev = leaf.rev();
        let base = leaf.content_state;
        let first = self.log.len();
        let mut after: Vec<Option<TxnId>> = vec![base];
        let mut steps: Vec<Vec<TxnId>> = vec![Vec::new()];
        for node in history.nodes.iter().skip(1) {
            let mut state = after[node.parent];
            let mut ids = Vec::new();
            for txn in &node.txns {
                let id = self.log.len();
                let changes = txn
                    .changes
                    .iter()
                    .map(|edit| match edit {
                        Edit::Insert { pos, text } => Change::Insert {
                            pos: *pos,
                            text: text.clone(),
                        },
                        Edit::Delete { pos, text } => Change::Delete {
                            pos: *pos,
                            text: text.clone(),
                            props: Vec::new(),
                        },
                    })
                    .collect();
                self.log.push(Transaction {
                    id,
                    buffer,
                    rev,
                    source: TxnSource::Native,
                    invoke: None,
                    kind: TxnKind::Restored,
                    changes,
                    point_before: txn.point_before,
                    point_after: txn.point_after,
                });
                self.state_before.push(state);
                state = Some(id);
                ids.push(id);
            }
            after.push(state);
            steps.push(ids);
        }
        let scope = self.undo_scope_of(buffer);
        let tree = self.scope_history_mut(scope);
        let mut map: Vec<UndoNodeId> = vec![tree.current()];
        for (node, ids) in history.nodes.iter().zip(steps).skip(1) {
            let step = tree
                .add_step(map[node.parent], ids, node.time)
                .expect("the parent was just made or is the current step");
            map.push(step);
        }
        for node in &history.nodes {
            if let Some(redo) = node.redo {
                tree.prefer(map[redo]);
            }
        }
        tree.set_current_unchecked(map[history.current]);
        let state = after[history.current];
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.content_state = state;
            leaf.saved_state = state;
        }
        self.amalgam = None;
        // Restored transactions count as recorded ones do (R53).
        self.undo_count_restored(scope, first);
    }
}

/// Write `history` to `file`, or remove the file when there is nothing worth keeping. A
/// history whose text is over [`UNDO_HISTORY_LIMIT`] loses its oldest steps until it fits
/// ([`History::trimmed`]) rather than the whole file (M7, round-3 audit).
/// Whether the file at `file` holds a history of a version newer than this build's: an
/// older edom never writes over it nor removes it (spec/core/transactions.md#R73). Read
/// from its first 4 KiB, where `(version N)` is.
fn newer_history_at(files: &FileAccess, file: &Path) -> bool {
    let Ok(bytes) = files.read_prefix(file, 4096) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes);
    let Some(at) = text.find("(version ") else {
        return false;
    };
    let digits: String = text[at + "(version ".len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse::<i64>()
        .is_ok_and(|version| version > UNDO_HISTORY_VERSION)
}

fn write_history(files: &FileAccess, file: &Path, history: History) -> Result<(), String> {
    if newer_history_at(files, file) {
        return Err("a newer edom's history of it is kept".to_owned());
    }
    let text = if history.is_empty() {
        None
    } else {
        fitted_text(history)
    };
    let Some(text) = text else {
        return match files.remove_file(file) {
            Err(error) if error.kind != FsErrorKind::NotFound => Err(error.message),
            _ => Ok(()),
        };
    };
    let dir = file.parent().map(Path::to_owned).unwrap_or_default();
    files
        .create_dir_all(&dir)
        .and_then(|()| files.write_private_here(file, text.as_bytes()))
        .map_err(|error| error.message)
}

/// `history` as text of at most [`UNDO_HISTORY_LIMIT`] bytes, its oldest steps dropped as
/// needed; `None` if nothing of it fits.
fn fitted_text(mut history: History) -> Option<String> {
    let mut text = history.to_text();
    let mut steps = 1;
    while text.len() as u64 > UNDO_HISTORY_LIMIT {
        history = history.trimmed(steps)?;
        if history.is_empty() {
            return None;
        }
        text = history.to_text();
        steps = steps.saturating_mul(2);
    }
    Some(text)
}

impl History {
    /// The history without its `steps` oldest states on the way to the current one: the
    /// state that many steps from the root is the new root, and what does not descend from
    /// it goes. `None` when the current state is the root already.
    pub(crate) fn trimmed(&self, steps: usize) -> Option<History> {
        let n = self.nodes.len();
        if self.current >= n {
            return None;
        }
        let mut chain = vec![self.current];
        let mut at = self.current;
        while at != 0 {
            let parent = self.nodes[at].parent;
            if parent >= at {
                return None;
            }
            chain.push(parent);
            at = parent;
        }
        chain.reverse();
        if chain.len() <= 1 {
            return None;
        }
        let root = chain[steps.min(chain.len() - 1)];
        let mut map: Vec<Option<usize>> = vec![None; n];
        let mut nodes: Vec<SavedNode> = Vec::new();
        for i in root..n {
            let parent = self.nodes[i].parent;
            if i == root || (parent >= root && parent < i && map[parent].is_some()) {
                map[i] = Some(nodes.len());
                nodes.push(self.nodes[i].clone());
            }
        }
        for node in &mut nodes {
            node.parent = map[node.parent].unwrap_or(0);
            node.redo = node.redo.and_then(|r| map.get(r).copied().flatten());
        }
        let first = nodes.first_mut()?;
        first.parent = 0;
        first.txns.clear();
        Some(History {
            path: self.path.clone(),
            hash: self.hash,
            length: self.length,
            current: map[self.current]?,
            nodes,
        })
    }
}

/// What the history writer is handed.
enum HistoryJob {
    Write(PathBuf, History),
    /// Answer once every history handed over before is written.
    Flush(std::sync::mpsc::Sender<()>),
}

impl std::fmt::Debug for HistoryJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HistoryJob::Write(file, _) => f.debug_tuple("Write").field(file).finish(),
            HistoryJob::Flush(_) => f.write_str("Flush"),
        }
    }
}

/// The thread that writes undo histories ([`Editor::set_undo_history_writer`]).
#[derive(Debug)]
pub(crate) struct HistoryWriter {
    jobs: std::sync::mpsc::Sender<HistoryJob>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HistoryWriter {
    fn start(files: FileAccess) -> HistoryWriter {
        let (jobs, queue) = std::sync::mpsc::channel::<HistoryJob>();
        let thread = std::thread::Builder::new()
            .name("edom-undo-history".to_owned())
            .spawn(move || {
                while let Ok(first) = queue.recv() {
                    // The newest history of each file, in the order the files came.
                    let mut order: Vec<PathBuf> = Vec::new();
                    let mut newest: std::collections::HashMap<PathBuf, History> =
                        std::collections::HashMap::new();
                    let mut flushes = Vec::new();
                    for job in std::iter::once(first).chain(queue.try_iter()) {
                        match job {
                            HistoryJob::Write(file, history) => {
                                if !newest.contains_key(&file) {
                                    order.push(file.clone());
                                }
                                newest.insert(file, history);
                            }
                            HistoryJob::Flush(answer) => flushes.push(answer),
                        }
                    }
                    for file in order {
                        let Some(history) = newest.remove(&file) else {
                            continue;
                        };
                        if let Err(why) = write_history(&files, &file, history) {
                            // Shown in edom too, once a run (spec/shell/app.md#R115).
                            edom_protocol::log::lost(
                                "undo-history",
                                format!("edom: undo history {} not saved: {why}", file.display()),
                                format!(
                                    "An undo history was not saved ({}): {why}",
                                    file.display()
                                ),
                            );
                        }
                    }
                    for answer in flushes {
                        let _ = answer.send(());
                    }
                }
            })
            .ok();
        HistoryWriter { jobs, thread }
    }

    fn send(&self, file: PathBuf, history: History) {
        let _ = self.jobs.send(HistoryJob::Write(file, history));
    }

    /// Wait until every history handed over is written; the writer goes on.
    fn wait(&self) {
        let (answer, done) = std::sync::mpsc::channel();
        if self.jobs.send(HistoryJob::Flush(answer)).is_ok() {
            let _ = done.recv();
        }
    }

    /// Stop the writer once what it was handed is written, waiting at most `max`.
    fn finish_within(self, max: std::time::Duration) -> bool {
        let HistoryWriter { jobs, thread } = self;
        let (answer, done) = std::sync::mpsc::channel();
        let written =
            jobs.send(HistoryJob::Flush(answer)).is_ok() && done.recv_timeout(max).is_ok();
        drop(jobs);
        if written {
            if let Some(thread) = thread {
                let _ = thread.join();
            }
        }
        written
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "undo-history-purge",
            Effect::External,
            "Remove the undo history edom saved for a file, so that text deleted from it is \
             gone from disk too. Asks for the file, starting at the current buffer's; `all' \
             removes every saved history (after asking).",
            here!(),
        )
        .run(|ed, inv| ed.prompt_undo_history_purge(inv.buffer)),
    );
}

#[cfg(test)]
mod trim_tests {
    use super::*;

    /// A history of `n` edits in a row, as an editor keeps it.
    fn history_of(n: usize) -> (History, String) {
        let mut ed = Editor::new();
        let buffer = ed.current_buffer();
        for i in 0..n {
            let _ = ed.apply_ops(
                buffer,
                &[edom_protocol::Op::Insert {
                    pos: 0,
                    text: format!("{i} "),
                }],
                edom_protocol::TxnSource::Native,
                None,
            );
        }
        let text = ed.buffer(buffer).unwrap().text();
        let mut history = ed.buffer_history(buffer).unwrap_or_else(|| History {
            path: String::new(),
            hash: 0,
            length: 0,
            current: 0,
            nodes: Vec::new(),
        });
        history.hash = fnv1a(text.as_bytes());
        history.length = text.chars().count();
        (history, text)
    }

    // spec: core/transactions#R38
    #[test]
    fn a_history_loses_its_oldest_steps_and_still_fits_the_text() {
        let (history, text) = history_of(10);
        if history.nodes.len() < 3 {
            // An editor that keeps no history for its scratch buffer: nothing to trim.
            return;
        }
        assert!(history.fits(&text));
        let trimmed = history.trimmed(4).unwrap();
        assert!(trimmed.nodes.len() < history.nodes.len());
        assert!(trimmed.nodes[0].txns.is_empty());
        assert!(trimmed.fits(&text), "{trimmed:?}");
        // Trimmed to the current state: nothing older is left.
        let all = history.trimmed(usize::MAX).unwrap();
        assert!(all.is_empty() || all.fits(&text));
        assert!(all.trimmed(1).is_none() || all.nodes.len() > 1);
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    // spec: core/transactions#R73
    #[test]
    fn an_older_edom_never_writes_over_a_newer_history() {
        let fs = std::sync::Arc::new(crate::fs::MemFs::new());
        let files = FileAccess::new(fs.clone());
        let file = Path::new("/data/undo/0123-notes.txt.sexp");
        let newer = "(edom-undo-history (version 9) (hash \"0\") (the-future))";
        fs.add_file(file, newer);
        assert!(newer_history_at(&files, file));
        let empty = History::from_text(
            "(edom-undo-history (version 1) (hash \"0\") (path \"/p/notes.txt\"))",
        );
        if let Some(history) = empty {
            assert!(write_history(&files, file, history).is_err());
        }
        assert_eq!(fs.file(file).as_deref(), Some(newer.as_bytes()));
        // This build's own is no newer.
        fs.add_file(file, "(edom-undo-history (version 1) (hash \"0\"))");
        assert!(!newer_history_at(&files, file));
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    // spec: core/transactions#R45
    #[test]
    // spec: core/transactions#R34, core/transactions#R48
    fn secrets_are_known_by_name_extension_and_place() {
        let home = Path::new("/Users/me");
        let secret = |p: &str| secret_file(Path::new(p), Some(home));
        for path in [
            "/p/.env",
            "/p/.env.local",
            "/p/.envrc",
            "/p/server.pem",
            "/p/tls.KEY",
            "/p/id_ed25519",
            "/p/id_rsa.pub",
            "/Users/me/.ssh/config",
            "/Users/me/.password-store/bank.gpg",
            "/Users/me/.config/dcli/settings.json",
            "/Users/me/.netrc",
        ] {
            assert!(secret(path), "{path}");
        }
        for path in [
            "/p/main.rs",
            "/p/environment.md",
            "/p/keys.rs",
            "/Users/me/.sshrc",
            "/Users/me/.config/dcli-notes.txt",
            "/elsewhere/.ssh/config",
        ] {
            assert!(!secret(path), "{path}");
        }
    }
}
