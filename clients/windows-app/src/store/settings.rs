//! Settings defaults: the Mac app's (AppState.swift), so a fresh install
//! behaves the same. Placeholder from P0 phase A; P2 owns this file (load,
//! save, migration, corrupt-file fallback).

use std::collections::BTreeMap;

use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};

use crate::contracts::{AppSettings, Chord, Companion};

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

#[cfg(test)]
mod tests {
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
}
