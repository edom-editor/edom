//! The owner's init file: Lisp that runs with the owner's rights at every start, and so a
//! place for another process of the owner to put code (F-27, SEC-0072).
//!
//! **Where** (decision 0035): `~/.edom/init.rkt`, which may `require` files next to it;
//! `~/.edom` may be a link (into a dotfiles repository, say). Only if there is
//! none, `~/Library/Application Support/edom/init.rkt`. [`find_owner_init`] finds it and
//! checks the whole directory: every `.rkt` file below it (`compiled` and hidden
//! directories left out) and every directory from it up to the home directory, so the
//! files the init requires are covered as the init is. The runtime loads from that
//! directory only those files, and only while they hash to what was checked
//! (`lisp/runtime/owner.rkt`).
//!
//! - **Before it is loaded** the host checks it ([`check_init_file`]): it must be a regular
//!   file (a link is followed) owned by the owner or by root, and neither it nor its
//!   directory may be writable by the group or by others. One that fails is not loaded,
//!   and the echo area says why.
//! - **Changes are reported.** Its SHA-256 is kept in a file beside it, sealed with the
//!   cookie key's tag as the grants are; at each start the host gives the editor the
//!   digest of what it loads ([`Editor::set_init_file_digest`]) and, once the seal is in,
//!   the editor says "init.rkt changed since last start" in *Messages* if it differs, and
//!   keeps the new one. A record that does not open under the seal is reported the same
//!   way. The digest covers every checked file, one line each, so the message names the
//!   files that changed.

use std::path::{Path, PathBuf};

use crate::command::Command;
use crate::editor::Editor;

/// The purpose of the record of the init file's digest, in its seal.
pub(crate) const INIT_DIGEST_PURPOSE: &str = "lisp-init-digest";

/// The longest record read.
const MAX_RECORD: u64 = 256 * 1024;

/// The owner's configuration directory below the home directory (decision 0035).
pub const OWNER_CONFIG_DIR: &str = ".edom";

/// Where the init file is when there is no `~/.edom/init.rkt`, below the home directory.
pub const FALLBACK_INIT_DIR: &str = "Library/Application Support/edom";

/// The init file's name in either place.
pub const INIT_FILE_NAME: &str = "init.rkt";

/// The owner's init file found and checked by [`find_owner_init`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerInit {
    /// The init file as found (`~/.edom/init.rkt`), for messages.
    pub shown: PathBuf,
    /// The directory it is in, links resolved: what the runtime loads from.
    pub dir: PathBuf,
    /// The init file below [`OwnerInit::dir`].
    pub init: PathBuf,
    /// Every file checked, below [`OwnerInit::dir`], with its SHA-256 in hexadecimal,
    /// sorted by path.
    pub files: Vec<(PathBuf, String)>,
    /// Found in the fallback place, `~/Library/Application Support/edom`.
    pub fallback: bool,
}

impl OwnerInit {
    /// One line per checked file, `SHA  PATH` with the path relative to the directory:
    /// what is sealed and compared at the next start.
    pub fn digest(&self) -> String {
        let mut out = String::new();
        for (file, sha) in &self.files {
            let name = file.strip_prefix(&self.dir).unwrap_or(file);
            out.push_str(&format!("{sha}  {}\n", name.display()));
        }
        out
    }
}

/// Whether a file or directory may hold code edom runs: owned by `uid` or root, and not
/// writable by the group or others. A directory owned by root with the sticky bit set
/// (`/tmp`, the nix store) is accepted: nobody can replace what others put there.
#[cfg(unix)]
fn owned_and_closed(what: &Path, meta: &std::fs::Metadata, uid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != uid && meta.uid() != 0 {
        return Err(format!(
            "{} belongs to user {}, not to you",
            what.display(),
            meta.uid()
        ));
    }
    let sticky_root = meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o1000 != 0;
    if meta.mode() & 0o022 != 0 && !sticky_root {
        return Err(format!(
            "{} can be changed by other users (mode {:o})",
            what.display(),
            meta.mode() & 0o777
        ));
    }
    Ok(())
}

/// The `.rkt` files below `dir`, recursively unless `deep` is false, leaving out hidden
/// entries and `compiled` directories; every directory walked is checked.
#[cfg(unix)]
fn config_files(dir: &Path, uid: u32, deep: bool, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    names.sort();
    for path in names {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "compiled" {
            continue;
        }
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_dir() {
            if deep {
                let real =
                    std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                owned_and_closed(&real, &meta, uid)?;
                config_files(&path, uid, deep, out)?;
            }
        } else if name.ends_with(".rkt") {
            out.push(path);
        }
    }
    Ok(())
}

/// Find the owner's init file below `home` and check it with everything it may load
/// (decision 0035): `~/.edom/init.rkt` if it exists, else
/// `~/Library/Application Support/edom/init.rkt`; `Ok(None)` if neither does. In
/// `~/.edom` every `.rkt` file below the directory is checked (in the fallback place only
/// those beside the init file, since edom keeps its data there): each, links followed,
/// must be a regular file owned by `uid` or root and not writable by the group or others,
/// and so must every directory walked and every directory from the configuration's (links
/// resolved) up to `home`, or up to `/` when it is not below `home`. Any failure refuses
/// the whole configuration, with the reason.
#[cfg(unix)]
pub fn find_owner_init(home: &Path, uid: u32) -> Result<Option<OwnerInit>, String> {
    let primary = home.join(OWNER_CONFIG_DIR).join(INIT_FILE_NAME);
    let fallback = home.join(FALLBACK_INIT_DIR).join(INIT_FILE_NAME);
    let (shown, is_fallback) = if primary.exists() {
        (primary, false)
    } else if fallback.exists() {
        (fallback, true)
    } else {
        return Ok(None);
    };
    let shown_dir = shown.parent().unwrap_or(home).to_owned();
    let dir = std::fs::canonicalize(&shown_dir)
        .map_err(|error| format!("{}: {error}", shown_dir.display()))?;
    // The directory and every one above it, up to the home directory.
    let home_real = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    let mut at = Some(dir.as_path());
    while let Some(here) = at {
        let meta = std::fs::metadata(here).map_err(|e| format!("{}: {e}", here.display()))?;
        owned_and_closed(here, &meta, uid)?;
        if here == home_real {
            break;
        }
        at = here.parent();
    }
    let mut found = Vec::new();
    config_files(&dir, uid, !is_fallback, &mut found)?;
    let init = dir.join(INIT_FILE_NAME);
    let mut files = Vec::new();
    for path in found {
        let real = std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let meta = std::fs::metadata(&real).map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        owned_and_closed(&real, &meta, uid)?;
        if let Some(parent) = real.parent() {
            let parent_meta =
                std::fs::metadata(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            owned_and_closed(parent, &parent_meta, uid)?;
        }
        let bytes = std::fs::read(&real).map_err(|e| format!("{}: {e}", path.display()))?;
        files.push((path, sha256_hex(&bytes)));
    }
    if !files.iter().any(|(file, _)| *file == init) {
        return Err(format!("{} is not a file", shown.display()));
    }
    Ok(Some(OwnerInit {
        shown,
        dir,
        init,
        files,
        fallback: is_fallback,
    }))
}

/// The init file to load, what it hashes to and where that is kept.
#[derive(Debug, Default)]
pub(crate) struct InitFile {
    file: Option<PathBuf>,
    digest: String,
    record: Option<PathBuf>,
    /// The record waits for the seal.
    unread: bool,
    /// What the last comparison found: `Some(true)` if the file changed.
    changed: Option<bool>,
}

/// Make (if it is not there) and check the directory the runtime keeps the compiled forms of
/// the owner's init files in (decision 0052): made mode 0700, links resolved, and then, as
/// the owner's configuration directory is checked, owned by `uid` (or root) and not
/// writable by the group or others, nor any directory above it up to `/`. Returns it, links
/// resolved, or why it may not be used: then nothing is cached and the files are compiled at
/// every start, as before.
#[cfg(unix)]
pub fn prepare_init_cache(dir: &Path, uid: u32) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let real = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut at = Some(real.as_path());
    while let Some(here) = at {
        let meta = std::fs::metadata(here).map_err(|e| format!("{}: {e}", here.display()))?;
        if !meta.is_dir() {
            return Err(format!("{} is not a directory", here.display()));
        }
        owned_and_closed(here, &meta, uid)?;
        at = here.parent();
    }
    Ok(real)
}

/// The SHA-256 of `bytes`, in hexadecimal.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the init file at `path` may be loaded: its bytes if so, else why not. It must
/// be a regular file (after links) owned by `uid` or root, not writable by the group or
/// others, in a directory that is not either.
#[cfg(unix)]
pub fn check_init_file(path: &Path, uid: u32) -> Result<Vec<u8>, String> {
    let shown = path.display();
    let real = std::fs::canonicalize(path).map_err(|error| format!("{shown}: {error}"))?;
    let meta = std::fs::metadata(&real).map_err(|error| format!("{shown}: {error}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    owned_and_closed(&real, &meta, uid)?;
    if let Some(dir) = real.parent() {
        let dir_meta = std::fs::metadata(dir).map_err(|error| format!("{shown}: {error}"))?;
        owned_and_closed(dir, &dir_meta, uid)?;
    }
    std::fs::read(&real).map_err(|error| format!("{shown}: {error}"))
}

impl Editor {
    /// The owner's init file `file` is loaded this run and hashes to `digest`
    /// ([`sha256_hex`]); its digest at the last start is kept in `record`. Compared (and
    /// the new digest written) now, or once the seal is in if it is coming.
    pub fn set_init_file_digest(&mut self, file: PathBuf, digest: String, record: Option<PathBuf>) {
        self.init_file = InitFile {
            file: Some(file),
            digest,
            record,
            unread: true,
            changed: None,
        };
        self.init_file_unsealed();
    }

    /// Whether the owner's init file changed since the last start, once that is known.
    pub fn init_file_changed(&self) -> Option<bool> {
        self.init_file.changed
    }

    pub(crate) fn init_file_unsealed(&mut self) {
        if !self.init_file.unread || !self.web_seal_settled() {
            return;
        }
        self.init_file.unread = false;
        let (Some(file), Some(record)) =
            (self.init_file.file.clone(), self.init_file.record.clone())
        else {
            return;
        };
        let exists = self.broker.files().metadata(&record).is_ok();
        let before = self
            .read_sealed_new(
                &record,
                INIT_DIGEST_PURPOSE,
                MAX_RECORD,
                "record of init.rkt",
            )
            .map(|text| text.trim().to_owned());
        let digest = self.init_file.digest.clone();
        let changed = match &before {
            Some(before) => before.as_str() != digest.trim(),
            // A record that is there and does not open is as good as a change.
            None => exists,
        };
        self.init_file.changed = Some(changed);
        if changed {
            let name = file.file_name().map_or_else(
                || file.display().to_string(),
                |n| n.to_string_lossy().into(),
            );
            let names = before
                .as_deref()
                .and_then(|before| changed_files(before, &digest))
                .unwrap_or(name);
            self.set_message(format!(
                "{names} changed since last start ({}): check that the change is yours",
                self.abbreviate_path(&file)
            ));
        }
        if changed || before.is_none() {
            let line = format!("{}\n", digest.trim());
            if let Err(why) = self.write_sealed(&record, INIT_DIGEST_PURPOSE, &line) {
                self.set_message(format!(
                    "The record of {} was not kept: {why}",
                    file.display()
                ));
            }
        }
    }
}

/// The files whose lines differ between two digests of [`OwnerInit::digest`] (changed,
/// added or removed), joined with commas; `None` when either is not one.
fn changed_files(before: &str, now: &str) -> Option<String> {
    let parse = |text: &str| -> Option<std::collections::BTreeMap<String, String>> {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let (sha, name) = line.split_once("  ")?;
                Some((name.to_owned(), sha.to_owned()))
            })
            .collect()
    };
    let (before, now) = (parse(before)?, parse(now)?);
    let names: std::collections::BTreeSet<&str> = now
        .keys()
        .chain(before.keys())
        .filter(|name| before.get(*name) != now.get(*name))
        .map(String::as_str)
        .collect();
    (!names.is_empty()).then(|| names.into_iter().collect::<Vec<_>>().join(", "))
}

/// Define `reload-init`.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "reload-init",
            edom_protocol::Effect::External,
            "Load the init files again: edom's own Lisp and the owner's ~/.edom/init.rkt with \
             the files it requires, checked again first. The Lisp runtime is started afresh: \
             the commands Lisp defined go, and every key the init files bound or named is put \
             back as edom has it before the new runtime loads them, so nothing stale is left. \
             Programs the runtime started are stopped. An error in the init is shown in \
             *Messages* with its file and line, and edom's own keys stay.",
            crate::here!(),
        )
        .run(|ed, _| {
            ed.request_reload_init();
            Ok(())
        }),
    );
}
