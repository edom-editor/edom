//! The secrets the core asks for (the bookmark sync's WebDAV password and floccus
//! passphrase, SEC-0078), kept in the macOS Keychain as edom keeps the cookie jars' key
//! (WV-0026, SEC-0063): a generic password per secret, service [`SERVICE`], never
//! synchronised, on this device only. Only the owner's plain run uses it; every other run
//! keeps secrets in memory ([`petra::edom_core::MemSecrets`]).

use edom_webview::Keychain;
use petra::edom_core::Secrets;

/// The Keychain service of the core's secrets; the account names the secret.
pub const SERVICE: &str = "edom Secrets";

/// Secrets in the Keychain. Called from the bookmark sync's thread, never the window's: a
/// read may wait for the owner to answer a Keychain prompt.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeychainSecrets;

impl Secrets for KeychainSecrets {
    fn read(&self, account: &str) -> Result<Option<String>, String> {
        match Keychain::new(SERVICE, account).read()? {
            Some(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| "the Keychain's secret is not text".to_owned()),
            None => Ok(None),
        }
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        let item = Keychain::new(SERVICE, account);
        // A new item, or the secret of the one there.
        item.write(secret.as_bytes())
            .or_else(|_| item.update(secret.as_bytes()))
    }
}
