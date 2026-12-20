//! What each mode can do, in plain words, and what to offer when the mode in
//! force is why nothing happened: Dry-run and Guide never click or type,
//! Background works inside one picked app (and runs nothing until one is
//! picked), and only Drive reaches the Start menu, the Windows key and any
//! app. The command box shows the offer as a card with one-click fixes
//! ("Switch to Drive" goes through the Drive consent, "Pick an app" opens
//! the picker). Pure.

use crate::contracts::Mode;

/// A one-click fix the card offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeFix {
    /// Switch to Drive (the Drive consent dialog first, when not given).
    Drive,
    /// Switch to Background (the app picker when no app is picked).
    Background,
    /// Pick the app Background works in.
    PickApp,
}

/// The card: one plain sentence and up to two buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeCard {
    pub note: String,
    pub primary: (String, ModeFix),
    pub secondary: Option<(String, ModeFix)>,
}

pub const SWITCH_TO_DRIVE: &str = "Switch to Drive";
pub const USE_BACKGROUND: &str = "Use Background";
pub const PICK_AN_APP: &str = "Pick an app";

/// The mode's name as the picker shows it.
pub fn title(m: Mode) -> &'static str {
    match m {
        Mode::DryRun => "Dry-run",
        Mode::Guide => "Guide",
        Mode::Background => "Background",
        Mode::Drive => "Drive",
    }
}

/// What the mode can do, in plain words (under the picker).
pub fn note(m: Mode) -> &'static str {
    match m {
        Mode::DryRun => "Dry-run: plans and shows each step, but nothing is clicked or typed.",
        Mode::Guide => "Guide: explains, points and draws. You do the clicking; it never acts.",
        Mode::Background => {
            "Background: clicks and types inside the one app you pick while you keep working. \
             The Start menu and Windows keys need Drive."
        }
        Mode::Drive => {
            "Drive: uses your real mouse and keyboard anywhere, the Start menu and Windows keys too. \
             Move the mouse to take over; Esc twice stops."
        }
    }
}

/// A short tag for the request line while the mode never acts (the
/// companion and the box's header), so "Thinking…" in Dry-run is never
/// read as "it is about to click". None for the modes that act.
pub fn tag(m: Mode) -> Option<&'static str> {
    match m {
        Mode::DryRun => Some("Dry-run"),
        Mode::Guide => Some("Guide"),
        Mode::Background | Mode::Drive => None,
    }
}

/// `text` with the mode's tag in front, unless it already says the mode.
pub fn tagged(m: Mode, text: &str) -> String {
    let Some(t) = tag(m) else {
        return text.to_string();
    };
    let lower = text.to_lowercase();
    let name = t.to_lowercase();
    if lower.contains(&name) || lower.contains(&name.replace('-', " ")) {
        text.to_string()
    } else {
        format!("{t} · {text}")
    }
}

/// Why no session can open (not a brain problem): the session shares one
/// app (Background always does; Private mode too) and none is picked.
/// `app_missing`: the shared app is needed and not picked. Said when the
/// user presses talk or sends, instead of a wait for a brain that is never
/// asked.
pub fn blocked(m: Mode, app_missing: bool) -> Option<String> {
    if !app_missing {
        return None;
    }
    Some(if m == Mode::Background {
        "Background works inside one app you pick, and nothing runs until you pick it. \
         Pick an app, or switch to Drive."
            .to_string()
    } else {
        "Private mode shares only one app, and nothing runs until you pick it. Pick an app.".to_string()
    })
}

/// The card while the session cannot open (see [`blocked`]).
pub fn blocked_card(m: Mode, app_missing: bool) -> Option<ModeCard> {
    blocked(m, app_missing).map(|note| ModeCard {
        note,
        primary: (PICK_AN_APP.into(), ModeFix::PickApp),
        secondary: (m == Mode::Background).then(|| (SWITCH_TO_DRIVE.into(), ModeFix::Drive)),
    })
}

/// The card after a task ended in a mode that never acts: it planned or
/// explained, and nothing was clicked or typed.
pub fn after_task(m: Mode) -> Option<ModeCard> {
    let note = match m {
        Mode::DryRun => "That was a dry run: Freefall only showed what it would do. Nothing was clicked or typed.",
        Mode::Guide => "Guide only explains and points; it never clicks or types.",
        Mode::Background | Mode::Drive => return None,
    };
    Some(ModeCard {
        note: format!("{note} To let it act, switch modes."),
        primary: (SWITCH_TO_DRIVE.into(), ModeFix::Drive),
        secondary: Some((USE_BACKGROUND.into(), ModeFix::Background)),
    })
}

/// The card after a request failed in Background: a system key, the Start
/// menu or another app is out of its reach.
pub fn after_background_error(m: Mode) -> Option<ModeCard> {
    (m == Mode::Background).then(|| ModeCard {
        note: "Background works only inside the app you picked. The Start menu, the Windows key \
               and other apps need Drive."
            .into(),
        primary: (SWITCH_TO_DRIVE.into(), ModeFix::Drive),
        secondary: None,
    })
}

/// The mode a fix switches to (None for picking an app).
pub fn fix_mode(f: ModeFix) -> Option<Mode> {
    match f {
        ModeFix::Drive => Some(Mode::Drive),
        ModeFix::Background => Some(Mode::Background),
        ModeFix::PickApp => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_says_what_it_can_do() {
        for m in [Mode::DryRun, Mode::Guide, Mode::Background, Mode::Drive] {
            assert!(note(m).starts_with(title(m)), "{m:?}");
        }
        assert!(note(Mode::DryRun).contains("nothing is clicked"));
        assert!(note(Mode::Background).contains("Start menu"), "Start menu needs Drive");
        assert!(note(Mode::Drive).contains("Start menu"));
    }

    #[test]
    fn the_request_line_says_when_nothing_will_be_clicked() {
        assert_eq!(tagged(Mode::DryRun, "Thinking…"), "Dry-run · Thinking…");
        assert_eq!(
            tagged(Mode::Guide, "Listening… release to send"),
            "Guide · Listening… release to send"
        );
        assert_eq!(tagged(Mode::Drive, "Thinking…"), "Thinking…");
        assert_eq!(tagged(Mode::Background, "Done"), "Done");
        // Already said: not twice.
        let done = "Done (dry run: nothing was really clicked or typed)";
        assert_eq!(tagged(Mode::DryRun, done), done);
    }

    #[test]
    fn background_without_an_app_is_never_silent() {
        assert!(blocked(Mode::Background, true).unwrap().contains("switch to Drive"));
        assert_eq!(blocked(Mode::Background, false), None);
        assert!(blocked(Mode::Drive, true).unwrap().starts_with("Private mode"));
        let c = blocked_card(Mode::Background, true).unwrap();
        assert_eq!(c.primary, (PICK_AN_APP.to_string(), ModeFix::PickApp));
        assert_eq!(c.secondary, Some((SWITCH_TO_DRIVE.to_string(), ModeFix::Drive)));
        assert_eq!(blocked_card(Mode::Drive, true).unwrap().secondary, None);
    }

    #[test]
    fn modes_that_never_act_offer_drive_after_a_task() {
        for m in [Mode::DryRun, Mode::Guide] {
            let c = after_task(m).unwrap();
            assert_eq!(c.primary.1, ModeFix::Drive);
            assert_eq!(c.secondary.as_ref().map(|s| s.1), Some(ModeFix::Background));
        }
        assert_eq!(after_task(Mode::Drive), None);
        assert_eq!(after_task(Mode::Background), None);
        assert_eq!(
            after_background_error(Mode::Background).unwrap().primary.1,
            ModeFix::Drive
        );
        assert_eq!(after_background_error(Mode::Drive), None);
        assert_eq!(fix_mode(ModeFix::Drive), Some(Mode::Drive));
        assert_eq!(fix_mode(ModeFix::PickApp), None);
    }
}
