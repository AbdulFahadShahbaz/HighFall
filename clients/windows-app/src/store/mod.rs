//! P2 STORE: settings, the key vault and key check, history, memory, app
//! notes, models and agent CLIs, redaction, the diagnostic report, the
//! status file and open-at-login (WINDOWS_APP_PLAN.md F04, F05, F16, F17,
//! F18, F21, F22).
//!
//! Everything here is pure and tested on any OS, except the Win32 parts:
//! `paths::known_folders` (shell), `win_acl`, `win_vault`, `win_http` and
//! the registry half of `login_item`. The last four need `windows` crate
//! features windows-app/Cargo.toml does not enable yet, so they are
//! compiled out behind `cfg(all(windows, any()))` with a TODO(P0) each
//! (P0: enable the features, then replace `all(windows, any())` with
//! `windows` in mod.rs, win_acl.rs, win_vault.rs, win_http.rs and
//! login_item.rs);
//! until then [`default_vault`] is in memory and [`default_http`] reaches
//! loopback only.

pub mod agent_cli;
pub mod history;
pub mod keycheck;
pub mod login_item;
pub mod memory;
pub mod models;
pub mod notes;
pub mod paths;
pub mod redact;
pub mod report;
pub mod settings;
pub mod vault;
pub mod win_acl;
pub mod win_http;
pub mod win_vault;

use std::path::PathBuf;
use std::sync::Arc;

pub use agent_cli::{AgentCli, extract_login_url, find_agent_cli};
pub use history::{StepRecord, TaskBook, TaskRecord};
pub use keycheck::{Http, KeyVerdict, check_key};
pub use login_item::{login_item_enabled, set_login_item, startup_approved_disabled};
pub use memory::MemoryStore;
pub use models::{ModelChoice, ProviderInfo, first_working, key_accounts, providers, settle_provider};
pub use notes::{NotesOp, notes_args, parse_notes};
pub use paths::{Paths, paths};
pub use redact::redact;
pub use report::diagnostic_report;
pub use settings::{classify, load, save};
pub use vault::{MemVault, key_fingerprint};

use crate::contracts::{AppSettings, SecretStore, SettingsChange, StoreApi};

/// Whether this build keeps keys in Credential Manager.
pub const CREDENTIAL_MANAGER: bool = cfg!(all(windows, any()));

/// The vault this build uses: Credential Manager on Windows (once its
/// feature is enabled), else memory only (keys are gone at exit).
pub fn default_vault() -> Arc<dyn SecretStore> {
    #[cfg(all(windows, any()))]
    {
        Arc::new(win_vault::CredVault)
    }
    #[cfg(not(all(windows, any())))]
    {
        Arc::new(MemVault::new())
    }
}

/// The network for the key check and the Ollama probe: WinHTTP on Windows
/// (once its feature is enabled), else plain HTTP to loopback only (the key
/// check then answers NoAnswer and the user may save anyway).
pub fn default_http() -> Box<dyn Http> {
    #[cfg(all(windows, any()))]
    {
        Box::new(win_http::WinHttp)
    }
    #[cfg(not(all(windows, any())))]
    {
        Box::new(keycheck::LoopbackHttp)
    }
}

/// The settings store behind `contracts::StoreApi`: the settings in memory,
/// saved to `path` on every change (None: never written, `--self-test`).
pub struct Store {
    path: Option<PathBuf>,
    current: AppSettings,
}

impl Store {
    /// Load the settings at `p` (defaults when missing or unreadable).
    pub fn open(p: &Paths) -> Store {
        Store {
            current: settings::load(&p.settings),
            path: Some(p.settings.clone()),
        }
    }

    /// Settings that are never saved.
    pub fn in_memory(s: AppSettings) -> Store {
        Store { path: None, current: s }
    }
}

impl StoreApi for Store {
    fn settings(&self) -> AppSettings {
        self.current.clone()
    }

    fn update(&mut self, mut new: AppSettings) -> Result<SettingsChange, String> {
        settings::normalize(&mut new);
        let change = settings::classify(&self.current, &new);
        if let Some(p) = &self.path {
            settings::save(p, &new)?;
        }
        self.current = new;
        Ok(change)
    }
}

#[cfg(test)]
mod tests {
    use super::paths::test_dir::TestDir;
    use super::*;
    use freefall_client_core::protocol::Mode;

    #[test]
    fn the_store_saves_and_classifies() {
        let d = TestDir::new("store");
        let p = Paths::under(d.path());
        let mut st = Store::open(&p);
        assert_eq!(st.settings(), AppSettings::default());
        let mut s = st.settings();
        s.mode = Mode::Guide;
        s.countdown = 40;
        assert_eq!(st.update(s).unwrap(), SettingsChange::Reconnect);
        assert_eq!(st.settings().countdown, 10, "normalized");
        let mut s = st.settings();
        s.provider = "Gemini".into();
        assert_eq!(st.update(s.clone()).unwrap(), SettingsChange::Restart);
        assert_eq!(st.update(s).unwrap(), SettingsChange::Nothing);
        let again = Store::open(&p);
        assert_eq!(again.settings().mode, Mode::Guide);
        assert_eq!(again.settings().provider, "Gemini");
        let mut mem = Store::in_memory(AppSettings::default());
        let mut s = mem.settings();
        s.voice_on = true;
        assert_eq!(mem.update(s).unwrap(), SettingsChange::Reconnect);
    }

    #[test]
    fn the_defaults_of_this_build() {
        let v = default_vault();
        if !CREDENTIAL_MANAGER {
            v.set("OPENAI_API_KEY", "k").unwrap();
            assert_eq!(v.get("OPENAI_API_KEY").as_deref(), Some("k"));
        }
        let _ = default_http();
    }
}
