//! What a profile's sites store (local storage, IndexedDB, Cache Storage, service
//! workers, HSTS, ...) kept between runs, sealed at rest (WV-0059).
//!
//! While edom runs, the `default` profile's store is a persistent WebKit store
//! (`dataStoreForIdentifier:`), whose files WebKit keeps in plain form in one directory,
//! the *live* directory (`~/Library/WebKit/<bundle id or process name>/WebsiteDataStore/<id>`).
//! When edom quits, that directory is sealed into one archive in the profile's own
//! directory beside its cookie jar, and removed. At the next start the archive is opened
//! back into place before any store of the profile exists:
//!
//! ```text
//! <web dir>/<profile>/site-data.sealed   the archive (this module's format, below)
//! <web dir>/<profile>/site-data.live     a sealed note: "the live directory is in use"
//! ```
//!
//! The note is written when the live directory is put in place and removed once it has
//! been sealed and removed again. A note found at start therefore means the last run did
//! not finish (it crashed, or was killed, or its quit could not seal a steady copy): its
//! live directory is newer than the archive and is sealed again there and then (and
//! used). A live directory found without a note is not edom's to use (or was written after
//! edom sealed it) and is removed.
//!
//! A quit seals only a steady copy (WV-0071): the shell first ends every view of the
//! profile, then [`SiteData::seal`] waits until the live directory has not changed for
//! [`SETTLE_QUIET`] (at most [`SETTLE_MOST`]), and seals it; if WebKit wrote while it was
//! read, again. A copy that never holds still is not sealed at all: the live directory and
//! its note stay, and the next start, with no WebKit writing, seals them. Each seal keeps
//! the archive it replaces as `site-data.sealed.bak.1` (the older ones moving to `.bak.2`
//! and `.bak.3`), and [`SiteData::restore_backup`] makes one of them the newest again.
//!
//! The archive: a header, then the plain stream cut into segments of [`SEGMENT`] bytes,
//! each sealed with AES-256-GCM (the STREAM construction of Hoang, Reyhanitabar, Rogaway
//! and Vizár):
//!
//! ```text
//! "edom-site"  1 (1 byte)  generation (8 bytes, big-endian)  salt (32 bytes)  segments...
//! ```
//!
//! Each archive has its own key: HMAC-SHA-256, under a key derived from the cookie key for
//! this purpose alone, of a label and the archive's random salt. The nonce of segment `i` is
//! `i` (four bytes, big-endian, after seven zero bytes) and a last byte that is 1 for the
//! last segment and 0 otherwise; a segment is the last one exactly when it is shorter than
//! [`SEGMENT`] (an empty last segment follows a full one). The additional data of every
//! segment is the header and the profile's name. So a segment moved, dropped, repeated or
//! changed, an archive cut short, or one moved to another profile, does not open; the
//! generation, kept with the key as the jars' is, refuses an older copy put back.
//!
//! The plain stream is a line `edom site data 1`, then one entry per directory and file
//! (`D`, or `F` with its size and bytes; a length-prefixed relative path with `/`
//! between names), parents before what they hold, then `E`. Links and other kinds of file
//! are left out. What is restored is made with mode 0700 or 0600. Everything here is safe
//! Rust; finding the live directory is [`crate::WebViews`]' (`mac.rs`).

use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ring::aead::{Aad, LessSafeKey, Nonce, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::{Zeroize, Zeroizing};

use crate::jar::{private_dir, write_private, Key, Vault};

/// The archive in the profile's directory.
pub const ARCHIVE_FILE: &str = "site-data.sealed";
/// What an archive that did not open is renamed to (a number is added if it is taken).
pub const BAD_ARCHIVE_FILE: &str = "site-data.sealed.bad";
/// The note that the live directory is in use.
pub const MARKER_FILE: &str = "site-data.live";
/// What WebKit keeps in the live directory that is not archived: the cookies, which edom's
/// own jar keeps (WV-0024), and the HTTP cache, which would make the archive large for
/// little (pages load cold after a restart, as before).
pub const EXCLUDED: &[&str] = &["Cookies", "NetworkCache"];
/// The length of a plain segment.
pub const SEGMENT: usize = 1 << 20;

const MAGIC: &[u8; 9] = b"edom-site";
const VERSION: u8 = 1;
const SALT_LEN: usize = 32;
const HEADER_LEN: usize = MAGIC.len() + 1 + 8 + SALT_LEN;
const TAG_LEN: usize = 16;
const PLAIN_HEADER: &[u8] = b"edom site data 1\n";
const MARKER_HEADER: &str = "edom site data live 1";
/// How often sealing is tried again when the files changed while they were read.
const SEAL_ATTEMPTS: usize = 3;
/// How many earlier archives are kept: `site-data.sealed.bak.1` (the one before the
/// newest) to `.bak.3`.
pub const BACKUPS: usize = 3;

/// How much older than `.bak.2` an archive must be to take `.bak.3`'s place
/// (spec/web/browser.md#R203).
const BACKUP_DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Whether two files' metadata are of one file (a hard link of it).
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// `O_NOFOLLOW` and `O_NONBLOCK`: an open that fails rather than follow a link at the last
/// name, and that does not wait on a FIFO put there.
#[cfg(target_os = "macos")]
const OPEN_FLAGS: i32 = 0x0100 | 0x0004;
#[cfg(target_os = "linux")]
const OPEN_FLAGS: i32 = 0o400000 | 0o4000;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const OPEN_FLAGS: i32 = 0;

/// `ELOOP` (macOS, Linux): what an open with `O_NOFOLLOW` of a link fails with.
const ELOOP: [i32; 2] = [62, 40];

/// The file at `path` opened to be sealed, if it is still the one `listed` (spec/web/
/// browser-security.md#R99): opened without following a link at its name, and then a
/// regular file of the same device and inode with one name. `None` when it is not: a link
/// or another file swapped in since it was listed (the storage process, which writes this
/// directory, compromised: it would have edom seal and restore one of the owner's files),
/// or a hard link to a file outside.
fn open_listed(path: &Path, listed: &fs::Metadata) -> io::Result<Option<fs::File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.raw_os_error().is_some_and(|e| ELOOP.contains(&e)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let opened = file.metadata()?;
    let same = opened.is_file() && opened.nlink() == 1 && same_file(&opened, listed);
    Ok(same.then_some(file))
}
/// How long the live directory must stay unchanged before a quit seals it: WebKit writes
/// local storage a moment after a page sets it (about 130 ms in the probe of WV-0059).
pub const SETTLE_QUIET: Duration = Duration::from_millis(600);
/// The longest a quit waits for the live directory to stay unchanged; past it the live
/// directory is not sealed but kept, with its note, for the next start (WV-0071).
pub const SETTLE_MOST: Duration = Duration::from_secs(6);
/// How often the live directory is listed while it settles.
const SETTLE_POLL: Duration = Duration::from_millis(50);
/// The longest path in an archive.
const PATH_LIMIT: usize = 4096;

/// Why an archive did not open or could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteDataError {
    /// Not an archive of this format, or of a newer version.
    Format(String),
    /// It did not authenticate: another key, another profile, cut short or changed.
    Tampered,
    /// It authenticated, but edom has sealed a newer one since: an older copy was put back.
    RolledBack { found: u64, newest: u64 },
    /// It could not be read or written.
    Io(String),
    /// WebKit changed the files at every attempt to seal them: no steady copy to seal.
    Unsteady,
}

impl std::fmt::Display for SiteDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SiteDataError::Format(why) => write!(f, "not a site data archive: {why}"),
            SiteDataError::Tampered => f.write_str(
                "it does not open with this key (changed, cut short, or of another profile)",
            ),
            SiteDataError::RolledBack { found, newest } => write!(
                f,
                "it is an older copy (seal {found}; edom last wrote seal {newest}), put back \
                 by something other than edom"
            ),
            SiteDataError::Io(why) => f.write_str(why),
            SiteDataError::Unsteady => f.write_str(
                "WebKit kept writing the files while they were sealed; they are kept as they \
                 are for the next start to seal",
            ),
        }
    }
}

fn io_error(path: &Path, error: io::Error) -> SiteDataError {
    SiteDataError::Io(format!("{}: {error}", path.display()))
}

/// The sites whose data a copy holds, as WebKit's origin directories name them (two
/// hashes under `Origins/`). Only counted and compared: never shown or written anywhere,
/// since which sites the owner visits is browsing data; its `Debug` prints the count.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OriginSet(std::collections::BTreeSet<String>);

impl std::fmt::Debug for OriginSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OriginSet({} origins)", self.0.len())
    }
}

impl OriginSet {
    /// The origins of the files in `listing` (paths relative to a store's directory).
    fn of(listing: &[(String, u64, i128)]) -> OriginSet {
        let mut set = std::collections::BTreeSet::new();
        for (path, _, _) in listing {
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            if let Some(i) = parts.iter().position(|p| *p == "Origins") {
                if parts.len() >= i + 3 {
                    set.insert(format!("{}/{}", parts[i + 1], parts[i + 2]));
                }
            }
        }
        OriginSet(set)
    }

    /// How many origins.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many of these are not in `later` (gone), and how many of `later`'s are not here
    /// (new).
    pub fn delta(&self, later: &OriginSet) -> (usize, usize) {
        let gone = self.0.difference(&later.0).count();
        let new = later.0.difference(&self.0).count();
        (gone, new)
    }
}

/// What [`SiteData::open`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opened {
    /// Files restored from the archive (none on a first run).
    pub files: usize,
    pub bytes: u64,
    /// The origins the copy put in place holds.
    pub origins: OriginSet,
    /// What the last seal said of itself ([`SiteData::last_seal`]), if it left a note.
    pub last_seal: Option<String>,
    /// The last run had not sealed its live directory: it was sealed now and is used.
    pub recovered: bool,
    /// What to tell the owner.
    pub notes: Vec<String>,
    pub elapsed: Duration,
}

/// What sealing wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sealed {
    pub files: usize,
    /// The plain bytes of the files sealed.
    pub bytes: u64,
    /// The archive's size.
    pub archive_bytes: u64,
    /// Files left out: links, sockets, names that are not UTF-8.
    pub skipped: usize,
    /// The files were still changing at the last attempt: the archive may hold a database
    /// and its log from different moments. Only ever at a start's re-seal of a live
    /// directory it goes on using; a quit never writes such an archive (WV-0071).
    pub unsteady: bool,
    /// How long the live directory took to hold still before it was sealed.
    pub settled: Duration,
    pub elapsed: Duration,
    /// The origins the archive now holds.
    pub origins: OriginSet,
    /// The archive it replaced was kept as backup 1.
    pub backup: bool,
}

/// The note a seal leaves of itself beside the archive (counts and times only), told at
/// the next start.
pub const LAST_SEAL_FILE: &str = "site-data.last-seal";

/// The longest note of a seal read back.
const LAST_SEAL_MAX: u64 = 4096;

/// One profile's site data: its archive and note in `dir`, its live directory `live`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteData {
    profile: String,
    dir: PathBuf,
    live: PathBuf,
}

/// The name of WebKit's store (a UUID, as `dataStoreForIdentifier:` takes it, in the
/// lower case WebKit names its directory with) for `profile`'s site data kept under
/// `web_dir`. Derived from the key, so a run with another key or another web directory
/// (a test's) uses another store and never this one's files.
pub fn store_id(vault: &Vault, profile: &str, web_dir: &Path) -> String {
    let key = vault.derive("edom site data store id 1");
    let mut input = profile.as_bytes().to_vec();
    input.push(0);
    input.extend_from_slice(web_dir.to_string_lossy().as_bytes());
    let derived = key.derive_bytes(&input);
    let mut id = [0u8; 16];
    id.copy_from_slice(&derived.bytes()[..16]);
    // A version 4 (random) UUID of the RFC 4122 variant.
    id[6] = (id[6] & 0x0f) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

impl SiteData {
    /// `dir` is the profile's directory under the web directory (`Jars::dir`).
    pub fn new(dir: impl Into<PathBuf>, profile: &str, live: impl Into<PathBuf>) -> SiteData {
        SiteData {
            profile: profile.to_owned(),
            dir: dir.into(),
            live: live.into(),
        }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn archive(&self) -> PathBuf {
        self.dir.join(ARCHIVE_FILE)
    }

    /// Where the last seal's note of itself is kept: counts and times, no names.
    pub fn last_seal_path(&self) -> PathBuf {
        self.dir.join(LAST_SEAL_FILE)
    }

    /// Keep `text` (a line of counts and times, never a site's name) as the last seal's
    /// note, for the next start to tell (spec/shell/app.md#R120).
    pub fn note_seal(&self, text: &str) -> Result<(), String> {
        private_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        write_private(&self.last_seal_path(), text.as_bytes())
            .map_err(|e| format!("{}: {e}", self.last_seal_path().display()))
    }

    /// The last seal's note, if there is one that reads.
    pub fn last_seal(&self) -> Option<String> {
        let path = self.last_seal_path();
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > LAST_SEAL_MAX {
            return None;
        }
        let text = fs::read_to_string(&path).ok()?;
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }

    pub fn marker(&self) -> PathBuf {
        self.dir.join(MARKER_FILE)
    }

    pub fn live(&self) -> &Path {
        &self.live
    }

    /// Where an archive is opened before it is moved into place, beside the live
    /// directory.
    pub fn staging(&self) -> PathBuf {
        let name = self
            .live
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.live.with_file_name(format!(".{name}.edom-unsealing"))
    }

    /// The name of the archive among the generations kept with the key.
    fn generation_name(&self) -> String {
        format!("site-data:{}", self.profile)
    }

    fn marker_purpose(&self) -> String {
        format!("site-data-live:{}", self.profile)
    }

    fn marker_body(&self) -> String {
        format!("{MARKER_HEADER}\n{}\n", self.live.display())
    }

    /// Put the profile's site data in place, before any WebKit store of the profile
    /// exists: the archive opened into the live directory, or the last run's live
    /// directory sealed and kept (it did not quit cleanly), or an empty live directory on
    /// a first run. An archive that does not open is set aside (renamed, never removed)
    /// and the profile starts empty. An error means nothing was put in place: the profile
    /// should be kept in memory for this run.
    pub fn open(&self, vault: &Vault) -> Result<Opened, String> {
        let started = Instant::now();
        let mut opened = Opened {
            last_seal: self.last_seal(),
            ..Opened::default()
        };
        // Archives a quit did not finish writing (sealed, so only space).
        if let Ok(entries) = fs::read_dir(&self.dir) {
            let prefix = format!(".{ARCHIVE_FILE}.");
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) && name.ends_with(".tmp") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let staging = self.staging();
        if exists(&staging) {
            remove_all(&staging).map_err(|e| e.to_string())?;
            opened.notes.push(format!(
                "Removed a half-restored copy of the {} profile's site data",
                self.profile
            ));
        }
        let marked = self.marker_holds(vault);
        match fs::symlink_metadata(&self.live) {
            Ok(meta) if meta.is_dir() && marked => {
                // The last run did not seal it: it is newer than the archive.
                if exists(&self.archive()) {
                    if let Err(why) = self.check_archive(vault) {
                        if why_sets_aside(&why) {
                            let aside = self.set_aside().map_err(|e| e.to_string())?;
                            opened.notes.push(format!(
                                "The {} profile's sealed site data was set aside as {}: {why}",
                                self.profile,
                                aside.display()
                            ));
                        }
                    }
                }
                // A WebKit process of the last run may still be ending (a restart starts
                // as soon as edom has gone): let it finish writing first.
                settle(&self.live, SETTLE_QUIET, SETTLE_MOST).map_err(|e| e.to_string())?;
                let sealed = self
                    .seal_dir(vault, &self.live, false, &mut || {})
                    .map_err(|e| e.to_string())?;
                opened.recovered = true;
                opened.files = sealed.files;
                opened.bytes = sealed.bytes;
                opened.origins = sealed.origins;
                opened.notes.push(format!(
                    "The {} profile's site data had been left unsealed by a run that did not \
                     quit cleanly or could not seal it whole; sealed it again ({} files)",
                    self.profile, sealed.files
                ));
                opened.elapsed = started.elapsed();
                return Ok(opened);
            }
            Ok(meta) => {
                let what = if meta.is_dir() {
                    count_files(&self.live)
                } else {
                    1
                };
                remove_all(&self.live).map_err(|e| e.to_string())?;
                opened.notes.push(format!(
                    "Removed {what} files of the {} profile's site data that edom did not \
                     leave there or wrote after sealing them ({})",
                    self.profile,
                    self.live.display()
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", self.live.display())),
        }
        let parent = self
            .live
            .parent()
            .ok_or_else(|| format!("{} has no parent", self.live.display()))?;
        private_dir(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        let mut restored = false;
        if exists(&self.archive()) {
            match self.read_archive(vault, Some(&staging)) {
                Ok((files, bytes)) => {
                    opened.files = files;
                    opened.bytes = bytes;
                    opened.origins = listing(&staging)
                        .map(|list| OriginSet::of(&list))
                        .unwrap_or_default();
                    restored = true;
                }
                Err(SiteDataError::Io(why)) => {
                    let _ = remove_all(&staging);
                    return Err(why);
                }
                Err(why) => {
                    let _ = remove_all(&staging);
                    let aside = self.set_aside().map_err(|e| e.to_string())?;
                    opened.notes.push(format!(
                        "The {} profile's sealed site data was set aside as {} and the \
                         profile starts without it: {why}",
                        self.profile,
                        aside.display()
                    ));
                }
            }
        }
        if let Err(why) = self.write_marker(vault) {
            let _ = remove_all(&staging);
            return Err(why);
        }
        let placed = if restored {
            fs::rename(&staging, &self.live)
        } else {
            private_dir(&self.live)
        };
        if let Err(error) = placed {
            let _ = remove_all(&staging);
            let _ = fs::remove_file(self.marker());
            return Err(format!("{}: {error}", self.live.display()));
        }
        opened.elapsed = started.elapsed();
        Ok(opened)
    }

    /// When edom quits, once the profile's views have ended: wait for the live directory
    /// to hold still ([`SETTLE_QUIET`], at most [`SETTLE_MOST`]), seal a steady copy of it
    /// into the archive (the one it replaces kept as a backup), then remove it and the
    /// note. If no steady copy can be had, or sealing fails, both stay, the archive is left
    /// as it was, and the next start seals them.
    pub fn seal(&self, vault: &Vault) -> Result<Sealed, String> {
        self.seal_within(vault, SETTLE_QUIET, SETTLE_MOST)
    }

    /// [`SiteData::seal`] with its own settling times.
    pub fn seal_within(
        &self,
        vault: &Vault,
        quiet: Duration,
        most: Duration,
    ) -> Result<Sealed, String> {
        self.seal_watched(vault, quiet, most, &mut || {})
    }

    /// [`SiteData::seal_within`], calling `during` at each attempt while the files are
    /// read, between the listings before and after: a test's WebKit that writes then.
    fn seal_watched(
        &self,
        vault: &Vault,
        quiet: Duration,
        most: Duration,
        during: &mut dyn FnMut(),
    ) -> Result<Sealed, String> {
        let is_dir = fs::symlink_metadata(&self.live).is_ok_and(|meta| meta.is_dir());
        if !is_dir {
            // Nothing of WebKit's (a link or a file is not followed, only removed).
            remove_all(&self.live).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(self.marker());
            return Ok(Sealed::default());
        }
        let started = Instant::now();
        let settled = settle(&self.live, quiet, most).map_err(|e| e.to_string())?;
        let mut sealed = self
            .seal_dir(vault, &self.live, true, during)
            .map_err(|e| e.to_string())?;
        sealed.settled = settled;
        sealed.elapsed = started.elapsed();
        self.retire_live()?;
        Ok(sealed)
    }

    /// Remove the earlier copies (`.bak.1` to `.bak.3`): the profile was cleared, or is
    /// not saved, and what it held must not stay readable in them
    /// (spec/web/browser.md#R202). Returns how many went.
    pub fn forget_backups(&self) -> Result<usize, String> {
        let mut gone = 0;
        for n in 1..=BACKUPS {
            let path = self.backup(n);
            match fs::remove_file(&path) {
                Ok(()) => gone += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", path.display())),
            }
        }
        Ok(gone)
    }

    /// When edom quits and the profile is not saved: remove the live directory, the
    /// archive, its earlier copies and the note.
    pub fn discard(&self) -> Result<(), String> {
        for path in [self.live.clone(), self.staging()] {
            remove_all(&path).map_err(|e| e.to_string())?;
        }
        for path in [self.archive(), self.marker(), self.last_seal_path()] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", path.display())),
            }
        }
        self.forget_backups().map(|_| ())
    }

    /// The live directory was put in place but no store will use it after all: remove it
    /// and the note. The archive is untouched and still the newest copy.
    pub fn abandon(&self) {
        let _ = remove_all(&self.live);
        let _ = fs::remove_file(self.marker());
    }

    /// Whether the note says the live directory is in use: it opens with the key, is
    /// not older than the last one written, and names this live directory.
    fn marker_holds(&self, vault: &Vault) -> bool {
        let Ok(bytes) = fs::read(self.marker()) else {
            return false;
        };
        match vault.open_file(&self.marker_purpose(), &bytes) {
            // A note without a tag is accepted by `open_file` from before tags; not here.
            Ok(body) => body.len() < bytes.len() && body == self.marker_body().as_bytes(),
            Err(_) => false,
        }
    }

    fn write_marker(&self, vault: &Vault) -> Result<(), String> {
        private_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let purpose = self.marker_purpose();
        let (bytes, generation) = vault.seal_file(&purpose, self.marker_body().as_bytes());
        write_private(&self.marker(), &bytes)
            .map_err(|e| format!("{}: {e}", self.marker().display()))?;
        vault.file_written(&purpose, generation);
        Ok(())
    }

    /// Rename the archive aside; returns where it went.
    fn set_aside(&self) -> io::Result<PathBuf> {
        let mut aside = self.dir.join(BAD_ARCHIVE_FILE);
        let mut n = 1;
        while fs::symlink_metadata(&aside).is_ok() {
            aside = self.dir.join(format!("{BAD_ARCHIVE_FILE}.{n}"));
            n += 1;
        }
        fs::rename(self.archive(), &aside)?;
        Ok(aside)
    }

    /// Whether the archive opens, all of it, writing nothing.
    pub fn check_archive(&self, vault: &Vault) -> Result<(usize, u64), SiteDataError> {
        self.read_archive(vault, None)
    }

    /// The `n`th backup of the archive (1 is the newest): `site-data.sealed.bak.<n>`.
    pub fn backup(&self, n: usize) -> PathBuf {
        self.dir.join(format!("{ARCHIVE_FILE}.bak.{n}"))
    }

    /// The backups there are, newest first: their numbers and when each was sealed (its
    /// file's modification time).
    pub fn backups(&self) -> Vec<(usize, std::time::SystemTime)> {
        (1..=BACKUPS)
            .filter_map(|n| {
                let meta = fs::symlink_metadata(self.backup(n)).ok()?;
                meta.is_file()
                    .then(|| (n, meta.modified().unwrap_or(std::time::UNIX_EPOCH)))
            })
            .collect()
    }

    /// Keep the archive as `.bak.1` before a new archive replaces it, `.bak.1` moving to
    /// `.bak.2`. `.bak.3` stays the newest archive sealed a day or more before the new
    /// `.bak.2` (the old `.bak.2` when it is, else the old `.bak.3`), so that restarts one
    /// after another do not push every copy from before a loss out
    /// (spec/web/browser.md#R203). A `.bak.1` that is the archive itself (a quit cut short
    /// after keeping it) is kept as it is.
    fn keep_backup(&self) -> Result<bool, SiteDataError> {
        let archive = self.archive();
        let Ok(archive_meta) = fs::symlink_metadata(&archive) else {
            return Ok(false);
        };
        if !archive_meta.is_file() {
            return Ok(false);
        }
        let first = self.backup(1);
        if fs::symlink_metadata(&first).is_ok_and(|meta| same_file(&meta, &archive_meta)) {
            return Ok(true);
        }
        let sealed_at = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .filter(|meta| meta.is_file())
                .map(|meta| meta.modified().unwrap_or(std::time::UNIX_EPOCH))
        };
        let (second, third) = (self.backup(2), self.backup(3));
        // The old .bak.2 goes to .bak.3 when there is none, or when it was sealed a day or
        // more before the old .bak.1 (the new .bak.2); else it goes and .bak.3 stays.
        let second_to_third = match (sealed_at(&second), sealed_at(&first), sealed_at(&third)) {
            (None, _, _) => None,
            (Some(_), _, None) => Some(true),
            (Some(at), Some(next), Some(_)) => Some(at + BACKUP_DAY <= next),
            (Some(_), None, Some(_)) => Some(false),
        };
        match second_to_third {
            Some(true) => fs::rename(&second, &third).map_err(|e| io_error(&third, e))?,
            Some(false) => fs::remove_file(&second).map_err(|e| io_error(&second, e))?,
            None => {}
        }
        if exists(&first) {
            fs::rename(&first, &second).map_err(|e| io_error(&second, e))?;
        }
        // A hard link, so that the archive stays in place until the new one replaces it:
        // a quit cut short between the two leaves an archive, never none.
        fs::hard_link(&archive, &first)
            .or_else(|_| fs::copy(&archive, &first).map(|_| ()))
            .map_err(|e| io_error(&first, e))?;
        Ok(true)
    }

    /// Seal `source` (the live directory, or a backup opened to be restored) into the
    /// archive, as its next generation, keeping the archive it replaces as a backup. The
    /// files are listed before and after; if they changed meanwhile (WebKit still writing)
    /// it is done again, a few times at most. With `steady`, a copy that changed at every
    /// attempt is refused and the archive left as it was; without (a start's re-seal of
    /// a live directory it goes on using), it is written and marked unsteady. `during` is
    /// called at each attempt between the two listings ([`SiteData::seal_watched`]).
    fn seal_dir(
        &self,
        vault: &Vault,
        source: &Path,
        steady: bool,
        during: &mut dyn FnMut(),
    ) -> Result<Sealed, SiteDataError> {
        let started = Instant::now();
        private_dir(&self.dir).map_err(|e| io_error(&self.dir, e))?;
        let name = self.generation_name();
        let generation = vault.generation(&name) + 1;
        let archive = self.archive();
        let temp = self
            .dir
            .join(format!(".{ARCHIVE_FILE}.{}.tmp", std::process::id()));
        let mut attempt = 0;
        loop {
            attempt += 1;
            if attempt > 1 && steady {
                // Let what was being written finish before the next attempt.
                settle(source, SETTLE_POLL * 4, SETTLE_QUIET)?;
            }
            let before = listing(source)?;
            let written = self.write_archive(vault, generation, source, &temp);
            during();
            let mut sealed = match written {
                Ok(sealed) => sealed,
                Err(why) => {
                    let _ = fs::remove_file(&temp);
                    // A file that changed size while it was read: try again.
                    if attempt < SEAL_ATTEMPTS && matches!(why, SiteDataError::Format(_)) {
                        continue;
                    }
                    if steady && matches!(why, SiteDataError::Format(_)) {
                        return Err(SiteDataError::Unsteady);
                    }
                    return Err(why);
                }
            };
            let after = listing(source)?;
            let held = before == after;
            if !held && attempt < SEAL_ATTEMPTS {
                let _ = fs::remove_file(&temp);
                continue;
            }
            if !held && steady {
                let _ = fs::remove_file(&temp);
                return Err(SiteDataError::Unsteady);
            }
            sealed.unsteady = !held;
            sealed.origins = OriginSet::of(&before);
            match self.keep_backup() {
                Ok(kept) => sealed.backup = kept,
                Err(why) => {
                    let _ = fs::remove_file(&temp);
                    return Err(why);
                }
            }
            fs::rename(&temp, &archive).map_err(|e| {
                let _ = fs::remove_file(&temp);
                io_error(&archive, e)
            })?;
            if let Ok(dir) = fs::File::open(&self.dir) {
                let _ = dir.sync_all();
            }
            vault.wrote(&name, generation);
            sealed.elapsed = started.elapsed();
            return Ok(sealed);
        }
    }

    /// When edom quits and the owner asked for it (`web-restore-site-data`): make backup
    /// `n` the newest archive again, sealed anew as the next generation, the archive it
    /// replaces kept as `.bak.1` (so a restore can be undone the same way), and remove
    /// the live directory and the note, as a seal would. The live directory's contents
    /// are not sealed: they are what the owner chose to go back from. A backup that does
    /// not open leaves everything as it was.
    pub fn restore_backup(&self, vault: &Vault, n: usize) -> Result<Sealed, String> {
        let started = Instant::now();
        let backup = self.backup(n);
        if !(1..=BACKUPS).contains(&n) || !exists(&backup) {
            return Err(format!("there is no backup {}", backup.display()));
        }
        let staging = self.staging();
        remove_all(&staging).map_err(|e| e.to_string())?;
        let parent = staging
            .parent()
            .ok_or_else(|| format!("{} has no parent", staging.display()))?;
        private_dir(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        // An earlier generation, as every backup is: the owner asked for it by name, so
        // the rollback check of the archive is not made (SEC-0080).
        let opened = self.read_sealed(vault, &backup, Some(&staging), false);
        if let Err(why) = opened {
            let _ = remove_all(&staging);
            return Err(format!("{}: {why}", backup.display()));
        }
        let sealed = self.seal_dir(vault, &staging, false, &mut || {});
        let _ = remove_all(&staging);
        let mut sealed = sealed.map_err(|e| e.to_string())?;
        self.retire_live()?;
        sealed.elapsed = started.elapsed();
        Ok(sealed)
    }

    /// Once the archive holds the live directory's files: remove the note, then the live
    /// directory. In that order, so that a quit cut short while the directory is being
    /// removed leaves a directory without a note (removed at the next start), never a
    /// note over half a directory (which the next start would seal over the archive).
    fn retire_live(&self) -> Result<(), String> {
        match fs::remove_file(self.marker()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", self.marker().display())),
        }
        remove_all(&self.live).map_err(|e| e.to_string())
    }

    fn header(&self, generation: u64, salt: &[u8; SALT_LEN]) -> Vec<u8> {
        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(MAGIC);
        header.push(VERSION);
        header.extend_from_slice(&generation.to_be_bytes());
        header.extend_from_slice(salt);
        header
    }

    fn aad(&self, header: &[u8]) -> Vec<u8> {
        let mut aad = header.to_vec();
        aad.push(0);
        aad.extend_from_slice(self.profile.as_bytes());
        aad
    }

    fn write_archive(
        &self,
        vault: &Vault,
        generation: u64,
        source: &Path,
        temp: &Path,
    ) -> Result<Sealed, SiteDataError> {
        let mut salt = [0u8; SALT_LEN];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| SiteDataError::Io("the system's random generator failed".to_owned()))?;
        let header = self.header(generation, &salt);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = match options.open(temp) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                fs::remove_file(temp).map_err(|e| io_error(temp, e))?;
                options.open(temp)
            }
            other => other,
        }
        .map_err(|e| io_error(temp, e))?;
        let mut out = BufWriter::with_capacity(1 << 16, file);
        out.write_all(&header).map_err(|e| io_error(temp, e))?;
        let mut sealer = Sealer::new(out, archive_key(vault, &salt), self.aad(&header));
        sealer.push(PLAIN_HEADER).map_err(|e| io_error(temp, e))?;
        let mut sealed = Sealed::default();
        write_entries(source, "", true, &mut sealer, &mut sealed)?;
        sealer.push(b"E").map_err(|e| io_error(temp, e))?;
        let out = sealer.finish().map_err(|e| io_error(temp, e))?;
        let file = out
            .into_inner()
            .map_err(|e| io_error(temp, e.into_error()))?;
        file.sync_all().map_err(|e| io_error(temp, e))?;
        sealed.archive_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(sealed)
    }

    /// Open the archive and check all of it; with `into`, write what it holds there (a
    /// directory that must not exist yet). Returns the files and their bytes.
    fn read_archive(
        &self,
        vault: &Vault,
        into: Option<&Path>,
    ) -> Result<(usize, u64), SiteDataError> {
        self.read_sealed(vault, &self.archive(), into, true)
    }

    /// [`SiteData::read_archive`] of the archive at `path`; with `newest`, one older than
    /// the newest edom sealed is refused.
    fn read_sealed(
        &self,
        vault: &Vault,
        path: &Path,
        into: Option<&Path>,
        newest: bool,
    ) -> Result<(usize, u64), SiteDataError> {
        let path = path.to_owned();
        let mut file = fs::File::open(&path).map_err(|e| io_error(&path, e))?;
        let mut header = [0u8; HEADER_LEN];
        read_full(&mut file, &mut header)
            .and_then(|n| {
                if n < HEADER_LEN {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "too short"))
                } else {
                    Ok(())
                }
            })
            .map_err(|_| SiteDataError::Format("too short".to_owned()))?;
        if &header[..MAGIC.len()] != MAGIC {
            return Err(SiteDataError::Format("no edom-site header".to_owned()));
        }
        let version = header[MAGIC.len()];
        if version != VERSION {
            return Err(SiteDataError::Format(format!(
                "version {version} (this build reads {VERSION})"
            )));
        }
        let at = MAGIC.len() + 1;
        let generation = u64::from_be_bytes(header[at..at + 8].try_into().expect("eight bytes"));
        let salt: [u8; SALT_LEN] = header[at + 8..].try_into().expect("the salt's length");
        let mut opener = Opener::new(file, archive_key(vault, &salt), self.aad(&header));
        let mut first = vec![0u8; PLAIN_HEADER.len()];
        opener.read_exact(&mut first)?;
        if first != PLAIN_HEADER {
            return Err(SiteDataError::Format(
                "its contents have no header".to_owned(),
            ));
        }
        // Authenticated so far; an older generation is refused before anything is written.
        let newest_sealed = vault.generation(&self.generation_name());
        if newest && generation < newest_sealed {
            return Err(SiteDataError::RolledBack {
                found: generation,
                newest: newest_sealed,
            });
        }
        if let Some(into) = into {
            fs::DirBuilder::new()
                .create(into)
                .map_err(|e| io_error(into, e))?;
            set_mode(into, 0o700).map_err(|e| io_error(into, e))?;
        }
        let read = read_entries(&mut opener, into);
        let counts = match read {
            Ok(counts) => counts,
            Err(why) => {
                if let Some(into) = into {
                    let _ = remove_all(into);
                }
                return Err(why);
            }
        };
        if newest {
            vault.saw(&self.generation_name(), generation);
        }
        Ok(counts)
    }
}

/// Wait until the files under `dir` have not changed for `quiet`, `most` at the longest;
/// how long that took. Past `most` it returns all the same: the seal's own listings then
/// tell whether a steady copy was had.
fn settle(dir: &Path, quiet: Duration, most: Duration) -> Result<Duration, SiteDataError> {
    let started = Instant::now();
    let mut last = listing(dir)?;
    let mut still_since = Instant::now();
    loop {
        if still_since.elapsed() >= quiet || started.elapsed() >= most {
            return Ok(started.elapsed());
        }
        std::thread::sleep(SETTLE_POLL.min(quiet));
        let now = listing(dir)?;
        if now != last {
            last = now;
            still_since = Instant::now();
        }
    }
}

fn why_sets_aside(why: &SiteDataError) -> bool {
    !matches!(why, SiteDataError::Io(_))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Remove `path`, a directory with what it holds or a file or link; nothing if it is not
/// there. Links are removed, never followed.
fn remove_all(path: &Path) -> Result<(), SiteDataError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).map_err(|e| io_error(path, e)),
        Ok(_) => fs::remove_file(path).map_err(|e| io_error(path, e)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(path, error)),
    }
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn count_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => count_files(&entry.path()),
            _ => 1,
        })
        .sum()
}

/// The archive's own key: from the cookie key, for this purpose, and the archive's salt.
fn archive_key(vault: &Vault, salt: &[u8; SALT_LEN]) -> LessSafeKey {
    let purpose = vault.derive("edom site data key 1");
    let mut input = b"edom site data archive 1\0".to_vec();
    input.extend_from_slice(salt);
    let key: Key = purpose.derive_bytes(&input);
    key.aead()
}

fn nonce(counter: u32, last: bool) -> Nonce {
    let mut nonce = [0u8; NONCE_LEN];
    nonce[7..11].copy_from_slice(&counter.to_be_bytes());
    nonce[11] = u8::from(last);
    Nonce::assume_unique_for_key(nonce)
}

/// Read until `buf` is full or the input ends; how much was read.
fn read_full(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

// ----- segments -----------------------------------------------------------------------------

struct Sealer<W: Write> {
    out: W,
    key: LessSafeKey,
    aad: Vec<u8>,
    /// Plain bytes until a segment is sealed in place; wiped when dropped.
    buf: Zeroizing<Vec<u8>>,
    counter: u32,
}

impl<W: Write> Sealer<W> {
    fn new(out: W, key: LessSafeKey, aad: Vec<u8>) -> Sealer<W> {
        Sealer {
            out,
            key,
            aad,
            buf: Zeroizing::new(Vec::with_capacity(SEGMENT + TAG_LEN)),
            counter: 0,
        }
    }

    fn push(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let take = (SEGMENT - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == SEGMENT {
                self.segment(false)?;
            }
        }
        Ok(())
    }

    fn segment(&mut self, last: bool) -> io::Result<()> {
        let sealed = self.key.seal_in_place_append_tag(
            nonce(self.counter, last),
            Aad::from(&self.aad[..]),
            &mut *self.buf,
        );
        if sealed.is_err() {
            self.buf.zeroize();
            return Err(io::Error::other("sealing failed"));
        }
        self.out.write_all(&self.buf)?;
        self.buf.clear();
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("too many segments"))?;
        Ok(())
    }

    /// Seal what is left as the last segment (empty if the stream ended on a segment's
    /// end) and give the output back.
    fn finish(mut self) -> io::Result<W> {
        self.segment(true)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

struct Opener<R: Read> {
    input: R,
    key: LessSafeKey,
    aad: Vec<u8>,
    plain: Vec<u8>,
    at: usize,
    counter: u32,
    done: bool,
}

impl<R: Read> Opener<R> {
    fn new(input: R, key: LessSafeKey, aad: Vec<u8>) -> Opener<R> {
        Opener {
            input,
            key,
            aad,
            plain: Vec::new(),
            at: 0,
            counter: 0,
            done: false,
        }
    }

    /// Open the next segment. False once the last one has been opened.
    fn next_segment(&mut self) -> Result<bool, SiteDataError> {
        if self.done {
            return Ok(false);
        }
        self.plain.zeroize();
        self.plain.resize(SEGMENT + TAG_LEN, 0);
        let n = read_full(&mut self.input, &mut self.plain)
            .map_err(|e| SiteDataError::Io(e.to_string()))?;
        self.plain.truncate(n);
        let last = n < SEGMENT + TAG_LEN;
        let opened = self
            .key
            .open_in_place(
                nonce(self.counter, last),
                Aad::from(&self.aad[..]),
                &mut self.plain,
            )
            .map(|plain| plain.len());
        let Ok(len) = opened else {
            self.plain.zeroize();
            self.plain.clear();
            return Err(SiteDataError::Tampered);
        };
        self.plain.truncate(len);
        self.at = 0;
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| SiteDataError::Format("too many segments".to_owned()))?;
        self.done = last;
        Ok(true)
    }

    /// Up to `buf.len()` plain bytes; 0 at the end.
    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, SiteDataError> {
        while self.at == self.plain.len() {
            if !self.next_segment()? {
                return Ok(0);
            }
        }
        let n = buf.len().min(self.plain.len() - self.at);
        buf[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), SiteDataError> {
        let mut filled = 0;
        while filled < buf.len() {
            let n = self.read_some(&mut buf[filled..])?;
            if n == 0 {
                // The stream ended early, yet every segment opened: the format is wrong.
                return Err(SiteDataError::Format("it ends in the middle".to_owned()));
            }
            filled += n;
        }
        Ok(())
    }

    fn byte(&mut self) -> Result<u8, SiteDataError> {
        let mut one = [0u8; 1];
        self.read_exact(&mut one)?;
        Ok(one[0])
    }

    fn u32(&mut self) -> Result<u32, SiteDataError> {
        let mut four = [0u8; 4];
        self.read_exact(&mut four)?;
        Ok(u32::from_be_bytes(four))
    }

    fn u64(&mut self) -> Result<u64, SiteDataError> {
        let mut eight = [0u8; 8];
        self.read_exact(&mut eight)?;
        Ok(u64::from_be_bytes(eight))
    }

    /// Nothing follows: every segment, the last included, has been read and used up.
    fn finish(&mut self) -> Result<(), SiteDataError> {
        let mut one = [0u8; 1];
        if self.read_some(&mut one)? != 0 {
            return Err(SiteDataError::Format("something after its end".to_owned()));
        }
        Ok(())
    }
}

impl<R: Read> Drop for Opener<R> {
    fn drop(&mut self) {
        self.plain.zeroize();
    }
}

// ----- entries ------------------------------------------------------------------------------

/// The files under `dir` as (relative path, length, modification time in nanoseconds),
/// for telling whether they changed while they were sealed.
fn listing(dir: &Path) -> Result<Vec<(String, u64, i128)>, SiteDataError> {
    let mut out = Vec::new();
    list_into(dir, "", true, &mut out)?;
    Ok(out)
}

fn list_into(
    dir: &Path,
    prefix: &str,
    top: bool,
    out: &mut Vec<(String, u64, i128)>,
) -> Result<(), SiteDataError> {
    for (name, path, meta) in sorted_entries(dir, top)? {
        let relative = format!("{prefix}{name}");
        if meta.is_dir() {
            out.push((format!("{relative}/"), 0, 0));
            list_into(&path, &format!("{relative}/"), false, out)?;
        } else if meta.is_file() {
            let modified = meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |at| at.as_nanos() as i128);
            out.push((relative, meta.len(), modified));
        }
    }
    Ok(())
}

/// The entries of `dir` that are archived, sorted by name, with their metadata (links not
/// followed). At the top, [`EXCLUDED`] is left out, and so are names that are not UTF-8
/// everywhere (the caller counts those).
#[allow(clippy::type_complexity)]
fn sorted_entries(
    dir: &Path,
    top: bool,
) -> Result<Vec<(String, PathBuf, fs::Metadata)>, SiteDataError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        // Removed while it was walked (WebKit deleting a record): nothing in it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(dir, error)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io_error(dir, e))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if top && EXCLUDED.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error(&path, error)),
        };
        out.push((name, path, meta));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn write_entries<W: Write>(
    dir: &Path,
    prefix: &str,
    top: bool,
    sealer: &mut Sealer<W>,
    sealed: &mut Sealed,
) -> Result<(), SiteDataError> {
    let fail = |e: io::Error| SiteDataError::Io(format!("writing the archive: {e}"));
    if let Ok(entries) = fs::read_dir(dir) {
        sealed.skipped += entries
            .flatten()
            .filter(|entry| entry.file_name().to_str().is_none())
            .count();
    }
    for (name, path, meta) in sorted_entries(dir, top)? {
        let relative = format!("{prefix}{name}");
        if relative.len() > PATH_LIMIT {
            sealed.skipped += 1;
            continue;
        }
        if meta.is_dir() {
            sealer.push(b"D").map_err(fail)?;
            sealer
                .push(&(relative.len() as u32).to_be_bytes())
                .map_err(fail)?;
            sealer.push(relative.as_bytes()).map_err(fail)?;
            // Still the directory listed, not a link swapped in for it (R99). A swap between
            // this look and the listing below is not caught: the listing of `seal_dir`
            // before and after then differs, and the copy is made again.
            let still =
                fs::symlink_metadata(&path).is_ok_and(|now| now.is_dir() && same_file(&now, &meta));
            if !still {
                sealed.skipped += 1;
                continue;
            }
            write_entries(&path, &format!("{relative}/"), false, sealer, sealed)?;
        } else if meta.is_file() {
            let mut file = match open_listed(&path, &meta) {
                Ok(Some(file)) => file,
                // Not the file listed (a link, another file, a second name): left out.
                Ok(None) => {
                    sealed.skipped += 1;
                    continue;
                }
                // Removed since it was listed: left out.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error(&path, error)),
            };
            let size = file.metadata().map_err(|e| io_error(&path, e))?.len();
            sealer.push(b"F").map_err(fail)?;
            sealer
                .push(&(relative.len() as u32).to_be_bytes())
                .map_err(fail)?;
            sealer.push(relative.as_bytes()).map_err(fail)?;
            sealer.push(&size.to_be_bytes()).map_err(fail)?;
            let mut left = size;
            let mut buf = vec![0u8; 1 << 16];
            while left > 0 {
                let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                let n = read_full(&mut file, &mut buf[..want]).map_err(|e| io_error(&path, e))?;
                if n == 0 {
                    buf.zeroize();
                    return Err(SiteDataError::Format(format!(
                        "{} got shorter while it was read",
                        path.display()
                    )));
                }
                sealer.push(&buf[..n]).map_err(fail)?;
                left -= n as u64;
            }
            buf.zeroize();
            sealed.files += 1;
            sealed.bytes += size;
        } else {
            sealed.skipped += 1;
        }
    }
    Ok(())
}

/// A relative path of an archive, checked: names separated by `/`, none empty, `.` or
/// `..`, no NUL.
fn checked_path(bytes: Vec<u8>) -> Result<String, SiteDataError> {
    let bad = || SiteDataError::Format("a path that is not a plain relative one".to_owned());
    let text = String::from_utf8(bytes).map_err(|_| bad())?;
    if text.is_empty()
        || text.contains('\0')
        || text
            .split('/')
            .any(|name| name.is_empty() || name == "." || name == "..")
    {
        return Err(bad());
    }
    Ok(text)
}

/// Flush `files` to the disk before they are used (a power loss must not leave the live
/// directory, which the next start would seal as the newest copy, with files cut short).
/// One at a time, each flush of the drive's cache costs milliseconds on macOS; so a few
/// threads flush them.
fn sync_files(files: &[PathBuf]) -> Result<(), SiteDataError> {
    const THREADS: usize = 8;
    if files.is_empty() {
        return Ok(());
    }
    let chunk = files.len().div_ceil(THREADS);
    std::thread::scope(|scope| {
        let workers: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    for path in part {
                        fs::File::open(path)
                            .and_then(|file| file.sync_all())
                            .map_err(|e| io_error(path, e))?;
                    }
                    Ok(())
                })
            })
            .collect();
        for worker in workers {
            worker
                .join()
                .map_err(|_| SiteDataError::Io("a thread flushing files stopped".to_owned()))??;
        }
        Ok(())
    })
}

fn read_entries<R: Read>(
    opener: &mut Opener<R>,
    into: Option<&Path>,
) -> Result<(usize, u64), SiteDataError> {
    let (mut files, mut bytes) = (0usize, 0u64);
    let mut buf = vec![0u8; 1 << 16];
    let mut written = Vec::new();
    loop {
        let kind = opener.byte()?;
        if kind == b'E' {
            opener.finish()?;
            sync_files(&written)?;
            return Ok((files, bytes));
        }
        if kind != b'D' && kind != b'F' {
            return Err(SiteDataError::Format(format!("an entry of kind {kind}")));
        }
        let len = opener.u32()? as usize;
        if len > PATH_LIMIT {
            return Err(SiteDataError::Format("a path too long".to_owned()));
        }
        let mut path = vec![0u8; len];
        opener.read_exact(&mut path)?;
        let relative = checked_path(path)?;
        let target = into.map(|into| into.join(&relative));
        if kind == b'D' {
            if let Some(target) = &target {
                fs::DirBuilder::new()
                    .create(target)
                    .map_err(|e| io_error(target, e))?;
                set_mode(target, 0o700).map_err(|e| io_error(target, e))?;
            }
            continue;
        }
        let size = opener.u64()?;
        let mut out = match &target {
            Some(target) => {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                // Its directory came first; nothing is there yet, and nothing is followed.
                Some(BufWriter::new(
                    options.open(target).map_err(|e| io_error(target, e))?,
                ))
            }
            None => None,
        };
        let mut left = size;
        while left > 0 {
            let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            opener.read_exact(&mut buf[..want])?;
            if let (Some(out), Some(target)) = (out.as_mut(), &target) {
                out.write_all(&buf[..want])
                    .map_err(|e| io_error(target, e))?;
            }
            left -= want as u64;
        }
        if let (Some(out), Some(target)) = (out.take(), &target) {
            out.into_inner()
                .map_err(|e| io_error(target, e.into_error()))?;
            written.push(target.clone());
        }
        files += 1;
        bytes += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jar::tests::temp_dir;

    fn vault() -> Vault {
        Vault::in_memory(Key::from_bytes(&[7u8; 32]).unwrap())
    }

    /// A live directory shaped as WebKit's (from a probe of `dataStoreForIdentifier:` on
    /// macOS 27): local storage, IndexedDB with a blob, Cache Storage, salts, cookies, the
    /// HTTP cache.
    fn fill(live: &Path, big: usize) {
        let origin = live.join("Origins/abc/abc");
        for dir in [
            "LocalStorage",
            "IndexedDB/7BDC",
            "CacheStorage/Version 16/Records/AC",
        ] {
            fs::create_dir_all(origin.join(dir)).unwrap();
        }
        fs::write(live.join("Origins/salt"), b"12345678").unwrap();
        fs::write(origin.join("origin"), b"https://arcade.example").unwrap();
        fs::write(
            origin.join("LocalStorage/localstorage.sqlite3"),
            b"settings: {\"das\": 133}",
        )
        .unwrap();
        fs::write(origin.join("LocalStorage/localstorage.sqlite3-wal"), b"wal").unwrap();
        let blob: Vec<u8> = (0..big).map(|i| (i % 251) as u8).collect();
        fs::write(origin.join("IndexedDB/7BDC/1.blob"), &blob).unwrap();
        fs::write(origin.join("IndexedDB/7BDC/IndexedDB.sqlite3"), b"idb").unwrap();
        fs::write(
            origin.join("CacheStorage/Version 16/Records/AC/r"),
            b"hello",
        )
        .unwrap();
        fs::create_dir_all(live.join("HSTS")).unwrap();
        fs::create_dir_all(live.join("Cookies")).unwrap();
        fs::write(
            live.join("Cookies/Cookies.binarycookies"),
            b"session=secret-cookie",
        )
        .unwrap();
        fs::create_dir_all(live.join("NetworkCache/Version 17/Blobs")).unwrap();
        fs::write(live.join("NetworkCache/Version 17/Blobs/x"), b"cached page").unwrap();
    }

    fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
                if entry.file_type().unwrap().is_dir() {
                    out.push((format!("{name}/"), Vec::new()));
                    walk(&entry.path(), &format!("{name}/"), out);
                } else {
                    out.push((name, fs::read(entry.path()).unwrap()));
                }
            }
        }
        walk(dir, "", &mut out);
        out
    }

    fn setup(test: &str) -> (PathBuf, SiteData) {
        let root = temp_dir(&format!("site-{test}"));
        let site = SiteData::new(
            root.join("web/default"),
            "default",
            root.join("Library/WebKit/edom-shell/WebsiteDataStore/1234"),
        );
        (root, site)
    }

    /// A file swapped for a link after it was listed, or for another file, is not read; a
    /// hard link to a file outside the directory is left out of the seal, so the owner's
    /// file never reaches the archive and is never restored into the live directory
    /// (spec/web/browser-security.md#R99). Seen failing first: the hard-linked file was
    /// sealed and came back.
    // spec: web/browser-security#R99
    #[test]
    fn a_file_swapped_or_linked_in_after_the_listing_is_not_sealed() {
        let (root, site) = setup("swapped");
        let vault = vault();
        site.open(&vault).unwrap();
        let secret = root.join("secret.txt");
        fs::write(&secret, b"the owner's secret").unwrap();
        fs::create_dir_all(site.live().join("LocalStorage")).unwrap();
        let listed_path = site.live().join("LocalStorage/a.sqlite3");
        fs::write(&listed_path, b"page data").unwrap();
        let listed = fs::symlink_metadata(&listed_path).unwrap();
        // Swapped for a link to the secret after the listing.
        fs::remove_file(&listed_path).unwrap();
        std::os::unix::fs::symlink(&secret, &listed_path).unwrap();
        assert!(open_listed(&listed_path, &listed).unwrap().is_none());
        // Swapped for another file.
        fs::remove_file(&listed_path).unwrap();
        fs::write(&listed_path, b"another").unwrap();
        assert!(open_listed(&listed_path, &listed).unwrap().is_none());
        // The file listed opens.
        let now = fs::symlink_metadata(&listed_path).unwrap();
        assert!(open_listed(&listed_path, &now).unwrap().is_some());

        // A second name of the owner's file, planted in the directory, is not sealed.
        fs::hard_link(&secret, site.live().join("LocalStorage/b.sqlite3")).unwrap();
        let sealed = site.seal(&vault).unwrap();
        assert_eq!(sealed.files, 1, "{sealed:?}");
        assert!(sealed.skipped >= 1, "{sealed:?}");
        site.open(&vault).unwrap();
        assert!(site.live().join("LocalStorage/a.sqlite3").is_file());
        assert!(
            !site.live().join("LocalStorage/b.sqlite3").exists(),
            "the owner's file came back into the live directory"
        );
    }

    #[test]
    fn a_first_run_starts_empty_and_marks_the_live_directory() {
        let (_root, site) = setup("first");
        let vault = vault();
        let opened = site.open(&vault).unwrap();
        assert_eq!((opened.files, opened.recovered), (0, false));
        assert!(opened.notes.is_empty(), "{:?}", opened.notes);
        assert!(site.live().is_dir());
        assert!(site.marker().is_file());
        assert!(!site.archive().exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(site.live()), 0o700);
            assert_eq!(mode(site.live().parent().unwrap()), 0o700);
            assert_eq!(mode(&site.marker()), 0o600);
        }
    }

    #[test]
    fn site_data_round_trips_without_cookies_or_the_http_cache() {
        let (_root, site) = setup("round");
        let vault = vault();
        site.open(&vault).unwrap();
        // More than two segments, so that segments are chained.
        fill(site.live(), 2 * SEGMENT + 123);
        let before = tree(site.live());
        let sealed = site.seal(&vault).unwrap();
        assert_eq!(sealed.files, 7, "{sealed:?}");
        assert!(!sealed.unsteady);
        assert!(!site.live().exists(), "no plain files at rest");
        assert!(!site.marker().exists());
        let archive = fs::read(site.archive()).unwrap();
        assert!(archive.starts_with(b"edom-site\x01"));
        let text = String::from_utf8_lossy(&archive);
        for plain in [
            "arcade.example",
            // Whole markers: a three-byte one turns up in 2 MB of ciphertext by chance.
            "settings: {\"das\": 133}",
            "LocalStorage",
            "secret-cookie",
            "cached page",
        ] {
            assert!(!text.contains(plain), "{plain} is in the archive in plain");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(site.archive()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let opened = site.open(&vault).unwrap();
        assert_eq!(opened.files, 7);
        assert!(!opened.recovered);
        assert!(opened.notes.is_empty(), "{:?}", opened.notes);
        let after = tree(site.live());
        let kept: Vec<_> = before
            .iter()
            .filter(|(path, _)| {
                !EXCLUDED
                    .iter()
                    .any(|ex| path.starts_with(&format!("{ex}/")))
            })
            .cloned()
            .collect();
        assert_eq!(after, kept);
        assert!(!site.staging().exists());
        assert!(site.marker().is_file());
    }

    #[test]
    fn an_empty_live_directory_and_one_ending_on_a_segment_round_trip() {
        let (_root, site) = setup("edges");
        let vault = vault();
        site.open(&vault).unwrap();
        site.seal(&vault).unwrap();
        assert_eq!(site.open(&vault).unwrap().files, 0);
        // Plain stream of exactly one segment: the header, one file entry and the end.
        let name = "f";
        let overhead = PLAIN_HEADER.len() + 1 + 4 + name.len() + 8 + 1;
        fs::write(site.live().join(name), vec![9u8; SEGMENT - overhead]).unwrap();
        site.seal(&vault).unwrap();
        let archive = fs::metadata(site.archive()).unwrap().len() as usize;
        assert_eq!(archive, HEADER_LEN + SEGMENT + TAG_LEN + TAG_LEN);
        assert_eq!(site.open(&vault).unwrap().files, 1);
        assert_eq!(
            fs::read(site.live().join(name)).unwrap(),
            vec![9u8; SEGMENT - overhead]
        );
    }

    /// Every way of changing the archive is refused; the archive is kept, renamed, and the
    /// profile starts empty.
    // spec: web/browser#R173
    #[test]
    fn a_changed_archive_is_refused_and_kept_aside() {
        let vault = vault();
        type Change = Box<dyn Fn(&mut Vec<u8>)>;
        let cases: Vec<(&str, Change)> = vec![
            (
                "a flipped bit",
                Box::new(|a: &mut Vec<u8>| a[HEADER_LEN + 40] ^= 1),
            ),
            (
                "a flipped tag",
                Box::new(|a: &mut Vec<u8>| *a.last_mut().unwrap() ^= 1),
            ),
            (
                "cut short",
                Box::new(|a: &mut Vec<u8>| a.truncate(a.len() - 1)),
            ),
            (
                "cut at a segment",
                Box::new(|a: &mut Vec<u8>| a.truncate(HEADER_LEN + SEGMENT + TAG_LEN)),
            ),
            (
                "another salt",
                Box::new(|a: &mut Vec<u8>| a[HEADER_LEN - 1] ^= 1),
            ),
            (
                "a later generation",
                Box::new(|a: &mut Vec<u8>| a[MAGIC.len() + 8] ^= 1),
            ),
            (
                "segments swapped",
                Box::new(|a: &mut Vec<u8>| {
                    let one = HEADER_LEN..HEADER_LEN + SEGMENT + TAG_LEN;
                    let two = one.end..one.end + SEGMENT + TAG_LEN;
                    let first = a[one.clone()].to_vec();
                    let second = a[two.clone()].to_vec();
                    a[one].copy_from_slice(&second);
                    a[two].copy_from_slice(&first);
                }),
            ),
            ("not an archive", Box::new(|a: &mut Vec<u8>| a[0] = b'x')),
        ];
        for (i, (what, change)) in cases.iter().enumerate() {
            let (_root, site) = setup(&format!("tamper{i}"));
            site.open(&vault).unwrap();
            fill(site.live(), 3 * SEGMENT);
            site.seal(&vault).unwrap();
            let mut archive = fs::read(site.archive()).unwrap();
            change(&mut archive);
            fs::write(site.archive(), &archive).unwrap();

            let opened = site.open(&vault).unwrap();
            assert_eq!(opened.files, 0, "{what}");
            assert_eq!(opened.notes.len(), 1, "{what}: {:?}", opened.notes);
            assert!(opened.notes[0].contains("set aside"), "{what}");
            let aside = site.archive().with_file_name(BAD_ARCHIVE_FILE);
            assert_eq!(fs::read(&aside).unwrap(), archive, "{what}: kept as it was");
            assert!(!site.archive().exists(), "{what}");
            assert!(!site.staging().exists(), "{what}: nothing half restored");
            assert_eq!(
                count_files(site.live()),
                0,
                "{what}: the profile starts empty"
            );

            // Sealed again, the next refusal does not overwrite the first.
            site.seal(&vault).unwrap();
            fs::write(site.archive(), b"edom-site\x01 nothing").unwrap();
            site.open(&vault).unwrap();
            assert_eq!(fs::read(&aside).unwrap(), archive, "{what}");
            assert!(aside
                .with_file_name(format!("{BAD_ARCHIVE_FILE}.1"))
                .exists());
        }
    }

    // spec: web/browser#R173
    #[test]
    fn another_key_or_profile_does_not_open_it() {
        let (root, site) = setup("other");
        let vault = vault();
        site.open(&vault).unwrap();
        fill(site.live(), 10);
        site.seal(&vault).unwrap();
        let other = Vault::in_memory(Key::from_bytes(&[8u8; 32]).unwrap());
        assert_eq!(site.check_archive(&other), Err(SiteDataError::Tampered));
        // The same file in another profile's place.
        let work = SiteData::new(root.join("web/work"), "work", root.join("live-work"));
        fs::create_dir_all(root.join("web/work")).unwrap();
        fs::copy(site.archive(), work.archive()).unwrap();
        assert_eq!(work.check_archive(&vault), Err(SiteDataError::Tampered));
        assert_eq!(site.check_archive(&vault).map(|c| c.0), Ok(7));
    }

    // spec: web/browser#R173
    #[test]
    fn an_older_archive_put_back_is_refused() {
        let (_root, site) = setup("rollback");
        let vault = vault();
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"one").unwrap();
        site.seal(&vault).unwrap();
        let old = fs::read(site.archive()).unwrap();
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"two").unwrap();
        site.seal(&vault).unwrap();
        fs::write(site.archive(), &old).unwrap();
        let opened = site.open(&vault).unwrap();
        assert!(opened.notes[0].contains("older copy"), "{:?}", opened.notes);
        assert!(!site.live().join("v").exists());
    }

    /// The last run stopped without sealing: its live directory is the newest copy, so it
    /// is sealed at the next start and used as it is.
    // spec: web/browser#R173
    #[test]
    fn a_crashed_runs_live_directory_is_sealed_again_and_kept() {
        let (_root, site) = setup("crash");
        let vault = vault();
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"before").unwrap();
        site.seal(&vault).unwrap();
        site.open(&vault).unwrap();
        // The run writes, then stops: no seal.
        fs::write(site.live().join("v"), b"after the last seal").unwrap();
        // ... and a half-restored copy from an even earlier start is lying about.
        fs::create_dir_all(site.staging().join("x")).unwrap();

        let opened = site.open(&vault).unwrap();
        assert!(opened.recovered);
        assert!(opened
            .notes
            .iter()
            .any(|n| n.contains("did not quit cleanly")));
        assert!(opened.notes.iter().any(|n| n.contains("half-restored")));
        assert!(!site.staging().exists());
        assert_eq!(
            fs::read(site.live().join("v")).unwrap(),
            b"after the last seal"
        );
        assert!(site.marker().is_file(), "still in use");
        // The archive holds the newer files now.
        site.abandon();
        site.open(&vault).unwrap();
        assert_eq!(
            fs::read(site.live().join("v")).unwrap(),
            b"after the last seal"
        );
    }

    /// Files at the live directory without edom's note (written after it was sealed, or
    /// put there) are not used or sealed: they are removed.
    // spec: web/browser#R173
    #[test]
    fn a_live_directory_without_the_note_is_removed() {
        let (_root, site) = setup("stray");
        let vault = vault();
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"sealed").unwrap();
        site.seal(&vault).unwrap();
        fs::create_dir_all(site.live()).unwrap();
        fs::write(site.live().join("planted"), b"x").unwrap();
        // A note that is not sealed with the key does not count either.
        fs::write(site.marker(), site.marker_body()).unwrap();
        let opened = site.open(&vault).unwrap();
        assert!(!opened.recovered);
        assert!(
            opened.notes[0].contains("Removed 1 files"),
            "{:?}",
            opened.notes
        );
        assert!(!site.live().join("planted").exists());
        assert_eq!(fs::read(site.live().join("v")).unwrap(), b"sealed");
    }

    #[test]
    fn a_profile_not_saved_loses_its_site_data() {
        let (_root, site) = setup("discard");
        let vault = vault();
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"x").unwrap();
        site.seal(&vault).unwrap();
        site.open(&vault).unwrap();
        site.discard().unwrap();
        assert!(!site.live().exists() && !site.archive().exists() && !site.marker().exists());
    }

    #[test]
    fn store_ids_are_uuids_that_differ_by_key_profile_and_directory() {
        let vault = vault();
        let id = store_id(&vault, "default", Path::new("/a/web"));
        assert_eq!(id.len(), 36);
        assert_eq!(id, id.to_lowercase());
        assert_eq!(&id[14..15], "4");
        assert_eq!(id, store_id(&vault, "default", Path::new("/a/web")));
        assert_ne!(id, store_id(&vault, "default", Path::new("/b/web")));
        assert_ne!(id, store_id(&vault, "private", Path::new("/a/web")));
        let other = Vault::in_memory(Key::from_bytes(&[8u8; 32]).unwrap());
        assert_ne!(id, store_id(&other, "default", Path::new("/a/web")));
    }

    // spec: web/browser#R173
    #[test]
    fn paths_that_leave_the_directory_are_refused() {
        for bad in ["", "/etc", "a//b", "../x", "a/../../x", "a/.", "a\0b"] {
            assert!(checked_path(bad.as_bytes().to_vec()).is_err(), "{bad:?}");
        }
        assert_eq!(
            checked_path(b"Origins/a b/x".to_vec()).unwrap(),
            "Origins/a b/x"
        );
    }

    /// Writes into `file` every few milliseconds, each a longer text than the last, until
    /// the returned flag is set; then writes `last`. Joined by the handle.
    fn writer(
        file: PathBuf,
        last: &'static [u8],
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut text = Vec::new();
            while !flag.load(Ordering::SeqCst) {
                text.push(b'x');
                fs::write(&file, &text).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            fs::write(&file, last).unwrap();
        });
        (stop, handle)
    }

    /// A quit seals what WebKit wrote last: it waits until the files hold still, so a
    /// write a moment after the quit began is in the archive (a site's lost
    /// login, WV-0071).
    // spec: web/browser#R198, web/browser#R200
    #[test]
    fn a_quit_waits_for_the_files_to_hold_still() {
        let (_root, site) = setup("settle");
        let vault = vault();
        site.open(&vault).unwrap();
        fill(site.live(), 10);
        let db = site
            .live()
            .join("Origins/abc/abc/LocalStorage/localstorage.sqlite3-wal");
        let (stop, handle) = writer(db, b"token: login-1");
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            handle.join().unwrap();
        });
        let sealed = site
            .seal_within(&vault, Duration::from_millis(150), Duration::from_secs(5))
            .unwrap();
        stopper.join().unwrap();
        assert!(!sealed.unsteady);
        assert!(sealed.settled >= Duration::from_millis(300), "{sealed:?}");
        site.open(&vault).unwrap();
        assert_eq!(
            fs::read(
                site.live()
                    .join("Origins/abc/abc/LocalStorage/localstorage.sqlite3-wal")
            )
            .unwrap(),
            b"token: login-1"
        );
    }

    /// Files that never hold still are not sealed at a quit: the archive stays as it was,
    /// the live directory and its note stay, and the next start seals them, as after a
    /// crash. No archive taken while WebKit wrote replaces a good one.
    // spec: web/browser#R198, web/browser#R199, web/browser#R200
    #[test]
    fn files_that_never_hold_still_are_kept_for_the_next_start() {
        let (_root, site) = setup("unsteady");
        let vault = vault();
        site.open(&vault).unwrap();
        fill(site.live(), 10);
        site.seal(&vault).unwrap();
        let good = fs::read(site.archive()).unwrap();
        site.open(&vault).unwrap();
        let wal = site
            .live()
            .join("Origins/abc/abc/LocalStorage/localstorage.sqlite3-wal");
        // WebKit writes while every attempt reads the files: at each, between the listings
        // before and after (a writer thread on a timer could miss that moment on a slow
        // machine, and the copy would be steady).
        let mut written = 0;
        let refused = site.seal_watched(
            &vault,
            Duration::from_millis(100),
            Duration::from_millis(400),
            &mut || {
                written += 1;
                fs::write(&wal, "x".repeat(written)).unwrap();
            },
        );
        assert_eq!(written, SEAL_ATTEMPTS, "every attempt read changing files");
        let why = refused.expect_err("no steady copy");
        assert!(why.contains("kept as they are for the next start"), "{why}");
        assert_eq!(
            fs::read(site.archive()).unwrap(),
            good,
            "the archive as it was"
        );
        assert!(site.live().is_dir() && site.marker().is_file());
        assert!(site.backups().is_empty(), "nothing was replaced");
        fs::write(&wal, b"the last write").unwrap();

        let opened = site.open(&vault).unwrap();
        assert!(opened.recovered, "{opened:?}");
        assert_eq!(fs::read(&wal).unwrap(), b"the last write");
        // Sealed at that start: the archive has it, and the one before is a backup.
        assert_eq!(fs::read(site.backup(1)).unwrap(), good);
        site.abandon();
        site.open(&vault).unwrap();
        assert_eq!(fs::read(&wal).unwrap(), b"the last write");
    }

    /// Every seal keeps the archive it replaces as `.bak.1`, the older ones moving up, at
    /// most three.
    // spec: web/browser#R199, web/browser#R203
    #[test]
    fn each_seal_keeps_the_archive_it_replaces() {
        let (_root, site) = setup("backups");
        let vault = vault();
        let quick = |site: &SiteData| {
            site.seal_within(&vault, Duration::ZERO, Duration::ZERO)
                .unwrap()
        };
        site.open(&vault).unwrap();
        fs::write(site.live().join("v"), b"1").unwrap();
        quick(&site);
        assert!(site.backups().is_empty());
        let mut archives = vec![fs::read(site.archive()).unwrap()];
        for n in 2..=5 {
            site.open(&vault).unwrap();
            fs::write(site.live().join("v"), n.to_string()).unwrap();
            quick(&site);
            archives.push(fs::read(site.archive()).unwrap());
        }
        let numbers: Vec<usize> = site.backups().iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert!(!site.dir.join(format!("{ARCHIVE_FILE}.bak.4")).exists());
        // Newest first: .bak.1 is the archive before the last; seals made one after
        // another keep the oldest as .bak.3 (R203).
        for (n, archive) in [(1, &archives[3]), (2, &archives[2]), (3, &archives[0])] {
            assert_eq!(&fs::read(site.backup(n)).unwrap(), archive, "bak.{n}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(site.backup(1)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    /// Restarts one after another do not push every copy from before a loss out: `.bak.3`
    /// stays the newest archive sealed a day or more before `.bak.2`, and a quit cut short
    /// after keeping `.bak.1` does not keep one archive twice (spec/web/browser.md D48).
    // spec: web/browser#R203
    #[test]
    fn backups_outlast_restarts() {
        let (_root, site) = setup("backups-age");
        let vault = vault();
        let day = Duration::from_secs(86_400);
        let set_time = |path: &Path, ago: Duration| {
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - ago)
                .unwrap();
        };
        let seal = |n: usize| {
            site.open(&vault).unwrap();
            fs::write(site.live().join("v"), n.to_string()).unwrap();
            site.seal_within(&vault, Duration::ZERO, Duration::ZERO)
                .unwrap();
            fs::read(site.archive()).unwrap()
        };
        let good = seal(0);
        set_time(&site.archive(), 3 * day);
        // Many restarts in a row: the good copy from days ago stays.
        for n in 1..=6 {
            seal(n);
        }
        assert_eq!(fs::read(site.backup(3)).unwrap(), good);
        // A copy a day or more older than .bak.2 replaces it once there is one.
        let older = fs::read(site.backup(2)).unwrap();
        set_time(&site.backup(2), 2 * day);
        seal(7);
        assert_eq!(fs::read(site.backup(3)).unwrap(), older);
        // A quit cut short between keeping .bak.1 and the rename: .bak.1 is the archive
        // itself; the next seal does not keep it twice.
        let archive = fs::read(site.archive()).unwrap();
        fs::remove_file(site.backup(1)).unwrap();
        fs::hard_link(site.archive(), site.backup(1)).unwrap();
        let before_2 = fs::read(site.backup(2)).unwrap();
        seal(8);
        assert_eq!(fs::read(site.backup(1)).unwrap(), archive);
        assert_eq!(fs::read(site.backup(2)).unwrap(), before_2);
    }

    /// A profile not saved, or cleared whole, loses its earlier copies too
    /// (spec/web/browser.md D47).
    // spec: web/browser#R202
    #[test]
    fn forgetting_a_profile_forgets_its_backups() {
        let (_root, site) = setup("forget-backups");
        let vault = vault();
        for n in 0..3 {
            site.open(&vault).unwrap();
            fs::write(site.live().join("v"), n.to_string()).unwrap();
            site.seal_within(&vault, Duration::ZERO, Duration::ZERO)
                .unwrap();
        }
        assert_eq!(site.backups().len(), 2);
        assert_eq!(site.forget_backups().unwrap(), 2);
        assert!(site.backups().is_empty());
        assert!(
            site.archive().exists(),
            "the newest copy is the profile's own"
        );
        site.open(&vault).unwrap();
        site.seal_within(&vault, Duration::ZERO, Duration::ZERO)
            .unwrap();
        assert_eq!(site.backups().len(), 1);
        site.open(&vault).unwrap();
        site.discard().unwrap();
        assert!(site.backups().is_empty());
    }

    /// `web-restore-site-data`'s quit: a backup becomes the newest archive again (sealed
    /// anew, so no rollback is refused), what it replaced becomes `.bak.1`, so a restore is
    /// undone the same way; a backup that does not open changes nothing.
    // spec: web/browser#R199
    #[test]
    fn a_backup_is_restored_as_the_newest_archive() {
        let (_root, site) = setup("restore");
        let vault = vault();
        let quick = |site: &SiteData| {
            site.seal_within(&vault, Duration::ZERO, Duration::ZERO)
                .unwrap()
        };
        site.open(&vault).unwrap();
        fs::write(site.live().join("token"), b"logged in").unwrap();
        quick(&site);
        site.open(&vault).unwrap();
        fs::remove_file(site.live().join("token")).unwrap();
        fs::write(site.live().join("other"), b"after").unwrap();
        quick(&site);
        // The run after the bad seal: in use, then the owner asks for the backup.
        site.open(&vault).unwrap();
        assert!(!site.live().join("token").exists());
        assert!(site.restore_backup(&vault, 2).is_err(), "no .bak.2");
        let restored = site.restore_backup(&vault, 1).unwrap();
        assert_eq!(restored.files, 1);
        assert!(!site.live().exists() && !site.marker().exists());
        let opened = site.open(&vault).unwrap();
        assert!(opened.notes.is_empty(), "{:?}", opened.notes);
        assert_eq!(fs::read(site.live().join("token")).unwrap(), b"logged in");
        assert!(!site.live().join("other").exists());
        // Undone the same way.
        site.restore_backup(&vault, 1).unwrap();
        site.open(&vault).unwrap();
        assert_eq!(fs::read(site.live().join("other")).unwrap(), b"after");
        assert!(!site.live().join("token").exists());

        // A changed backup is refused and nothing moves.
        let mut bytes = fs::read(site.backup(1)).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(site.backup(1), &bytes).unwrap();
        let archive = fs::read(site.archive()).unwrap();
        assert!(site.restore_backup(&vault, 1).is_err());
        assert_eq!(fs::read(site.archive()).unwrap(), archive);
        assert!(site.live().is_dir() && site.marker().is_file());
        assert!(!site.staging().exists());
    }

    /// Times sealing and opening a store of about 50 MB (56 files, as the probe's
    /// IndexedDB with 50 blobs of 1 MB), then of the same with 100 more sites (356 files).
    /// Prints the numbers.
    #[test]
    #[ignore = "a measurement; run with --ignored --nocapture"]
    fn measure_fifty_megabytes() {
        let (_root, site) = setup("measure");
        let vault = vault();
        site.open(&vault).unwrap();
        fill(site.live(), 10);
        let idb = site.live().join("Origins/abc/abc/IndexedDB/7BDC");
        let mut block = vec![0u8; SEGMENT];
        SystemRandom::new().fill(&mut block).unwrap();
        for i in 0..50 {
            fs::write(idb.join(format!("{i}.blob")), &block).unwrap();
        }
        let report = |site: &SiteData| {
            // The seal alone, without the wait for the files to hold still.
            let sealed = site
                .seal_within(&vault, Duration::ZERO, Duration::ZERO)
                .unwrap();
            let opened = site.open(&vault).unwrap();
            println!(
                "seal: {} files, {} bytes, archive {} bytes, {:?}; open: {} files, {:?}",
                sealed.files,
                sealed.bytes,
                sealed.archive_bytes,
                sealed.elapsed,
                opened.files,
                opened.elapsed
            );
        };
        report(&site);
        // And 100 more sites, each with local storage (a database, its log) and an origin
        // file, as many sites visited once leave.
        for i in 0..100 {
            let origin = site.live().join(format!("Origins/o{i}/o{i}/LocalStorage"));
            fs::create_dir_all(&origin).unwrap();
            fs::write(origin.join("localstorage.sqlite3"), vec![1u8; 4096]).unwrap();
            fs::write(origin.join("localstorage.sqlite3-wal"), vec![2u8; 20632]).unwrap();
            fs::write(origin.join("../origin"), b"https://site.example").unwrap();
        }
        report(&site);
    }

    /// A seal and a restore count the origins they hold, by WebKit's hashed directories,
    /// and say nothing of which: the set prints as a count, and the note a seal leaves
    /// beside the archive holds counts only (spec/shell/app.md#R120).
    // spec: shell/app#R120
    #[test]
    fn seals_and_restores_count_origins_and_leave_a_note_without_names() {
        let (_root, site) = setup("origins");
        let vault = vault();
        site.open(&vault).unwrap();
        fill(site.live(), 10);
        let other = site.live().join("Origins/def/def/LocalStorage");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("localstorage.sqlite3"), b"x").unwrap();
        let sealed = site
            .seal_within(&vault, Duration::ZERO, Duration::ZERO)
            .unwrap();
        assert_eq!(sealed.origins.len(), 2);
        assert!(!sealed.backup, "no archive before the first seal");
        let shown = format!("{:?}", sealed.origins);
        assert_eq!(shown, "OriginSet(2 origins)");
        assert!(!shown.contains("abc") && !shown.contains("arcade"));
        site.note_seal("sealed: 9 files, origins 2").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(site.last_seal_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // The next start restores both and tells the last seal's note.
        let opened = site.open(&vault).unwrap();
        assert_eq!(opened.origins.len(), 2);
        assert_eq!(
            opened.last_seal.as_deref(),
            Some("sealed: 9 files, origins 2")
        );
        // One site's data goes: the next seal holds one origin fewer, and keeps a backup.
        fs::remove_dir_all(site.live().join("Origins/def")).unwrap();
        let sealed = site
            .seal_within(&vault, Duration::ZERO, Duration::ZERO)
            .unwrap();
        assert!(sealed.backup);
        assert_eq!(opened.origins.delta(&sealed.origins), (1, 0));
        // A profile not saved loses its note too.
        site.open(&vault).unwrap();
        site.discard().unwrap();
        assert!(site.last_seal().is_none());
    }
}
