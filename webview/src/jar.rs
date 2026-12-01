//! The cookie jar edom keeps for each profile, sealed at rest (WV-0024, WV-0026,
//! SEC-0062 to SEC-0066), and the [`Vault`] that holds the key to it.
//!
//! Web views keep their cookies in memory (`nonPersistentDataStore`); what survives a
//! restart is what edom writes here. A jar is one file per profile:
//!
//! ```text
//! "edom-jar"  2 (1 byte)  generation (8 bytes, big-endian)  nonce (12 bytes)  AES-256-GCM ciphertext and tag
//! ```
//!
//! The additional authenticated data is the magic, the version, the purpose (`cookies`),
//! the profile's name and the generation, so a jar moved to another profile, or changed by
//! one bit, does not open. The generation counts the saves of that profile; the newest one
//! is kept with the key, so an older copy of a jar put back in place is refused (A-23). The
//! plain text is a header line and one cookie a line, fields separated by tabs and escaped.
//! Version 1 (no generation) is still read, once, until the profile is saved again.
//!
//! The 256-bit key comes from a [`KeyStore`]: the macOS Keychain in the application
//! (`mac::Keychain`), [`MemoryKeyStore`] in tests. The keys actually used are derived from
//! it with HMAC-SHA-256 under fixed labels: one for the jars, one for the tags of the
//! files whose integrity matters ([`Vault::seal_file`]), one for the key check file
//! ([`KEY_CHECK_FILE`]). Everything here is safe Rust; the cryptography is `ring`'s.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroize;

/// What a jar file starts with.
pub const MAGIC: &[u8; 8] = b"edom-jar";
/// The version of the jar format this build writes.
pub const VERSION: u8 = 2;
/// The first version, without a generation; read, never written.
const VERSION_1: u8 = 1;
/// The first line of the plain text.
const HEADER: &str = "edom cookies 1";
/// The name of a profile's jar in its directory.
pub const JAR_FILE: &str = "cookies.jar";
/// What a jar that did not open is renamed to.
pub const BAD_JAR_FILE: &str = "cookies.jar.bad";
/// The file in the jars' directory that says which key sealed them: an HMAC of a fixed
/// label under the key. Not secret; a key that does not match it is refused.
pub const KEY_CHECK_FILE: &str = "key-check";
/// The first line of [`KEY_CHECK_FILE`].
const KEY_CHECK_MAGIC: &str = "edom-key-check 1";
/// The first line of the state kept with the key.
const STATE_MAGIC: &str = "edom-state 1";
/// What starts the last line of a file sealed with [`Vault::seal_file`].
const TAG_PREFIX: &[u8] = b"edom-tag\t";
/// The length of a key, in bytes.
pub const KEY_LEN: usize = 32;
/// A jar larger than this is not read.
const JAR_LIMIT: u64 = 64 * 1024 * 1024;
/// The header of a jar of [`VERSION`]: magic, version, generation, nonce.
const HEAD_LEN: usize = 8 + 1 + 8 + NONCE_LEN;

/// A cookie as a store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// As the store has it: a leading dot means the domain and its subdomains.
    pub domain: String,
    pub path: String,
    /// When it expires, in seconds since 1970; `None` for a session cookie.
    pub expires: Option<i64>,
    /// When it was made, in seconds since 1970, if known.
    pub created: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
}

/// A cookie's `SameSite` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SameSite {
    /// None given.
    #[default]
    Unset,
    Lax,
    Strict,
}

impl Cookie {
    /// What makes two cookies the same cookie in a store.
    pub fn identity(&self) -> (&str, &str, &str) {
        (self.domain.as_str(), self.path.as_str(), self.name.as_str())
    }

    /// Whether it has expired at `now` (seconds since 1970).
    pub fn expired(&self, now: i64) -> bool {
        self.expires.is_some_and(|at| at <= now)
    }
}

/// The time now, in seconds since 1970.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

// ----- the key ------------------------------------------------------------------------------

/// A 256-bit key. Its bytes are overwritten when it is dropped, and it never prints.
#[derive(Clone)]
pub struct Key([u8; KEY_LEN]);

impl Key {
    /// A new random key from the system's generator.
    pub fn generate() -> Result<Key, String> {
        let mut bytes = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "the system's random generator failed".to_owned())?;
        Ok(Key(bytes))
    }

    /// A key of exactly [`KEY_LEN`] bytes.
    pub fn from_bytes(bytes: &[u8]) -> Option<Key> {
        let bytes: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(Key(bytes))
    }

    /// A key written as 64 hexadecimal digits (`--web-test-key`).
    pub fn from_hex(text: &str) -> Option<Key> {
        let text = text.trim();
        if text.len() != KEY_LEN * 2 {
            return None;
        }
        let mut bytes = unhex(text)?;
        let key = Key::from_bytes(&bytes);
        bytes.zeroize();
        key
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// A key for one purpose: HMAC-SHA-256 of `label` under this one.
    pub(crate) fn derive(&self, label: &str) -> Key {
        self.derive_bytes(label.as_bytes())
    }

    /// A key for one purpose named by bytes (a label and a salt, say).
    pub(crate) fn derive_bytes(&self, input: &[u8]) -> Key {
        let tag = hmac::sign(&self.hmac(), input);
        Key::from_bytes(tag.as_ref()).expect("SHA-256 is 32 bytes")
    }

    fn hmac(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, &self.0)
    }

    pub(crate) fn aead(&self) -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &self.0).expect("a 256-bit key"))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Where a key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// Made in this call: nobody else can have known it.
    Made,
    /// It was there already.
    Found,
    /// Given for a test (`--web-test-key`).
    Given,
}

/// What a [`KeyStore`] gives: the key, where it came from, and the state kept with it
/// ([`KeyStore::write_state`]; empty if none).
pub struct Obtained {
    pub key: Key,
    pub origin: KeyOrigin,
    pub state: Vec<u8>,
}

/// Where the jars' key is kept.
pub trait KeyStore: Send + Sync {
    /// The key, made and stored first if there is none. An error (the owner refused, the
    /// store cannot be reached, the item is not edom's) is never answered with a new key: a
    /// new key would make the jars that exist unreadable.
    fn key(&self) -> Result<Obtained, String>;

    /// Keep `state` with `key`, replacing the state kept before. The key itself does not
    /// change; a store whose key is not `key` refuses.
    fn write_state(&self, key: &Key, state: &[u8]) -> Result<(), String>;
}

/// A key store in memory, for tests: a key made on first use, or the one given.
#[derive(Debug, Default)]
pub struct MemoryKeyStore {
    item: Mutex<Option<(Key, Vec<u8>)>>,
    given: bool,
    /// Answer every request for the key with this error.
    pub refuse: Option<String>,
    /// Answer every [`KeyStore::write_state`] with this error.
    pub refuse_state: Option<String>,
}

impl MemoryKeyStore {
    /// A store holding `key`, as given for a test.
    pub fn with_key(key: Key) -> MemoryKeyStore {
        MemoryKeyStore {
            item: Mutex::new(Some((key, Vec::new()))),
            given: true,
            ..MemoryKeyStore::default()
        }
    }

    /// A store holding `key` and `state`, as if found there (made by someone else).
    pub fn found(key: Key, state: Vec<u8>) -> MemoryKeyStore {
        MemoryKeyStore {
            item: Mutex::new(Some((key, state))),
            ..MemoryKeyStore::default()
        }
    }

    /// A store that answers every request with `why`.
    pub fn refusing(why: impl Into<String>) -> MemoryKeyStore {
        MemoryKeyStore {
            refuse: Some(why.into()),
            ..MemoryKeyStore::default()
        }
    }

    /// The state kept with the key now.
    pub fn state(&self) -> Vec<u8> {
        let item = self.item.lock().unwrap_or_else(|e| e.into_inner());
        item.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
    }
}

impl KeyStore for MemoryKeyStore {
    fn key(&self) -> Result<Obtained, String> {
        if let Some(why) = &self.refuse {
            return Err(why.clone());
        }
        let mut item = self.item.lock().unwrap_or_else(|e| e.into_inner());
        let origin = match &*item {
            None => {
                *item = Some((Key::generate()?, Vec::new()));
                KeyOrigin::Made
            }
            Some(_) if self.given => KeyOrigin::Given,
            Some(_) => KeyOrigin::Found,
        };
        let (key, state) = item.clone().expect("made above");
        Ok(Obtained { key, origin, state })
    }

    fn write_state(&self, key: &Key, state: &[u8]) -> Result<(), String> {
        if let Some(why) = &self.refuse_state {
            return Err(why.clone());
        }
        let mut item = self.item.lock().unwrap_or_else(|e| e.into_inner());
        match item.as_mut() {
            Some((have, kept)) if have.bytes() == key.bytes() => {
                *kept = state.to_vec();
                Ok(())
            }
            _ => Err("the store holds another key".to_owned()),
        }
    }
}

// ----- the vault ----------------------------------------------------------------------------

/// The generations kept with the key: for each jar (`jar:<profile>`) and each sealed file
/// (`file:<purpose>`), the newest one edom wrote.
fn encode_state(generations: &BTreeMap<String, u64>) -> Vec<u8> {
    let mut text = format!("{STATE_MAGIC}\n");
    for (name, generation) in generations {
        text.push_str(&format!("{name}\t{generation}\n"));
    }
    text.into_bytes()
}

fn decode_state(state: &[u8]) -> BTreeMap<String, u64> {
    let text = String::from_utf8_lossy(state);
    let mut lines = text.lines();
    if lines.next() != Some(STATE_MAGIC) {
        return BTreeMap::new();
    }
    lines
        .filter_map(|line| {
            let (name, generation) = line.split_once('\t')?;
            Some((name.to_owned(), generation.parse().ok()?))
        })
        .collect()
}

/// The name of a profile's jar among the generations.
fn jar_name(profile: &str) -> String {
    format!("jar:{profile}")
}

/// The name of a sealed file among the generations.
fn file_name(purpose: &str) -> String {
    format!("file:{purpose}")
}

/// The name of an encrypted file among the generations.
fn secret_name(purpose: &str) -> String {
    format!("secret:{purpose}")
}

/// What a file encrypted with [`Vault::encrypt_file`] starts with.
pub const SECRET_MAGIC: &[u8; 11] = b"edom-secret";
/// The version of [`SECRET_MAGIC`]'s format this build writes and reads.
const SECRET_VERSION: u8 = 1;
/// The header of an encrypted file: magic, version, generation, nonce.
const SECRET_HEAD_LEN: usize = SECRET_MAGIC.len() + 1 + 8 + NONCE_LEN;

struct VaultState {
    generations: BTreeMap<String, u64>,
    /// Why the generations could not be kept with the key, once; said by
    /// [`Vault::take_notes`].
    notes: Vec<String>,
    /// Whether a failure to keep them was said already.
    failed: bool,
}

/// The key of a run, with what it guards: the jars ([`Jars`]), the files sealed with
/// [`Vault::seal_file`], and the generations that tell a current file from an older copy.
/// Shared by the threads that read and write them.
pub struct Vault {
    jar_key: Key,
    tag_key: Key,
    /// The key of the files kept secret as the jars are ([`Vault::encrypt_file`]).
    secret_key: Key,
    master: Key,
    store: Arc<dyn KeyStore>,
    state: Mutex<VaultState>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Vault(..)")
    }
}

/// Why a jar or a file did not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JarError {
    /// It is not a jar of this format, or of a newer version.
    Format(String),
    /// It did not authenticate: another key, another profile, or changed.
    Tampered,
    /// It authenticated, but edom has written a newer one since: an older copy was put
    /// back (A-23).
    RolledBack { found: u64, newest: u64 },
    /// It could not be read or written.
    Io(String),
    /// It is a jar of a newer edom (its version): left as it is, never set aside or written
    /// over (spec/web/browser.md#R194).
    Newer(u8),
}

impl std::fmt::Display for JarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JarError::Format(why) => write!(f, "not a cookie jar: {why}"),
            JarError::Newer(version) => write!(
                f,
                "it is of a newer edom (version {version}; this build reads {VERSION_1} and {VERSION})"
            ),
            JarError::Tampered => {
                f.write_str("it does not open with this key (changed, or of another profile)")
            }
            JarError::RolledBack { found, newest } => write!(
                f,
                "it is an older copy (save {found}; edom last wrote save {newest}), put back \
                 by something other than edom"
            ),
            JarError::Io(why) => f.write_str(why),
        }
    }
}

impl Vault {
    fn new(master: Key, store: Arc<dyn KeyStore>, state: &[u8]) -> Vault {
        Vault {
            jar_key: master.derive("edom jar key 2"),
            tag_key: master.derive("edom file tag key 1"),
            secret_key: master.derive("edom secret file key 1"),
            master,
            store,
            state: Mutex::new(VaultState {
                generations: decode_state(state),
                notes: Vec::new(),
                failed: false,
            }),
        }
    }

    /// A vault for `key` with no store behind it (tests, tools): the generations are kept
    /// in memory only.
    pub fn in_memory(key: Key) -> Vault {
        let store = Arc::new(MemoryKeyStore::with_key(key.clone()));
        Vault::new(key, store, &[])
    }

    /// Get the key from `store` and check it against the jars' directory `root`
    /// ([`KEY_CHECK_FILE`]): a key that is not the one the jars there were sealed with is
    /// refused, and so is a key edom did not make when nothing says it ever used it (A-14).
    /// Returns the vault and what to tell the owner.
    pub fn open(store: Arc<dyn KeyStore>, root: &Path) -> Result<(Vault, Vec<String>), String> {
        let Obtained { key, origin, state } = store.key()?;
        let vault = Vault::new(key, store, &state);
        let mut notes = Vec::new();
        let check = root.join(KEY_CHECK_FILE);
        let expected = vault.key_check();
        match fs::read(&check) {
            Ok(found) => {
                // Not a secret: a plain comparison will do.
                if found != expected.as_bytes() {
                    return Err(format!(
                        "the key in the Keychain is not the one the cookie jars in {} were \
                         sealed with (its item was changed or replaced by another program); \
                         nothing is read or saved",
                        root.display()
                    ));
                }
                return Ok((vault, notes));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", check.display())),
        }
        if origin == KeyOrigin::Found && vault.lock().generations.is_empty() {
            let jars = jar_files(root);
            if jars.is_empty() {
                return Err(
                    "edom has no record of making the Keychain item that holds the cookie \
                     key (another program may have made it, with a key it knows); nothing \
                     is saved. If you did not make it, delete it in Keychain Access \
                     (\"edom Safe Storage\"): edom makes a new one at the next start"
                        .to_owned(),
                );
            }
            if !jars
                .iter()
                .any(|(profile, path)| vault.opens(profile, path))
            {
                return Err(format!(
                    "none of the cookie jars in {} opens with the key in the Keychain (its \
                     item was changed or replaced by another program); nothing is read or \
                     saved",
                    root.display()
                ));
            }
        }
        if let Err(error) =
            private_dir(root).and_then(|()| write_private(&check, expected.as_bytes()))
        {
            notes.push(format!("The key check was not written: {error}"));
        }
        Ok((vault, notes))
    }

    /// A key for one purpose of another module, derived from the key itself under
    /// `label` (the site data archives, `sitedata.rs`). Labels are never reused.
    pub(crate) fn derive(&self, label: &str) -> Key {
        self.master.derive(label)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VaultState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The text of [`KEY_CHECK_FILE`] for this key.
    fn key_check(&self) -> String {
        let check = self.master.derive("edom key check 1");
        format!("{KEY_CHECK_MAGIC}\n{}\n", hex(check.bytes()))
    }

    /// Whether the jar at `path` opens for `profile` with this key.
    fn opens(&self, profile: &str, path: &Path) -> bool {
        fs::read(path).is_ok_and(|sealed| open_jar(self, profile, &sealed).is_ok())
    }

    /// The newest generation of `name` edom wrote, or saw: 0 if none.
    pub(crate) fn generation(&self, name: &str) -> u64 {
        self.lock().generations.get(name).copied().unwrap_or(0)
    }

    /// The newest save of `profile`'s jar that edom knows of: 0 if it was never saved by
    /// a build that counts them.
    pub fn jar_generation(&self, profile: &str) -> u64 {
        self.generation(&jar_name(profile))
    }

    /// A generation of `name` was read: later ones must be newer. Kept in memory only.
    pub(crate) fn saw(&self, name: &str, generation: u64) {
        let mut state = self.lock();
        let have = state.generations.entry(name.to_owned()).or_insert(0);
        *have = (*have).max(generation);
    }

    /// Generation `generation` of `name` was written: keep it with the key, so that an
    /// older copy is refused from now on. A store that cannot keep it is said once; the
    /// file is written all the same (a newer file than the record is accepted).
    pub(crate) fn wrote(&self, name: &str, generation: u64) {
        let mut state = self.lock();
        let have = state.generations.entry(name.to_owned()).or_insert(0);
        *have = (*have).max(generation);
        let encoded = encode_state(&state.generations);
        match self.store.write_state(&self.master, &encoded) {
            Ok(()) => state.failed = false,
            Err(why) if !state.failed => {
                state.failed = true;
                state.notes.push(format!(
                    "The newest save was not recorded in the Keychain ({why}); an older \
                     copy of a jar could be put back unnoticed until it is"
                ));
            }
            Err(_) => {}
        }
    }

    /// What went wrong since the last call, for the echo area.
    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().notes)
    }

    /// What a file's tag is computed over: a label, the purpose, the generation and the
    /// body.
    fn tagged(purpose: &str, generation: u64, body: &[u8]) -> Vec<u8> {
        let mut input = Vec::with_capacity(body.len() + purpose.len() + 24);
        input.extend_from_slice(b"edom-file 1\0");
        input.extend_from_slice(purpose.as_bytes());
        input.push(0);
        input.extend_from_slice(&generation.to_be_bytes());
        input.extend_from_slice(body);
        input
    }

    /// `body` with a last line that authenticates it as the newest file of `purpose`
    /// (`edom-tag`, the generation, an HMAC). Returns the bytes and the generation, which
    /// is passed to [`Vault::file_written`] once the file is on disk.
    pub fn seal_file(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        let generation = self.generation(&file_name(purpose)) + 1;
        // The tag line starts a line of its own; the body is tagged as it is stored.
        let mut out = body.to_vec();
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        let tag = hmac::sign(
            &self.tag_key.hmac(),
            &Vault::tagged(purpose, generation, &out),
        );
        out.extend_from_slice(TAG_PREFIX);
        out.extend_from_slice(format!("{generation}\t{}\n", hex(tag.as_ref())).as_bytes());
        (out, generation)
    }

    /// The file sealed by [`Vault::seal_file`] as generation `generation` is written.
    pub fn file_written(&self, purpose: &str, generation: u64) {
        self.wrote(&file_name(purpose), generation);
    }

    /// The body of a file sealed by [`Vault::seal_file`] for `purpose`, if its tag holds
    /// and it is not older than the last one written. A file with no tag is accepted only
    /// while no sealed file of `purpose` was ever written (it predates the tags).
    pub fn open_file(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, true)
    }

    /// [`Vault::open_file`] for a file edom sealed from its first write (the grants, the
    /// trusted directories, the init file's digest, the certificates): one with no tag is
    /// refused even while none of `purpose` was ever written, since no build wrote it
    /// plain in a sealed run.
    pub fn open_new_file(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, false)
    }

    fn open_tagged(
        &self,
        purpose: &str,
        bytes: &[u8],
        untagged_before_any: bool,
    ) -> Result<Vec<u8>, String> {
        let name = file_name(purpose);
        let start = bytes.strip_suffix(b"\n").and_then(|body| {
            let at = body
                .windows(TAG_PREFIX.len() + 1)
                .rposition(|w| w[0] == b'\n' && &w[1..] == TAG_PREFIX)
                .map(|at| at + 1);
            at.or_else(|| body.starts_with(TAG_PREFIX).then_some(0))
        });
        let Some(start) = start else {
            if !untagged_before_any {
                return Err("it has no tag, and edom writes it with one".to_owned());
            }
            if self.generation(&name) == 0 {
                return Ok(bytes.to_vec());
            }
            return Err("it has no tag, and edom wrote it with one".to_owned());
        };
        let line = std::str::from_utf8(&bytes[start + TAG_PREFIX.len()..bytes.len() - 1])
            .map_err(|_| "its tag is not text".to_owned())?;
        let (generation, tag) = line
            .split_once('\t')
            .and_then(|(g, t)| Some((g.parse::<u64>().ok()?, unhex(t)?)))
            .ok_or_else(|| "its tag is not one edom writes".to_owned())?;
        let body = &bytes[..start];
        let input = Vault::tagged(purpose, generation, body);
        if hmac::verify(&self.tag_key.hmac(), &input, &tag).is_err() {
            return Err(
                "its tag does not match: it was changed by something other than edom".to_owned(),
            );
        }
        let newest = self.generation(&name);
        if generation < newest {
            return Err(format!(
                "it is an older copy (save {generation}; edom last wrote save {newest})"
            ));
        }
        self.saw(&name, generation);
        Ok(body.to_vec())
    }
}

impl Vault {
    /// The additional authenticated data of an encrypted file: the magic, the version,
    /// the purpose and the generation, so that a file of another purpose, or an older
    /// one, does not open as this one.
    fn secret_aad(purpose: &str, generation: u64) -> Vec<u8> {
        let mut aad = SECRET_MAGIC.to_vec();
        aad.push(SECRET_VERSION);
        aad.extend_from_slice(purpose.as_bytes());
        aad.push(0);
        aad.extend_from_slice(&generation.to_be_bytes());
        aad
    }

    /// `body` encrypted as the jars are, for a file whose content is the owner's private
    /// record (the browsing history, spec/web/browser-security.md Q8):
    ///
    /// ```text
    /// "edom-secret" 0x01 generation(8 bytes BE) nonce(12) AES-256-GCM(ciphertext+tag)
    /// ```
    ///
    /// under a key derived from the cookie key for this use, with [`Vault::secret_aad`].
    /// Returns the bytes and the generation, passed to [`Vault::secret_written`] once the
    /// file is on disk.
    pub fn encrypt_file(&self, purpose: &str, body: &[u8]) -> Result<(Vec<u8>, u64), String> {
        let generation = self.generation(&secret_name(purpose)) + 1;
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "the system's random generator failed".to_owned())?;
        let mut sealed = body.to_vec();
        if self
            .secret_key
            .aead()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(Vault::secret_aad(purpose, generation)),
                &mut sealed,
            )
            .is_err()
        {
            sealed.zeroize();
            return Err("sealing failed".to_owned());
        }
        let mut out = Vec::with_capacity(SECRET_HEAD_LEN + sealed.len());
        out.extend_from_slice(SECRET_MAGIC);
        out.push(SECRET_VERSION);
        out.extend_from_slice(&generation.to_be_bytes());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok((out, generation))
    }

    /// The file encrypted by [`Vault::encrypt_file`] as `generation` is written: an older
    /// copy is refused from now on.
    pub fn secret_written(&self, purpose: &str, generation: u64) {
        self.wrote(&secret_name(purpose), generation);
    }

    /// Whether a file of `purpose` was ever encrypted and written with this key: a plain
    /// one is then not taken in its place.
    pub fn secret_ever_written(&self, purpose: &str) -> bool {
        self.generation(&secret_name(purpose)) > 0
    }

    /// The body of a file [`Vault::encrypt_file`] made for `purpose`, if it opens with
    /// this key and is not older than the last one written.
    pub fn decrypt_file(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.decrypt_file_of_age(purpose, bytes, false)
    }

    /// [`Vault::decrypt_file`] of a file that may be older than the newest written: an
    /// older copy the owner asked for by name (a history moved aside,
    /// spec/web/browser-security.md#R51). It must still open with this key for `purpose`;
    /// reading it changes nothing of what is known of the newest.
    pub fn decrypt_older_file(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.decrypt_file_of_age(purpose, bytes, true)
    }

    fn decrypt_file_of_age(
        &self,
        purpose: &str,
        bytes: &[u8],
        older: bool,
    ) -> Result<Vec<u8>, String> {
        let Some(rest) = bytes.strip_prefix(SECRET_MAGIC.as_slice()) else {
            return Err("it is not a file edom encrypted".to_owned());
        };
        match rest.first() {
            Some(&SECRET_VERSION) => {}
            Some(&version) if version > SECRET_VERSION => {
                return Err(format!(
                    "it is of a newer edom (version {version}; this build reads \
                     {SECRET_VERSION})"
                ))
            }
            _ => return Err("it is not a file edom encrypted".to_owned()),
        }
        if bytes.len() < SECRET_HEAD_LEN + AES_256_GCM.tag_len() {
            return Err("it is too short".to_owned());
        }
        let at = SECRET_MAGIC.len() + 1;
        let generation = u64::from_be_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
        let nonce: [u8; NONCE_LEN] = bytes[at + 8..SECRET_HEAD_LEN]
            .try_into()
            .expect("the nonce's length");
        let mut body = bytes[SECRET_HEAD_LEN..].to_vec();
        let opened = self
            .secret_key
            .aead()
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(Vault::secret_aad(purpose, generation)),
                &mut body,
            )
            .map(|plain| plain.to_vec());
        body.zeroize();
        let plain = opened.map_err(|_| {
            "it does not open with this key (changed, or of another purpose)".to_owned()
        })?;
        if older {
            return Ok(plain);
        }
        let name = secret_name(purpose);
        let newest = self.generation(&name);
        if generation < newest {
            return Err(format!(
                "it is an older copy (save {generation}; edom last wrote save {newest})"
            ));
        }
        self.saw(&name, generation);
        Ok(plain)
    }
}

/// The profiles' jars under `root`, as (profile, path).
fn jar_files(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path().join(JAR_FILE);
            let profile = entry.file_name().to_str()?.to_owned();
            path.is_file().then_some((profile, path))
        })
        .collect()
}

// ----- sealing ------------------------------------------------------------------------------

fn aad(version: u8, profile: &str, generation: u64) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.push(version);
    aad.extend_from_slice(profile.as_bytes());
    if version != VERSION_1 {
        // The purpose and the generation; the NUL ends the profile's name.
        aad.push(0);
        aad.extend_from_slice(b"cookies");
        aad.push(0);
        aad.extend_from_slice(&generation.to_be_bytes());
    }
    aad
}

/// Seal `plain` as generation `generation` of `profile`'s jar. The nonce is 96 random
/// bits, new for every seal: with at most a few thousand seals a day under one key, a
/// repeat is far less likely than the 2^-32 the standard allows.
pub fn seal_jar(
    vault: &Vault,
    profile: &str,
    generation: u64,
    plain: &[u8],
) -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| "the system's random generator failed".to_owned())?;
    let mut body = plain.to_vec();
    let sealed = vault.jar_key.aead().seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad(VERSION, profile, generation)),
        &mut body,
    );
    if sealed.is_err() {
        body.zeroize();
        return Err("sealing failed".to_owned());
    }
    let mut out = Vec::with_capacity(HEAD_LEN + body.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&generation.to_be_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&body);
    Ok(out)
}

/// Open a jar sealed for `profile`: its generation (0 for version 1) and plain text.
pub fn open_jar(vault: &Vault, profile: &str, sealed: &[u8]) -> Result<(u64, Vec<u8>), JarError> {
    if sealed.len() < MAGIC.len() + 1 || &sealed[..MAGIC.len()] != MAGIC {
        return Err(JarError::Format("no edom-jar header".to_owned()));
    }
    let version = sealed[MAGIC.len()];
    let (key, generation, head) = match version {
        VERSION_1 => (&vault.master, 0, MAGIC.len() + 1 + NONCE_LEN),
        VERSION if sealed.len() >= HEAD_LEN => {
            let at = MAGIC.len() + 1;
            let generation =
                u64::from_be_bytes(sealed[at..at + 8].try_into().expect("eight bytes"));
            (&vault.jar_key, generation, HEAD_LEN)
        }
        VERSION => return Err(JarError::Format("too short".to_owned())),
        other if other > VERSION => return Err(JarError::Newer(other)),
        other => {
            return Err(JarError::Format(format!(
                "version {other} (this build reads {VERSION_1} and {VERSION})"
            )))
        }
    };
    if sealed.len() < head + AES_256_GCM.tag_len() {
        return Err(JarError::Format("too short".to_owned()));
    }
    let nonce: [u8; NONCE_LEN] = sealed[head - NONCE_LEN..head]
        .try_into()
        .expect("the nonce's length");
    let mut body = sealed[head..].to_vec();
    let opened = key
        .aead()
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad(version, profile, generation)),
            &mut body,
        )
        .map(|plain| plain.to_vec());
    body.zeroize();
    opened
        .map(|plain| (generation, plain))
        .map_err(|_| JarError::Tampered)
}

// ----- the plain text -----------------------------------------------------------------------

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            other => return Err(format!("bad escape \\{other:?}")),
        }
    }
    Ok(out)
}

fn time_field(time: Option<i64>) -> String {
    time.map_or_else(|| "-".to_owned(), |t| t.to_string())
}

fn parse_time(text: &str) -> Result<Option<i64>, String> {
    if text == "-" {
        return Ok(None);
    }
    text.parse::<i64>()
        .map(Some)
        .map_err(|_| format!("bad time {text:?}"))
}

/// The plain text of a jar.
pub fn encode(cookies: &[Cookie]) -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    for cookie in cookies {
        for (i, field) in [&cookie.domain, &cookie.path, &cookie.name, &cookie.value]
            .into_iter()
            .enumerate()
        {
            if i > 0 {
                out.push('\t');
            }
            escape(field, &mut out);
        }
        let flags = match (cookie.secure, cookie.http_only) {
            (true, true) => "sh",
            (true, false) => "s",
            (false, true) => "h",
            (false, false) => "-",
        };
        let same_site = match cookie.same_site {
            SameSite::Unset => "-",
            SameSite::Lax => "lax",
            SameSite::Strict => "strict",
        };
        out.push_str(&format!(
            "\t{}\t{}\t{flags}\t{same_site}\n",
            time_field(cookie.expires),
            time_field(cookie.created)
        ));
    }
    out
}

/// Read the plain text of a jar.
pub fn decode(text: &str) -> Result<Vec<Cookie>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err("the header is missing".to_owned());
    }
    let mut cookies = Vec::new();
    for (n, line) in lines.enumerate() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [domain, path, name, value, expires, created, flags, same_site] = fields[..] else {
            return Err(format!("line {} has {} fields, not 8", n + 2, fields.len()));
        };
        cookies.push(Cookie {
            domain: unescape(domain)?,
            path: unescape(path)?,
            name: unescape(name)?,
            value: unescape(value)?,
            expires: parse_time(expires)?,
            created: parse_time(created)?,
            secure: flags.contains('s'),
            http_only: flags.contains('h'),
            same_site: match same_site {
                "lax" => SameSite::Lax,
                "strict" => SameSite::Strict,
                _ => SameSite::Unset,
            },
        });
    }
    Ok(cookies)
}

/// Whether a cookie property named `key` with the text `value` says the cookie is held
/// for one top-level site (partitioned): a key that names a partition (WebKit and
/// CFNetwork name theirs privately, so any key with `partition` in it, in any case) and
/// a value that is not empty. Such a cookie is not written to a jar, which keeps no
/// partition: a save and a restore would make it readable across sites
/// (spec/web/browser-security.md#R26).
pub fn names_a_partition(key: &str, value: &str) -> bool {
    key.to_ascii_lowercase().contains("partition") && !value.trim().is_empty()
}

/// `ours` with the cookies of `theirs` that it does not have, or that were made later than
/// its own of the same identity (when both say when they were made: one of ours that does
/// not say stays). Expired cookies are left out.
pub fn merge(ours: Vec<Cookie>, theirs: Vec<Cookie>, now: i64) -> Vec<Cookie> {
    let mut merged: Vec<Cookie> = Vec::with_capacity(ours.len() + theirs.len());
    for cookie in ours.into_iter().chain(theirs) {
        if cookie.expired(now) {
            continue;
        }
        match merged
            .iter_mut()
            .find(|have| have.identity() == cookie.identity())
        {
            Some(have) => {
                let newer = matches!(
                    (cookie.created, have.created),
                    (Some(theirs), Some(ours)) if theirs > ours
                );
                if newer {
                    *have = cookie;
                }
            }
            None => merged.push(cookie),
        }
    }
    merged
}

// ----- files --------------------------------------------------------------------------------

/// Make `dir` and the directories above it that are missing, and give `dir` itself mode
/// 0700 (also when it was there already).
pub fn private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Write `bytes` to `path` so that a reader sees the old file or the new one: a new file of
/// mode 0600 beside it, made exclusively (a file or link already at that name is not
/// followed or reused), flushed, renamed over it, and the directory flushed.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match options.open(&temp) {
        // Left by a run that stopped half way (or put there): removed, not followed.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(&temp)?;
            options.open(&temp)
        }
        other => other,
    };
    let written = file.and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&temp);
        return written;
    }
    // The rename itself is durable once the directory is.
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// The jars of the profiles, in one directory (`<root>/<profile>/cookies.jar`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jars {
    pub root: PathBuf,
}

/// What [`Jars::load`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub cookies: Vec<Cookie>,
    /// The jar did not open and was renamed to [`BAD_JAR_FILE`]; why.
    pub set_aside: Option<String>,
}

impl Jars {
    pub fn new(root: impl Into<PathBuf>) -> Jars {
        Jars { root: root.into() }
    }

    pub fn dir(&self, profile: &str) -> PathBuf {
        self.root.join(profile)
    }

    pub fn path(&self, profile: &str) -> PathBuf {
        self.dir(profile).join(JAR_FILE)
    }

    /// The cookies of `profile`'s jar; none if it has no jar. A jar that does not open,
    /// or is older than the last one edom wrote, is set aside (kept, renamed) so that the
    /// next save does not destroy what may be the owner's only copy, and the profile starts
    /// empty.
    pub fn load(&self, vault: &Vault, profile: &str) -> Result<Loaded, JarError> {
        let path = self.path(profile);
        let sealed = match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Loaded {
                    cookies: Vec::new(),
                    set_aside: None,
                })
            }
            Err(error) => return Err(JarError::Io(format!("{}: {error}", path.display()))),
            Ok(meta) if !meta.is_file() => Err(JarError::Format("not a plain file".to_owned())),
            Ok(meta) if meta.len() > JAR_LIMIT => Err(JarError::Format("too large".to_owned())),
            Ok(_) => fs::read(&path).map_err(|e| JarError::Io(format!("{}: {e}", path.display()))),
        };
        let opened = sealed.and_then(|sealed| {
            let (generation, mut plain) = open_jar(vault, profile, &sealed)?;
            let newest = vault.jar_generation(profile);
            let decoded = if generation < newest {
                Err(JarError::RolledBack {
                    found: generation,
                    newest,
                })
            } else {
                std::str::from_utf8(&plain)
                    .map_err(|_| JarError::Format("not UTF-8".to_owned()))
                    .and_then(|text| decode(text).map_err(JarError::Format))
            };
            plain.zeroize();
            decoded.map(|cookies| (generation, cookies))
        });
        match opened {
            Ok((generation, cookies)) => {
                vault.saw(&jar_name(profile), generation);
                Ok(Loaded {
                    cookies,
                    set_aside: None,
                })
            }
            // Not read, and not set aside: a newer build's jar is left for it (R194); the
            // shell saves no jar over one it did not read.
            Err(why @ (JarError::Io(_) | JarError::Newer(_))) => Err(why),
            Err(why) => {
                // See spec/web/browser#R172.
                // A second jar set aside never replaces the first: `.bad.1`, `.bad.2`...
                let aside = Self::free_aside(&self.dir(profile));
                fs::rename(&path, &aside)
                    .map_err(|e| JarError::Io(format!("{}: {e}", path.display())))?;
                Ok(Loaded {
                    cookies: Vec::new(),
                    set_aside: Some(why.to_string()),
                })
            }
        }
    }

    /// Where a jar that cannot be read is set aside in `dir`: `cookies.jar.bad`, or the first
    /// of `cookies.jar.bad.1`, `.2`, ... that is not taken.
    fn free_aside(dir: &Path) -> PathBuf {
        let first = dir.join(BAD_JAR_FILE);
        if fs::symlink_metadata(&first).is_err() {
            return first;
        }
        (1..)
            .map(|n| dir.join(format!("{BAD_JAR_FILE}.{n}")))
            .find(|path| fs::symlink_metadata(path).is_err())
            .expect("a free name")
    }

    /// Write `cookies` as `profile`'s jar, the next generation of it, and record that
    /// generation with the key.
    pub fn save(&self, vault: &Vault, profile: &str, cookies: &[Cookie]) -> Result<(), String> {
        let generation = vault.jar_generation(profile) + 1;
        let mut plain = encode(cookies);
        let sealed = seal_jar(vault, profile, generation, plain.as_bytes());
        plain.zeroize();
        let sealed = sealed?;
        // See spec/web/browser#R172.
        // Never one the reader would refuse: the last jar stays.
        if sealed.len() as u64 > JAR_LIMIT {
            return Err("Cookies not saved: too large".to_owned());
        }
        let dir = self.dir(profile);
        private_dir(&self.root)
            .and_then(|()| private_dir(&dir))
            .and_then(|()| write_private(&self.path(profile), &sealed))
            .map_err(|error| format!("{}: {error}", self.path(profile).display()))?;
        vault.wrote(&jar_name(profile), generation);
        Ok(())
    }

    /// Remove `profile`'s jar, if it has one. Returns whether there was one. Its
    /// generation stays recorded, so an old copy put back later is still refused.
    pub fn remove(&self, profile: &str) -> Result<bool, String> {
        match fs::remove_file(self.path(profile)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("{}: {error}", self.path(profile).display())),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn temp_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-jar-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn cookie(domain: &str, name: &str, value: &str) -> Cookie {
        Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
            path: "/".to_owned(),
            expires: Some(now() + 3600),
            created: Some(now()),
            secure: true,
            http_only: false,
            same_site: SameSite::Lax,
        }
    }

    pub(crate) fn vault() -> Vault {
        Vault::in_memory(Key::generate().unwrap())
    }

    /// A jar as version 1 wrote it: the key itself, no generation.
    fn seal_v1(key: &Key, profile: &str, plain: &[u8]) -> Vec<u8> {
        let nonce = [7u8; NONCE_LEN];
        let mut body = plain.to_vec();
        key.aead()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad(VERSION_1, profile, 0)),
                &mut body,
            )
            .unwrap();
        let mut out = MAGIC.to_vec();
        out.push(VERSION_1);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn the_plain_text_round_trips_with_awkward_values() {
        let mut odd = cookie(".example.com", "a\tb", "line\none\\two\r");
        odd.expires = None;
        odd.created = None;
        odd.secure = false;
        odd.http_only = true;
        odd.same_site = SameSite::Unset;
        let mut strict = cookie("bank.example", "s", "é ✓");
        strict.same_site = SameSite::Strict;
        let cookies = vec![odd, strict, cookie("x.test", "", "")];
        assert_eq!(decode(&encode(&cookies)).unwrap(), cookies);
        assert!(decode("something else\n").is_err());
        assert!(decode("edom cookies 1\na\tb\n").is_err());
    }

    #[test]
    fn a_sealed_jar_opens_with_its_key_profile_and_generation_only() {
        let vault = vault();
        let sealed = seal_jar(&vault, "default", 3, b"secret cookie").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"secret"));
        assert_eq!(
            open_jar(&vault, "default", &sealed).unwrap(),
            (3, b"secret cookie".to_vec())
        );
        // Another key, another profile.
        let other = super::tests::vault();
        assert_eq!(
            open_jar(&other, "default", &sealed),
            Err(JarError::Tampered)
        );
        assert_eq!(open_jar(&vault, "work", &sealed), Err(JarError::Tampered));
        // The generation is authenticated: a jar relabelled as newer does not open.
        let mut newer = sealed.clone();
        newer[MAGIC.len() + 1 + 7] = 9;
        assert_eq!(open_jar(&vault, "default", &newer), Err(JarError::Tampered));
        // Two seals of the same text differ (a fresh nonce each time).
        assert_ne!(
            seal_jar(&vault, "default", 3, b"secret cookie").unwrap(),
            sealed
        );
    }

    #[test]
    fn every_changed_byte_is_detected() {
        let vault = vault();
        let sealed = seal_jar(&vault, "default", 1, b"a=1").unwrap();
        for i in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[i] ^= 0x01;
            assert!(open_jar(&vault, "default", &changed).is_err(), "byte {i}");
        }
        assert!(open_jar(&vault, "default", &sealed[..sealed.len() - 1]).is_err());
        let mut longer = sealed.clone();
        longer.push(0);
        assert!(open_jar(&vault, "default", &longer).is_err());
        assert!(matches!(
            open_jar(&vault, "default", b"edom-jar"),
            Err(JarError::Format(_))
        ));
        assert!(matches!(
            open_jar(&vault, "default", b"edom-jar\x02short"),
            Err(JarError::Format(_))
        ));
    }

    #[test]
    fn the_keys_are_derived_apart() {
        let master = Key::generate().unwrap();
        let vault = Vault::in_memory(master.clone());
        let keys = [master.bytes(), vault.jar_key.bytes(), vault.tag_key.bytes()];
        for (i, a) in keys.iter().enumerate() {
            for b in &keys[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert!(!vault.key_check().contains(&hex(master.bytes())));
        assert_eq!(format!("{vault:?}"), "Vault(..)");
    }

    #[test]
    fn keys_from_hex() {
        let hex = "00".repeat(31) + "ff";
        assert_eq!(Key::from_hex(&hex).unwrap().bytes()[31], 0xff);
        assert!(Key::from_hex("abc").is_none());
        assert!(Key::from_hex(&"zz".repeat(32)).is_none());
        assert!(Key::from_hex(&"é".repeat(32)).is_none());
        assert_eq!(format!("{:?}", Key::from_hex(&hex).unwrap()), "Key(..)");
    }

    #[test]
    fn jars_are_saved_private_and_loaded() {
        let root = temp_dir("save");
        let jars = Jars::new(root.join("web"));
        let vault = vault();
        let cookies = vec![cookie(".example.com", "sid", "s3cr3t-value")];
        jars.save(&vault, "default", &cookies).unwrap();
        let bytes = fs::read(jars.path("default")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("s3cr3t"));
        assert!(!String::from_utf8_lossy(&bytes).contains("example.com"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&jars.path("default")), 0o600);
            assert_eq!(mode(&jars.dir("default")), 0o700);
            assert_eq!(mode(&jars.root), 0o700);
        }
        // No temporary file is left beside it.
        let names: Vec<_> = fs::read_dir(jars.dir("default"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(names.len(), 1);
        let loaded = jars.load(&vault, "default").unwrap();
        assert_eq!(loaded.cookies, cookies);
        assert_eq!(loaded.set_aside, None);
        // A profile with no jar is empty.
        assert!(jars.load(&vault, "work").unwrap().cookies.is_empty());
        // A jar copied into another profile does not open there, and is set aside.
        private_dir(&jars.dir("work")).unwrap();
        fs::copy(jars.path("default"), jars.path("work")).unwrap();
        let loaded = jars.load(&vault, "work").unwrap();
        assert!(loaded.cookies.is_empty());
        assert!(loaded.set_aside.is_some());
        assert!(jars.dir("work").join(BAD_JAR_FILE).exists());
        assert!(!jars.path("work").exists());
        assert!(jars.remove("default").unwrap());
        assert!(!jars.remove("default").unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    /// A jar a newer edom wrote is left as it is: not set aside, so that the shell, which
    /// saves no jar over one it did not read, leaves it for that build
    /// (spec/web/browser.md#R194).
    // spec: web/browser#R194
    #[test]
    fn a_newer_builds_jar_is_left_as_it_is() {
        let root = temp_dir("newer");
        let jars = Jars::new(&root);
        let vault = vault();
        jars.save(&vault, "default", &[cookie("a.test", "n", "v")])
            .unwrap();
        let mut bytes = fs::read(jars.path("default")).unwrap();
        bytes[MAGIC.len()] = VERSION + 1;
        fs::write(jars.path("default"), &bytes).unwrap();
        let loaded = jars.load(&vault, "default");
        assert!(
            matches!(loaded, Err(JarError::Newer(v)) if v == VERSION + 1),
            "{loaded:?}"
        );
        assert_eq!(fs::read(jars.path("default")).unwrap(), bytes);
        assert!(!jars.dir("default").join(BAD_JAR_FILE).exists());
        fs::remove_dir_all(root).unwrap();
    }

    // spec: web/browser#R172
    #[test]
    fn a_tampered_jar_is_set_aside_not_overwritten() {
        let root = temp_dir("tamper");
        let jars = Jars::new(&root);
        let vault = vault();
        jars.save(&vault, "default", &[cookie("a.test", "n", "v")])
            .unwrap();
        let mut bytes = fs::read(jars.path("default")).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x80;
        fs::write(jars.path("default"), &bytes).unwrap();
        let loaded = jars.load(&vault, "default").unwrap();
        assert!(loaded.cookies.is_empty());
        assert!(loaded.set_aside.unwrap().contains("does not open"));
        assert_eq!(
            fs::read(jars.dir("default").join(BAD_JAR_FILE)).unwrap(),
            bytes
        );
        fs::remove_dir_all(root).unwrap();
    }

    // spec: web/browser#R172
    #[test]
    fn a_second_jar_set_aside_keeps_the_first() {
        let root = temp_dir("aside-twice");
        let jars = Jars::new(&root);
        let vault = vault();
        for round in 0..2u8 {
            jars.save(&vault, "default", &[cookie("a.test", "n", "v")])
                .unwrap();
            let mut bytes = fs::read(jars.path("default")).unwrap();
            let last = bytes.len() - 1;
            bytes[last] ^= 0x80 | round;
            fs::write(jars.path("default"), &bytes).unwrap();
            assert!(jars.load(&vault, "default").unwrap().set_aside.is_some());
        }
        let dir = jars.dir("default");
        assert!(dir.join(BAD_JAR_FILE).exists());
        assert!(dir.join(format!("{BAD_JAR_FILE}.1")).exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// A-23: an older copy of a jar put back in place is refused, also by the next run,
    /// which learns the newest generation from the key store.
    // spec: web/browser#R172
    #[test]
    fn an_older_copy_of_a_jar_is_refused() {
        let root = temp_dir("rollback");
        let store = Arc::new(MemoryKeyStore::default());
        let (vault, _) = Vault::open(store.clone(), &root).unwrap();
        let jars = Jars::new(&root);
        jars.save(
            &vault,
            "default",
            &[cookie("bank.test", "sid", "logged-out-since")],
        )
        .unwrap();
        let old = fs::read(jars.path("default")).unwrap();
        jars.save(&vault, "default", &[cookie("bank.test", "sid", "now")])
            .unwrap();
        assert_eq!(vault.jar_generation("default"), 2);
        drop(vault);

        fs::write(jars.path("default"), &old).unwrap();
        let (vault, notes) = Vault::open(store.clone(), &root).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let loaded = jars.load(&vault, "default").unwrap();
        assert!(loaded.cookies.is_empty());
        let why = loaded.set_aside.unwrap();
        assert!(
            why.contains("older copy (save 1; edom last wrote save 2)"),
            "{why}"
        );
        // The next save is newer than any before it.
        jars.save(&vault, "default", &[]).unwrap();
        assert_eq!(vault.jar_generation("default"), 3);
        // A removed jar's generation is kept: putting the old one back still fails.
        jars.remove("default").unwrap();
        fs::write(jars.path("default"), &old).unwrap();
        let (vault, _) = Vault::open(store, &root).unwrap();
        assert!(jars.load(&vault, "default").unwrap().set_aside.is_some());
        fs::remove_dir_all(root).unwrap();
    }

    /// A jar of version 1 is read while nothing newer was recorded, and refused after.
    #[test]
    fn version_1_jars_are_read_once() {
        let root = temp_dir("v1");
        let master = Key::generate().unwrap();
        let vault = Vault::in_memory(master.clone());
        let jars = Jars::new(&root);
        let cookies = vec![cookie("a.test", "n", "v")];
        let v1 = seal_v1(&master, "default", encode(&cookies).as_bytes());
        private_dir(&jars.dir("default")).unwrap();
        fs::write(jars.path("default"), &v1).unwrap();
        assert_eq!(jars.load(&vault, "default").unwrap().cookies, cookies);
        jars.save(&vault, "default", &cookies).unwrap();
        assert_eq!(
            fs::read(jars.path("default")).unwrap()[MAGIC.len()],
            VERSION
        );
        fs::write(jars.path("default"), &v1).unwrap();
        let why = jars.load(&vault, "default").unwrap().set_aside.unwrap();
        assert!(why.contains("older copy"), "{why}");
        fs::remove_dir_all(root).unwrap();
    }

    /// A store that cannot keep the generations is said once; the jars are still saved
    /// and read.
    #[test]
    fn a_store_that_cannot_keep_the_generations_is_said_once() {
        let root = temp_dir("state-fails");
        let store = Arc::new(MemoryKeyStore {
            refuse_state: Some("the Keychain is locked".to_owned()),
            ..MemoryKeyStore::default()
        });
        let (vault, _) = Vault::open(store, &root).unwrap();
        let jars = Jars::new(&root);
        jars.save(&vault, "default", &[cookie("a.test", "n", "1")])
            .unwrap();
        jars.save(&vault, "default", &[cookie("a.test", "n", "2")])
            .unwrap();
        let notes = vault.take_notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("the Keychain is locked"));
        assert_eq!(jars.load(&vault, "default").unwrap().cookies[0].value, "2");
        fs::remove_dir_all(root).unwrap();
    }

    /// The key check: a key that is not the one the jars were sealed with is refused, and
    /// so is a key edom found but has no record of (A-14).
    #[test]
    fn a_changed_or_unknown_key_is_refused() {
        let root = temp_dir("key-check");
        let store = Arc::new(MemoryKeyStore::default());
        let (vault, notes) = Vault::open(store.clone(), &root).unwrap();
        assert!(notes.is_empty());
        let check = fs::read_to_string(root.join(KEY_CHECK_FILE)).unwrap();
        assert!(check.starts_with(KEY_CHECK_MAGIC));
        let jars = Jars::new(&root);
        jars.save(&vault, "default", &[cookie("a.test", "n", "v")])
            .unwrap();
        // The same store again: fine.
        assert!(Vault::open(store.clone(), &root).is_ok());

        // Another program wrote another key into the item.
        let replaced = Arc::new(MemoryKeyStore::found(Key::generate().unwrap(), Vec::new()));
        let why = Vault::open(replaced.clone(), &root).unwrap_err();
        assert!(why.contains("not the one the cookie jars"), "{why}");
        // ...and removed the key check as well: the jars do not open with it.
        fs::remove_file(root.join(KEY_CHECK_FILE)).unwrap();
        let why = Vault::open(replaced, &root).unwrap_err();
        assert!(why.contains("none of the cookie jars"), "{why}");

        // The real item, found by a later build with the check gone: the jars open.
        let found = Arc::new(MemoryKeyStore::found(
            Key::from_bytes(vault.master.bytes()).unwrap(),
            Vec::new(),
        ));
        assert!(Vault::open(found, &root).is_ok());
        assert_eq!(
            fs::read_to_string(root.join(KEY_CHECK_FILE)).unwrap(),
            check
        );

        // An item that was there before edom ever ran here, and no jar: refused.
        let fresh = temp_dir("key-squat");
        let squatted = Arc::new(MemoryKeyStore::found(Key::generate().unwrap(), Vec::new()));
        let why = Vault::open(squatted, &fresh).unwrap_err();
        assert!(why.contains("no record of making"), "{why}");
        assert!(!fresh.join(KEY_CHECK_FILE).exists());
        // A key given for a test is taken as made.
        let given = Arc::new(MemoryKeyStore::with_key(Key::generate().unwrap()));
        assert!(Vault::open(given, &fresh).is_ok());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(fresh).unwrap();
    }

    #[test]
    fn sealed_files_open_only_as_written_and_newest() {
        let store = Arc::new(MemoryKeyStore::default());
        let root = temp_dir("files");
        let (vault, _) = Vault::open(store.clone(), &root).unwrap();
        let body = b"edom-extensions 1\nextension\tcom.example\tTEAM\tu\t-\n";
        // Before any sealed file was written, one without a tag is taken (an older build's).
        assert_eq!(vault.open_file("extensions", body).unwrap(), body);
        let (sealed, generation) = vault.seal_file("extensions", body);
        assert_eq!(generation, 1);
        assert!(sealed.starts_with(body));
        assert!(sealed.ends_with(b"\n"));
        vault.file_written("extensions", generation);
        assert_eq!(vault.open_file("extensions", &sealed).unwrap(), body);
        // Not for another purpose; not changed; not without its tag any more.
        assert!(vault.open_file("permissions", &sealed).is_err());
        let mut changed = sealed.clone();
        changed[20] ^= 1;
        assert!(vault
            .open_file("extensions", &changed)
            .unwrap_err()
            .contains("does not match"));
        let mut appended = body.to_vec();
        appended.extend_from_slice(b"extension\tcom.evil\tTEAM\tu\t-\n");
        appended.extend_from_slice(&sealed[body.len()..]);
        assert!(vault.open_file("extensions", &appended).is_err());
        let mut after = sealed.clone();
        after.extend_from_slice(b"extension\tcom.evil\tTEAM\tu\t-\n");
        assert!(vault.open_file("extensions", &after).is_err());
        assert!(vault
            .open_file("extensions", body)
            .unwrap_err()
            .contains("no tag"));
        // An older copy is refused, here and in the next run.
        let (newer, generation) = vault.seal_file("extensions", b"edom-extensions 1\n");
        vault.file_written("extensions", generation);
        assert!(vault
            .open_file("extensions", &sealed)
            .unwrap_err()
            .contains("older copy"));
        let (next, _) = Vault::open(store, &root).unwrap();
        assert!(next.open_file("extensions", &sealed).is_err());
        assert_eq!(
            next.open_file("extensions", &newer).unwrap(),
            b"edom-extensions 1\n"
        );
        // A body without a last newline is stored with one, and opens as stored.
        let (unended, g) = next.seal_file("permissions", b"edom-permissions 1");
        next.file_written("permissions", g);
        assert_eq!(
            next.open_file("permissions", &unended).unwrap(),
            b"edom-permissions 1\n"
        );
        // An empty body seals too.
        let (empty, g) = next.seal_file("permissions", b"");
        next.file_written("permissions", g);
        assert_eq!(next.open_file("permissions", &empty).unwrap(), b"");
        fs::remove_dir_all(root).unwrap();
    }

    /// A file sealed from its first write (the grants, the trusted directories, the init
    /// file's digest) is never taken without a tag, not even before edom wrote one
    /// (spec/security/grants-trust.md#R18).
    #[test]
    // spec: security/grants-trust#R18
    fn a_file_sealed_from_the_start_is_never_taken_without_a_tag() {
        let store = Arc::new(MemoryKeyStore::default());
        let root = temp_dir("new-files");
        let (vault, _) = Vault::open(store, &root).unwrap();
        let planted = b"# edom: grants\nprocess\tpkg\tcurl\n";
        // A web file of an older build is plain until the first sealed write ...
        assert!(vault.open_file("grants", planted).is_ok());
        // ... the grants never are.
        assert!(vault
            .open_new_file("grants", planted)
            .unwrap_err()
            .contains("no tag"));
        assert!(vault.open_new_file("grants", b"").is_err());
        let (sealed, generation) = vault.seal_file("grants", planted);
        vault.file_written("grants", generation);
        assert_eq!(vault.open_new_file("grants", &sealed).unwrap(), planted);
        assert!(vault.open_new_file("trust", &sealed).is_err());
        assert!(vault.open_new_file("grants", planted).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// A link put where the jar goes is replaced, never written through.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_way_is_not_followed() {
        let root = temp_dir("link");
        let elsewhere = root.join("elsewhere");
        fs::write(&elsewhere, b"untouched").unwrap();
        let target = root.join("file");
        std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
        write_private(&target, b"new").unwrap();
        assert_eq!(fs::read(&elsewhere).unwrap(), b"untouched");
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merging_keeps_the_newer_and_drops_the_expired() {
        let t = now();
        let mut old = cookie("a.test", "sid", "old");
        old.created = Some(t - 100);
        let mut new = cookie("a.test", "sid", "new");
        new.created = Some(t);
        let mut gone = cookie("b.test", "x", "1");
        gone.expires = Some(t - 1);
        let other = cookie("c.test", "y", "2");
        let merged = merge(vec![new.clone()], vec![old.clone(), gone, other.clone()], t);
        assert_eq!(merged, vec![new.clone(), other.clone()]);
        let merged = merge(vec![old], vec![new.clone()], t);
        assert_eq!(merged, vec![new]);
    }

    #[test]
    fn the_memory_key_store_keeps_its_key_and_can_refuse() {
        let store = MemoryKeyStore::default();
        let first = store.key().unwrap();
        assert_eq!(first.origin, KeyOrigin::Made);
        let again = store.key().unwrap();
        assert_eq!(again.origin, KeyOrigin::Found);
        assert_eq!(first.key.bytes(), again.key.bytes());
        store.write_state(&first.key, b"s").unwrap();
        assert_eq!(store.key().unwrap().state, b"s");
        assert!(store.write_state(&Key::generate().unwrap(), b"x").is_err());
        let refusing = MemoryKeyStore::refusing("denied");
        assert_eq!(refusing.key().err().unwrap(), "denied");
    }

    /// A file encrypted for one purpose opens only for it, with its key, unchanged and
    /// not older than the last one written; its bytes hold none of its text
    /// (spec/web/browser-security.md Q8).
    // spec: web/browser-security#R48, web/browser-security#R51
    #[test]
    fn an_encrypted_file_opens_only_as_itself_and_never_older() {
        let vault = vault();
        let text = b"edom-history 1\n1\t2\t3\thttps://secret.example/\tSecret\n";
        assert!(!vault.secret_ever_written("history"));
        let (first, generation) = vault.encrypt_file("history", text).unwrap();
        assert!(first.starts_with(SECRET_MAGIC));
        assert!(!first.windows(14).any(|w| w == b"secret.example"));
        vault.secret_written("history", generation);
        assert!(vault.secret_ever_written("history"));
        assert_eq!(vault.decrypt_file("history", &first).unwrap(), text);
        // Another purpose, another key, a changed byte: no.
        assert!(vault.decrypt_file("other", &first).is_err());
        assert!(self::vault().decrypt_file("history", &first).is_err());
        let mut changed = first.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        assert!(vault.decrypt_file("history", &changed).is_err());
        // A newer one written: the first is an older copy.
        let (second, generation) = vault.encrypt_file("history", b"edom-history 1\n").unwrap();
        vault.secret_written("history", generation);
        assert_eq!(
            vault.decrypt_file("history", &second).unwrap(),
            b"edom-history 1\n"
        );
        let older = vault.decrypt_file("history", &first).unwrap_err();
        assert!(older.contains("older copy"), "{older}");
        // Asked for by name, the older copy opens, and the newest stays the newest
        // (spec/web/browser-security.md#R51); another purpose or a changed byte does not.
        assert_eq!(vault.decrypt_older_file("history", &first).unwrap(), text);
        assert!(vault.decrypt_older_file("other", &first).is_err());
        assert!(vault.decrypt_older_file("history", &changed).is_err());
        assert!(vault.decrypt_file("history", &first).is_err());
        // Plain text, and a newer format, are refused, the second as newer.
        assert!(vault.decrypt_file("history", text).is_err());
        let mut newer = second.clone();
        newer[SECRET_MAGIC.len()] = SECRET_VERSION + 1;
        let why = vault.decrypt_file("history", &newer).unwrap_err();
        assert!(why.contains("newer edom"), "{why}");
    }

    /// A cookie that names a partition is one the jar does not keep.
    // spec: web/browser-security#R26
    #[test]
    fn a_cookie_held_for_one_site_is_known_by_its_partition() {
        assert!(names_a_partition("StoragePartition", "a.example"));
        assert!(names_a_partition("partitionKey", "https://a.example"));
        assert!(!names_a_partition("StoragePartition", ""));
        assert!(!names_a_partition("Domain", "partition.example"));
        assert!(!names_a_partition("Name", "x"));
    }
}
