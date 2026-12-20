//! The onboarding window (720 x 560): Agent, What is sent, Permissions,
//! Voice, then the optional Practice, driven by `onboarding::OnboardingFlow`
//! with its gates read fresh on every move. The Agent page offers the first
//! look (a Demo dry run on a brain this app starts, nothing captured)
//! before any consent; the Practice page's dry run on the user's own
//! screen comes only after the disclosure and the permissions page.

use std::cell::Cell;
use std::rc::Rc;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, KillTimer, SetTimer};

use super::PagesHost;
use super::app_picker;
use super::disclosure;
use super::onboarding::{FIRST_LOOK_TEXT, Gates, OnboardingFlow, PermissionFocus, Step, Tab};
use super::permissions::{self, RowAction};
use super::settings_panes::{self as sp, Effect, OptionList, chord_text};
use super::win::{self as w, Form, Page};
use crate::contracts::SettingsChange;

const WIDTH: i32 = 720;
const HEIGHT: i32 = 560;
const ID_POSITION: u16 = 0x0200;
const ID_TABS: u16 = 0x0201;
const ID_BACK: u16 = 0x0202;
const ID_SKIP: u16 = 0x0203;
const ID_NEXT: u16 = 1; // IDOK: Enter continues
const ID_CANCEL: u16 = 2; // IDCANCEL: Esc closes (resumes next time)
const ID_STATUS: u16 = 0x0205;
// Page controls.
const ID_PROVIDER: u16 = 0x0300;
const ID_ACCOUNT: u16 = 0x0301;
const ID_KEY: u16 = 0x0302;
const ID_SAVE_KEY: u16 = 0x0303;
const ID_FIRST_LOOK: u16 = 0x0304;
const ID_CHATGPT: u16 = 0x0305;
const ID_AGENT_APPS: u16 = 0x0306;
const ID_SCOPE: u16 = 0x0310;
const ID_PICK: u16 = 0x0311;
const ID_APP: u16 = 0x0312;
const ID_ROW: u16 = 0x0320;
const ID_LANGUAGE: u16 = 0x0330;
const ID_TEST_VOICE: u16 = 0x0331;
const ID_PRACTICE_TEXT: u16 = 0x0340;
const ID_PRACTICE: u16 = 0x0341;

const CBN_SELCHANGE: u16 = 1;
/// The permissions page looks again this often while it is on screen.
const RECHECK_MS: u32 = 1500;
const TIMER: usize = 7;

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
}

/// The practice request suggested on the last page.
pub const PRACTICE_TEXT: &str = "Open the Start menu";

struct Onboarding {
    host: Rc<dyn PagesHost>,
    flow: OnboardingFlow,
    controls: Vec<HWND>,
    scale: f32,
    providers: Vec<String>,
    accounts: Vec<String>,
    languages: Vec<String>,
    /// The permissions page scheduled a re-check.
    timer_on: bool,
}

impl Onboarding {
    fn gates(&self) -> Gates {
        let s = self.host.settings();
        let (recipients, _) = self.host.recipients();
        Gates::new(
            disclosure::covers(s.disclosure_recipients.as_deref(), &recipients),
            self.host.permission_status().all_set(),
        )
    }

    fn status(&self, hwnd: HWND, text: &str) {
        w::set_text(w::item(hwnd, ID_STATUS), text);
    }

    fn remember_step(&self) {
        let mut s = self.host.settings();
        let step = self.flow.step();
        if step == Step::Done {
            s.onboarded = true;
            s.onboarding_step = None;
        } else {
            s.onboarding_step = Some(step.key().to_string());
        }
        let _ = self.host.save(s, SettingsChange::Nothing, Effect::None);
    }

    fn show(&mut self, hwnd: HWND) {
        for c in self.controls.drain(..) {
            let _ = unsafe { DestroyWindow(c) };
        }
        if self.timer_on {
            let _ = unsafe { KillTimer(Some(hwnd), TIMER) };
            self.timer_on = false;
        }
        let step = self.flow.step();
        if step == Step::Done {
            self.remember_step();
            w::close(hwnd);
            return;
        }
        let f = Form::at(self.scale);
        w::set_text(w::item(hwnd, ID_POSITION), &self.flow.position());
        let tabs: Vec<String> = Tab::ALL
            .iter()
            .map(|t| {
                let mark = if step.tab() == Some(*t) { "\u{25B6} " } else { "" };
                format!("{mark}{} {}", t.number(), t.name())
            })
            .collect();
        w::set_text(w::item(hwnd, ID_TABS), &tabs.join("     "));
        let g = self.gates();
        match step {
            Step::Agent => self.agent(hwnd, &f),
            Step::Share => self.share(hwnd, &f, &g),
            Step::Permissions => self.permissions(hwnd, &f),
            Step::Voice => self.voice(hwnd, &f),
            Step::Practice => self.practice(hwnd, &f, &g),
            Step::Done => {}
        }
        w::enable(w::item(hwnd, ID_BACK), self.flow.can_go_back());
        let skip = w::item(hwnd, ID_SKIP);
        w::show(skip, self.flow.can_skip());
        let next = w::item(hwnd, ID_NEXT);
        let label = match step {
            Step::Share => "I understand",
            Step::Practice => "Done",
            _ => "Continue",
        };
        w::set_text(next, label);
        let enabled = match step {
            Step::Share => {
                let s = self.host.settings();
                disclosure::may_accept(&s.capture_mode, &s.private_app)
            }
            Step::Practice => self.flow.can_finish(&g),
            _ => true,
        };
        w::enable(next, enabled);
    }

    fn put(&mut self, h: HWND) {
        self.controls.push(h);
    }

    fn heading(&mut self, hwnd: HWND, f: &Form, title: &str, body: &str) -> i32 {
        let a = f.label(hwnd, title, 32, 72, 650, 26, 0, true);
        let b = f.label(hwnd, body, 32, 100, 650, 52, 0, false);
        self.put(a);
        self.put(b);
        160
    }

    fn agent(&mut self, hwnd: HWND, f: &Form) {
        let mut y = self.heading(
            hwnd,
            f,
            "Pick the model Freefall uses",
            "Freefall's brain runs on this PC and asks a model to plan each step. Pick one you have a key or plan for; you can change it later in Settings.",
        );
        let s = self.host.settings();
        let l = f.label(hwnd, "Model provider", 32, y + 3, 160, 20, 0, false);
        self.put(l);
        let c = f.combo(hwnd, 200, y, 300, ID_PROVIDER);
        self.put(c);
        let opts = self.host.options(OptionList::Providers);
        self.providers = opts.iter().map(|(v, _)| v.clone()).collect();
        let labels: Vec<String> = opts.into_iter().map(|(_, l)| l).collect();
        w::combo_fill(c, &labels, self.providers.iter().position(|p| *p == s.provider));
        y += 36;
        let l = f.label(hwnd, "API key", 32, y + 3, 160, 20, 0, false);
        self.put(l);
        let a = f.combo(hwnd, 200, y, 160, ID_ACCOUNT);
        self.put(a);
        let accounts = self.host.options(OptionList::KeyAccounts);
        self.accounts = accounts.iter().map(|(v, _)| v.clone()).collect();
        let labels: Vec<String> = accounts.into_iter().map(|(_, l)| l).collect();
        w::combo_fill(a, &labels, (!self.accounts.is_empty()).then_some(0));
        let e = f.edit(hwnd, "", 366, y, 200, 24, ID_KEY, true);
        w::set_cue(e, "Paste a key");
        self.put(e);
        let b = f.button(hwnd, "Check and save", 572, y - 2, 116, 28, ID_SAVE_KEY, false);
        self.put(b);
        y += 34;
        let n = f.label(
            hwnd,
            "Keys stay in Windows Credential Manager and go only to the brain Freefall starts on this PC.",
            200,
            y,
            488,
            34,
            0,
            false,
        );
        self.put(n);
        y += 40;
        // Mac OnboardingAgentStep: a plan the user is signed in to.
        let l = f.label(hwnd, "Or a plan you have", 32, y + 5, 160, 20, 0, false);
        self.put(l);
        let g = f.button(hwnd, "Use my ChatGPT plan", 200, y, 170, 28, ID_CHATGPT, false);
        self.put(g);
        let c = f.button(hwnd, "Check signed-in apps", 378, y, 170, 28, ID_AGENT_APPS, false);
        self.put(c);
        y += 42;
        let t = f.label(hwnd, "See it work first", 32, y, 650, 20, 0, true);
        self.put(t);
        y += 24;
        let d = f.label(
            hwnd,
            &format!(
                "A dry run of \u{201C}{FIRST_LOOK_TEXT}\u{201D} with the Demo model: no key, and nothing on your screen is captured or sent."
            ),
            32,
            y,
            650,
            34,
            0,
            false,
        );
        self.put(d);
        y += 38;
        let fl = f.button(hwnd, "Try a first look", 32, y, 160, 30, ID_FIRST_LOOK, false);
        w::enable(
            fl,
            OnboardingFlow::first_look_allowed(s.auto_start_brain, &s.brain_url, self.host.session_open()),
        );
        self.put(fl);
    }

    fn share(&mut self, hwnd: HWND, f: &Form, g: &Gates) {
        let s = self.host.settings();
        let (recipients, sharing) = self.host.recipients();
        let v = disclosure::view(
            &recipients,
            &sharing,
            &s.capture_mode,
            &s.private_app,
            s.voice_local,
            s.disclosure_recipients.as_deref(),
        );
        let mut y = self.heading(hwnd, f, "What is sent, and to whom", "");
        y -= 52;
        let mut body = v.body.clone();
        if let Some(new) = &v.new_line {
            body.push_str("\n\n");
            body.push_str(new);
        }
        let t = f.text_box(hwnd, &body.replace('\n', "\r\n"), 32, y, 650, 170, 0);
        self.put(t);
        y += 182;
        let l = f.label(hwnd, "Share", 32, y + 3, 160, 20, 0, false);
        self.put(l);
        let c = f.combo(hwnd, 200, y, 300, ID_SCOPE);
        w::combo_fill(
            c,
            &sp::SCOPES.iter().map(|(_, l)| l.to_string()).collect::<Vec<_>>(),
            Some(usize::from(s.capture_mode == "app")),
        );
        self.put(c);
        y += 34;
        if s.capture_mode == "app" {
            let l = f.label(hwnd, "App to share", 32, y + 3, 160, 20, 0, false);
            self.put(l);
            let app = if s.private_app.is_empty() {
                "No app picked"
            } else {
                s.private_app.as_str()
            };
            let a = f.label(hwnd, app, 200, y + 3, 300, 20, ID_APP, false);
            self.put(a);
            let b = f.button(hwnd, "Pick...", 510, y - 2, 100, 28, ID_PICK, false);
            self.put(b);
            y += 34;
        }
        let h = f.label(hwnd, &v.hint, 32, y, 650, 20, 0, false);
        self.put(h);
        if g.consent_covered {
            self.status(hwnd, "You agreed to this before.");
        }
    }

    fn permissions(&mut self, hwnd: HWND, f: &Form) {
        let mut y = self.heading(
            hwnd,
            f,
            "Permissions",
            "Windows lets Freefall see the screen without a grant. These can still get in the way; each can be changed later.",
        );
        let st = self.host.permission_status();
        for (i, r) in st.rows().iter().enumerate() {
            let mark = match r.focus {
                PermissionFocus::Done => "\u{2713} ",
                PermissionFocus::Current => "\u{25B6} ",
                PermissionFocus::Waiting => "",
            };
            let t = f.label(hwnd, &format!("{mark}{}", r.title), 32, y, 650, 20, 0, true);
            self.put(t);
            y += 22;
            if r.focus == PermissionFocus::Done {
                continue; // allowed ones fold into their title
            }
            let d = f.label(hwnd, &r.text, 50, y, 632, 48, 0, false);
            self.put(d);
            y += 50;
            if let Some((label, _)) = r.button {
                let b = f.button(
                    hwnd,
                    label,
                    50,
                    y,
                    220,
                    28,
                    ID_ROW + i as u16,
                    r.focus == PermissionFocus::Current,
                );
                self.put(b);
                y += 34;
            }
            y += 6;
        }
        // PermissionAdvance: look again while this page is on screen.
        unsafe { SetTimer(Some(hwnd), TIMER, RECHECK_MS, None) };
        self.timer_on = true;
    }

    fn voice(&mut self, hwnd: HWND, f: &Form) {
        let s = self.host.settings();
        let talk = s
            .companion
            .talk
            .map(|c| chord_text(&c))
            .unwrap_or_else(|| "not set".into());
        let open = s
            .companion
            .open
            .map(|c| chord_text(&c))
            .unwrap_or_else(|| "not set".into());
        let mut y = self.heading(
            hwnd,
            f,
            "Talk to Freefall",
            &format!(
                "Hold {talk} and say what to do; let go to send. Or press {open} to type. Press Esc twice to stop everything."
            ),
        );
        let l = f.label(hwnd, "Language you speak", 32, y + 3, 160, 20, 0, false);
        self.put(l);
        let c = f.combo(hwnd, 200, y, 300, ID_LANGUAGE);
        let mut opts = self.host.options(OptionList::Languages);
        if opts.is_empty() {
            opts.push((String::new(), "Detect".into()));
        }
        self.languages = opts.iter().map(|(v, _)| v.clone()).collect();
        let labels: Vec<String> = opts.into_iter().map(|(_, l)| l).collect();
        w::combo_fill(c, &labels, self.languages.iter().position(|v| *v == s.voice_language));
        self.put(c);
        y += 40;
        let b = f.button(hwnd, "Play a test reply", 32, y, 160, 30, ID_TEST_VOICE, false);
        self.put(b);
        y += 44;
        let n = f.label(
            hwnd,
            "Shortcuts, the microphone and spoken replies are in Settings > Voice and Shortcuts.",
            32,
            y,
            650,
            34,
            0,
            false,
        );
        self.put(n);
    }

    fn practice(&mut self, hwnd: HWND, f: &Form, g: &Gates) {
        let mut y = self.heading(
            hwnd,
            f,
            "Practice (optional)",
            "Try a dry run on your own screen: Freefall plans the steps and shows them, but does not click or type. Click the tray icon later to open the command box.",
        );
        let e = f.edit(hwnd, PRACTICE_TEXT, 32, y, 460, 24, ID_PRACTICE_TEXT, false);
        self.put(e);
        let b = f.button(hwnd, "Run the dry run", 500, y - 2, 140, 28, ID_PRACTICE, false);
        w::enable(b, self.flow.may_send(g));
        self.put(b);
        y += 40;
        if !self.flow.may_send(g) {
            let n = f.label(
                hwnd,
                "Accept what is sent first (go back to What is sent).",
                32,
                y,
                650,
                20,
                0,
                false,
            );
            self.put(n);
        }
    }

    fn go(&mut self, hwnd: HWND, moved: bool) {
        self.status(hwnd, "");
        if moved {
            self.remember_step();
        } else if self.flow.step() == Step::Share {
            self.status(hwnd, "Freefall sends nothing until you accept this.");
        }
        self.show(hwnd);
    }

    fn page_command(&mut self, hwnd: HWND, id: u16, code: u16) {
        match id {
            ID_PROVIDER if code == CBN_SELCHANGE => {
                let Some(p) = w::combo_selected(w::item(hwnd, id)).and_then(|i| self.providers.get(i).cloned()) else {
                    return;
                };
                if let Some(b) = sp::binding_for_key("provider") {
                    match sp::apply(&self.host.settings(), b, p.into()) {
                        Ok(a) => {
                            let _ = self.host.save(a.settings, a.change, a.effect);
                        }
                        Err(sp::Refused::Problem(e)) => self.status(hwnd, &e),
                        Err(_) => {}
                    }
                }
            }
            ID_SAVE_KEY => {
                let key = w::get_text(w::item(hwnd, ID_KEY));
                let account = w::combo_selected(w::item(hwnd, ID_ACCOUNT)).and_then(|i| self.accounts.get(i).cloned());
                let line = match (account, key.trim()) {
                    (None, _) => "Pick which key this is.".to_string(),
                    (_, "") => "Paste the key first.".to_string(),
                    (Some(a), k) => self.host.save_key(&a, k).unwrap_or_else(|e| e),
                };
                w::set_text(w::item(hwnd, ID_KEY), "");
                self.status(hwnd, &line);
            }
            ID_CHATGPT | ID_AGENT_APPS => {
                let a = if id == ID_CHATGPT {
                    sp::Action::ChatGptSignIn
                } else {
                    sp::Action::CheckAgentApps
                };
                let line = match self.host.action(a) {
                    Ok(line) => line.unwrap_or_default(),
                    Err(e) => e,
                };
                self.status(hwnd, &line);
            }
            ID_FIRST_LOOK => {
                let line = match self.host.first_look() {
                    Ok(()) => "Starting a brain with the Demo model for the first look\u{2026}".to_string(),
                    Err(e) => e,
                };
                self.status(hwnd, &line);
            }
            ID_SCOPE if code == CBN_SELCHANGE => {
                let app = w::combo_selected(w::item(hwnd, id)) == Some(1);
                let answer = if app {
                    disclosure::DisclosureAnswer::UsePrivate
                } else {
                    disclosure::DisclosureAnswer::ShareWholeScreen
                };
                let s = disclosure::switch_scope(&self.host.settings(), answer);
                let _ = self.host.save(s, SettingsChange::Nothing, Effect::None);
                self.show(hwnd);
            }
            ID_PICK => {
                let s = self.host.settings();
                if let Some(exe) = app_picker::pick_app(Some(hwnd), &s.private_app, s.see_freefall) {
                    let mut n = s.clone();
                    n.private_app = exe;
                    let _ = self.host.save(n, SettingsChange::Nothing, Effect::None);
                }
                self.show(hwnd);
            }
            ID_LANGUAGE if code == CBN_SELCHANGE => {
                if let (Some(v), Some(b)) = (
                    w::combo_selected(w::item(hwnd, id)).and_then(|i| self.languages.get(i).cloned()),
                    sp::binding_for_key("voiceLanguage"),
                ) && let Ok(a) = sp::apply(&self.host.settings(), b, v.into())
                {
                    let _ = self.host.save(a.settings, a.change, a.effect);
                }
            }
            ID_TEST_VOICE => {
                if let Err(e) = self.host.action(sp::Action::PlayTestReply) {
                    self.status(hwnd, &e);
                }
            }
            ID_PRACTICE => {
                let g = self.gates();
                if !self.flow.may_send(&g) {
                    self.status(hwnd, "Accept what is sent first.");
                    return;
                }
                let text = w::get_text(w::item(hwnd, ID_PRACTICE_TEXT));
                let text = if text.trim().is_empty() {
                    PRACTICE_TEXT.to_string()
                } else {
                    text.trim().to_string()
                };
                let line = match self.host.practice(&text) {
                    Ok(()) => "Running in Dry-run: watch the companion.".to_string(),
                    Err(e) => e,
                };
                self.status(hwnd, &line);
            }
            n if (ID_ROW..ID_ROW + 3).contains(&n) => {
                let st = self.host.permission_status();
                let action = st.rows().get((n - ID_ROW) as usize).and_then(|r| r.button).map(|b| b.1);
                match action {
                    Some(RowAction::OpenMicSettings) => {
                        if let Err(e) = permissions::open_mic_settings() {
                            self.status(hwnd, &e);
                        }
                    }
                    Some(RowAction::AllowBorderless) => {
                        self.status(hwnd, "Windows asks for this the first time Freefall shares the screen.")
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Page for Onboarding {
    fn command(&mut self, hwnd: HWND, id: u16, code: u16) {
        match id {
            ID_NEXT => {
                let g = self.gates();
                if self.flow.step() == Step::Share {
                    let s = self.host.settings();
                    if !disclosure::may_accept(&s.capture_mode, &s.private_app) {
                        self.status(hwnd, "Pick the app to share first.");
                        return;
                    }
                }
                if self.flow.step() == Step::Share && !g.consent_covered {
                    // "I understand": the consent covers who is named now.
                    let (recipients, _) = self.host.recipients();
                    if let Err(e) = self.host.accept_disclosure(&recipients) {
                        self.status(hwnd, &e);
                        return;
                    }
                }
                let g = self.gates();
                let moved = self.flow.try_next(&g);
                self.go(hwnd, moved);
            }
            ID_BACK => {
                let before = self.flow.step();
                let moved = self.flow.back() != before;
                self.go(hwnd, moved);
            }
            ID_SKIP => {
                let g = self.gates();
                let before = self.flow.step();
                let moved = self.flow.skip(&g) != before;
                self.go(hwnd, moved);
            }
            ID_CANCEL => w::close(hwnd),
            _ => self.page_command(hwnd, id, code),
        }
    }

    fn timer(&mut self, hwnd: HWND, id: usize) {
        if id != TIMER {
            return;
        }
        // A grant made in Windows Settings: move on only if this page is
        // still the permissions page (PermissionAdvance).
        let g = self.gates();
        if g.permissions_granted && self.flow.advance_if_on(Step::Permissions, &g) {
            self.go(hwnd, true);
        }
    }

    fn destroyed(&mut self) {
        OPEN.with(|o| o.set(0));
    }
}

/// Opens onboarding where the first run left off (`onboardingStep`), or
/// at the start for "Run onboarding again" (`restart`).
pub fn open_onboarding(parent: Option<HWND>, host: Rc<dyn PagesHost>, restart: bool) -> Result<(), String> {
    if let Some(h) = OPEN.with(|o| w::live(o.get())) {
        w::bring_forward(h);
        return Ok(());
    }
    let s = host.settings();
    let see = s.see_freefall;
    let page = Box::new(Onboarding {
        flow: OnboardingFlow::default(),
        host,
        controls: Vec::new(),
        scale: 1.0,
        providers: Vec::new(),
        accounts: Vec::new(),
        languages: Vec::new(),
        timer_on: false,
    });
    let mut scale = 1.0;
    let hwnd = w::open_window(
        parent,
        "Welcome to Freefall",
        WIDTH,
        HEIGHT,
        see,
        page,
        &mut |hwnd, f| {
            scale = f.scale();
            f.label(hwnd, "", 32, 16, 300, 20, ID_POSITION, false);
            f.label(hwnd, "", 32, 40, 650, 20, ID_TABS, true);
            f.label(hwnd, "", 32, HEIGHT - 84, 650, 34, ID_STATUS, false);
            f.button(hwnd, "Back", 32, HEIGHT - 46, 100, 30, ID_BACK, false);
            f.button(hwnd, "Skip", 452, HEIGHT - 46, 100, 30, ID_SKIP, false);
            f.button(hwnd, "Continue", 562, HEIGHT - 46, 126, 30, ID_NEXT, true);
        },
    )?;
    OPEN.with(|o| o.set(hwnd.0 as isize));
    w::with_page::<Onboarding>(hwnd, |o| {
        o.scale = scale;
        let g = o.gates();
        o.flow = if restart {
            OnboardingFlow::default()
        } else {
            OnboardingFlow::resume(s.onboarding_step.as_deref(), &g)
        };
        o.show(hwnd);
    });
    Ok(())
}

/// The fields a redraw of the same page gives back: what the user typed.
const TYPED: [u16; 2] = [ID_KEY, ID_PRACTICE_TEXT];

/// Work that finished off the UI thread and may have changed what the
/// page shows (a key saved, a plan chosen): shows `line` in an open
/// onboarding window and redraws its page. On the same page, what the user
/// typed in its fields, and the focus, stay.
pub fn background_done(line: Option<&str>) {
    let Some(h) = OPEN.with(|o| w::live(o.get())) else {
        return;
    };
    w::with_page::<Onboarding>(h, |o| {
        let step = o.flow.step();
        let focus = TYPED
            .into_iter()
            .chain([ID_PROVIDER, ID_ACCOUNT])
            .find(|id| w::focused() == w::item(h, *id));
        // The key account picked for the typed key stays picked.
        let account = w::combo_selected(w::item(h, ID_ACCOUNT)).and_then(|i| o.accounts.get(i).cloned());
        let typed: Vec<(u16, String)> = TYPED
            .into_iter()
            .filter(|id| !w::item(h, *id).is_invalid())
            .map(|id| (id, w::get_text(w::item(h, id))))
            .collect();
        o.show(h);
        if o.flow.step() == step && OPEN.with(|x| w::live(x.get())).is_some() {
            for (id, text) in typed {
                let c = w::item(h, id);
                if !c.is_invalid() {
                    w::set_text(c, &text);
                }
            }
            if let Some(i) = account.and_then(|a| o.accounts.iter().position(|x| *x == a)) {
                w::combo_select(w::item(h, ID_ACCOUNT), i);
            }
            if let Some(id) = focus {
                w::set_focus(w::item(h, id));
            }
        }
        if let Some(l) = line {
            o.status(h, l);
        }
    });
}

/// A line from work that changed nothing on the page (a download's
/// progress, the sign-in page being ready, the signed-in apps): the status
/// line of an open onboarding window only.
pub fn background_status(line: &str) {
    if let Some(h) = OPEN.with(|o| w::live(o.get())) {
        w::set_text(w::item(h, ID_STATUS), line);
    }
}
