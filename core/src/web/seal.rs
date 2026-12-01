//! The web files whose integrity matters: the enabled extensions with what they were
//! granted, and the permissions granted to sites (SEC-0066). A process of the owner that
//! could add a line to either would have edom load an extension of its choosing into every
//! page, or give a site the camera, with no question asked. So in the owner's run both are
//! sealed by the host with a tag under the cookie key ([`FileSeal`]), and one whose tag does
//! not hold, or that is older than the last one written, is not used: what it granted is
//! asked again.
//!
//! The key arrives after the editor starts (the Keychain may ask the owner), so the host
//! first says the seal is coming ([`Editor::web_files_wait_for_seal`]); until it comes the
//! files are neither read nor written, and grants made meanwhile are kept and written
//! when it does. A run without a web directory, and the tests, have no seal: they read the
//! web files as they are, but never the grants or the trusted directories, which such a
//! run keeps in memory ([`Editor::owner_files_unsealed_off`],
//! spec/security/grants-trust.md#R43).

use std::path::Path;
use std::sync::Arc;

use crate::editor::Editor;

/// Seals and opens files with a tag the host keeps the key to.
pub trait FileSeal: Send + Sync {
    /// `body` with its tag, and the generation it is sealed as.
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64);
    /// The file sealed as `generation` was written.
    fn written(&self, purpose: &str, generation: u64);
    /// The body of a sealed file, if its tag holds and it is the newest.
    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String>;
    /// [`FileSeal::open`] for a file that was sealed from the start (the grants, the
    /// trusted directories, the init file's hash, the certificates): one with no tag MUST
    /// be refused even if none was ever written. There is no default: a seal whose `open`
    /// takes an untagged file before the first write would otherwise take a planted
    /// grants file (spec/security/grants-trust.md#R18).
    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String>;
    /// `body` encrypted for `purpose` as the cookie jars are, and the generation it is
    /// encrypted as (passed to [`FileSeal::encrypted_written`] once it is on disk), for a
    /// file whose content is private (the history, spec/web/browser-security.md#R48). A
    /// seal that cannot encrypt says so; nothing is then written.
    fn encrypt(&self, purpose: &str, body: &[u8]) -> Result<(Vec<u8>, u64), String> {
        let _ = (purpose, body);
        Err("this seal does not encrypt".to_owned())
    }
    /// The file encrypted as `generation` was written: an older copy is refused from now
    /// on.
    fn encrypted_written(&self, purpose: &str, generation: u64) {
        let _ = (purpose, generation);
    }
    /// The body of a file [`FileSeal::encrypt`] made for `purpose`, if it opens and is
    /// not older than the last one written.
    fn decrypt(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let _ = (purpose, bytes);
        Err("this seal does not encrypt".to_owned())
    }
    /// [`FileSeal::decrypt`] of a file that may be older than the last one written: an
    /// older copy the owner asked for by name (a history moved aside,
    /// spec/web/browser-security.md#R51). It must still open with this key.
    fn decrypt_older(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.decrypt(purpose, bytes)
    }
    /// Whether an encrypted file of `purpose` was ever written with this key: a plain
    /// file of older builds is then not taken in its place (it is taken once, before).
    fn encrypted_ever(&self, purpose: &str) -> bool {
        let _ = purpose;
        false
    }
}

/// Where the seal is.
#[derive(Default, Clone)]
pub(crate) enum Seal {
    /// None in this run: files are read and written as they are.
    #[default]
    Off,
    /// Coming: files are not read or written yet.
    Waiting,
    Ready(Arc<dyn FileSeal>),
    /// It will not come (the key was refused): files are not read or written this run.
    Unavailable(String),
}

impl std::fmt::Debug for Seal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Seal::Off => f.write_str("Off"),
            Seal::Waiting => f.write_str("Waiting"),
            Seal::Ready(_) => f.write_str("Ready"),
            Seal::Unavailable(why) => write!(f, "Unavailable({why:?})"),
        }
    }
}

/// The purpose of the extensions file, in its tag.
pub(crate) const EXTENSIONS: &str = "web-extensions";
/// The purpose of the permissions file, in its tag.
pub(crate) const PERMISSIONS: &str = "web-permissions";
/// The purpose of the history file, in its encryption (spec/web/browser-security.md#R48).
pub(crate) const HISTORY: &str = "history";

impl Editor {
    /// The host is getting the key that seals the web files: read and write none of them
    /// until [`Editor::set_web_file_seal`].
    pub fn web_files_wait_for_seal(&mut self) {
        self.browser.web.seal = Seal::Waiting;
    }

    /// The seal of the web files, or why there is none this run. With a seal, the files
    /// are read (what was granted while waiting is kept as well, and written) and the
    /// enabled extensions that were found are started.
    pub fn set_web_file_seal(&mut self, seal: Result<Arc<dyn FileSeal>, String>) {
        match seal {
            Ok(seal) => {
                self.browser.web.seal = Seal::Ready(seal);
                self.web_extensions_file_unsealed();
                self.web_permissions_file_unsealed();
            }
            Err(why) => {
                self.browser.web.seal = Seal::Unavailable(why);
            }
        }
        self.trust_file_unsealed();
        self.library_approvals_unsealed();
        self.grants_file_unsealed();
        self.init_file_unsealed();
        self.web_certificates_unsealed();
        self.history_file_unsealed();
    }

    /// Whether this run has no seal at all ([`Seal::Off`]): then the files of what the
    /// owner allowed (the grants, the trusted directories) are neither read nor written,
    /// since nothing tells a planted plain file from edom's own; what is granted and trusted
    /// is kept until edom quits. Said once (spec/security/grants-trust.md#R43).
    pub(crate) fn owner_files_unsealed_off(&mut self) -> bool {
        if !matches!(self.browser.web.seal, Seal::Off) {
            return false;
        }
        if !self.browser.web.no_seal_said {
            self.browser.web.no_seal_said = true;
            self.set_message(
                "The grants and the trusted directories are kept until edom quits: this run \
                 has no key to check them",
            );
        }
        true
    }

    /// Whether the seal is decided for this run: none, here, or refused. Not while it is
    /// coming.
    pub(crate) fn web_seal_settled(&self) -> bool {
        !matches!(self.browser.web.seal, Seal::Waiting)
    }

    /// [`Editor::read_sealed`] for a file sealed from its first write: with a seal, one
    /// with no tag is not used ([`FileSeal::open_new`]).
    pub(crate) fn read_sealed_new(
        &mut self,
        file: &Path,
        purpose: &str,
        limit: u64,
        what: &str,
    ) -> Option<String> {
        let seal = match &self.browser.web.seal {
            Seal::Waiting | Seal::Unavailable(_) => return None,
            Seal::Off => None,
            Seal::Ready(seal) => Some(seal.clone()),
        };
        let bytes = self.broker.files().read(file, limit).ok()?;
        let Some(seal) = seal else {
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        };
        match seal.open_new(purpose, &bytes) {
            Ok(body) => Some(String::from_utf8_lossy(&body).into_owned()),
            Err(why) => {
                self.set_message(format!(
                    "The {what} in {} were not used: {why}",
                    file.display()
                ));
                None
            }
        }
    }

    /// The text of `file`, sealed for `purpose` from its first write, for the files of what
    /// the owner allowed: `Ok(None)` when there is none (or the seal is coming or refused,
    /// when nothing is read), `Err(why)` for every other failure, the read's included (too
    /// large, not a file, refused), a tag that does not hold, and a body that is not UTF-8
    /// (spec/security/grants-trust.md#R44, R45). With no seal it reads nothing
    /// ([`Editor::owner_files_unsealed_off`]).
    pub(crate) fn read_sealed_strict(
        &mut self,
        file: &Path,
        purpose: &str,
        limit: u64,
    ) -> Result<Option<String>, String> {
        let seal = match &self.browser.web.seal {
            Seal::Ready(seal) => seal.clone(),
            _ => return Ok(None),
        };
        let bytes = match self.broker.files().read(file, limit) {
            Ok(bytes) => bytes,
            Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let body = seal.open_new(purpose, &bytes)?;
        String::from_utf8(body)
            .map(Some)
            .map_err(|_| "it is not UTF-8 text".to_owned())
    }

    /// The text of `file` sealed for `purpose`, for a file that older builds wrote plain
    /// (the trusted directories): `Ok(None)` when there is no file, `Ok(Some((text,
    /// plain)))` when it opens, `plain` when it had no tag and was taken because no sealed
    /// file of `purpose` was ever written ([`FileSeal::open`]): the caller seals it at
    /// once, so that a plain file is never taken again, and shows the owner what it said.
    /// Not to be called while the seal is coming.
    pub(crate) fn read_sealed_once_plain(
        &mut self,
        file: &Path,
        purpose: &str,
        limit: u64,
    ) -> Result<Option<(String, bool)>, String> {
        let seal = match &self.browser.web.seal {
            Seal::Waiting => return Err("the key is not read yet".to_owned()),
            Seal::Unavailable(why) => return Err(format!("there is no key this run ({why})")),
            Seal::Off => None,
            Seal::Ready(seal) => Some(seal.clone()),
        };
        let bytes = match self.broker.files().read(file, limit) {
            Ok(bytes) => bytes,
            Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let Some(seal) = seal else {
            return Ok(Some((String::from_utf8_lossy(&bytes).into_owned(), false)));
        };
        let body = seal.open(purpose, &bytes)?;
        // A sealed file always has its tag line after the body.
        let plain = body.len() == bytes.len();
        // Never read with replacement characters (spec/security/grants-trust.md#R45).
        let text = String::from_utf8(body).map_err(|_| "it is not UTF-8 text".to_owned())?;
        Ok(Some((text, plain)))
    }

    /// Where the seal is now, for the history (spec/web/browser-security.md#R48).
    pub(crate) fn web_seal_state(&self) -> Seal {
        self.browser.web.seal.clone()
    }

    /// Whether files sealed with the seal are written sealed in this run (it is here).
    pub(crate) fn web_seal_ready(&self) -> bool {
        matches!(self.browser.web.seal, Seal::Ready(_))
    }

    /// Whether this run should have a seal and will not (the key was refused): its files
    /// are neither read nor written, and left as they are.
    pub(crate) fn web_seal_unavailable(&self) -> bool {
        matches!(self.browser.web.seal, Seal::Unavailable(_))
    }

    /// The text of `file` sealed for `purpose`, as the seal allows: `None` if there is
    /// none, it does not open (said in the echo area as `what` "were not read"), or the
    /// seal is not here.
    pub(crate) fn read_sealed(
        &mut self,
        file: &Path,
        purpose: &str,
        limit: u64,
        what: &str,
    ) -> Option<String> {
        let seal = match &self.browser.web.seal {
            Seal::Waiting | Seal::Unavailable(_) => return None,
            Seal::Off => None,
            Seal::Ready(seal) => Some(seal.clone()),
        };
        let bytes = self.broker.files().read(file, limit).ok()?;
        let Some(seal) = seal else {
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        };
        // Strictly, as the grants are: a plain file planted where none sealed was ever
        // written would otherwise be taken, and enable an extension of any team for every
        // site, or give a site the camera (spec/web/browser-security.md#R89).
        match seal.open_new(purpose, &bytes) {
            Ok(body) => Some(String::from_utf8_lossy(&body).into_owned()),
            Err(why) => {
                self.set_message(format!(
                    "The {what} in {} were not used: {why}. They are asked again",
                    file.display()
                ));
                None
            }
        }
    }

    /// Write `text` to `file`, sealed for `purpose` if there is a seal. Waiting for the
    /// seal, nothing is written (it is written when the seal comes); without one in a run
    /// that should have one, nothing is written and the reason is returned.
    pub(crate) fn write_sealed(
        &mut self,
        file: &Path,
        purpose: &str,
        text: &str,
    ) -> Result<(), String> {
        let seal = match &self.browser.web.seal {
            Seal::Waiting => return Ok(()),
            Seal::Unavailable(why) => return Err(format!("there is no key this run ({why})")),
            Seal::Off => None,
            Seal::Ready(seal) => Some(seal.clone()),
        };
        if let Some(dir) = file.parent() {
            let _ = self.broker.files().create_dir_all(dir);
        }
        match seal {
            None => self
                .broker
                .files()
                .write_private_here(file, text.as_bytes())
                .map_err(|error| error.to_string()),
            Some(seal) => {
                let (bytes, generation) = seal.seal(purpose, text.as_bytes());
                self.broker
                    .files()
                    .write_private_here(file, &bytes)
                    .map_err(|error| error.to_string())?;
                seal.written(purpose, generation);
                Ok(())
            }
        }
    }
}
