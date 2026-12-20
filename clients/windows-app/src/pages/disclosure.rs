//! The disclosure ("Before Freefall starts"): what is sent, and to whom,
//! before the first frame; asked again when the set of companies grows
//! (Mac `ShareView.swift`, `Disclosure.Consent`). The answer is kept in
//! `~/.freefall/client-consent.json` through `core::consent::Gate`, shared
//! with the command-line client, and mirrored in `disclosureRecipients`.

use std::cell::Cell;
use std::rc::Rc;

use freefall_client_core::consent::Ask;

use crate::contracts::AppSettings;

/// The user's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisclosureAnswer {
    /// "I understand": share as described.
    Understand,
    /// "Use Private mode instead": no frame now; switch to one app.
    UsePrivate,
    /// "Share the whole screen" (from Private mode): no frame now.
    ShareWholeScreen,
    /// Closed: nothing is sent.
    Cancel,
}

/// The window's words.
#[derive(Clone, Debug, PartialEq)]
pub struct DisclosureView {
    pub title: &'static str,
    pub body: String,
    /// "New since you last agreed: ...", when asked again.
    pub new_line: Option<String>,
    /// The line next to the scope switch.
    pub hint: String,
    pub accept: &'static str,
    /// Switches the scope: "Use Private mode instead" or "Share the whole screen".
    pub switch: &'static str,
    /// I understand needs a picked app in Private mode.
    pub accept_enabled: bool,
}

/// "A", "A and B", "A, B and C".
pub fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Companies in `recipients` not accepted yet (all before the first yes).
pub fn unaccepted(accepted: Option<&[String]>, recipients: &[String]) -> Vec<String> {
    recipients
        .iter()
        .filter(|r| !accepted.is_some_and(|a| a.contains(r)))
        .cloned()
        .collect()
}

/// Accepted once, and covering everyone in `recipients`. An empty list
/// (everything stays on this PC) still needs the first acceptance.
pub fn covers(accepted: Option<&[String]>, recipients: &[String]) -> bool {
    accepted.is_some() && unaccepted(accepted, recipients).is_empty()
}

/// "I understand" in settings: the accepted set grows by `recipients`
/// (sorted, as stored). A pre-set install (`disclosureAccepted`) counts as
/// having accepted nobody in particular.
pub fn accept_into(s: &AppSettings, recipients: &[String]) -> AppSettings {
    let mut new = s.clone();
    let mut set: Vec<String> = s.disclosure_recipients.clone().unwrap_or_default();
    for r in recipients {
        if !set.contains(r) {
            set.push(r.clone());
        }
    }
    set.sort();
    new.disclosure_recipients = Some(set);
    new
}

/// The disclosure for `recipients` (who receives data with these settings),
/// `sharing` (the core's line: who does which job), the scope and what was
/// accepted before.
pub fn view(
    recipients: &[String],
    sharing: &str,
    capture_mode: &str,
    private_app: &str,
    voice_local: bool,
    accepted: Option<&[String]>,
) -> DisclosureView {
    let private = capture_mode == "app";
    let what = if voice_local {
        "your screen, the text you type and the text of the app you use"
    } else {
        "your screen, your voice while you hold the talk keys, the text you type and the text of the app you use"
    };
    let scope = if private {
        match private_app.trim() {
            "" => "only the windows of the app you pick".to_string(),
            app => format!("only the windows of {app}"),
        }
    } else {
        "your whole screen".to_string()
    };
    let to = if recipients.is_empty() {
        "the brain on this PC; no hosted service receives anything".to_string()
    } else {
        list(recipients)
    };
    let mut body = format!(
        "When you ask Freefall to do something, it sends {what} to {to}. It shares {scope}, \
         and only while it works on your request. Nothing is saved: frames and audio stay in memory."
    );
    if voice_local {
        body.push_str(" Your voice stays on this PC.");
    }
    if !sharing.trim().is_empty() {
        body.push_str(&format!("\n\n{}", sharing.trim()));
    }
    let new = if accepted.is_some() {
        unaccepted(accepted, recipients)
    } else {
        Vec::new()
    };
    DisclosureView {
        title: "Before Freefall starts",
        body,
        new_line: (!new.is_empty()).then(|| format!("New since you last agreed: {}.", list(&new))),
        hint: if private {
            "The model sees nothing outside this app.".into()
        } else {
            "Private mode sends only the windows of one app you pick.".into()
        },
        accept: "I understand",
        switch: if private {
            "Share the whole screen"
        } else {
            "Use Private mode instead"
        },
        accept_enabled: may_accept(capture_mode, private_app),
    }
}

/// "I understand" is allowed: the whole screen, or Private mode with an
/// app picked. Checked again when the answer comes in, not only by the
/// button's state (Enter can press a disabled default button).
pub fn may_accept(capture_mode: &str, private_app: &str) -> bool {
    capture_mode != "app" || !private_app.trim().is_empty()
}

/// The settings after the scope switch.
pub fn switch_scope(s: &AppSettings, answer: DisclosureAnswer) -> AppSettings {
    let mut new = s.clone();
    match answer {
        DisclosureAnswer::UsePrivate => new.capture_mode = "app".into(),
        DisclosureAnswer::ShareWholeScreen => new.capture_mode = "screen".into(),
        _ => {}
    }
    new
}

/// Shows the disclosure for these recipients and returns the answer.
pub type ShowDisclosure = Box<dyn FnMut(&[String]) -> DisclosureAnswer>;

/// A `core::consent::Gate` question answered by the disclosure window:
/// `show` gets the recipients and returns the answer. Only "I understand"
/// is a yes; `last` keeps the answer so the caller can switch the scope.
pub fn gate_ask(recipients: Vec<String>, mut show: ShowDisclosure, last: Rc<Cell<Option<DisclosureAnswer>>>) -> Ask {
    Box::new(move |_question: &str| {
        let answer = show(&recipients);
        last.set(Some(answer));
        Some(
            if answer == DisclosureAnswer::Understand {
                "y"
            } else {
                "n"
            }
            .to_string(),
        )
    })
}

/// Shows the disclosure as a modal window over `parent`.
#[cfg(windows)]
pub fn ask_disclosure(
    parent: Option<windows::Win32::Foundation::HWND>,
    v: &DisclosureView,
    see_freefall: bool,
) -> DisclosureAnswer {
    win::ask(parent, v, see_freefall)
}

#[cfg(windows)]
mod win {
    use std::cell::Cell;
    use std::rc::Rc;

    use windows::Win32::Foundation::HWND;

    use super::super::win::{self as w, Page};
    use super::{DisclosureAnswer, DisclosureView};

    const ID_ACCEPT: u16 = 1;
    const ID_CANCEL: u16 = 2;
    const ID_SWITCH: u16 = 3;

    struct DisclosurePage {
        answer: Rc<Cell<DisclosureAnswer>>,
        switch_to: DisclosureAnswer,
        accept_enabled: bool,
    }

    impl Page for DisclosurePage {
        fn command(&mut self, hwnd: HWND, id: u16, _code: u16) {
            let a = match id {
                ID_ACCEPT if !self.accept_enabled => return,
                ID_ACCEPT => DisclosureAnswer::Understand,
                ID_SWITCH => self.switch_to,
                ID_CANCEL => DisclosureAnswer::Cancel,
                _ => return,
            };
            self.answer.set(a);
            w::close(hwnd);
        }
    }

    pub fn ask(parent: Option<HWND>, v: &DisclosureView, see: bool) -> DisclosureAnswer {
        let answer = Rc::new(Cell::new(DisclosureAnswer::Cancel));
        let page = DisclosurePage {
            answer: answer.clone(),
            accept_enabled: v.accept_enabled,
            switch_to: if v.switch.starts_with("Use Private") {
                DisclosureAnswer::UsePrivate
            } else {
                DisclosureAnswer::ShareWholeScreen
            },
        };
        let body = match &v.new_line {
            Some(new) => format!("{}\n\n{new}", v.body),
            None => v.body.clone(),
        };
        let r = w::run_modal(parent, v.title, 520, 360, see, Box::new(page), &mut |hwnd, f| {
            let mut y = 16;
            f.label(hwnd, v.title, 20, y, 470, 24, 0, true);
            y += 34;
            f.label(hwnd, &body, 20, y, 470, 190, 0, false);
            y += 196;
            f.label(hwnd, &v.hint, 20, y, 470, 20, 0, false);
            y += 32;
            let accept = f.button(hwnd, v.accept, 20, y, 140, 30, ID_ACCEPT, true);
            w::enable(accept, v.accept_enabled);
            f.button(hwnd, v.switch, 170, y, 200, 30, ID_SWITCH, false);
            f.button(hwnd, "Cancel", 380, y, 110, 30, ID_CANCEL, false);
        });
        if r.is_err() {
            return DisclosureAnswer::Cancel;
        }
        answer.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::consent::Gate;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn temp_consent(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-pages-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("client-consent.json")
    }

    #[test]
    fn consent_covers_only_what_was_accepted() {
        let openai = names(&["OpenAI"]);
        assert!(!covers(None, &[]));
        assert!(covers(Some(&[]), &[]));
        assert!(!covers(Some(&[]), &openai));
        assert!(covers(Some(&openai), &openai));
        assert_eq!(
            unaccepted(Some(&openai), &names(&["OpenAI", "Google"])),
            names(&["Google"])
        );
        assert_eq!(unaccepted(None, &openai), openai);
        let s = accept_into(&AppSettings::default(), &names(&["OpenAI", "Google"]));
        assert_eq!(s.disclosure_recipients, Some(names(&["Google", "OpenAI"])));
        let s = accept_into(&s, &names(&["OpenAI", "Anthropic"]));
        assert_eq!(s.disclosure_recipients, Some(names(&["Anthropic", "Google", "OpenAI"])));
    }

    #[test]
    fn the_view_names_everyone_and_what_is_new() {
        let r = names(&["OpenAI", "Google"]);
        let v = view(&r, "hosted services: OpenAI (planner)", "screen", "", false, None);
        assert!(v.body.contains("OpenAI and Google"));
        assert!(v.body.contains("whole screen"));
        assert!(v.body.contains("your voice"));
        assert!(v.body.contains("OpenAI (planner)"));
        assert_eq!(v.new_line, None);
        assert_eq!(v.switch, "Use Private mode instead");
        assert!(v.accept_enabled);
        let v = view(&r, "", "app", "", true, Some(&names(&["OpenAI"])));
        assert_eq!(v.new_line.as_deref(), Some("New since you last agreed: Google."));
        assert!(!v.accept_enabled, "Private mode needs a picked app");
        assert!(v.body.contains("stays on this PC"));
        assert!(!v.body.contains("your voice while"));
        assert_eq!(v.switch, "Share the whole screen");
        let v = view(&[], "", "app", "notepad.exe", false, Some(&[]));
        assert!(v.accept_enabled);
        assert!(v.body.contains("only the windows of notepad.exe"));
        assert!(v.body.contains("no hosted service"));
        assert_eq!(list(&names(&["A", "B", "C"])), "A, B and C");
    }

    #[test]
    fn the_gate_asks_once_per_recipient_set() {
        let path = temp_consent("gate");
        let last = Rc::new(Cell::new(None));
        let asked = Rc::new(Cell::new(0));
        let make = |answer: DisclosureAnswer, r: &[&str]| {
            let asked = asked.clone();
            gate_ask(
                names(r),
                Box::new(move |_r: &[String]| {
                    asked.set(asked.get() + 1);
                    answer
                }),
                last.clone(),
            )
        };
        let mut out = Vec::new();
        // Declined: no frame, nothing kept.
        let mut g = Gate::new(Some(path.clone()), false, make(DisclosureAnswer::Cancel, &["OpenAI"]));
        assert!(g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).is_err());
        assert!(!path.exists());
        // Private mode instead: also no, and the caller learns why.
        let mut g = Gate::new(
            Some(path.clone()),
            false,
            make(DisclosureAnswer::UsePrivate, &["OpenAI"]),
        );
        assert!(g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).is_err());
        assert_eq!(last.get(), Some(DisclosureAnswer::UsePrivate));
        // Accepted: kept.
        let mut g = Gate::new(
            Some(path.clone()),
            false,
            make(DisclosureAnswer::Understand, &["OpenAI"]),
        );
        assert!(g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).is_ok());
        assert_eq!(asked.get(), 3);
        // Same set: not asked again.
        let mut g = Gate::new(Some(path.clone()), false, make(DisclosureAnswer::Cancel, &["OpenAI"]));
        assert!(g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).is_ok());
        assert_eq!(asked.get(), 3);
        // The set grew: asked again, and a no stops it.
        let mut g = Gate::new(
            Some(path.clone()),
            false,
            make(DisclosureAnswer::Cancel, &["OpenAI", "Google"]),
        );
        assert!(g.check(&names(&["OpenAI", "Google"]), &mut |l| out.push(l)).is_err());
        assert_eq!(asked.get(), 4);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_scope_switch_changes_the_capture() {
        let s = AppSettings::default();
        assert_eq!(switch_scope(&s, DisclosureAnswer::UsePrivate).capture_mode, "app");
        let p = switch_scope(&s, DisclosureAnswer::UsePrivate);
        assert_eq!(
            switch_scope(&p, DisclosureAnswer::ShareWholeScreen).capture_mode,
            "screen"
        );
        assert_eq!(switch_scope(&s, DisclosureAnswer::Cancel), s);
        assert!(may_accept("screen", ""));
        assert!(!may_accept("app", "  "));
        assert!(may_accept("app", "notepad.exe"));
    }
}
