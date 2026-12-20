//! The key vault (F05, UI-05, RT-14): provider keys by account (the
//! environment variable name the brain reads), behind
//! `contracts::SecretStore`. Windows: Credential Manager generic
//! credentials named `Freefall/<ACCOUNT>` (`win_vault::CredVault`); tests
//! and the self-test: [`MemVault`].
//!
//! Keys are read only to hand them to the brain the app starts (child
//! environment only) or to scrub them from a report; the UI never shows one
//! ("Saved in Credential Manager").

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Mutex, OnceLock};

use crate::contracts::SecretStore;

/// The Credential Manager target prefix.
pub const TARGET_PREFIX: &str = "Freefall/";

/// `Freefall/OPENAI_API_KEY`.
pub fn target_name(account: &str) -> String {
    format!("{TARGET_PREFIX}{account}")
}

/// The account of one of our targets (case as stored), None for others.
pub fn account_of(target: &str) -> Option<&str> {
    let head = target.get(..TARGET_PREFIX.len())?;
    if !head.eq_ignore_ascii_case(TARGET_PREFIX) {
        return None;
    }
    let a = &target[TARGET_PREFIX.len()..];
    valid_account(a).then_some(a)
}

/// An account is an environment variable name: `A-Z`, `0-9` and `_`, not
/// starting with a digit, at most 128 characters.
pub fn valid_account(a: &str) -> bool {
    !a.is_empty()
        && a.len() <= 128
        && !a.starts_with(|c: char| c.is_ascii_digit())
        && a.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A key as pasted: trimmed, refused when empty, too long or holding a
/// control character (it would break the header or the environment block).
pub fn clean_key(v: &str) -> Result<String, String> {
    let k = v.trim();
    if k.is_empty() {
        return Err("Paste a key first.".into());
    }
    if k.len() > 4096 {
        return Err("That is too long to be a key.".into());
    }
    if k.chars().any(|c| c.is_control()) {
        return Err("The key has a line break or another control character in it.".into());
    }
    Ok(k.to_string())
}

/// Keys in memory only (tests, `--self-test`).
#[derive(Default)]
pub struct MemVault(Mutex<BTreeMap<String, String>>);

impl MemVault {
    pub fn new() -> MemVault {
        MemVault::default()
    }

    pub fn with(entries: &[(&str, &str)]) -> MemVault {
        let v = MemVault::new();
        for (a, k) in entries {
            v.set(a, k).expect("valid test entry");
        }
        v
    }
}

impl SecretStore for MemVault {
    fn get(&self, account: &str) -> Option<String> {
        self.0.lock().ok()?.get(account).cloned()
    }

    fn set(&self, account: &str, v: &str) -> Result<(), String> {
        if !valid_account(account) {
            return Err(format!("not a key name: {account}"));
        }
        let k = clean_key(v)?;
        self.0.lock().map_err(|e| e.to_string())?.insert(account.into(), k);
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        self.0.lock().map_err(|e| e.to_string())?.remove(account);
        Ok(())
    }

    fn accounts(&self) -> Vec<String> {
        self.0.lock().map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }
}

/// Whether a key is saved for `account` (reads it, never shows it).
pub fn has_key(store: &dyn SecretStore, account: &str) -> bool {
    store.get(account).is_some_and(|k| !k.is_empty())
}

/// The saved keys of `accounts`, for the brain's child environment only.
pub fn brain_keys(store: &dyn SecretStore, accounts: &[String]) -> Vec<(String, String)> {
    accounts
        .iter()
        .filter_map(|a| store.get(a).filter(|k| !k.is_empty()).map(|k| (a.clone(), k)))
        .collect()
}

/// Every saved key value, for scrubbing a report or a log line.
pub fn all_secrets(store: &dyn SecretStore, accounts: &[String]) -> Vec<String> {
    brain_keys(store, accounts).into_iter().map(|(_, k)| k).collect()
}

/// In-memory fingerprint of the keys a brain was started with, so a changed
/// key restarts it (BrainLaunch.fingerprint). Seeded once per process and
/// never persisted or logged: it cannot be checked against a guess offline.
pub fn key_fingerprint(store: &dyn SecretStore, accounts: &[String]) -> u64 {
    let mut keys = brain_keys(store, accounts);
    keys.sort();
    keys.dedup();
    fingerprint(&keys)
}

/// [`key_fingerprint`] of given (account, key) pairs.
pub fn fingerprint(keys: &[(String, String)]) -> u64 {
    static SEED: OnceLock<std::collections::hash_map::RandomState> = OnceLock::new();
    let mut h = SEED
        .get_or_init(std::collections::hash_map::RandomState::new)
        .build_hasher();
    let mut sorted: Vec<&(String, String)> = keys.iter().filter(|(_, v)| !v.is_empty()).collect();
    sorted.sort();
    for (a, k) in sorted {
        h.write(a.as_bytes());
        h.write_u8(0);
        h.write(k.as_bytes());
        h.write_u8(0);
    }
    h.finish()
}

/// What a key form holds until the save succeeds (KeychainDraft.swift):
/// the draft stays when the vault refused it, and is gone once saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyDraft {
    pub account: String,
    pub text: String,
    pub error: Option<String>,
}

impl KeyDraft {
    pub fn new(account: &str) -> KeyDraft {
        KeyDraft {
            account: account.into(),
            ..KeyDraft::default()
        }
    }

    /// Save into `store`; true when saved (the draft is then emptied).
    pub fn save(&mut self, store: &dyn SecretStore) -> bool {
        match clean_key(&self.text).and_then(|k| store.set(&self.account, &k)) {
            Ok(()) => {
                self.text.clear();
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_vault() {
        let v = MemVault::new();
        assert!(v.get("OPENAI_API_KEY").is_none());
        v.set("OPENAI_API_KEY", "  sk-1  ").unwrap();
        assert_eq!(v.get("OPENAI_API_KEY").as_deref(), Some("sk-1"));
        v.set("GEMINI_API_KEY", "g").unwrap();
        assert_eq!(
            v.accounts(),
            vec!["GEMINI_API_KEY".to_string(), "OPENAI_API_KEY".to_string()]
        );
        v.delete("GEMINI_API_KEY").unwrap();
        v.delete("GEMINI_API_KEY").unwrap(); // deleting what is gone is fine
        assert_eq!(v.accounts().len(), 1);
        assert!(v.set("bad name", "x").is_err());
        assert!(v.set("OPENAI_API_KEY", "a\nb").is_err());
        assert!(v.set("OPENAI_API_KEY", " ").is_err());
        assert!(has_key(&v, "OPENAI_API_KEY") && !has_key(&v, "X"));
        // Shared across threads behind the trait.
        let shared: std::sync::Arc<dyn SecretStore> = std::sync::Arc::new(v);
        let s2 = shared.clone();
        std::thread::spawn(move || s2.set("DEEPSEEK_API_KEY", "d").unwrap())
            .join()
            .unwrap();
        assert!(shared.get("DEEPSEEK_API_KEY").is_some());
    }

    #[test]
    fn target_names() {
        assert_eq!(target_name("OPENAI_API_KEY"), "Freefall/OPENAI_API_KEY");
        assert_eq!(account_of("Freefall/OPENAI_API_KEY"), Some("OPENAI_API_KEY"));
        assert_eq!(account_of("freefall/X_KEY"), Some("X_KEY"));
        assert_eq!(account_of("Other/OPENAI_API_KEY"), None);
        assert_eq!(account_of("Freefall/"), None);
        assert_eq!(account_of("Freefall/a b"), None);
        assert!(!valid_account("1KEY") && valid_account("K1"));
    }

    #[test]
    fn keys_for_the_brain_and_the_fingerprint() {
        let v = MemVault::with(&[("OPENAI_API_KEY", "o"), ("GEMINI_API_KEY", "g")]);
        let acc = vec!["GEMINI_API_KEY".to_string(), "ANTHROPIC_API_KEY".to_string()];
        assert_eq!(
            brain_keys(&v, &acc),
            vec![("GEMINI_API_KEY".to_string(), "g".to_string())]
        );
        assert_eq!(all_secrets(&v, &acc), vec!["g".to_string()]);
        let a = key_fingerprint(&v, &acc);
        assert_eq!(a, key_fingerprint(&v, &acc), "stable in a process");
        let order = vec!["ANTHROPIC_API_KEY".to_string(), "GEMINI_API_KEY".to_string()];
        assert_eq!(a, key_fingerprint(&v, &order), "order does not matter");
        v.set("GEMINI_API_KEY", "g2").unwrap();
        assert_ne!(a, key_fingerprint(&v, &acc), "a changed key restarts the brain");
        v.set("ANTHROPIC_API_KEY", "x").unwrap();
        let b = key_fingerprint(&v, &acc);
        v.delete("ANTHROPIC_API_KEY").unwrap();
        assert_ne!(b, key_fingerprint(&v, &acc));
    }

    #[test]
    fn a_draft_stays_until_saved() {
        let v = MemVault::new();
        let mut d = KeyDraft::new("OPENAI_API_KEY");
        d.text = "  ".into();
        assert!(!d.save(&v));
        assert!(d.error.is_some());
        d.text = "sk-abc".into();
        assert!(d.save(&v));
        assert!(d.text.is_empty() && d.error.is_none());
        assert_eq!(v.get("OPENAI_API_KEY").as_deref(), Some("sk-abc"));
        let mut bad = KeyDraft::new("bad name");
        bad.text = "k".into();
        assert!(!bad.save(&v));
        assert_eq!(bad.text, "k", "the draft is kept when the vault refuses");
    }
}
