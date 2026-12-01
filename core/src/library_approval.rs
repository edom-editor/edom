//! Owner libraries: Elisp libraries the owner approved, by their exact content, to run as
//! him in his own runtime (SEC-0168 step 1, spec/security/principals.md#R70).
//!
//! The owner's runtime holds only his code: his init files, edom's own Lisp, and the
//! libraries he approved here. A library his init loads with `elisp-package` (dash, s) is
//! asked about once: "Run the Elisp library dash 2.19.1 as you, with all your rights?",
//! naming its file and the hash of its content. A yes is kept, sealed, in the approvals
//! file; another content (an update, a change on disk) is another library and is asked
//! about again. A `#:load-path` package whose directory's content is approved loads there
//! too; any other runs in the sandbox.
//!
//! - **Content.** A file library is that one file; a directory is every file below it
//!   but `.git`, as a `#:load-path` package's content is read ([`store::content_of`]).
//!   The hash is that of the listing of each file's SHA-256, the same for both, so a
//!   directory approved here is the same content the package store trusts.
//! - **Kept** in a file, one library per line (`NAME<TAB>VERSION<TAB>HASH<TAB>PATH`),
//!   sealed from its first write like the grants and read once the seal is
//!   ([`Editor::set_library_approvals_file`]); the app's is beside the trust file. A line
//!   this build does not understand is kept as it is when the file is written again, and
//!   another edom's changes since this one read the file are kept (as the trust file's
//!   are). A file that does not read is moved aside and nothing is approved until the owner
//!   approves again. A run without a file keeps approvals in memory.
//! - **Asking.** Only in an owner-only prompt, between commands, as the trust questions
//!   are; `no` (or leaving the prompt) holds until edom quits. Nothing else answers it:
//!   the owner's runtime may ask (its init loads a library), not answer.

use std::path::{Path, PathBuf};

use edom_protocol::{Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::package::store::{self, Content};

/// Error kind of a library the owner has not approved to run as him.
pub const NOT_APPROVED: &str = "not-approved";

/// The purpose of the approvals file, in its seal.
pub(crate) const APPROVALS_PURPOSE: &str = "owner-libraries";

/// The first line of the approvals file.
const APPROVALS_HEADER: &str = "# edom: Elisp libraries approved to run as the owner \
     (approve-library). One per line: NAME, VERSION, HASH, PATH, separated by tabs.";

/// The longest approvals file read.
const MAX_APPROVALS_FILE: u64 = 1 << 20;

/// At most this many questions about libraries wait.
const ASKS_MAX: usize = 32;

/// A library as it is on disk now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// Its name: the main file's, without `.el`.
    pub name: String,
    /// Its header's `Version:`, or `unversioned`.
    pub version: String,
    /// The file or directory it was named by, resolved.
    pub path: PathBuf,
    /// The directory its files are listed relative to.
    pub root: PathBuf,
    pub content: Content,
}

impl Library {
    /// Each file, as a complete path, with its SHA-256: what the runtime checks each file
    /// it reads against.
    pub fn files(&self) -> Vec<(String, String)> {
        self.content
            .files
            .iter()
            .map(|(rel, sha)| {
                (
                    self.root.join(rel).to_string_lossy().into_owned(),
                    sha.clone(),
                )
            })
            .collect()
    }
}

/// One approval, as kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub name: String,
    pub version: String,
    pub hash: String,
    pub path: String,
}

impl Approval {
    fn line(&self) -> Option<String> {
        let fields = [&self.name, &self.version, &self.hash, &self.path];
        // Only what reads back as itself (grants-trust R36).
        let keepable = fields
            .iter()
            .all(|f| !f.is_empty() && !f.chars().any(char::is_control));
        keepable.then(|| {
            format!(
                "{}\t{}\t{}\t{}",
                self.name, self.version, self.hash, self.path
            )
        })
    }

    fn parse(line: &str) -> Option<Approval> {
        let mut fields = line.split('\t');
        let (name, version, hash, path) = (
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
        );
        if fields.next().is_some() || !hash.starts_with("sha256:") {
            return None;
        }
        Some(Approval {
            name: name.to_owned(),
            version: version.to_owned(),
            hash: hash.to_owned(),
            path: path.to_owned(),
        })
    }
}

/// What the owner's runtime is told about a library it would load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryAnswer {
    /// Approved: the package name it runs as (its resolved path), its files and their
    /// digests.
    Approved {
        name: String,
        files: Vec<(String, String)>,
    },
    /// Not approved, or not a library: why.
    Refused(WireError),
    /// The owner has not said yet (the question waits, or the file is not read).
    Waiting,
}

/// The editor's side of the approvals.
#[derive(Debug, Default)]
pub(crate) struct LibraryApprovals {
    file: Option<PathBuf>,
    /// The file is not read yet: nothing is approved and nothing asked meanwhile.
    unread: bool,
    /// The file did not read and could not be moved aside: it is not written over.
    broken: bool,
    approved: Vec<Approval>,
    /// Lines of the file this build does not read, kept as they are.
    foreign: Vec<String>,
    /// What the file held when this run last read or wrote it.
    baseline: Vec<Approval>,
    /// Content hashes the owner said no to, until edom quits.
    declined: Vec<String>,
    /// Libraries to ask about.
    pending: Vec<Library>,
    /// The hashes of those `approve-library` asked about: a yes says to reload-init.
    by_command: Vec<String>,
    /// The packages loaded in the owner's runtime as owner libraries this run.
    loaded: std::collections::HashSet<String>,
    /// The content hash the open question asks about, and that question's minibuffer:
    /// while it is open the answer waits; once it is gone unanswered it is a no.
    asking: Option<(String, crate::BufferId)>,
}

/// The library at `path` (a `.el` file, or a directory holding one) as it is now.
pub fn library_content(path: &Path) -> Result<Library, String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let (root, main, content) = if path.is_dir() {
        let content = store::content_of(&path)?;
        let stem = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let wanted = format!("{stem}.el");
        let els: Vec<&String> = content
            .files
            .iter()
            .map(|(rel, _)| rel)
            .filter(|rel| !rel.contains('/') && rel.ends_with(".el"))
            .collect();
        let main = if els.iter().any(|rel| **rel == wanted) {
            Some(wanted)
        } else if els.len() == 1 {
            Some(els[0].clone())
        } else {
            None
        };
        (path.clone(), main.map(|m| path.join(m)), content)
    } else {
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = store::content_of_files(vec![(name, crate::sha256_hex(&data))]);
        let root = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        (root, Some(path.clone()), content)
    };
    let (name, version) = match &main {
        Some(main) => header(main),
        None => (
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            "unversioned".to_owned(),
        ),
    };
    Ok(Library {
        name,
        version,
        path,
        root,
        content,
    })
}

/// The name (the file's, without `.el`) and the `Version:` of the Elisp file `main`.
fn header(main: &Path) -> (String, String) {
    let name = main
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let text = std::fs::read(main)
        .map(|b| String::from_utf8_lossy(&b[..b.len().min(8000)]).into_owned())
        .unwrap_or_default();
    let version = text
        .lines()
        .filter(|l| l.starts_with(";;"))
        .find_map(|l| {
            let rest = l.trim_start_matches(';').trim();
            let lower = rest.to_ascii_lowercase();
            ["package-version:", "version:"]
                .iter()
                .find(|k| lower.starts_with(*k))
                .map(|k| rest[k.len()..].trim().to_owned())
        })
        .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
        .unwrap_or_else(|| "unversioned".to_owned());
    (name, version)
}

fn not_approved(message: impl Into<String>) -> WireError {
    WireError::new(NOT_APPROVED, message)
}

impl Editor {
    /// The host will name the approvals file once it knows whether the seal comes: until
    /// it is read nothing is approved, and a library the owner's runtime asks about waits.
    pub fn wait_for_library_approvals_file(&mut self) {
        self.broker.libraries.unread = true;
    }

    /// Keep the approvals in `file` from now on and read it (once the seal is settled);
    /// `None` keeps them in memory only (the default).
    pub fn set_library_approvals_file(&mut self, file: Option<PathBuf>) {
        self.broker.libraries.file = file.clone();
        self.broker.libraries.unread = file.is_some();
        if let Err(error) = self.read_library_approvals() {
            self.set_message(error.message);
        }
    }

    /// Read the approvals file if it waited for the seal and the seal is settled.
    pub(crate) fn library_approvals_unsealed(&mut self) {
        if let Err(error) = self.read_library_approvals() {
            self.set_message(error.message);
        }
    }

    /// The file the approvals are kept in.
    pub fn library_approvals_file(&self) -> Option<&Path> {
        self.broker.libraries.file.as_deref()
    }

    fn read_library_approvals(&mut self) -> Result<(), WireError> {
        if !self.broker.libraries.unread || !self.web_seal_settled() {
            return Ok(());
        }
        let Some(file) = self.broker.libraries.file.clone() else {
            self.broker.libraries.unread = false;
            return Ok(());
        };
        self.broker.libraries.unread = false;
        // No key this run: neither read nor written; approvals last until edom quits.
        if self.owner_files_unsealed_off() {
            self.broker.libraries.file = None;
            return Ok(());
        }
        // What was approved meanwhile is kept with what the file says.
        let meanwhile = std::mem::take(&mut self.broker.libraries.approved);
        let result = match self.read_sealed_strict(&file, APPROVALS_PURPOSE, MAX_APPROVALS_FILE) {
            Ok(text) => {
                self.load_approvals(text.as_deref().unwrap_or(""));
                Ok(())
            }
            Err(why) => {
                self.load_approvals("");
                let aside = if self.web_seal_unavailable() {
                    String::new()
                } else {
                    match self.broker.files().move_aside_broken(&file) {
                        Ok(moved) => format!("; it was moved to {}", moved.display()),
                        Err(_) => {
                            self.broker.libraries.broken = true;
                            String::new()
                        }
                    }
                };
                Err(not_approved(format!(
                    "Cannot read the approved libraries from {}: {why}{aside}; none runs as \
                     you until you approve it again (M-x approve-library)",
                    file.display()
                )))
            }
        };
        self.broker.libraries.baseline = self.broker.libraries.approved.clone();
        let mut changed = false;
        for approval in meanwhile {
            if !self.broker.libraries.approved.contains(&approval) {
                self.broker.libraries.approved.push(approval);
                changed = true;
            }
        }
        if changed {
            if let Err(error) = self.save_library_approvals() {
                self.set_message(error.message);
            }
        }
        result
    }

    fn load_approvals(&mut self, text: &str) {
        let mut approved = Vec::new();
        let mut foreign = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            match Approval::parse(line) {
                Some(approval) => approved.push(approval),
                // A newer edom's line: kept as it is (forward compatibility).
                None => foreign.push(line.to_owned()),
            }
        }
        self.broker.libraries.approved = approved;
        self.broker.libraries.foreign = foreign;
    }

    fn approvals_text(&self) -> String {
        let mut text = String::from(APPROVALS_HEADER);
        text.push('\n');
        for approval in &self.broker.libraries.approved {
            if let Some(line) = approval.line() {
                text.push_str(&line);
                text.push('\n');
            }
        }
        for line in &self.broker.libraries.foreign {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    fn save_library_approvals(&mut self) -> Result<(), WireError> {
        let Some(file) = self.broker.libraries.file.clone() else {
            return Ok(());
        };
        if self.broker.libraries.unread {
            return Ok(());
        }
        if self.broker.libraries.broken {
            return Err(not_approved(format!(
                "Cannot write {}: it could not be read, and is kept as it is; approved until \
                 edom quits",
                file.display()
            )));
        }
        // Another edom may have written it since: what it changed is kept.
        if self.web_seal_ready() {
            if let Ok(text) = self.read_sealed_strict(&file, APPROVALS_PURPOSE, MAX_APPROVALS_FILE)
            {
                let mine = self.broker.libraries.approved.clone();
                let baseline = self.broker.libraries.baseline.clone();
                self.load_approvals(text.as_deref().unwrap_or(""));
                let disk = std::mem::take(&mut self.broker.libraries.approved);
                let mut merged: Vec<Approval> = disk
                    .into_iter()
                    .filter(|a| !baseline.contains(a) || mine.contains(a))
                    .collect();
                for a in mine {
                    if !merged.contains(&a) {
                        merged.push(a);
                    }
                }
                self.broker.libraries.approved = merged;
            }
        }
        let text = self.approvals_text();
        if self.web_seal_settled() {
            self.broker.files().keep_backups(&file, text.len() as u64);
        }
        self.write_sealed(&file, APPROVALS_PURPOSE, &text)
            .map_err(|why| not_approved(format!("Cannot write {}: {why}", file.display())))?;
        self.broker.libraries.baseline = self.broker.libraries.approved.clone();
        Ok(())
    }

    /// Package `name` (a `#:load-path` package whose content is approved) loads in the
    /// owner's runtime as an owner library: its code is the owner's (R72).
    pub fn add_owner_library(&mut self, name: &str) {
        self.broker.libraries.loaded.insert(name.to_owned());
    }

    /// Whether package `name` loaded as an owner library.
    pub fn is_owner_library(&self, name: &str) -> bool {
        self.broker.libraries.loaded.contains(name)
    }

    /// The libraries approved to run as the owner.
    pub fn approved_libraries(&self) -> &[Approval] {
        &self.broker.libraries.approved
    }

    /// Whether content `hash` is approved to run as the owner.
    pub fn library_approved(&self, hash: &str) -> bool {
        !self.broker.libraries.unread
            && self
                .broker
                .libraries
                .approved
                .iter()
                .any(|a| a.hash == hash)
    }

    /// Whether the approvals are read: until then nothing is approved, and a `#:load-path`
    /// package that may be approved waits.
    pub fn library_approvals_read(&self) -> bool {
        !self.broker.libraries.unread
    }

    /// Approve `library` to run as the owner, kept in the file. The owner's way is the
    /// question (`approve-library`); this is it for the host and tests.
    pub fn approve_library(&mut self, library: &Library) -> Result<(), WireError> {
        let approval = Approval {
            name: library.name.clone(),
            version: library.version.clone(),
            hash: library.content.hash.clone(),
            path: library.path.to_string_lossy().into_owned(),
        };
        self.broker
            .libraries
            .declined
            .retain(|h| *h != approval.hash);
        if !self.broker.libraries.approved.contains(&approval) {
            self.broker.libraries.approved.push(approval);
        }
        self.save_library_approvals()
    }

    /// Stop approving content `hash`. Returns whether it was approved.
    pub fn unapprove_library(&mut self, hash: &str) -> Result<bool, WireError> {
        let before = self.broker.libraries.approved.len();
        self.broker.libraries.approved.retain(|a| a.hash != hash);
        let removed = self.broker.libraries.approved.len() != before;
        if removed {
            self.save_library_approvals()?;
        }
        Ok(removed)
    }

    /// What the owner's runtime is told about the library at `path` it would load
    /// (protocol 23's `library-approval`): approved by its content now, refused, or
    /// waiting for the owner's answer, which is asked for once.
    pub fn library_approval(&mut self, path: &str) -> LibraryAnswer {
        let library = match library_content(Path::new(path)) {
            Ok(library) => library,
            Err(why) => {
                return LibraryAnswer::Refused(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    format!("{path} is not a library that can be loaded: {why}"),
                ))
            }
        };
        if self.broker.libraries.unread {
            return LibraryAnswer::Waiting;
        }
        if self.library_approved(&library.content.hash) {
            return LibraryAnswer::Approved {
                name: library.path.to_string_lossy().into_owned(),
                files: library.files(),
            };
        }
        if let Some((hash, minibuffer)) = self.broker.libraries.asking.clone() {
            let open = self.minibuffer().map(|m| m.buffer()) == Some(minibuffer);
            if !open {
                self.broker.libraries.asking = None;
            } else if hash == library.content.hash {
                return LibraryAnswer::Waiting;
            }
        }
        if self
            .broker
            .libraries
            .declined
            .contains(&library.content.hash)
        {
            return LibraryAnswer::Refused(self.not_approved_error(&library));
        }
        let pending = &mut self.broker.libraries.pending;
        if !pending
            .iter()
            .any(|l| l.content.hash == library.content.hash)
        {
            if pending.len() >= ASKS_MAX {
                return LibraryAnswer::Refused(self.not_approved_error(&library));
            }
            pending.push(library);
        }
        LibraryAnswer::Waiting
    }

    fn not_approved_error(&self, library: &Library) -> WireError {
        not_approved(format!(
            "the Elisp library {} {} ({}, {}) is not approved to run as you, and is not loaded; \
             M-x approve-library approves it, then reload-init",
            library.name,
            library.version,
            self.abbreviate_name(&library.path),
            store::short_hash(&library.content.hash)
        ))
    }

    /// Whether a question about a library waits.
    pub(crate) fn library_question_pending(&self) -> bool {
        !self.broker.libraries.pending.is_empty()
    }

    /// The question about `library`.
    pub fn library_question(&self, library: &Library) -> String {
        format!(
            "Run the Elisp library {} {} as you, with all your rights? {}, {}. ",
            library.name,
            library.version,
            crate::unicode::shown_name(&self.abbreviate_name(&library.path), 200),
            store::short_hash(&library.content.hash)
        )
    }

    /// Ask the first waiting question about a library, if nothing else is asked.
    pub(crate) fn library_approval_ask_next(&mut self) {
        if self.broker.libraries.unread
            || self.broker.libraries.pending.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let library = self.broker.libraries.pending.remove(0);
        if self.library_approved(&library.content.hash) {
            return;
        }
        let libraries = &mut self.broker.libraries;
        let by_command = libraries.by_command.contains(&library.content.hash);
        libraries.by_command.retain(|h| *h != library.content.hash);
        self.ask_library_approval(library, by_command);
    }

    /// Open the owner-only question about `library`. Asked once: leaving it is a no until
    /// edom quits. One that cannot open now waits for the next chance.
    fn ask_library_approval(&mut self, library: Library, by_command: bool) {
        let hash = library.content.hash.clone();
        self.broker.libraries.declined.push(hash.clone());
        let question = self.library_question(&library);
        let asked = library.clone();
        let prompt = Prompt::call(question, move |ed, answer| {
            ed.broker.libraries.asking = None;
            match answer {
                "yes" => {
                    ed.approve_library(&asked)?;
                    ed.set_message(format!(
                        "{} {} runs as you from now on (unapprove-library takes it back){}",
                        asked.name,
                        asked.version,
                        if by_command {
                            "; reload-init loads it"
                        } else {
                            ""
                        }
                    ));
                }
                _ => ed.set_message(format!(
                    "{} {} does not run as you; approve-library asks again",
                    asked.name, asked.version
                )),
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("no", "do not load it; not asked again until edom quits"),
            Candidate::annotated("yes", "run this content as you, kept in the approvals file"),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.broker.libraries.declined.retain(|h| *h != hash);
            if by_command {
                self.broker.libraries.by_command.push(hash);
            }
            self.broker.libraries.pending.insert(0, library);
            return;
        }
        if let Some(minibuffer) = self.minibuffer().map(|m| m.buffer()) {
            self.broker.libraries.asking = Some((hash, minibuffer));
        }
    }

    /// `approve-library`: ask for a library's file or directory; the question about it is
    /// asked next, between commands.
    fn prompt_approve_library(&mut self, buffer: crate::BufferId) -> Result<(), WireError> {
        let dir = self.default_directory(buffer);
        let completion = crate::files::PathCompletion { dir: dir.clone() };
        let prompt = Prompt::call(
            "Approve the Elisp library (file or directory): ",
            move |ed, answer| {
                let path = ed.expand_path(answer, &dir);
                let library = library_content(&path).map_err(|why| {
                    WireError::new(crate::minibuffer::BAD_INPUT, format!("{answer}: {why}"))
                })?;
                if ed.library_approved(&library.content.hash) {
                    ed.set_message(format!(
                        "{} {} already runs as you",
                        library.name, library.version
                    ));
                    return Ok(AfterPrompt::Done);
                }
                let hash = library.content.hash.clone();
                let libraries = &mut ed.broker.libraries;
                libraries.declined.retain(|h| *h != hash);
                libraries.pending.retain(|l| l.content.hash != hash);
                libraries.pending.insert(0, library);
                libraries.by_command.push(hash);
                Ok(AfterPrompt::Done)
            },
        )
        .keep_order()
        .completion(completion)
        .owner_only();
        self.prompt(prompt)
    }

    /// `unapprove-library`: pick an approved library and stop approving it.
    fn prompt_unapprove_library(&mut self) -> Result<(), WireError> {
        let candidates: Vec<Candidate> = self
            .broker
            .libraries
            .approved
            .iter()
            .map(|a| {
                Candidate::annotated(
                    a.hash.clone(),
                    format!("{} {} {}", a.name, a.version, a.path),
                )
            })
            .collect();
        if candidates.is_empty() {
            self.set_message("No library is approved to run as you");
            return Ok(());
        }
        let prompt = Prompt::call("Stop running as you: ", |ed, answer| {
            if ed.unapprove_library(answer)? {
                ed.set_message(
                    "It no longer runs as you once the runtime starts again (reload-init)",
                );
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true)
        .owner_only();
        self.prompt(prompt)
    }

    /// `list-approved-libraries`.
    fn list_approved_libraries(&mut self) -> Result<(), WireError> {
        let mut text = String::from("Elisp libraries that run as you (approve-library):\n\n");
        if self.broker.libraries.approved.is_empty() {
            text.push_str("none\n");
        }
        for a in &self.broker.libraries.approved {
            text.push_str(&format!(
                "{} {}  {}  {}\n",
                a.name,
                a.version,
                store::short_hash(&a.hash),
                a.path
            ));
        }
        self.create_named_buffer("*approved libraries*", &text, true)?;
        Ok(())
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "approve-library",
            Effect::External,
            "Approve an Elisp library to run as you, with all your rights, in your own Lisp: \
             asks for its file or directory, then shows its name, version and content hash \
             and asks. Kept in edom's approvals file; another content asks again.",
            here!(),
        )
        .run(|ed, inv| ed.prompt_approve_library(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "unapprove-library",
            Effect::External,
            "Stop an approved Elisp library running as you, chosen from the approved ones. \
             It is not loaded from the next start of your Lisp on.",
            here!(),
        )
        .run(|ed, _| ed.prompt_unapprove_library()),
    );
    ed.define_command(
        Command::new(
            "list-approved-libraries",
            Effect::Local,
            "Show the Elisp libraries approved to run as you, in *approved libraries*.",
            here!(),
        )
        .run(|ed, _| ed.list_approved_libraries()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/principals#R72
    #[test]
    fn a_library_is_its_content_and_another_content_is_another_library() {
        let dir = edom_test_support::TempDir::new("owner-library");
        let file = dir.path().join("dash.el");
        std::fs::write(
            &file,
            ";;; dash.el --- A modern list library -*- lexical-binding: t -*-\n;; Version: 2.19.1\n(provide 'dash)\n",
        )
        .unwrap();
        let library = library_content(&file).unwrap();
        assert_eq!(library.name, "dash");
        assert_eq!(library.version, "2.19.1");
        assert_eq!(library.content.files.len(), 1);
        let mut ed = Editor::new();
        // Not approved: the question waits, once.
        let path = file.to_string_lossy().into_owned();
        assert_eq!(ed.library_approval(&path), LibraryAnswer::Waiting);
        assert_eq!(ed.library_approval(&path), LibraryAnswer::Waiting);
        assert_eq!(ed.broker.libraries.pending.len(), 1);
        ed.approve_library(&library).unwrap();
        assert_eq!(
            ed.library_approval(&path),
            LibraryAnswer::Approved {
                name: library.path.to_string_lossy().into_owned(),
                files: library.files()
            }
        );
        // A changed file is another content: asked again.
        std::fs::write(&file, ";;; dash.el --- changed\n;; Version: 2.19.2\n").unwrap();
        assert_eq!(ed.library_approval(&path), LibraryAnswer::Waiting);
        // A directory's content is the package store's.
        let lib = dir.path().join("s");
        std::fs::create_dir(&lib).unwrap();
        std::fs::write(lib.join("s.el"), ";; Version: 1.13.1\n").unwrap();
        let s = library_content(&lib).unwrap();
        assert_eq!(s.name, "s");
        assert_eq!(
            s.content,
            store::content_of(&lib.canonicalize().unwrap()).unwrap()
        );
    }

    // spec: security/principals#R72
    #[test]
    fn approvals_read_back_and_keep_lines_they_do_not_know() {
        let mut ed = Editor::new();
        let text = format!(
            "{APPROVALS_HEADER}\ndash\t2.19.1\tsha256:abc\t/x/dash.el\na line of a newer edom\n"
        );
        ed.load_approvals(&text);
        assert!(ed.library_approved("sha256:abc"));
        assert_eq!(ed.approvals_text(), text);
        // A name that would not read back as itself is not written.
        let odd = Approval {
            name: "a\nb".into(),
            version: "1".into(),
            hash: "sha256:1".into(),
            path: "/p".into(),
        };
        assert!(odd.line().is_none());
    }

    // spec: security/principals#R72
    #[test]
    fn nothing_is_approved_until_the_file_is_read() {
        let dir = edom_test_support::TempDir::new("owner-library-unread");
        let file = dir.path().join("s.el");
        std::fs::write(&file, ";; Version: 1\n").unwrap();
        let mut ed = Editor::new();
        ed.approve_library(&library_content(&file).unwrap())
            .unwrap();
        ed.wait_for_library_approvals_file();
        let path = file.to_string_lossy().into_owned();
        assert_eq!(ed.library_approval(&path), LibraryAnswer::Waiting);
        assert!(
            !ed.library_question_pending(),
            "nothing asked before the file is read"
        );
    }
}
