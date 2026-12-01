//! The web views' cookies between runs (WV-0024, WV-0026, WV-0027).
//!
//! Every profile's store is in memory. At start a thread of its own gets the key (the
//! Keychain may ask the owner, which must not hold up the window), opens each profile's
//! encrypted jar and, in the owner's real run, moves edom's old plain stores into the
//! `default` jar. The cookies are then put into the stores, and only then do the
//! profiles' pages load. While edom runs, a change of a saved profile's cookies is saved a
//! moment later; when edom quits each saved profile is saved once more and every profile
//! that is not saved loses its jar. Writing is done by another thread, in order.
//!
//! The `default` profile's other site data (local storage, IndexedDB, ...) is kept too
//! (WV-0059): the start thread opens its sealed archive into WebKit's directory of a
//! persistent store before the profile's store exists, and quitting seals it again
//! ([`edom_webview::sitedata`]). Until the start thread is done, the shell makes no view
//! of a profile that may be kept that way (`WebHost::sync`).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use edom_webview::jar::{Jars, Key, KeyStore, Loaded, MemoryKeyStore, Vault};
use edom_webview::legacy::{migrate, migration_wanted, Migration, LEGACY_PROFILE};
use edom_webview::sitedata::{self, SiteData};
use edom_webview::{Cookie, Keychain, WebViews};
use petra::edom_core::{Editor, FileSeal, DEFAULT_PROFILE, PRIVATE_PROFILE, WEB_PROFILES};

use crate::app::WebData;

/// How long after a change of a profile's cookies they are saved: changes in a burst (a
/// page setting a dozen cookies) are saved once.
const SAVE_DELAY: Duration = Duration::from_millis(750);
/// How long quitting waits for the last cookies.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// How long quitting waits for the site data to be sealed. If it takes longer, edom quits
/// all the same and the next start seals what is left (WV-0059).
const SEAL_WAIT: Duration = Duration::from_secs(20);

/// The profiles whose site data, besides cookies, is kept between runs (WV-0059). Never
/// `private`.
pub const SITE_DATA_PROFILES: [&str; 1] = [DEFAULT_PROFILE];

/// Whether `profile`'s site data is kept between runs when the run keeps it at all.
pub fn keeps_site_data(profile: &str) -> bool {
    profile != PRIVATE_PROFILE && SITE_DATA_PROFILES.contains(&profile)
}

/// What the start thread found.
struct Opened {
    vault: Result<Arc<Vault>, String>,
    /// What opening the vault had to say.
    notes: Vec<String>,
    jars: Vec<(String, Result<Loaded, String>)>,
    migration: Option<Migration>,
    /// The site data put in place for each profile that keeps it (WV-0059).
    sites: Vec<SiteOpened>,
}

/// One profile's site data, as the start thread left it.
struct SiteOpened {
    site: SiteData,
    /// The identifier of WebKit's persistent store.
    id: String,
    result: Result<sitedata::Opened, String>,
}

/// A profile and its site data's backups: each's number and when it was sealed (seconds
/// since the Unix epoch).
pub type ProfileBackups = (String, Vec<(usize, u64)>);

/// What a quit does with one profile's site data.
enum Seal {
    /// Seal the live directory (the profile is saved).
    Live,
    /// Put this backup back (`web-restore-site-data`).
    Restore(usize),
    /// Remove it all (the profile is not saved).
    Discard,
}

/// What sealing each profile's site data came to, and its record (counts and times).
type SealResults = Vec<(String, Result<sitedata::Sealed, String>, String)>;

/// The record of a restore at a start, for the log and *Messages*: counts and times only,
/// never a site's name (spec/shell/app.md#R120).
pub fn restore_record(profile: &str, when: &str, opened: &sitedata::Opened) -> String {
    let how = if opened.recovered {
        "sealed again from the live folder the last run left and put in place"
    } else if opened.files == 0 && opened.origins.is_empty() {
        "started empty"
    } else {
        "restored"
    };
    let mut text = format!(
        "Site data of the {profile} profile {how} at {when}: {} files, {} bytes, origins {}",
        opened.files,
        opened.bytes,
        opened.origins.len()
    );
    if let Some(last) = &opened.last_seal {
        text.push_str(&format!(" (the last quit: {last})"));
    }
    text
}

/// The record of what a quit did with a profile's site data, for the log, the next start's
/// *Messages* and the note beside the archive: counts and times only, and how the origins
/// changed since the restore (`origins 46 → 45: 1 gone, 0 new`), never which
/// (spec/shell/app.md#R120).
pub fn seal_record(
    profile: &str,
    when: &str,
    restore: Option<usize>,
    result: &Result<sitedata::Sealed, String>,
    restored: Option<&sitedata::OriginSet>,
) -> String {
    let sealed = match result {
        Ok(sealed) => sealed,
        Err(why) => {
            return format!(
                "Site data of the {profile} profile NOT sealed at {when}: {why}; the archive \
                 is unchanged and the live folder kept for the next start to seal"
            )
        }
    };
    let origins = match restored {
        Some(before) => {
            let (gone, new) = before.delta(&sealed.origins);
            format!(
                "origins {} → {}: {gone} gone, {new} new",
                before.len(),
                sealed.origins.len()
            )
        }
        None => format!("origins {}", sealed.origins.len()),
    };
    let what = match restore {
        Some(n) => format!("backup {n} of the {profile} profile's site data put back"),
        None => format!("Site data of the {profile} profile sealed"),
    };
    format!(
        "{what} at {when}: {} files, {} bytes (archive {} bytes), {origins}; waited {} ms for \
         WebKit's last writes, {}; live folder removed; {}",
        sealed.files,
        sealed.bytes,
        sealed.archive_bytes,
        sealed.settled.as_millis(),
        if sealed.unsteady {
            "not steady"
        } else {
            "steady"
        },
        if sealed.backup {
            "the archive it replaced kept as backup 1"
        } else {
            "no earlier archive to keep"
        }
    )
}

/// Sealing the site data when quitting.
struct Sealing {
    done: Receiver<SealResults>,
    deadline: Instant,
}

enum Job {
    Save {
        profile: String,
        cookies: Vec<Cookie>,
    },
    Remove {
        profile: String,
    },
}

enum KeyState {
    /// Nothing is kept: no directory, or the key was refused.
    Off,
    Waiting(Receiver<Opened>),
    Ready,
}

/// The final save when quitting.
struct Quitting {
    deadline: Instant,
}

pub struct Cookies {
    jars: Option<Jars>,
    state: KeyState,
    writer: Option<Sender<Job>>,
    writer_thread: Option<JoinHandle<()>>,
    /// What the writer could not do, for the echo area.
    failures: Arc<Mutex<Vec<String>>>,
    /// Profiles whose cookies changed since they were last asked for.
    dirty: HashSet<String>,
    /// Profiles whose cookies were asked for and have not come.
    fetching: HashSet<String>,
    /// Profiles whose jar's cookies are all in their store. Only these are saved: the
    /// store of one that is not ready yet may hold part of its jar.
    ready: HashSet<String>,
    /// Profiles whose jar could not be read (an I/O error): never saved over this run
    /// (R172).
    unread: HashSet<String>,
    next_save: Option<Instant>,
    quitting: Option<Quitting>,
    /// Said once the jars are open, for the echo area.
    notes: Vec<String>,
    /// The key of this run, once the start thread has it.
    vault: Option<Arc<Vault>>,
    /// The seal of the web files (SEC-0066), or why there is none, for the editor: taken
    /// once by [`Cookies::take_seal`].
    seal: Option<Result<Arc<Vault>, String>>,
    /// Whether this run may keep site data (WV-0059): it keeps it ([`WebData::site_data`])
    /// and WebKit's directory of persistent stores was found.
    site_data_wanted: bool,
    /// The site data in use, of the profiles whose store is persistent.
    sites: Vec<SiteData>,
    /// The site data of the profiles that keep it but whose data could not be put in place
    /// this run: sealed, and brought back at the next start (spec/web/browser.md#R204).
    unplaced: Vec<SiteData>,
    /// The origins each profile's site data held when it was put in place: the seal says
    /// how many went (counts only, R120).
    restored: std::collections::HashMap<String, sitedata::OriginSet>,
    sealing: Option<Sealing>,
    /// The backups of the site data in use were told to the editor.
    backups_told: bool,
}

impl Cookies {
    /// Start: in memory only without a directory, else the key and the jars are looked
    /// for on a thread of their own, which calls `wake` when it is done.
    pub fn start(
        data: &WebData,
        views: &mut WebViews,
        wake: impl Fn() + Send + 'static,
    ) -> Cookies {
        // The private profile never has a jar: its pages need not wait.
        views.open_profile(PRIVATE_PROFILE, &[]);
        let mut cookies = Cookies {
            jars: None,
            state: KeyState::Off,
            writer: None,
            writer_thread: None,
            failures: Arc::default(),
            dirty: HashSet::new(),
            fetching: HashSet::new(),
            ready: HashSet::new(),
            unread: HashSet::new(),
            next_save: None,
            quitting: None,
            notes: Vec::new(),
            vault: None,
            seal: None,
            site_data_wanted: false,
            sites: Vec::new(),
            unplaced: Vec::new(),
            restored: std::collections::HashMap::new(),
            sealing: None,
            backups_told: false,
        };
        let Some(dir) = data.dir.clone() else {
            for profile in WEB_PROFILES {
                views.open_profile(profile, &[]);
            }
            return cookies;
        };
        let keys: Arc<dyn KeyStore> = match &data.test_key {
            Some(hex) => match Key::from_hex(hex) {
                Some(key) => Arc::new(MemoryKeyStore::with_key(key)),
                None => Arc::new(MemoryKeyStore::refusing(
                    "--web-test-key is not 64 hexadecimal digits",
                )),
            },
            None => Arc::new(Keychain::edom()),
        };
        let jars = Jars::new(dir);
        let legacy_home = data.legacy_home.clone();
        // Where WebKit keeps persistent stores: found here, on the main thread, before
        // any store exists.
        let stores = if data.site_data && edom_webview::persistent_stores_supported() {
            edom_webview::website_data_stores_dir()
        } else {
            None
        };
        if data.site_data && stores.is_none() {
            cookies.notes.push(
                "Site data other than cookies is not kept in this run: this WebKit has no \
                 persistent stores of an application's own (macOS 14 and later)"
                    .to_owned(),
            );
        }
        cookies.site_data_wanted = stores.is_some();
        let (send, receive) = channel();
        let opening = jars.clone();
        let started = std::thread::Builder::new()
            .name("edom-cookies".to_owned())
            .spawn(move || {
                let _ = send.send(open_jars(&opening, keys, legacy_home, stores));
                wake();
            });
        if started.is_err() {
            cookies
                .notes
                .push("Cookies are not saved in this run: no thread".to_owned());
            cookies.seal = Some(Err("no thread to read the key".to_owned()));
            for profile in WEB_PROFILES {
                views.open_profile(profile, &[]);
            }
            return cookies;
        }
        cookies.jars = Some(jars);
        cookies.state = KeyState::Waiting(receive);
        cookies
    }

    /// Whether the key and the jars are still being looked for.
    pub fn waiting(&self) -> bool {
        matches!(self.state, KeyState::Waiting(_))
    }

    /// Take what the start thread found, if it is done: put each profile's cookies into
    /// its store. Returns what to say in the echo area.
    pub fn poll(&mut self, views: &mut WebViews) -> Option<String> {
        if let KeyState::Waiting(receive) = &self.state {
            let opened = match receive.try_recv() {
                Ok(opened) => Some(opened),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Opened {
                    vault: Err("the thread that opens the jars stopped".to_owned()),
                    notes: Vec::new(),
                    jars: Vec::new(),
                    migration: None,
                    sites: Vec::new(),
                }),
            };
            if let Some(opened) = opened {
                self.opened(opened, views);
            }
        }
        if let Ok(mut failures) = self.failures.lock() {
            self.notes.append(&mut failures);
        }
        if let Some(vault) = &self.vault {
            self.notes.extend(vault.take_notes());
        }
        if self.notes.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.notes).join("; "))
        }
    }

    fn opened(&mut self, opened: Opened, views: &mut WebViews) {
        let vault = match opened.vault {
            Ok(vault) => vault,
            Err(why) => {
                self.state = KeyState::Off;
                self.notes.push(format!(
                    "Cookies of web pages, enabled web extensions and permissions granted to \
                     sites are not read or saved in this run: {why}"
                ));
                self.seal = Some(Err(why));
                for profile in WEB_PROFILES {
                    views.open_profile(profile, &[]);
                }
                return;
            }
        };
        self.notes.extend(opened.notes);
        self.vault = Some(vault.clone());
        self.seal = Some(Ok(vault.clone()));
        if let Some(migration) = &opened.migration {
            self.notes.push(migration_note(migration));
            for path in &migration.removed {
                crate::say!("edom-shell: removed the old plain store {}", path.display());
            }
            for (path, why) in &migration.kept {
                crate::say!("edom-shell: kept {}: {why}", path.display());
            }
        }
        self.place_sites(opened.sites, views);
        for profile in WEB_PROFILES {
            let found = opened.jars.iter().find(|(p, _)| p == profile);
            let cookies = match found {
                Some((_, Ok(loaded))) => {
                    if let Some(why) = &loaded.set_aside {
                        self.notes.push(format!(
                            "The {profile} cookie jar was set aside as cookies.jar.bad: {why}"
                        ));
                    }
                    loaded.cookies.as_slice()
                }
                Some((_, Err(why))) => {
                    // See spec/web/browser#R172.
                    // A jar not read is never written over in this run.
                    self.unread.insert((*profile).to_owned());
                    self.notes.push(format!(
                        "The {profile} cookie jar was not read: {why}; it is not saved over \
                         in this run"
                    ));
                    &[]
                }
                None => &[],
            };
            views.open_profile(profile, cookies);
        }
        let Some(jars) = self.jars.clone() else {
            self.state = KeyState::Off;
            return;
        };
        let (send, receive) = channel::<Job>();
        let failures = self.failures.clone();
        let thread = std::thread::Builder::new()
            .name("edom-cookie-writer".to_owned())
            .spawn(move || {
                for job in receive {
                    let done = match &job {
                        Job::Save { profile, cookies } => jars.save(&vault, profile, cookies),
                        Job::Remove { profile } => jars.remove(profile).map(|_| ()),
                    };
                    if let Err(why) = done {
                        crate::say!("edom-shell: cookies not saved: {why}");
                        if let Ok(mut failures) = failures.lock() {
                            failures.push(format!("Cookies not saved: {why}"));
                        }
                    }
                }
            });
        if let Ok(thread) = thread {
            self.writer = Some(send);
            self.writer_thread = Some(thread);
            self.state = KeyState::Ready;
        } else {
            self.state = KeyState::Off;
            self.notes
                .push("Cookies are not saved in this run: no thread".to_owned());
        }
    }

    /// Make the store of each profile whose site data the start thread put in place
    /// WebKit's persistent store of it, before the store exists (WV-0059). A profile
    /// whose site data could not be put in place stays in memory, its archive untouched.
    fn place_sites(&mut self, sites: Vec<SiteOpened>, views: &mut WebViews) {
        for SiteOpened { site, id, result } in sites {
            let profile = site.profile().to_owned();
            match result {
                Ok(opened) => {
                    self.notes.extend(opened.notes.iter().cloned());
                    // A record of the restore, in the log and *Messages* (R120).
                    let record = restore_record(&profile, &crate::panics::utc_now(), &opened);
                    crate::say!("edom-shell: {record}");
                    self.notes.push(record);
                    self.restored
                        .insert(profile.clone(), opened.origins.clone());
                    match views.persist_profile(&profile, &id) {
                        Ok(()) => {
                            crate::say!(
                                "edom-shell: the {profile} profile's site data: {} files, {} \
                                 bytes, in place in {} ms{}",
                                opened.files,
                                opened.bytes,
                                opened.elapsed.as_millis(),
                                if opened.recovered {
                                    " (left unsealed by the last run)"
                                } else {
                                    ""
                                }
                            );
                            self.sites.push(site);
                        }
                        Err(why) => {
                            site.abandon();
                            self.notes.push(format!(
                                "The {profile} profile's site data is not kept in this run \
                                 (it stays sealed): {why}"
                            ));
                            self.unplaced.push(site);
                        }
                    }
                }
                Err(why) => {
                    self.notes.push(format!(
                        "The {profile} profile's site data is not kept in this run (it stays \
                         sealed): {why}"
                    ));
                    self.unplaced.push(site);
                }
            }
        }
    }

    /// Whether views of `profile` must wait before they are made: its site data may be
    /// kept, and whether it is, is not known yet (WV-0059).
    pub fn holds_views(&self, profile: &str) -> bool {
        self.site_data_wanted && self.waiting() && keeps_site_data(profile)
    }

    /// Remove the earlier copies of `profile`'s site data: the profile was cleared whole
    /// (spec/web/browser.md#R202).
    pub fn forget_backups(&self, profile: &str) -> Result<usize, String> {
        let mut gone = 0;
        for site in self.sites.iter().filter(|site| site.profile() == profile) {
            gone += site.forget_backups()?;
        }
        Ok(gone)
    }

    /// `profile` was cleared whole while its site data is not in place this run: its sealed
    /// archive, earlier copies and note go, so that the next start brings nothing back
    /// (spec/web/browser.md#R204). Whether it had any.
    pub fn forget_unplaced(&mut self, profile: &str) -> Result<bool, String> {
        forget_unplaced_of(&mut self.unplaced, profile)
    }

    /// Whether `profile`'s site data is sealed and not in place this run: a clear of one
    /// site cannot reach its archive.
    pub fn site_data_unplaced(&self, profile: &str) -> bool {
        self.unplaced.iter().any(|s| s.profile() == profile)
    }

    /// Whether `profile`'s site data is kept in this run.
    pub fn keeps_site_data(&self, profile: &str) -> bool {
        self.sites.iter().any(|site| site.profile() == profile)
    }

    /// Once the site data is in place: the backups of each kept profile's, newest first,
    /// each's number and when it was sealed in seconds since the Unix epoch
    /// (`web-restore-site-data`, WV-0071). Once.
    pub fn take_site_data_backups(&mut self) -> Option<Vec<ProfileBackups>> {
        if self.backups_told || self.sites.is_empty() {
            return None;
        }
        self.backups_told = true;
        Some(
            self.sites
                .iter()
                .map(|site| {
                    let backups = site
                        .backups()
                        .into_iter()
                        .map(|(n, at)| {
                            let at = at
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_secs());
                            (n, at)
                        })
                        .collect();
                    (site.profile().to_owned(), backups)
                })
                .collect(),
        )
    }

    /// Seal the site data in use (or remove it, for a profile that is not saved, or put a
    /// backup back, when the owner asked for it) on a thread of its own; then whether that
    /// is done or took too long. Every view of those profiles ends first, so that what the
    /// pages wrote is in and nothing writes while the files are sealed (WV-0071).
    fn site_data_sealed(&mut self, views: &mut WebViews, editor: &Editor) -> bool {
        if self.sites.is_empty() {
            return true;
        }
        let Some(sealing) = &self.sealing else {
            let Some(vault) = self.vault.clone() else {
                return true;
            };
            for site in &self.sites {
                let ended = views.close_profile(site.profile());
                crate::say!(
                    "edom-shell: the {} profile's {ended} views ended before its site data \
                     is sealed",
                    site.profile()
                );
            }
            #[allow(clippy::type_complexity)]
            let jobs: Vec<(SiteData, Seal, Option<sitedata::OriginSet>)> = self
                .sites
                .iter()
                .map(|site| {
                    let profile = site.profile();
                    let seal = if !editor.web_profile_saved(profile) {
                        Seal::Discard
                    } else if let Some(n) = editor.web_site_data_restore(profile) {
                        Seal::Restore(n)
                    } else {
                        Seal::Live
                    };
                    let restored = self.restored.get(profile).cloned();
                    (site.clone(), seal, restored)
                })
                .collect();
            let (send, done) = channel();
            let started = std::thread::Builder::new()
                .name("edom-site-data".to_owned())
                .spawn(move || {
                    let results: SealResults = jobs
                        .into_iter()
                        .map(|(site, seal, restored)| {
                            let profile = site.profile().to_owned();
                            let when = crate::panics::utc_now();
                            let discard = matches!(seal, Seal::Discard);
                            let (result, record) = match seal {
                                Seal::Live => {
                                    let result = site.seal(&vault);
                                    let record = seal_record(
                                        &profile,
                                        &when,
                                        None,
                                        &result,
                                        restored.as_ref(),
                                    );
                                    (result, record)
                                }
                                Seal::Restore(n) => {
                                    let result = site.restore_backup(&vault, n).map_err(|why| {
                                        format!("backup {n} was not put back: {why}")
                                    });
                                    let record =
                                        seal_record(&profile, &when, Some(n), &result, None);
                                    (result, record)
                                }
                                Seal::Discard => {
                                    let result =
                                        site.discard().map(|()| sitedata::Sealed::default());
                                    let record = format!(
                                        "Site data of the {profile} profile removed at {when}: \
                                         the profile is not saved"
                                    );
                                    (result, record)
                                }
                            };
                            // Durable before the process ends: the log now, on this thread,
                            // and a note beside the archive the next start tells (R120).
                            crate::panics::log_now(&record);
                            if !discard {
                                let _ = site.note_seal(&record);
                            }
                            (profile, result, record)
                        })
                        .collect();
                    let _ = send.send(results);
                });
            if started.is_err() {
                crate::say!("edom-shell: no thread to seal the site data; the next start seals it");
                self.sites.clear();
                return true;
            }
            self.sealing = Some(Sealing {
                done,
                deadline: Instant::now() + SEAL_WAIT,
            });
            return false;
        };
        match sealing.done.try_recv() {
            Ok(results) => {
                // Already in the log (written by the sealing thread): standard error only.
                for (_profile, _result, record) in results {
                    petra::edom_protocol::log::line(format!("edom-shell: {record}"));
                }
                self.sites.clear();
                true
            }
            Err(TryRecvError::Empty) if Instant::now() < sealing.deadline => false,
            Err(_) => {
                crate::say!(
                    "edom-shell: sealing the site data took too long; the next start seals it"
                );
                self.sites.clear();
                true
            }
        }
    }

    /// Whether this run has a key for the web files (SEC-0066): it is being read, was read,
    /// or was refused. Without a web directory there is none, and the files are plain.
    pub fn seals(&self) -> bool {
        self.waiting() || self.vault.is_some() || self.seal.is_some()
    }

    /// The seal of the web files once the key is read, or why there is none: once.
    pub fn take_seal(&mut self) -> Option<Result<Arc<dyn FileSeal>, String>> {
        self.seal
            .take()
            .map(|seal| seal.map(|vault| Arc::new(VaultSeal(vault)) as Arc<dyn FileSeal>))
    }

    fn saving(&self) -> bool {
        matches!(self.state, KeyState::Ready)
    }

    /// Whether `profile`'s cookies are saved now: there is a key, its jar's cookies are
    /// all in its store, and it is a profile that is saved.
    fn saves(&self, profile: &str, editor: &Editor) -> bool {
        self.saving() && self.ready.contains(profile) && editor.web_profile_saved(profile)
    }

    /// The cookies given to `profile`'s store are all in.
    pub fn profile_ready(&mut self, profile: &str) {
        if !self.unread.contains(profile) {
            self.ready.insert(profile.to_owned());
        }
    }

    /// The cookies of `profile`'s store changed.
    pub fn changed(&mut self, profile: &str, editor: &Editor) {
        if !self.saves(profile, editor) {
            return;
        }
        self.dirty.insert(profile.to_owned());
        if self.next_save.is_none() {
            self.next_save = Some(Instant::now() + SAVE_DELAY);
        }
    }

    /// Save `profile` soon, whatever its cookies did (its data was cleared).
    pub fn save_soon(&mut self, profile: &str, editor: &Editor) {
        self.changed(profile, editor);
    }

    /// The cookies of `profile`'s store, as asked for: save them.
    pub fn arrived(&mut self, profile: &str, cookies: Vec<Cookie>, editor: &Editor) {
        self.fetching.remove(profile);
        if !self.saves(profile, editor) {
            return;
        }
        if let Some(writer) = &self.writer {
            let _ = writer.send(Job::Save {
                profile: profile.to_owned(),
                cookies,
            });
        }
    }

    /// When [`Cookies::tick`] next has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        let quitting = self.quitting.as_ref().map(|q| q.deadline);
        [self.next_save, quitting].into_iter().flatten().min()
    }

    /// Ask for the cookies of the profiles that changed, if it is time.
    pub fn tick(&mut self, now: Instant, views: &mut WebViews) {
        if self.next_save.is_none_or(|at| now < at) {
            return;
        }
        self.next_save = None;
        for profile in std::mem::take(&mut self.dirty) {
            if self.fetching.insert(profile.clone()) {
                views.fetch_cookies(&profile);
            } else {
                // Asked already; ask again once that answer is in.
                self.dirty.insert(profile);
                self.next_save = Some(now + SAVE_DELAY);
            }
        }
    }

    /// Whether quitting may go on. The first call asks for the cookies of every saved
    /// profile and removes the jars of those that are not saved; later calls say whether
    /// the answers are in and written (or the wait is over).
    pub fn ready_to_quit(&mut self, views: &mut WebViews, editor: &Editor) -> bool {
        if !self.saving() {
            return true;
        }
        if self.quitting.is_none() {
            self.quitting = Some(Quitting {
                deadline: Instant::now() + QUIT_WAIT,
            });
            self.next_save = None;
            self.dirty.clear();
            for profile in WEB_PROFILES {
                if profile == PRIVATE_PROFILE {
                    continue;
                }
                if editor.web_profile_saved(profile) {
                    // A profile whose cookies are not all in keeps its jar as it is.
                    if self.ready.contains(profile) {
                        self.fetching.insert(profile.to_owned());
                        views.fetch_cookies(profile);
                    }
                } else if let Some(writer) = &self.writer {
                    let _ = writer.send(Job::Remove {
                        profile: profile.to_owned(),
                    });
                }
            }
        }
        let over = self
            .quitting
            .as_ref()
            .is_some_and(|q| Instant::now() >= q.deadline);
        if !self.fetching.is_empty() && !over {
            return false;
        }
        // See spec/shell/app#R82.
        if over && !self.fetching.is_empty() {
            let mut profiles: Vec<&str> = self.fetching.iter().map(String::as_str).collect();
            profiles.sort_unstable();
            crate::say!(
                "edom-shell: the cookies of {} did not come in time; their jars keep the last save",
                profiles.join(", ")
            );
        }
        self.finish();
        self.site_data_sealed(views, editor)
    }

    /// Let the writer finish what it was given.
    fn finish(&mut self) {
        self.writer = None;
        if let Some(thread) = self.writer_thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Cookies {
    fn drop(&mut self) {
        self.finish();
    }
}

/// On the start thread: the key, every profile's jar, the old stores moved in, and the
/// site data of the profiles that keep it put in place under `stores` (WebKit's directory
/// of persistent stores).
fn open_jars(
    jars: &Jars,
    keys: Arc<dyn KeyStore>,
    legacy_home: Option<PathBuf>,
    stores: Option<PathBuf>,
) -> Opened {
    // The key, checked against the jars' directory (SEC-0063, SEC-0064).
    let (vault, notes) = match Vault::open(keys, &jars.root) {
        Ok((vault, notes)) => (Arc::new(vault), notes),
        Err(why) => {
            return Opened {
                vault: Err(format!("the key: {why}")),
                notes: Vec::new(),
                jars: Vec::new(),
                migration: None,
                sites: Vec::new(),
            }
        }
    };
    let mut loaded: Vec<(String, Result<Loaded, String>)> = WEB_PROFILES
        .iter()
        .filter(|profile| **profile != PRIVATE_PROFILE)
        .map(|profile| {
            (
                (*profile).to_owned(),
                jars.load(&vault, profile).map_err(|e| e.to_string()),
            )
        })
        .collect();
    let migration = legacy_home
        .filter(|home| migration_wanted(home, jars, &vault))
        .and_then(|home| {
            let (_, current) = loaded.iter_mut().find(|(p, _)| p == LEGACY_PROFILE)?;
            // A default jar that could not be read is not written over.
            let current = current.as_mut().ok()?;
            let migration = migrate(&home, jars, &vault, std::mem::take(&mut current.cookies));
            current.cookies = migration.cookies.clone();
            Some(migration)
        });
    let sites = match stores {
        Some(stores) => SITE_DATA_PROFILES
            .iter()
            .filter(|profile| keeps_site_data(profile))
            .map(|profile| open_site_data(jars, &vault, &stores, profile))
            .collect(),
        None => Vec::new(),
    };
    Opened {
        vault: Ok(vault),
        notes,
        jars: loaded,
        migration,
        sites,
    }
}

/// Put `profile`'s site data in place in WebKit's directory of its store, which is named
/// from the key and the jars' directory (WV-0059), and keep that directory out of backups.
fn open_site_data(
    jars: &Jars,
    vault: &Vault,
    stores: &std::path::Path,
    profile: &str,
) -> SiteOpened {
    let id = sitedata::store_id(vault, profile, &jars.root);
    let site = SiteData::new(jars.dir(profile), profile, stores.join(&id));
    let mut result = site.open(vault);
    if let Ok(opened) = &mut result {
        if let Err(why) = edom_webview::exclude_from_backup(site.live()) {
            opened
                .notes
                .push(format!("The {profile} profile's site data: {why}"));
        }
    }
    SiteOpened { site, id, result }
}

/// The web files' seal (SEC-0066) is the vault's: tags under a key derived from the
/// cookie key, generations kept with it.
struct VaultSeal(Arc<Vault>);

impl FileSeal for VaultSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        self.0.seal_file(purpose, body)
    }

    fn written(&self, purpose: &str, generation: u64) {
        self.0.file_written(purpose, generation);
    }

    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.0.open_file(purpose, bytes)
    }

    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.0.open_new_file(purpose, bytes)
    }

    fn encrypt(&self, purpose: &str, body: &[u8]) -> Result<(Vec<u8>, u64), String> {
        self.0.encrypt_file(purpose, body)
    }

    fn encrypted_written(&self, purpose: &str, generation: u64) {
        self.0.secret_written(purpose, generation);
    }

    fn decrypt(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.0.decrypt_file(purpose, bytes)
    }

    fn decrypt_older(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.0.decrypt_older_file(purpose, bytes)
    }

    fn encrypted_ever(&self, purpose: &str) -> bool {
        self.0.secret_ever_written(purpose)
    }
}

fn migration_note(migration: &Migration) -> String {
    let mut note = format!(
        "Moved {} cookies of edom's old plain cookie stores into the encrypted default jar \
         and removed {} of their files",
        migration.found,
        migration.removed.len()
    );
    if !migration.kept.is_empty() {
        let kept: Vec<String> = migration
            .kept
            .iter()
            .map(|(path, why)| format!("{} ({why})", path.display()))
            .collect();
        note.push_str(&format!("; kept {}", kept.join(", ")));
    }
    note
}

/// [`Cookies::forget_unplaced`] over the list of unplaced site data.
fn forget_unplaced_of(unplaced: &mut Vec<SiteData>, profile: &str) -> Result<bool, String> {
    let Some(at) = unplaced.iter().position(|s| s.profile() == profile) else {
        return Ok(false);
    };
    unplaced.remove(at).discard().map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile cleared whole while its site data stays sealed (not put in place this run)
    /// loses the sealed archive and its earlier copies, so the next start restores nothing
    /// (spec/web/browser.md D51).
    // spec: web/browser#R204
    #[test]
    fn clearing_a_profile_whose_site_data_is_not_in_place_removes_the_sealed_copies() {
        let root = std::env::temp_dir().join(format!(
            "edom-shell-unplaced-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let site = SiteData::new(root.join("web/default"), "default", root.join("live"));
        let vault = Vault::in_memory(Key::generate().unwrap());
        site.open(&vault).unwrap();
        let dir = site.live().join("Origins/aaa/aaa/LocalStorage");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("localstorage.sqlite3"), b"signed in").unwrap();
        site.seal(&vault).unwrap();
        site.open(&vault).unwrap();
        site.seal(&vault).unwrap();
        assert!(site.archive().exists());
        let held = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .map(|entries| entries.count())
                .unwrap_or(0)
        };
        assert!(held(&root.join("web/default")) > 0);
        // The start could not put it in place: it stays sealed for the next start.
        site.abandon();
        let mut unplaced = vec![SiteData::new(
            root.join("web/default"),
            "default",
            root.join("live"),
        )];
        assert!(!forget_unplaced_of(&mut unplaced, "private").unwrap());
        assert!(forget_unplaced_of(&mut unplaced, "default").unwrap());
        assert!(!site.archive().exists(), "the archive would come back");
        let left: Vec<_> = std::fs::read_dir(root.join("web/default"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            left.iter().all(|name| !name.contains("bak")),
            "an earlier copy is left: {left:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The app's seal takes no untagged grants file, init digest or certificates, not even
    /// before edom first wrote one (spec/security/grants-trust.md#R18); the web files of
    /// older builds still open plain until their first sealed write.
    #[test]
    // spec: security/grants-trust#R18
    fn the_apps_seal_refuses_a_planted_file_sealed_from_the_start() {
        let seal = VaultSeal(Arc::new(Vault::in_memory(Key::generate().unwrap())));
        let planted = b"process\tpkg/fetch.rkt\tcurl\n";
        for purpose in ["lisp-grants", "lisp-init-digest", "web-certificates"] {
            assert!(seal.open_new(purpose, planted).is_err(), "{purpose}");
        }
        assert!(seal.open("web-extensions", planted).is_ok());
        let (sealed, generation) = seal.seal("lisp-grants", planted);
        seal.written("lisp-grants", generation);
        assert_eq!(seal.open_new("lisp-grants", &sealed).unwrap(), planted);
    }

    /// The app's seal encrypts the history with the cookie key: what it writes holds no
    /// URL, opens again, and once written a plain file is not taken in its place.
    // spec: web/browser-security#R48
    #[test]
    fn the_apps_seal_encrypts_the_history() {
        let seal = VaultSeal(Arc::new(Vault::in_memory(Key::generate().unwrap())));
        let text = b"edom-history 1\n1\t2\t3\thttps://bank.example/\t\n";
        assert!(!seal.encrypted_ever("history"));
        let (bytes, generation) = seal.encrypt("history", text).unwrap();
        assert!(!bytes.windows(4).any(|w| w == b"bank"));
        seal.encrypted_written("history", generation);
        assert!(seal.encrypted_ever("history"));
        assert_eq!(seal.decrypt("history", &bytes).unwrap(), text);
    }

    /// The private profile's site data is never kept, whatever the run.
    // spec: web/browser#R98
    #[test]
    fn only_the_default_profile_keeps_site_data() {
        assert!(keeps_site_data(DEFAULT_PROFILE));
        assert!(!keeps_site_data(PRIVATE_PROFILE));
        assert!(!SITE_DATA_PROFILES.contains(&PRIVATE_PROFILE));
        for profile in WEB_PROFILES {
            assert_eq!(keeps_site_data(profile), profile != PRIVATE_PROFILE);
        }
    }

    /// What a restore and a quit's seal did is recorded with counts and times, and how many
    /// origins went since the restore, never which site (spec/shell/app.md#R120).
    // spec: shell/app#R120
    #[test]
    fn site_data_records_say_counts_and_never_a_sites_name() {
        let root = std::env::temp_dir().join(format!(
            "edom-shell-site-record-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let site = SiteData::new(root.join("web/default"), "default", root.join("live"));
        let vault = Vault::in_memory(Key::generate().unwrap());
        site.open(&vault).unwrap();
        for (origin, name) in [("aaa", "arcade.example"), ("bbb", "example.org")] {
            let dir = site
                .live()
                .join(format!("Origins/{origin}/{origin}/LocalStorage"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("localstorage.sqlite3"), b"x").unwrap();
            std::fs::write(dir.join("../origin"), format!("https://{name}")).unwrap();
        }
        let first = site.seal(&vault);
        let opened = site.open(&vault).unwrap();
        let start = restore_record("default", "2026-11-24T09:00:00Z", &opened);
        assert!(
            start.contains("restored at 2026-11-24T09:00:00Z"),
            "{start}"
        );
        assert!(start.contains("origins 2"), "{start}");
        // The site's data goes before the next quit: the seal says one went.
        std::fs::remove_dir_all(site.live().join("Origins/aaa")).unwrap();
        let second = site.seal(&vault);
        let record = seal_record(
            "default",
            "2026-11-24T10:00:00Z",
            None,
            &second,
            Some(&opened.origins),
        );
        assert!(record.contains("origins 2 → 1: 1 gone, 0 new"), "{record}");
        assert!(record.contains("steady"), "{record}");
        assert!(record.contains("live folder removed"), "{record}");
        assert!(record.contains("kept as backup 1"), "{record}");
        let first = seal_record("default", "t", None, &first, None);
        assert!(first.contains("no earlier archive to keep"), "{first}");
        let failed = seal_record(
            "default",
            "t",
            None,
            &Err("WebKit kept writing".into()),
            None,
        );
        assert!(failed.contains("NOT sealed"), "{failed}");
        assert!(failed.contains("live folder kept"), "{failed}");
        for text in [&start, &record, &first, &failed] {
            for name in ["arcade", "example", "aaa", "bbb", "https"] {
                assert!(!text.contains(name), "{name} in {text}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
