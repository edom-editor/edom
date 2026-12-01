//! Profiles of web pages: which data store a page's web view uses (WV-0025).
//!
//! Every page the host's web view shows belongs to one of [`WEB_PROFILES`]. Pages of
//! different profiles share no cookies, storage or cache. The host keeps each profile's
//! store and saves its cookies, encrypted, unless the profile is not saved
//! ([`Editor::web_profile_saved`]), and for `default` its other site data too (WV-0059,
//! [`Editor::set_web_site_data_kept`]); the core only says which profile a page is in,
//! asks the host for site data, and shows it.

use std::collections::HashMap;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::browse::PAGE_ERROR;
use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::web::WebCommand;

/// The profiles, in the order they are offered and listed.
pub const WEB_PROFILES: [&str; 2] = ["default", "private"];
/// The profile of a page unless another is chosen.
pub const DEFAULT_PROFILE: &str = "default";
/// The profile that is never saved.
pub const PRIVATE_PROFILE: &str = "private";
/// What the injected script of a page of `profile` is told before it runs, in its own
/// world (WV-0033): in [`PRIVATE_PROFILE`] it mirrors no value of any form field.
pub fn web_profile_script(profile: &str) -> &'static str {
    if profile == PRIVATE_PROFILE {
        "globalThis.__edomOptions = Object.freeze({ formValues: false });"
    } else {
        ""
    }
}

/// The buffer `web-site-data` shows its listing in.
pub const SITE_DATA_BUFFER: &str = "*web site data*";

/// Whether a profile is saved when nothing has said otherwise: `default` is, `private`
/// never is.
fn saved_by_default(profile: &str) -> bool {
    profile == DEFAULT_PROFILE
}

/// What one profile's store holds for one site, as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSiteData {
    pub site: String,
    /// The kinds of data (`Cookies`, `LocalStorage`, ...).
    pub kinds: Vec<String>,
}

/// One profile's answer to a listing.
type ProfileSites = (String, Vec<WebSiteData>);

#[derive(Debug, Default)]
pub(crate) struct WebProfiles {
    /// The profile of each page buffer that is not in [`DEFAULT_PROFILE`].
    of: HashMap<BufferId, String>,
    /// Profiles whose saving was set ([`Editor::set_web_profile_saved`]).
    saved: HashMap<String, bool>,
    /// Profiles whose site data the host keeps with their cookies in this run
    /// ([`Editor::set_web_site_data_kept`]).
    site_data_kept: Vec<String>,
    /// The earlier copies of each kept profile's site data, newest first: the backup's
    /// number and when it was sealed (seconds since the Unix epoch), as the host found
    /// them at start ([`Editor::set_web_site_data_backups`], WV-0071).
    site_data_backups: HashMap<String, Vec<(usize, u64)>>,
    /// The backup to put back in place of each profile's site data when edom quits
    /// (`web-restore-site-data`).
    site_data_restore: HashMap<String, usize>,
    /// A listing under way: the profiles not heard from yet, and what the others said.
    listing: Option<(Vec<String>, Vec<ProfileSites>)>,
}

fn profile_error(message: impl Into<String>) -> WireError {
    WireError::new(PAGE_ERROR, message)
}

/// `name` if it is a profile.
fn known(name: &str) -> Result<&'static str, WireError> {
    WEB_PROFILES
        .iter()
        .copied()
        .find(|profile| *profile == name.trim())
        .ok_or_else(|| {
            WireError::new(
                BAD_INPUT,
                format!(
                    "No profile {name:?}; the profiles are {}",
                    WEB_PROFILES.join(", ")
                ),
            )
        })
}

fn string_arg(inv: &Invocation, i: usize, command: &str) -> Result<Option<String>, WireError> {
    match inv.args.get(i) {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text.clone())),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{command} takes strings, not {other:?}"),
        )),
    }
}

fn yes(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(on) => Some(*on),
        Value::Str(text) => match text.trim() {
            "yes" | "t" | "on" | "true" => Some(true),
            "no" | "nil" | "off" | "false" => Some(false),
            _ => None,
        },
        other if other.is_nil() => Some(false),
        _ => None,
    }
}

fn profile_candidates(skip: Option<&str>) -> Vec<Candidate> {
    WEB_PROFILES
        .iter()
        .filter(|profile| Some(**profile) != skip)
        .map(|profile| Candidate::new(*profile))
        .collect()
}

/// A prompt for a profile whose answer runs `command` with the answer after `args`.
fn ask_profile(
    ed: &mut Editor,
    question: &str,
    command: &'static str,
    args: Vec<Value>,
    initial: &str,
    skip: Option<&str>,
) -> Result<(), WireError> {
    let prompt = Prompt::call(question, move |_, answer| {
        let profile = known(answer)?;
        let mut args = args.clone();
        args.push(Value::Str(profile.to_owned()));
        Ok(AfterPrompt::Run {
            command: command.to_owned(),
            prefix_arg: None,
            args,
        })
    })
    .candidates(profile_candidates(skip))
    .require_match(true)
    .sorted_by_use("web-profiles")
    .initial_input(initial);
    ed.prompt(prompt)
}

impl Editor {
    /// The profile of page buffer `buffer` ([`DEFAULT_PROFILE`] unless it was put in
    /// another).
    pub fn web_profile(&self, buffer: BufferId) -> &str {
        self.browser
            .profiles
            .of
            .get(&buffer)
            .map_or(DEFAULT_PROFILE, String::as_str)
    }

    /// Put page buffer `buffer` in `profile`, before its view is made. Not for a page that
    /// is shown already: [`Editor::web_switch_profile`] moves one.
    pub(crate) fn set_web_profile(&mut self, buffer: BufferId, profile: &str) {
        if profile == DEFAULT_PROFILE {
            self.browser.profiles.of.remove(&buffer);
        } else {
            self.browser.profiles.of.insert(buffer, profile.to_owned());
        }
        self.note_session_change();
    }

    /// The profile the session keeps for `buffer`: that of a page not in the default one.
    pub(crate) fn saved_profile(&self, buffer: BufferId) -> Option<String> {
        self.page(buffer)?;
        let profile = self.web_profile(buffer);
        (profile != DEFAULT_PROFILE).then(|| profile.to_owned())
    }

    /// Put a page the session brings back in the profile it was in. A profile this build
    /// does not know leaves it in the default one.
    pub(crate) fn restore_web_profile(&mut self, buffer: BufferId, profile: &str) {
        if let Ok(profile) = known(profile) {
            self.set_web_profile(buffer, profile);
        }
    }

    /// Whether the host saves the cookies of `profile` (encrypted) for the next run.
    /// `default` is unless set otherwise; `private` never is.
    pub fn web_profile_saved(&self, profile: &str) -> bool {
        if profile == PRIVATE_PROFILE {
            return false;
        }
        self.browser
            .profiles
            .saved
            .get(profile)
            .copied()
            .unwrap_or_else(|| saved_by_default(profile))
    }

    /// The host says whether it keeps `profile`'s site data besides cookies (local
    /// storage, IndexedDB, ...) between runs in this run, sealed with the cookies' key
    /// (WV-0059). Only when the profile is saved; the listing says so.
    pub fn set_web_site_data_kept(&mut self, profile: &str, kept: bool) {
        let kept_list = &mut self.browser.profiles.site_data_kept;
        kept_list.retain(|p| p != profile);
        if kept && profile != PRIVATE_PROFILE {
            kept_list.push(profile.to_owned());
        }
    }

    /// The host says which earlier copies of `profile`'s kept site data there are, newest
    /// first: each backup's number and when it was sealed (seconds since the Unix epoch).
    pub fn set_web_site_data_backups(&mut self, profile: &str, backups: Vec<(usize, u64)>) {
        self.browser
            .profiles
            .site_data_backups
            .insert(profile.to_owned(), backups);
    }

    /// The earlier copies of `profile`'s site data the host has, newest first.
    pub fn web_site_data_backups(&self, profile: &str) -> &[(usize, u64)] {
        self.browser
            .profiles
            .site_data_backups
            .get(profile)
            .map_or(&[], Vec::as_slice)
    }

    /// The backup the owner asked to put back in place of `profile`'s site data when
    /// edom quits (`web-restore-site-data`), if any.
    pub fn web_site_data_restore(&self, profile: &str) -> Option<usize> {
        self.browser
            .profiles
            .site_data_restore
            .get(profile)
            .copied()
    }

    /// Put backup `n` of `profile`'s site data back when edom quits, or (`None`) not.
    fn set_web_site_data_restore(&mut self, profile: &str, n: Option<usize>) {
        match n {
            Some(n) => {
                self.browser
                    .profiles
                    .site_data_restore
                    .insert(profile.to_owned(), n);
            }
            None => {
                self.browser.profiles.site_data_restore.remove(profile);
            }
        }
    }

    /// Whether the host keeps `profile`'s site data besides cookies in this run.
    pub fn web_site_data_kept(&self, profile: &str) -> bool {
        self.web_profile_saved(profile)
            && self
                .browser
                .profiles
                .site_data_kept
                .iter()
                .any(|p| p == profile)
    }

    /// Say whether the host saves `profile`'s cookies. A profile that is not saved has
    /// its jar removed when edom quits.
    pub fn set_web_profile_saved(&mut self, profile: &str, on: bool) -> Result<(), WireError> {
        let profile = known(profile)?;
        if profile == PRIVATE_PROFILE && on {
            return Err(WireError::new(
                BAD_INPUT,
                "The private profile is never saved",
            ));
        }
        self.browser.profiles.saved.insert(profile.to_owned(), on);
        Ok(())
    }

    /// Open `location` in a page of `profile`: in the current page if it is a web page of
    /// that profile, else in a new buffer. Pages the editor renders itself have no
    /// cookies, and open as [`Editor::browse`] opens them.
    pub fn browse_in_profile(
        &mut self,
        location: &str,
        profile: &str,
    ) -> Result<BufferId, WireError> {
        let profile = known(profile)?;
        let from = self.main_buffer();
        let url = self.parse_location(location, from)?;
        if !self.web_shows(&url) {
            return self.browse(location);
        }
        self.broker
            .net()
            .allows(&url)
            .map_err(|error| profile_error(error.message))?;
        let buffer = if self.is_web_page(from) && self.web_profile(from) == profile {
            from
        } else {
            self.new_page_buffer(&url)?
        };
        self.set_web_profile(buffer, profile);
        self.web_open(buffer, &url)?;
        Ok(buffer)
    }

    /// Open `location` in a new page buffer of the current workspace, in `profile`,
    /// without showing it: the page shown stays, as with a link opened in a background
    /// tab. Only `http:` and `https:` addresses (a link's `javascript:` or `file:` target is
    /// refused).
    pub fn browse_in_new_buffer(
        &mut self,
        location: &str,
        profile: &str,
    ) -> Result<BufferId, WireError> {
        let profile = known(profile)?;
        let url = url::Url::parse(location)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .ok_or_else(|| {
                profile_error(format!(
                    "Not a web address: {}",
                    crate::web::shown_url(location)
                ))
            })?;
        self.broker
            .net()
            .allows(&url)
            .map_err(|error| profile_error(error.message))?;
        // Named as a committed page is: no user name or password (browser-security R68).
        let name = crate::unicode::shown_name(&crate::web::shown_url(url.as_str()), 200);
        let buffer = self.page_buffer_in(self.workspace, &name, &url)?;
        self.set_web_profile(buffer, profile);
        // A pasted password in the prompt's answer is not kept in the history (minibuffer R99).
        if self.minibuffer.accepted_pasted_secret {
            self.browsing.unrecorded.insert(buffer);
        }
        self.web_open(buffer, &url)?;
        Ok(buffer)
    }

    /// Move web page `buffer` to `profile`: its view is closed and the page loaded again
    /// in a view of the other profile's store.
    pub fn web_switch_profile(&mut self, buffer: BufferId, profile: &str) -> Result<(), WireError> {
        let profile = known(profile)?;
        if !self.is_web_page(buffer) {
            return Err(profile_error("This buffer does not show a web page"));
        }
        if self.web_profile(buffer) == profile {
            self.set_message(format!("The page is in the {profile} profile already"));
            return Ok(());
        }
        let url = self
            .page(buffer)
            .and_then(|page| crate::Url::parse(page.url()).ok())
            .ok_or_else(|| profile_error("This buffer does not show a web page"))?;
        self.set_web_profile(buffer, profile);
        self.web_command(WebCommand::Close { buffer });
        self.web_view_closed(buffer);
        self.web_open(buffer, &url)?;
        self.set_message(format!(
            "Loading {} in the {profile} profile...",
            crate::web::shown_url(url.as_str())
        ));
        Ok(())
    }

    /// Ask the host what every profile stores, to show in [`SITE_DATA_BUFFER`] when all
    /// have answered ([`Editor::web_site_data`]).
    pub fn web_list_site_data(&mut self) -> Result<(), WireError> {
        if !self.web_host() {
            return Err(profile_error(
                "Web pages are not shown in web views in this run",
            ));
        }
        let profiles: Vec<String> = WEB_PROFILES.iter().map(|p| (*p).to_owned()).collect();
        for profile in &profiles {
            self.web_command(WebCommand::FetchSiteData {
                profile: profile.clone(),
            });
        }
        self.browser.profiles.listing = Some((profiles, Vec::new()));
        self.set_message("Asking the web views what they store...");
        Ok(())
    }

    /// The host's answer to [`WebCommand::FetchSiteData`].
    pub fn web_site_data(&mut self, profile: &str, sites: Vec<WebSiteData>) {
        let Some((waiting, answers)) = self.browser.profiles.listing.as_mut() else {
            return;
        };
        waiting.retain(|p| p != profile);
        answers.push((profile.to_owned(), sites));
        if !waiting.is_empty() {
            return;
        }
        let (_, answers) = self.browser.profiles.listing.take().expect("checked above");
        let text = self.site_data_text(&answers);
        if let Err(error) = self.show_site_data(&text) {
            self.set_message(error.message);
        }
    }

    fn site_data_text(&self, answers: &[(String, Vec<WebSiteData>)]) -> String {
        let mut text = String::from("Site data of web pages, by profile\n");
        for profile in WEB_PROFILES {
            let saved = if profile == PRIVATE_PROFILE {
                "never saved"
            } else if self.web_site_data_kept(profile) {
                "cookies and site data saved, encrypted"
            } else if self.web_profile_saved(profile) {
                "cookies saved, encrypted"
            } else {
                "cleared when edom quits"
            };
            text.push_str(&format!("\n{profile} ({saved})\n"));
            let sites = answers
                .iter()
                .find(|(p, _)| p == profile)
                .map(|(_, sites)| sites.as_slice())
                .unwrap_or_default();
            if sites.is_empty() {
                text.push_str("  nothing stored\n");
            }
            let width = sites
                .iter()
                .map(|s| s.site.chars().count())
                .max()
                .unwrap_or(0);
            for site in sites {
                text.push_str(&format!(
                    "  {:width$}  {}\n",
                    site.site,
                    site.kinds.join(", "),
                ));
            }
        }
        text
    }

    fn show_site_data(&mut self, text: &str) -> Result<(), WireError> {
        if let Some(old) = self.find_buffer(SITE_DATA_BUFFER) {
            let _ = self.remove_buffer(old);
        }
        let buffer = self.create_text_node(self.workspace, SITE_DATA_BUFFER, text)?;
        self.set_buffer_read_only(buffer, true)?;
        match self.switch_to_buffer(buffer) {
            Ok(()) => self.set_message(""),
            Err(_) => self.set_message(format!("Site data is in {SITE_DATA_BUFFER}")),
        }
        Ok(())
    }

    /// Remove what `profile` stores for `site` (or everything, for `None`), through the
    /// host. The jar is saved again when the host has done it.
    pub fn web_clear_site_data(
        &mut self,
        profile: &str,
        site: Option<&str>,
    ) -> Result<(), WireError> {
        let profile = known(profile)?;
        if !self.web_host() {
            return Err(profile_error(
                "Web pages are not shown in web views in this run",
            ));
        }
        let site = site.map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase());
        if site.as_deref() == Some("") {
            return Err(WireError::new(BAD_INPUT, "No site given"));
        }
        // See spec/web/browser-security#R27.
        self.web_forget_https_hosts(profile, site.as_deref());
        // A profile cleared whole loses its earlier copies too: the host removes them
        // (spec/web/browser.md#R202), and none is put back at the quit.
        if site.is_none() {
            self.browser.profiles.site_data_backups.remove(profile);
            self.set_web_site_data_restore(profile, None);
        }
        self.web_command(WebCommand::ClearSiteData {
            profile: profile.to_owned(),
            site,
        });
        Ok(())
    }

    /// The host's answer to [`WebCommand::ClearSiteData`]: the sites whose data went.
    pub fn web_site_data_cleared(&mut self, profile: &str, sites: &[String]) {
        let mut said = match sites {
            [] => format!("Nothing to clear in the {profile} profile"),
            [one] => format!("Cleared the data of {one} in the {profile} profile"),
            many => format!(
                "Cleared the data of {} sites in the {profile} profile",
                many.len()
            ),
        };
        // The earlier copies still hold what was cleared (spec/web/browser.md#R202).
        if !sites.is_empty() && !self.web_site_data_backups(profile).is_empty() {
            said.push_str(
                "; its earlier copies (web-restore-site-data) keep it until later quits \
                 replace them",
            );
        }
        self.set_message(said);
    }

    /// The host of the page `buffer` shows, if it is a web page.
    fn web_page_host(&self, buffer: BufferId) -> Option<String> {
        if !self.is_web_page(buffer) {
            return None;
        }
        let url = crate::Url::parse(self.page(buffer)?.url()).ok()?;
        url.host_str().map(str::to_owned)
    }
}

// ----- commands ----------------------------------------------------------------------------

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    ed.define_command(
        Command::new(
            "browse-url-in-profile",
            External,
            "Open a URL in a web page of a profile: default or private. Pages of \
             different profiles share no cookies or site data. The private pages of a run share \
             one store, cookies included, which goes when edom quits: a site signed in to in one \
             private page is signed in in the others until then. Asks for the profile and then \
             the URL; from Lisp, give both.",
            here!(),
        )
        .run(|ed, inv| {
            let name = "browse-url-in-profile";
            match (string_arg(inv, 0, name)?, string_arg(inv, 1, name)?) {
                (Some(profile), Some(url)) => ed.browse_in_profile(&url, &profile).map(|_| ()),
                (Some(profile), None) => {
                    let profile = known(&profile)?;
                    let prompt = Prompt::call(format!("URL ({profile}): "), move |_, url| {
                        Ok(AfterPrompt::Run {
                            command: "browse-url-in-profile".to_owned(),
                            prefix_arg: None,
                            args: vec![Value::Str(profile.to_owned()), Value::Str(url.to_owned())],
                        })
                    });
                    ed.prompt(prompt)
                }
                (None, _) => {
                    let current = ed.web_profile(ed.main_buffer()).to_owned();
                    ask_profile(ed, "Profile: ", name, Vec::new(), &current, None)
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "web-switch-profile",
            External,
            "Move this web page to another profile (default or private): it is \
             loaded again with that profile's cookies and site data.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv, 0, "web-switch-profile")? {
            Some(profile) => ed.web_switch_profile(inv.buffer, &profile),
            None => {
                if !ed.is_web_page(inv.buffer) {
                    return Err(profile_error("This buffer does not show a web page"));
                }
                let current = ed.web_profile(inv.buffer).to_owned();
                ask_profile(
                    ed,
                    &format!("Move the page from {current} to profile: "),
                    "web-switch-profile",
                    Vec::new(),
                    "",
                    Some(&current),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "web-site-data",
            Local,
            "List what each profile of the web views stores, site by site (cookies, local \
             storage, caches, ...), in the buffer *web site data*.",
            here!(),
        )
        .run(|ed, _| ed.web_list_site_data()),
    );
    ed.define_command(
        Command::new(
            "web-clear-site-data",
            External,
            "Remove everything one site stores in one profile: its cookies, storage and caches. \
             In a web page, offers the page's profile and host. From Lisp, give the profile and \
             the site.",
            here!(),
        )
        .run(|ed, inv| {
            let name = "web-clear-site-data";
            match (string_arg(inv, 0, name)?, string_arg(inv, 1, name)?) {
                (Some(profile), Some(site)) => ed.web_clear_site_data(&profile, Some(&site)),
                (Some(profile), None) => {
                    let profile = known(&profile)?;
                    let host = ed.web_page_host(ed.main_buffer()).unwrap_or_default();
                    let prompt = Prompt::call(
                        format!("Clear the data of site ({profile}): "),
                        move |_, site| {
                            Ok(AfterPrompt::Run {
                                command: "web-clear-site-data".to_owned(),
                                prefix_arg: None,
                                args: vec![
                                    Value::Str(profile.to_owned()),
                                    Value::Str(site.to_owned()),
                                ],
                            })
                        },
                    )
                    .initial_input(host);
                    ed.prompt(prompt)
                }
                (None, _) => {
                    let current = ed.web_profile(ed.main_buffer()).to_owned();
                    ask_profile(
                        ed,
                        "Clear site data in profile: ",
                        name,
                        Vec::new(),
                        &current,
                        None,
                    )
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "web-clear-profile",
            External,
            "Remove everything a profile stores, for every site: cookies, storage and caches, \
             in the web views and in its saved jar. Asks first. From Lisp, give the profile and \
             \"yes\".",
            here!(),
        )
        .run(|ed, inv| {
            let name = "web-clear-profile";
            match (string_arg(inv, 0, name)?, inv.args.get(1)) {
                (Some(profile), Some(answer)) => {
                    if yes(answer) == Some(true) {
                        ed.web_clear_site_data(&profile, None)
                    } else {
                        ed.set_message("Nothing cleared");
                        Ok(())
                    }
                }
                (Some(profile), None) => {
                    let profile = known(&profile)?;
                    let prompt = Prompt::call(
                        format!("Clear everything the {profile} profile stores? (yes or no) "),
                        move |ed, answer| match answer.trim() {
                            "yes" => Ok(AfterPrompt::Run {
                                command: "web-clear-profile".to_owned(),
                                prefix_arg: None,
                                args: vec![
                                    Value::Str(profile.to_owned()),
                                    Value::Str("yes".to_owned()),
                                ],
                            }),
                            _ => {
                                ed.set_message("Nothing cleared");
                                Ok(AfterPrompt::Done)
                            }
                        },
                    )
                    .candidates(vec![Candidate::new("yes"), Candidate::new("no")])
                    .require_match(true);
                    ed.prompt(prompt)
                }
                (None, _) => {
                    let current = ed.web_profile(ed.main_buffer()).to_owned();
                    ask_profile(ed, "Clear profile: ", name, Vec::new(), &current, None)
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "web-set-profile-saved", // It decides what is written to disk for the next run (audit A-12): external.
            External,
            "Say whether a profile's cookies (and default's other site data) are saved, \
             encrypted, for the next run: \
             (run-command \"web-set-profile-saved\" \"default\" \"no\"). default is saved \
             unless set; private never is. A profile that is not saved \
             is emptied when edom quits.",
            here!(),
        )
        .run(|ed, inv| {
            let profile = string_arg(inv, 0, "web-set-profile-saved")?
                .ok_or_else(|| WireError::new(BAD_INPUT, "Give a profile and yes or no"))?;
            let on = inv
                .args
                .get(1)
                .and_then(yes)
                .ok_or_else(|| WireError::new(BAD_INPUT, "Give a profile and yes or no"))?;
            ed.set_web_profile_saved(&profile, on)?;
            ed.set_message(format!(
                "The {profile} profile's cookies are {}",
                if on { "saved" } else { "not saved" }
            ));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-restore-site-data", // It decides what is written to disk for the next run: external.
            External,
            "Put back the default profile's site data (local storage, IndexedDB, ...) as an \
             earlier quit sealed it, undoing a later seal that lost something: a site's login \
             or settings. Asks which copy and restarts edom, since the copy in use is \
             replaced when edom quits; the copy replaced becomes the newest backup, so this \
             is undone the same way. From Lisp: (run-command \"web-restore-site-data\" \"1\" \
             \"yes\") puts backup 1 back at the next quit, \"no\" not.",
            here!(),
        )
        .run(|ed, inv| {
            let name = "web-restore-site-data";
            let profile = DEFAULT_PROFILE;
            if !ed.web_site_data_kept(profile) {
                return Err(profile_error(format!(
                    "The {profile} profile's site data is not kept in this run"
                )));
            }
            let backups = ed.web_site_data_backups(profile).to_vec();
            if backups.is_empty() {
                return Err(profile_error(format!(
                    "There is no earlier copy of the {profile} profile's site data"
                )));
            }
            let number = match string_arg(inv, 0, name)? {
                None => None,
                Some(text) => Some(
                    text.split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| backups.iter().any(|(b, _)| b == n))
                        .ok_or_else(|| {
                            WireError::new(
                                BAD_INPUT,
                                format!("No copy {text:?}; there are {}", backup_list(&backups)),
                            )
                        })?,
                ),
            };
            match (number, inv.args.get(1)) {
                (Some(n), Some(answer)) => {
                    let Some(on) = yes(answer) else {
                        return Err(WireError::new(BAD_INPUT, "Give a copy and yes or no"));
                    };
                    ed.set_web_site_data_restore(profile, on.then_some(n));
                    let when = backups
                        .iter()
                        .find(|(b, _)| *b == n)
                        .map_or(String::new(), |(_, at)| sealed_ago(*at));
                    ed.set_message(if on {
                        format!(
                            "The {profile} profile's site data as sealed {when} is put back \
                             when edom quits; restart edom to use it"
                        )
                    } else {
                        format!("The {profile} profile's site data is sealed as it is at quit")
                    });
                    Ok(())
                }
                (Some(n), None) => {
                    let when = backups
                        .iter()
                        .find(|(b, _)| *b == n)
                        .map_or(String::new(), |(_, at)| sealed_ago(*at));
                    let prompt = Prompt::call(
                        format!(
                            "Put back the {profile} profile's site data as sealed {when}, \
                             losing what sites stored since (a site's data cleared since \
                             comes back), and restart edom? (yes or no) "
                        ),
                        move |ed, answer| match answer.trim() {
                            "yes" => {
                                ed.set_web_site_data_restore(profile, Some(n));
                                ed.set_message(format!(
                                    "The {profile} profile's site data as sealed {when} is put \
                                     back when edom quits"
                                ));
                                Ok(AfterPrompt::Run {
                                    command: "restart-edom".to_owned(),
                                    prefix_arg: None,
                                    args: Vec::new(),
                                })
                            }
                            _ => {
                                ed.set_message("Nothing put back");
                                Ok(AfterPrompt::Done)
                            }
                        },
                    )
                    .candidates(vec![Candidate::new("yes"), Candidate::new("no")])
                    .require_match(true);
                    ed.prompt(prompt)
                }
                (None, _) => {
                    let candidates: Vec<Candidate> = backups
                        .iter()
                        .map(|(n, at)| Candidate::new(format!("{n} sealed {}", sealed_ago(*at))))
                        .collect();
                    let prompt = Prompt::call(
                        format!("Put back the {profile} profile's site data from: "),
                        move |_, answer| {
                            let n = answer.split_whitespace().next().unwrap_or("").to_owned();
                            Ok(AfterPrompt::Run {
                                command: "web-restore-site-data".to_owned(),
                                prefix_arg: None,
                                args: vec![Value::Str(n)],
                            })
                        },
                    )
                    .candidates(candidates)
                    .require_match(true);
                    ed.prompt(prompt)
                }
            }
        }),
    );
}

/// `3 minutes ago`, `2 hours ago`, ...: how long ago a copy of site data was sealed, at
/// `at` (seconds since the Unix epoch).
fn sealed_ago(at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let ago = now.saturating_sub(at);
    let (n, unit) = match ago {
        0..=59 => (ago, "second"),
        60..=3_599 => (ago / 60, "minute"),
        3_600..=86_399 => (ago / 3_600, "hour"),
        _ => (ago / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// The copies there are, as an error says them: `1 (sealed 3 minutes ago), 2 (...)`.
fn backup_list(backups: &[(usize, u64)]) -> String {
    backups
        .iter()
        .map(|(n, at)| format!("{n} (sealed {})", sealed_ago(*at)))
        .collect::<Vec<_>>()
        .join(", ")
}
