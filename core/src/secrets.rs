//! Secrets the owner gives edom once and that it keeps for them: a server's password, a
//! passphrase. The app keeps them in the macOS Keychain (the shell's `KeychainSecrets`,
//! SEC-0078); the core only sees this interface, and tests use [`MemSecrets`], so that no
//! test reaches the owner's Keychain.
//!
//! A secret is named by an account string of the feature's choosing
//! (`bookmark-sync password https://dav.example/`). A read or a write may block (the
//! Keychain may ask the owner), so neither is called on the editor's thread.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// Where secrets are kept.
pub trait Secrets: Send + Sync {
    /// The secret kept under `account`, `None` if there is none.
    fn read(&self, account: &str) -> Result<Option<String>, String>;
    /// Keep `secret` under `account`, in place of what was kept there.
    fn write(&self, account: &str, secret: &str) -> Result<(), String>;
}

/// Secrets in memory: they last until edom quits. The default, and what tests use.
#[derive(Default)]
pub struct MemSecrets {
    kept: Mutex<HashMap<String, String>>,
}

impl MemSecrets {
    pub fn new() -> MemSecrets {
        MemSecrets::default()
    }

    /// The accounts that have a secret, sorted (for tests: never the secrets).
    pub fn accounts(&self) -> Vec<String> {
        let mut accounts: Vec<String> = self
            .kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        accounts.sort();
        accounts
    }
}

impl Secrets for MemSecrets {
    fn read(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self
            .kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(account)
            .cloned())
    }

    fn write(&self, account: &str, secret: &str) -> Result<(), String> {
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
}
