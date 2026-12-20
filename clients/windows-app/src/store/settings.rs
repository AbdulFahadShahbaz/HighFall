//! settings.json (F04, UI-04): the Mac app's keys and defaults
//! (AppState.swift), loaded leniently, saved atomically, migrated, and the
//! classifier that says what a change needs (F10).
//!
//! Loading never fails: a missing file gives the defaults; a value of the
//! wrong type falls back to that key's default (as the Mac reads each
//! UserDefaults key on its own); a file that is not a JSON object gives the
//! defaults. Whenever something was dropped the file as found is kept as
//! `settings.json.bad`, so nothing the user had is lost without a trace.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};
use serde_json::{Map, Value};

use crate::contracts::{AppSettings, Chord, Companion, SettingsChange};

/// Ctrl+Space (push to talk) and Ctrl+Shift+Space (open), the plan's
/// defaults without an IME layout.
pub const VK_SPACE: u32 = 0x20;

impl Default for Companion {
    fn default() -> Self {
        Companion {
            talk: Some(Chord {
                ctrl: true,
                alt: false,
                shift: false,
                win: false,
                vk: VK_SPACE,
            }),
            stop: None,
            open: Some(Chord {
                ctrl: true,
                alt: false,
                shift: true,
                win: false,
                vk: VK_SPACE,
            }),
            microphone_id: None,
            memory_enabled: true,
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            mode: Mode::Background,
            brain_url: DEFAULT_BRAIN_URL.to_string(),
            // Never chosen: the first-model pick fills both (P2).
            provider: String::new(),
            model: String::new(),
            provider_picked_for_me: false,
            drive_consent: false,
            confirm_risky: true,
            countdown: 3,
            show_buddy: true,
            follow_cursor: true,
            speed: 0.5,
            see_freefall: false,
            drawing_on: true,
            drawings_visible: true,
            cursor_speed: "normal".into(),
            onboarded: false,
            onboarding_step: None,
            capture_mode: "screen".into(),
            private_app: String::new(),
            display: 1,
            auto_start_brain: true,
            update_daily_check: false,
            update_last_check: None,
            voice_local: false,
            voice_language: String::new(),
            pointer_tolerance: "standard".into(),
            voice_on: false,
            voice_engine: "system".into(),
            voice_name: String::new(),
            voice_rate: 0.5,
            speech_model: String::new(),
            live_provider: String::new(),
            disclosure_recipients: None,
            disclosure_accepted: None,
            provider_before_chatgpt: None,
            model_before_chatgpt: None,
            companion: Companion::default(),
            extra: BTreeMap::new(),
        }
    }
}

/// The copy of an unreadable settings file.
pub fn bad_copy_path(p: &Path) -> PathBuf {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    p.with_file_name(format!("{name}.bad"))
}

/// What [`load_report`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub settings: AppSettings,
    /// Keys whose values could not be read (their defaults are used).
    pub dropped: Vec<String>,
    /// The file was not JSON at all: every value is a default.
    pub corrupt: bool,
    /// `disclosureAccepted` was turned into `disclosureRecipients`.
    pub migrated: bool,
}

/// Load settings; defaults when missing or unreadable. The legacy
/// disclosure flag is migrated with the companies the planner of the saved
/// provider sends to (what the old screen named).
pub fn load(p: &Path) -> AppSettings {
    load_report(p, &legacy_recipients).settings
}

/// [`load`] with the legacy recipients injected, saying what it did. The
/// `.bad` copy is written here; a migrated file is saved back at once (as
/// the Mac rewrites the key on launch).
pub fn load_report(p: &Path, legacy: &dyn Fn(&AppSettings) -> Vec<String>) -> Loaded {
    let text = match std::fs::read(p) {
        Ok(b) => b,
        Err(_) => {
            return Loaded {
                settings: AppSettings::default(),
                dropped: vec![],
                corrupt: false,
                migrated: false,
            };
        }
    };
    let mut out = parse(&text);
    if out.corrupt || !out.dropped.is_empty() {
        let _ = std::fs::write(bad_copy_path(p), &text);
    }
    out.migrated = migrate(&mut out.settings, legacy);
    if out.migrated {
        let _ = save(p, &out.settings);
    }
    out
}

/// Parse settings.json bytes, key by key: a key whose value cannot be read
/// is dropped (its default is used) and named in `dropped`.
pub fn parse(bytes: &[u8]) -> Loaded {
    let corrupt = |_| Loaded {
        settings: AppSettings::default(),
        dropped: vec![],
        corrupt: true,
        migrated: false,
    };
    let obj: Map<String, Value> = match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(m)) => m,
        Ok(_) => return corrupt(()),
        Err(_) => return corrupt(()),
    };
    let mut kept = Map::new();
    let mut dropped = vec![];
    for (k, v) in obj {
        let mut one = Map::new();
        one.insert(k.clone(), v.clone());
        if serde_json::from_value::<AppSettings>(Value::Object(one)).is_ok() {
            kept.insert(k, v);
        } else {
            dropped.push(k);
        }
    }
    let mut settings: AppSettings = serde_json::from_value(Value::Object(kept)).unwrap_or_default();
    normalize(&mut settings);
    Loaded {
        settings,
        dropped,
        corrupt: false,
        migrated: false,
    }
}

/// Clamp values to what the UI offers (the Mac clamps countdown on read).
pub fn normalize(s: &mut AppSettings) {
    s.countdown = s.countdown.clamp(1, 10);
    s.display = s.display.max(1);
    s.speed = clamp01(s.speed, 0.5);
    s.voice_rate = clamp01(s.voice_rate, 0.5);
    if !["slow", "normal", "fast"].contains(&s.cursor_speed.as_str()) {
        s.cursor_speed = "normal".into();
    }
    if !["screen", "app"].contains(&s.capture_mode.as_str()) {
        s.capture_mode = "screen".into();
    }
    if !["sensitive", "standard", "assistive"].contains(&s.pointer_tolerance.as_str()) {
        s.pointer_tolerance = "standard".into();
    }
    if !["system", "cloud"].contains(&s.voice_engine.as_str()) {
        s.voice_engine = "system".into(); // cloud is opt-in
    }
    if s.brain_url.trim().is_empty() {
        s.brain_url = DEFAULT_BRAIN_URL.into();
    }
}

fn clamp01(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { fallback }
}

/// Before the recipient set existed a plain `disclosureAccepted` flag was
/// stored. An old `true` counts as accepted for what that screen named
/// (`legacy`); either way the flag goes. Returns whether anything changed.
pub fn migrate(s: &mut AppSettings, legacy: &dyn Fn(&AppSettings) -> Vec<String>) -> bool {
    let Some(accepted) = s.disclosure_accepted.take() else {
        return false;
    };
    if s.disclosure_recipients.is_none() && accepted {
        let mut r = legacy(s);
        r.sort();
        r.dedup();
        s.disclosure_recipients = Some(r);
    }
    true
}

/// The companies the saved provider's planner sends to: the legacy
/// disclosure named the planner only (Live off).
pub fn legacy_recipients(s: &AppSettings) -> Vec<String> {
    // An install old enough to hold the flag implicitly used OpenAI.
    let provider = if s.provider.trim().is_empty() {
        super::models::LEGACY_PROVIDER
    } else {
        s.provider.as_str()
    };
    let spec = super::models::spec(provider, &s.model);
    freefall_client_core::disclosure::recipient(&spec, &freefall_client_core::disclosure::env_base_url)
        .into_iter()
        .collect()
}

/// Save atomically (temp file, then a rename over the old one). Unknown
/// keys a newer app wrote are kept (`extra`); the migrated legacy flag is
/// not written back.
pub fn save(p: &Path, s: &AppSettings) -> Result<(), String> {
    let mut v = serde_json::to_value(s).map_err(|e| e.to_string())?;
    if let Value::Object(m) = &mut v {
        m.retain(|_, v| !v.is_null()); // an unset optional is an absent key, as in UserDefaults
    }
    let text = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    super::paths::write_atomic(p, &text)
}

/// What a settings change needs (F03, F10):
///
/// - `Restart`: what the brain the app starts runs with: the provider and
///   model (`--app-provider`), the keys it gets (the Live provider adds its
///   key), the speech-to-text flags (`--stt`, `--stt-language`), its address
///   and whether the app starts it. The host (P1) turns this into
///   `Reconnect` for a brain the app did not start (BrainLaunch.settingsChange).
/// - `Reconnect`: what session.create carries: mode and Drive consent,
///   confirmations, capture scope, whether our windows and drawings are
///   seen, the draw and voice-out capabilities.
/// - `Nothing`: everything the app applies itself (countdown, companion
///   look, shortcuts, memory, which is sent with memory.set, updates...).
pub fn classify(old: &AppSettings, new: &AppSettings) -> SettingsChange {
    let restart = old.provider != new.provider
        || old.model.trim() != new.model.trim()
        || old.voice_local != new.voice_local
        || old.voice_language != new.voice_language
        || old.speech_model != new.speech_model
        || old.live_provider != new.live_provider
        || old.brain_url.trim() != new.brain_url.trim()
        || old.auto_start_brain != new.auto_start_brain;
    if restart {
        return SettingsChange::Restart;
    }
    let reconnect = old.mode != new.mode
        || old.drive_consent != new.drive_consent
        || old.confirm_risky != new.confirm_risky
        || old.capture_mode != new.capture_mode
        || (new.capture_mode == "app" && old.private_app != new.private_app)
        || (new.capture_mode == "screen" && old.display != new.display)
        || old.see_freefall != new.see_freefall
        || old.drawing_on != new.drawing_on
        || old.drawings_visible != new.drawings_visible
        || old.voice_on != new.voice_on
        || old.disclosure_recipients != new.disclosure_recipients;
    if reconnect {
        SettingsChange::Reconnect
    } else {
        SettingsChange::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::super::paths::test_dir::TestDir;
    use super::*;

    #[test]
    fn defaults_match_the_mac_app() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, AppSettings::default());
        assert_eq!(s.mode, Mode::Background);
        assert_eq!(s.brain_url, DEFAULT_BRAIN_URL);
        assert!(s.confirm_risky && s.show_buddy && s.follow_cursor && s.auto_start_brain);
        assert!(!s.drive_consent && !s.voice_on && !s.update_daily_check && !s.see_freefall);
        assert_eq!((s.countdown, s.speed, s.voice_rate), (3, 0.5, 0.5));
        assert_eq!(s.capture_mode, "screen");
        assert_eq!(s.voice_engine, "system");
        assert!(s.companion.memory_enabled);
        assert!(s.companion.talk.is_some() && s.companion.stop.is_none());
        // A partial companion object keeps the other defaults.
        let s: AppSettings = serde_json::from_str(r#"{"companion":{"memoryEnabled":false}}"#).unwrap();
        assert!(!s.companion.memory_enabled);
        assert_eq!(s.companion.open, Companion::default().open);
    }

    #[test]
    fn round_trip_keeps_every_value_and_unknown_keys() {
        let d = TestDir::new("settings-rt");
        let p = d.path().join("Freefall").join("settings.json");
        let mut s = AppSettings {
            mode: Mode::Guide,
            provider: "OpenAI".into(),
            model: "gpt-6-luna".into(),
            countdown: 7,
            onboarding_step: Some("voice".into()),
            disclosure_recipients: Some(vec!["OpenAI".into()]),
            ..AppSettings::default()
        };
        s.companion.stop = Some(Chord {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: 0x1B,
        });
        s.extra.insert("futureKey".into(), serde_json::json!({"a": [1, 2]}));
        save(&p, &s).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("\"brainURL\"") && text.contains("\"futureKey\""));
        assert!(!text.contains("disclosureAccepted"), "unset optionals are absent");
        assert_eq!(load(&p), s);
        assert!(!bad_copy_path(&p).exists());
    }

    #[test]
    fn a_missing_file_gives_defaults() {
        let d = TestDir::new("settings-missing");
        assert_eq!(load(&d.path().join("none.json")), AppSettings::default());
    }

    #[test]
    fn a_corrupt_file_falls_back_and_keeps_a_bad_copy() {
        let d = TestDir::new("settings-bad");
        let p = d.path().join("settings.json");
        std::fs::write(&p, b"{ not json").unwrap();
        let l = load_report(&p, &|_| vec![]);
        assert!(l.corrupt);
        assert_eq!(l.settings, AppSettings::default());
        assert_eq!(std::fs::read(bad_copy_path(&p)).unwrap(), b"{ not json");
        // A JSON value that is not an object is corrupt too.
        std::fs::write(&p, b"[1,2]").unwrap();
        assert!(load_report(&p, &|_| vec![]).corrupt);
    }

    #[test]
    fn a_bad_value_drops_only_its_key() {
        let d = TestDir::new("settings-key");
        let p = d.path().join("settings.json");
        std::fs::write(
            &p,
            br#"{"countdown":"soon","mode":"drive","provider":"Gemini","companion":{"talk":5}}"#,
        )
        .unwrap();
        let l = load_report(&p, &|_| vec![]);
        assert!(!l.corrupt);
        assert_eq!(l.dropped, vec!["companion".to_string(), "countdown".to_string()]);
        assert_eq!(l.settings.mode, Mode::Drive);
        assert_eq!(l.settings.provider, "Gemini");
        assert_eq!(l.settings.countdown, 3);
        assert_eq!(l.settings.companion, Companion::default());
        assert!(bad_copy_path(&p).exists());
    }

    #[test]
    fn values_are_clamped() {
        let l =
            parse(br#"{"countdown":99,"display":0,"speed":7.5,"cursorSpeed":"warp","voiceEngine":"x","brainURL":" "}"#);
        let s = l.settings;
        assert_eq!((s.countdown, s.display, s.speed), (10, 1, 1.0));
        assert_eq!(s.cursor_speed, "normal");
        assert_eq!(s.voice_engine, "system");
        assert_eq!(s.brain_url, DEFAULT_BRAIN_URL);
        assert_eq!(parse(br#"{"countdown":0}"#).settings.countdown, 1);
    }

    #[test]
    fn the_legacy_disclosure_flag_migrates() {
        let d = TestDir::new("settings-migrate");
        let p = d.path().join("settings.json");
        std::fs::write(&p, br#"{"provider":"OpenAI","disclosureAccepted":true}"#).unwrap();
        let l = load_report(&p, &|s| vec![format!("{} Inc", s.provider), "B".into(), "B".into()]);
        assert!(l.migrated);
        assert_eq!(
            l.settings.disclosure_recipients,
            Some(vec!["B".to_string(), "OpenAI Inc".to_string()])
        );
        assert_eq!(l.settings.disclosure_accepted, None);
        // Saved back without the old key.
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("disclosureRecipients") && !text.contains("disclosureAccepted"));
        // An old `false` just goes; an existing set is kept as it is.
        let mut s = AppSettings {
            disclosure_accepted: Some(false),
            ..AppSettings::default()
        };
        assert!(migrate(&mut s, &|_| vec!["X".into()]));
        assert_eq!(s.disclosure_recipients, None);
        let mut s = AppSettings {
            disclosure_accepted: Some(true),
            disclosure_recipients: Some(vec!["Kept".into()]),
            ..AppSettings::default()
        };
        assert!(migrate(&mut s, &|_| vec!["X".into()]));
        assert_eq!(s.disclosure_recipients, Some(vec!["Kept".to_string()]));
        assert!(!migrate(&mut s, &|_| vec![]));
    }

    #[test]
    fn the_legacy_recipient_of_an_unset_provider_is_openai() {
        assert_eq!(legacy_recipients(&AppSettings::default()), vec!["OpenAI".to_string()]);
    }

    #[test]
    fn the_default_legacy_recipient_is_the_planner_company() {
        let s = AppSettings {
            provider: "Anthropic".into(),
            model: "claude-haiku-5-5".into(),
            ..AppSettings::default()
        };
        assert_eq!(legacy_recipients(&s), vec!["Anthropic".to_string()]);
    }

    #[test]
    fn the_change_classifier() {
        let base = AppSettings::default();
        let with = |f: &dyn Fn(&mut AppSettings)| {
            let mut s = base.clone();
            f(&mut s);
            classify(&base, &s)
        };
        use SettingsChange::*;
        assert_eq!(classify(&base, &base), Nothing);
        assert_eq!(with(&|s| s.provider = "OpenAI".into()), Restart);
        assert_eq!(with(&|s| s.model = "m".into()), Restart);
        assert_eq!(with(&|s| s.voice_local = true), Restart);
        assert_eq!(with(&|s| s.voice_language = "fr".into()), Restart);
        assert_eq!(with(&|s| s.speech_model = "whisper".into()), Restart);
        assert_eq!(with(&|s| s.live_provider = "gemini-live".into()), Restart);
        assert_eq!(with(&|s| s.brain_url = "ws://127.0.0.1:9/v1/session".into()), Restart);
        assert_eq!(with(&|s| s.auto_start_brain = false), Restart);
        assert_eq!(with(&|s| s.mode = Mode::Drive), Reconnect);
        assert_eq!(with(&|s| s.drive_consent = true), Reconnect);
        assert_eq!(with(&|s| s.confirm_risky = false), Reconnect);
        assert_eq!(with(&|s| s.capture_mode = "app".into()), Reconnect);
        assert_eq!(with(&|s| s.display = 2), Reconnect);
        assert_eq!(
            with(&|s| s.private_app = "notepad.exe".into()),
            Nothing,
            "not the shared scope"
        );
        assert_eq!(with(&|s| s.see_freefall = true), Reconnect);
        assert_eq!(with(&|s| s.drawings_visible = false), Reconnect);
        assert_eq!(with(&|s| s.voice_on = true), Reconnect);
        assert_eq!(with(&|s| s.countdown = 9), Nothing);
        assert_eq!(with(&|s| s.show_buddy = false), Nothing);
        assert_eq!(with(&|s| s.companion.memory_enabled = false), Nothing);
        assert_eq!(with(&|s| s.update_daily_check = true), Nothing);
        assert_eq!(with(&|s| s.voice_rate = 0.9), Nothing);
    }
}
