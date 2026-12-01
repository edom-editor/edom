//! Certificates the owner pinned for hosts of the home stack (SEC-0076).
//!
//! Self-hosted apps on the local network or a tailnet often have a
//! self-signed certificate or one from a private CA, which WebKit refuses (and HTTPS first
//! never falls back to `http:` after a TLS failure, SEC-0054). When a page of a local or
//! private host ([`crate::net::is_local_host`]) fails that way, the host reports the
//! certificate's SHA-256 and subject, and the editor asks, owner-only (a typed key, never
//! Lisp): "Trust this certificate for nas.local?". A yes pins that certificate for that
//! host in that profile; the page loads again and its server is trusted as long as it
//! presents the same certificate. A different certificate later asks again, saying loudly
//! that it changed. A public host is never asked about: its certificate is WebKit's to
//! judge. The pins are kept in `<web dir>/certificates`, sealed like the extensions file
//! (and never taken without a tag once a seal is in); those of the private profile are kept
//! for the run only.

use std::collections::BTreeMap;
use std::path::PathBuf;

use edom_protocol::BufferId;

use crate::editor::Editor;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

use super::WebCommand;

/// The purpose of the certificates file, in its seal.
const CERTS_PURPOSE: &str = "web-certificates";
const CERTS_WHAT: &str = "pinned certificates";
const CERTS_HEADER: &str =
    "# edom: certificates the owner trusts for hosts of the home network (profile, host, SHA-256).";

/// A question waiting to be asked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ask {
    buffer: BufferId,
    profile: String,
    host: String,
    fingerprint: String,
    subject: String,
}

#[derive(Debug, Default)]
pub(crate) struct CertPins {
    /// (profile, host) to the SHA-256 of the certificate, hex.
    pins: BTreeMap<(String, String), String>,
    file: Option<PathBuf>,
    /// The file waits for the seal.
    unread: bool,
    pending: Vec<Ask>,
}

/// `ab12...` as `AB:12:...`, as certificate viewers show it.
fn shown(fingerprint: &str) -> String {
    fingerprint
        .as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(":")
}

fn local(host: &str) -> bool {
    url::Host::parse(host)
        .ok()
        .or_else(|| {
            host.strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .and_then(|h| url::Host::parse(&format!("[{h}]")).ok())
        })
        .is_some_and(|host| match &host {
            url::Host::Domain(name) => crate::net::is_local_host(&url::Host::Domain(name.as_str())),
            url::Host::Ipv4(ip) => crate::net::is_local_host(&url::Host::Ipv4(*ip)),
            url::Host::Ipv6(ip) => crate::net::is_local_host(&url::Host::Ipv6(*ip)),
        })
}

impl Editor {
    /// Keep the pinned certificates in `file` from now on, and read them (sealed, once the
    /// seal is in if it is coming); `None` keeps them for the run only.
    pub fn set_web_certificates_file(&mut self, file: Option<PathBuf>) {
        self.browser.web.certs.file = file;
        self.browser.web.certs.unread = true;
        self.web_certificates_unsealed();
    }

    /// The pinned certificate of `host` in `profile`, SHA-256 in hex.
    pub fn web_certificate_pin(&self, profile: &str, host: &str) -> Option<&str> {
        self.browser
            .web
            .certs
            .pins
            .get(&(profile.to_owned(), host.to_ascii_lowercase()))
            .map(String::as_str)
    }

    pub(crate) fn web_certificates_unsealed(&mut self) {
        if !self.browser.web.certs.unread || !self.web_seal_settled() {
            return;
        }
        self.browser.web.certs.unread = false;
        let Some(file) = self.browser.web.certs.file.clone() else {
            return;
        };
        if let Some(text) = self.read_sealed_new(&file, CERTS_PURPOSE, 1 << 20, CERTS_WHAT) {
            for line in text.lines().filter(|line| !line.starts_with('#')) {
                let fields: Vec<&str> = line.split('\t').collect();
                if let [profile, host, fingerprint] = fields[..] {
                    if local(host) && fingerprint.len() == 64 {
                        self.browser
                            .web
                            .certs
                            .pins
                            .entry((profile.to_owned(), host.to_owned()))
                            .or_insert_with(|| fingerprint.to_owned());
                    }
                }
            }
        }
        let profiles: Vec<String> = self
            .browser
            .web
            .certs
            .pins
            .keys()
            .map(|(profile, _)| profile.clone())
            .collect();
        for profile in profiles {
            self.web_send_pins(&profile);
        }
    }

    fn web_send_pins(&mut self, profile: &str) {
        let pins = self
            .browser
            .web
            .certs
            .pins
            .iter()
            .filter(|((of, _), _)| of == profile)
            .map(|((_, host), fingerprint)| (host.clone(), fingerprint.clone()))
            .collect();
        self.web_command(WebCommand::SetCertificatePins {
            profile: profile.to_owned(),
            pins,
        });
    }

    fn web_save_pins(&mut self) {
        let Some(file) = self.browser.web.certs.file.clone() else {
            return;
        };
        let mut text = format!("{CERTS_HEADER}\n");
        for ((profile, host), fingerprint) in &self.browser.web.certs.pins {
            if profile != crate::PRIVATE_PROFILE {
                text.push_str(&format!("{profile}\t{host}\t{fingerprint}\n"));
            }
        }
        if let Err(why) = self.write_sealed(&file, CERTS_PURPOSE, &text) {
            self.set_message(format!("The pinned certificates were not saved: {why}"));
        }
    }

    /// The host's view of `buffer` failed on `host`'s certificate, which hashes to
    /// `fingerprint` (SHA-256, hex): for a local or private host, ask the owner whether to
    /// trust it. A public host is not asked about.
    pub(crate) fn web_untrusted_certificate(
        &mut self,
        buffer: BufferId,
        host: &str,
        fingerprint: &str,
        subject: &str,
    ) {
        let host = host.to_ascii_lowercase();
        let fingerprint = fingerprint.to_ascii_lowercase();
        if !local(&host)
            || fingerprint.len() != 64
            || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return;
        }
        let profile = self.web_profile(buffer).to_owned();
        if self.web_certificate_pin(&profile, &host) == Some(fingerprint.as_str()) {
            return;
        }
        let ask = Ask {
            buffer,
            profile,
            host,
            fingerprint,
            subject: subject.to_owned(),
        };
        let certs = &mut self.browser.web.certs;
        if !certs.pending.contains(&ask) {
            certs.pending.push(ask);
        }
    }

    /// Whether a question about a certificate waits.
    pub(crate) fn web_certificate_question_pending(&self) -> bool {
        !self.browser.web.certs.pending.is_empty()
    }

    /// Ask the first waiting question about a certificate, if nothing else is asked.
    pub(crate) fn web_certificate_ask_next(&mut self) {
        if self.browser.web.certs.pending.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let ask = self.browser.web.certs.pending.remove(0);
        let before = self
            .web_certificate_pin(&ask.profile, &ask.host)
            .map(str::to_owned);
        let subject = if ask.subject.is_empty() {
            "no subject".to_owned()
        } else {
            ask.subject.clone()
        };
        let question = match &before {
            Some(before) => {
                self.set_message(format!(
                    "WARNING: the certificate of {} CHANGED: it was SHA-256 {}, it is now {} ({subject})",
                    ask.host,
                    shown(before),
                    shown(&ask.fingerprint)
                ));
                format!(
                    "The certificate of {} CHANGED (now SHA-256 {}, {subject}). Trust the new \
                     one for {}? (yes / no) ",
                    ask.host,
                    shown(&ask.fingerprint),
                    ask.host
                )
            }
            None => format!(
                "{} presented a certificate WebKit does not trust: SHA-256 {}, {subject}. \
                 Trust this certificate for {}? (yes / no) ",
                ask.host,
                shown(&ask.fingerprint),
                ask.host
            ),
        };
        let answer = ask.clone();
        let prompt = Prompt::call(question, move |ed, typed| {
            if typed.trim() == "yes" {
                ed.browser.web.certs.pins.insert(
                    (answer.profile.clone(), answer.host.clone()),
                    answer.fingerprint.clone(),
                );
                ed.web_save_pins();
                ed.web_send_pins(&answer.profile);
                ed.set_message(format!(
                    "Trusting this certificate for {} ({})",
                    answer.host, answer.profile
                ));
                if ed.is_web_page(answer.buffer) {
                    ed.web_command(WebCommand::Reload {
                        buffer: answer.buffer,
                    });
                }
            } else {
                ed.set_message(format!("{}'s certificate is not trusted", answer.host));
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("no", "do not trust it"),
            Candidate::annotated("yes", "trust this certificate for this host from now on"),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.browser.web.certs.pending.insert(0, ask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: web/browser#R139
    #[test]
    fn only_local_hosts_may_be_pinned() {
        for host in [
            "nas.local",
            "192.168.1.2",
            "media.tail1.ts.net",
            "[fd00::1]",
            "nas",
        ] {
            assert!(local(host), "{host}");
        }
        for host in ["example.com", "8.8.8.8", "bank.example"] {
            assert!(!local(host), "{host}");
        }
        assert_eq!(shown("ab01"), "AB:01");
    }
}
