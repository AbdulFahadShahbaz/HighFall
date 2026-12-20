//! The Settings window: a pane list on the left and the chosen pane's
//! controls on the right, drawn from `settings_panes::BINDINGS` and laid
//! out by `settings_panes::layout`. Every change goes through
//! `settings_panes::apply` and `PagesHost::save` (which persists and runs
//! brainSettingsChanged); Drive asks for its consent first.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::Value;
use windows::Win32::Foundation::HWND;

use super::PagesHost;
use super::app_picker;
use super::drive_consent;
use super::permissions;
use super::settings_panes::{
    self as sp, Action, Binding, Effect, Kind, OptionList, Pane, Piece, Refused, chord_text, parse_chord,
};
use super::win::{self as w, Form, Page};
use crate::contracts::{AppSettings, Chord, SettingsChange};

const ID_PANES: u16 = 0x0100;
const ID_STATUS: u16 = 0x0101;
const NAV_W: i32 = 150;
const PANE_X: i32 = NAV_W + 24;
const PANE_W: i32 = 520;
const TOP: i32 = 16;
const WIDTH: i32 = PANE_X + PANE_W + 20;

const BN_CLICKED: u16 = 0;
const CBN_SELCHANGE: u16 = 1;
const LBN_SELCHANGE: u16 = 1;
const EN_KILLFOCUS: u16 = 0x0200;

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
}

struct Settings {
    host: Rc<dyn PagesHost>,
    pane: Pane,
    /// Controls of the pane on screen.
    controls: Vec<HWND>,
    /// The values behind each drop-down, by control id.
    values: Vec<(u16, Vec<Value>)>,
    /// Notes shown in the notes list: app names.
    notes: Vec<String>,
    /// Apps in the notes' app list: executables.
    note_apps: Vec<String>,
    /// Key accounts in the key list.
    key_accounts: Vec<String>,
    form_scale: f32,
}

impl Settings {
    fn see(&self) -> bool {
        self.host.settings().see_freefall
    }

    fn status(&self, hwnd: HWND, text: &str) {
        w::set_text(w::item(hwnd, ID_STATUS), text);
    }

    fn show_pane(&mut self, hwnd: HWND, pane: Pane) {
        for c in self.controls.drain(..) {
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(c) };
        }
        self.values.clear();
        self.pane = pane;
        let form = Form::at(self.form_scale);
        let (pieces, _) = sp::layout(pane, PANE_W);
        for p in pieces {
            let (x, y) = (PANE_X + p.x, TOP + p.y);
            let h = match p.piece {
                Piece::Section(name) => form.label(hwnd, name, x, y, p.w, p.h, 0, true),
                Piece::Label(id) => form.label(hwnd, sp::binding(id).map_or("", |b| b.label), x, y, p.w, p.h, 0, false),
                Piece::Help(id) => form.label(hwnd, sp::binding(id).map_or("", |b| b.help), x, y, p.w, p.h, 0, false),
                Piece::Control(id) => match sp::binding(id) {
                    Some(b) => self.make_control(hwnd, &form, b, x, y, p.w, p.h),
                    None => continue,
                },
                Piece::Extra(id, n) => match sp::binding(id) {
                    Some(b) => self.make_extra(hwnd, &form, b, n, x, y, p.w, p.h),
                    None => continue,
                },
            };
            self.controls.push(h);
        }
        self.load_values(hwnd);
    }

    #[allow(clippy::too_many_arguments)]
    fn make_control(&self, hwnd: HWND, f: &Form, b: &Binding, x: i32, y: i32, wd: i32, h: i32) -> HWND {
        match b.kind {
            Kind::Toggle => f.checkbox(hwnd, b.label, x, y, wd, h, b.id, false),
            Kind::Fixed(_) | Kind::List(_) => f.combo(hwnd, x, y, wd, b.id),
            Kind::Text | Kind::Shortcut => f.edit(hwnd, "", x, y, wd, h, b.id, false),
            Kind::Info => f.label(hwnd, b.help, x, y + 3, wd, h, b.id, false),
            Kind::Button(Action::LoginItem) => f.checkbox(hwnd, b.label, x, y, wd, h, b.id, false),
            Kind::Button(Action::PickApp) => f.button(hwnd, "Pick...", x, y, wd, h, b.id, false),
            Kind::Button(Action::SaveKey) => f.button(hwnd, "Save key", x, y, wd, h, b.id, false),
            Kind::Button(Action::AddNote) => f.button(hwnd, "Add note", x, y, wd, h, b.id, false),
            Kind::Button(_) => f.button(hwnd, b.label, x, y, wd, h, b.id, false),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_extra(&self, hwnd: HWND, f: &Form, b: &Binding, n: u16, x: i32, y: i32, wd: i32, h: i32) -> HWND {
        let id = sp::extra_id(b.id, n);
        match (b.kind, n) {
            (Kind::Button(Action::SaveKey), _) => {
                let e = f.edit(hwnd, "", x, y, wd, h, id, true);
                w::set_cue(e, "Paste a key to check and save it");
                e
            }
            (Kind::Button(Action::AddNote), 1) => f.combo(hwnd, x, y, wd, id),
            (Kind::Button(Action::AddNote), _) => {
                let e = f.edit(hwnd, "", x, y, wd, h, id, false);
                w::set_cue(e, "One line, up to 200 characters");
                e
            }
            (Kind::Button(Action::RemoveNote), _) => f.listbox(hwnd, x, y, wd, h, id),
            _ => f.label(hwnd, "", x, y, wd, h, id, false),
        }
    }

    fn options(&self, b: &Binding) -> Vec<(Value, String)> {
        match b.kind {
            Kind::Fixed(choices) => choices
                .iter()
                .map(|(j, l)| (sp::choice_value(j), l.to_string()))
                .collect(),
            Kind::List(list) => {
                let mut v: Vec<(Value, String)> = self
                    .host
                    .options(list)
                    .into_iter()
                    .map(|(val, label)| (sp::option_value(list, &val), label))
                    .collect();
                if v.is_empty() && list == OptionList::Displays {
                    v.push((Value::from(1), "Display 1".into()));
                }
                v
            }
            _ => Vec::new(),
        }
    }

    fn load_values(&mut self, hwnd: HWND) {
        self.reload(hwnd, false);
    }

    /// Puts the settings in the pane's controls. `background`: background
    /// work asked (a key check, a download); what the user is typing in or
    /// choosing from is left alone (`settings_panes::reload_keeps`).
    fn reload(&mut self, hwnd: HWND, background: bool) {
        let s = self.host.settings();
        for b in sp::pane_bindings(self.pane) {
            let c = w::item(hwnd, b.id);
            if sp::reload_keeps(b.kind, background, w::has_focus(c), w::combo_dropped(c)) {
                continue;
            }
            let current = b.key.map(|k| sp::read(&s, k)).unwrap_or(Value::Null);
            match b.kind {
                Kind::Toggle => w::set_check(c, current.as_bool().unwrap_or(false)),
                Kind::Fixed(_) | Kind::List(_) => {
                    let mut opts = self.options(b);
                    if let Kind::List(OptionList::KeyAccounts) = b.kind {
                        self.key_accounts = opts.iter().filter_map(|(v, _)| v.as_str().map(String::from)).collect();
                    }
                    let mut sel = match b.kind {
                        Kind::Fixed(choices) => sp::fixed_index(choices, &current),
                        _ => opts.iter().position(|(v, _)| sp::same_value(v, &current)),
                    };
                    // A saved value the list no longer has stays shown.
                    if sel.is_none()
                        && !current.is_null()
                        && current != ""
                        && let Kind::List(_) = b.kind
                    {
                        let label = current
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| current.to_string());
                        opts.push((current.clone(), format!("{label} (not available)")));
                        sel = Some(opts.len() - 1);
                    }
                    let labels: Vec<String> = opts.iter().map(|(_, l)| l.clone()).collect();
                    w::combo_fill(c, &labels, sel);
                    sp::remember_values(&mut self.values, b.id, opts.into_iter().map(|(v, _)| v).collect());
                }
                Kind::Text => w::set_text(c, current.as_str().unwrap_or("")),
                Kind::Shortcut => {
                    let chord: Option<Chord> = serde_json::from_value(current).ok().flatten();
                    w::set_text(c, &chord.map(|c| chord_text(&c)).unwrap_or_default());
                }
                Kind::Info if b.id == 0x1601 => w::set_text(c, &self.host.version()),
                Kind::Button(Action::LoginItem) => {
                    w::set_check(c, self.host.login_item().unwrap_or(false));
                    w::enable(c, self.host.login_item().is_some());
                }
                Kind::Button(Action::PickApp) => {
                    let app = if s.private_app.is_empty() {
                        "No app picked".to_string()
                    } else {
                        s.private_app.clone()
                    };
                    w::set_text(w::item(hwnd, sp::extra_id(b.id, 1)), &app);
                }
                Kind::Button(Action::Retry) => {
                    w::set_text(
                        w::item(hwnd, sp::extra_id(b.id, 1)),
                        &sp::status_text(&self.host.status()),
                    );
                }
                Kind::Button(Action::AddNote) => {
                    // The app the user picked stays picked.
                    let combo = w::item(hwnd, sp::extra_id(b.id, 1));
                    if background && w::combo_dropped(combo) {
                        continue;
                    }
                    let picked = w::combo_selected(combo).and_then(|i| self.note_apps.get(i).cloned());
                    self.note_apps = self
                        .host
                        .running_apps()
                        .into_iter()
                        .filter(|a| a.refusal.is_none())
                        .map(|a| a.exe)
                        .collect();
                    let sel = picked.and_then(|p| self.note_apps.iter().position(|a| *a == p));
                    w::combo_fill(combo, &self.note_apps, sel);
                }
                Kind::Button(Action::RemoveNote) => {
                    let list = w::item(hwnd, sp::extra_id(b.id, 1));
                    w::list_clear(list);
                    let notes = self.host.app_notes();
                    for (app, note) in &notes {
                        w::list_add(list, &format!("{app}: {note}"));
                    }
                    if notes.is_empty() {
                        w::list_add(list, "No notes yet.");
                    }
                    self.notes = notes.into_iter().map(|(a, _)| a).collect();
                }
                _ => {}
            }
        }
    }

    fn value_of(&self, hwnd: HWND, b: &Binding) -> Option<Value> {
        let c = w::item(hwnd, b.id);
        match b.kind {
            Kind::Toggle => Some(Value::Bool(w::checked(c))),
            Kind::Fixed(_) | Kind::List(_) => {
                let i = w::combo_selected(c)?;
                sp::value_at(&self.values, b.id, i)
            }
            Kind::Text => Some(Value::from(w::get_text(c).trim())),
            Kind::Shortcut => {
                let text = w::get_text(c);
                if text.trim().is_empty() {
                    return Some(Value::Null);
                }
                Some(parse_chord(&text).map_or(Value::from("bad"), |c| serde_json::to_value(c).unwrap_or(Value::Null)))
            }
            _ => None,
        }
    }

    /// Saves one control's change with the Mac's rules.
    fn change(&mut self, hwnd: HWND, b: &'static Binding, value: Value) {
        if b.kind == Kind::Shortcut && value == "bad" {
            self.status(hwnd, "Write a shortcut like Ctrl+Shift+Space.");
            self.load_values(hwnd);
            return;
        }
        let old = self.host.settings();
        match sp::apply(&old, b, value) {
            Ok(a) => {
                if let Err(e) = self.host.save(a.settings, a.change, a.effect) {
                    self.status(hwnd, &format!("Not saved: {e}"));
                } else {
                    self.status(hwnd, "");
                }
                for c in a.commands {
                    self.host.send(c);
                }
                if a.pick_app {
                    self.pick_app(hwnd);
                }
            }
            Err(Refused::NeedsDriveConsent { select_mode }) => self.drive(hwnd, &old, select_mode),
            Err(Refused::Problem(p)) => self.status(hwnd, &p),
        }
        self.load_values(hwnd);
    }

    fn drive(&mut self, hwnd: HWND, old: &AppSettings, select_mode: bool) {
        let target = (old.capture_mode == "app").then(|| old.private_app.clone());
        let mut ask = || drive_consent::ask_drive_consent(Some(hwnd), target.as_deref());
        let (new, change) = if select_mode {
            drive_consent::select_drive(old, &mut ask)
        } else {
            let (s, _, c) = drive_consent::set_drive_allowed(old, true, &mut ask);
            (s, c)
        };
        if new.drive_consent == old.drive_consent && new.mode == old.mode {
            self.status(hwnd, "Drive stays off.");
            return;
        }
        if let Err(e) = self.host.save(new, change, Effect::None) {
            self.status(hwnd, &format!("Not saved: {e}"));
        }
    }

    fn pick_app(&mut self, hwnd: HWND) {
        let s = self.host.settings();
        if let Some(exe) = app_picker::pick_app(Some(hwnd), &s.private_app, s.see_freefall)
            && let Some(b) = sp::binding_for_key("privateApp")
        {
            self.change(hwnd, b, Value::from(exe));
        }
    }

    fn run_action(&mut self, hwnd: HWND, b: &'static Binding, a: Action) {
        let line = match a {
            Action::LoginItem => {
                let on = w::checked(w::item(hwnd, b.id));
                self.host.set_login_item(on).map(|_| None)
            }
            Action::PickApp => {
                self.pick_app(hwnd);
                Ok(None)
            }
            Action::RestoreShortcuts => {
                let mut s = self.host.settings();
                let fresh = AppSettings::default().companion;
                s.companion.talk = fresh.talk;
                s.companion.open = fresh.open;
                s.companion.stop = None;
                self.host
                    .save(s, SettingsChange::Nothing, Effect::Shortcuts)
                    .map(|_| Some("Shortcuts restored.".into()))
            }
            Action::SaveKey => {
                let edit = w::item(hwnd, sp::extra_id(b.id, 1));
                let key = w::get_text(edit);
                let account = sp::binding(0x1206)
                    .and_then(|kb| w::combo_selected(w::item(hwnd, kb.id)))
                    .and_then(|i| self.key_accounts.get(i).cloned());
                match (account, key.trim()) {
                    (None, _) => Err("Pick which key this is.".into()),
                    (_, "") => Err("Paste the key first.".into()),
                    (Some(account), key) => {
                        let r = self.host.save_key(&account, key).map(Some);
                        w::set_text(edit, "");
                        r
                    }
                }
            }
            Action::AddNote => {
                let app = w::combo_selected(w::item(hwnd, sp::extra_id(b.id, 1)))
                    .and_then(|i| self.note_apps.get(i).cloned());
                let note = sp::clean_note(&w::get_text(w::item(hwnd, sp::extra_id(b.id, 2))));
                match (app, note) {
                    (None, _) => Err("Choose a running app.".into()),
                    (_, Err(e)) => Err(e),
                    (Some(app), Ok(note)) => self
                        .host
                        .add_note(&app, &note)
                        .map(|_| Some(format!("Adding the note for {app}\u{2026}"))),
                }
            }
            Action::RemoveNote => {
                let list = sp::binding(0x1508).map(|nb| w::item(hwnd, sp::extra_id(nb.id, 1)));
                match list.and_then(w::list_selected).and_then(|i| self.notes.get(i).cloned()) {
                    Some(app) => self
                        .host
                        .remove_note(&app)
                        .map(|_| Some(format!("Removing the note for {app}\u{2026}"))),
                    None => Err("Select a note first.".into()),
                }
            }
            Action::Permissions => {
                permissions::show_permissions(Some(hwnd), &*self.host, self.see());
                Ok(None)
            }
            other => self.host.action(other),
        };
        match line {
            Ok(Some(l)) => self.status(hwnd, &l),
            Ok(None) => self.status(hwnd, ""),
            Err(e) => self.status(hwnd, &e),
        }
        self.load_values(hwnd);
    }
}

impl Page for Settings {
    fn command(&mut self, hwnd: HWND, id: u16, code: u16) {
        if id == 2 {
            w::close(hwnd); // Esc (IDCANCEL)
            return;
        }
        if id == ID_PANES && code == LBN_SELCHANGE {
            if let Some(i) = w::list_selected(w::item(hwnd, ID_PANES)) {
                self.status(hwnd, "");
                self.show_pane(hwnd, Pane::ALL[i.min(Pane::ALL.len() - 1)]);
            }
            return;
        }
        let Some(b) = sp::binding(id) else { return };
        match (b.kind, code) {
            (Kind::Toggle, BN_CLICKED) | (Kind::Fixed(_) | Kind::List(_), CBN_SELCHANGE) => {
                if b.key.is_none() {
                    return; // the key account list only selects
                }
                if let Some(v) = self.value_of(hwnd, b) {
                    self.change(hwnd, b, v);
                }
            }
            (Kind::Text | Kind::Shortcut, EN_KILLFOCUS) => {
                if let (Some(v), Some(k)) = (self.value_of(hwnd, b), b.key)
                    && !sp::same_value(&v, &sp::read(&self.host.settings(), k))
                {
                    self.change(hwnd, b, v);
                }
            }
            (Kind::Button(a), BN_CLICKED) => self.run_action(hwnd, b, a),
            _ => {}
        }
    }

    fn destroyed(&mut self) {
        OPEN.with(|o| o.set(0));
    }
}

/// The open Settings window, if any.
pub fn open_hwnd() -> Option<HWND> {
    OPEN.with(|o| w::live(o.get()))
}

/// Opens Settings on `pane` (or brings it forward and switches pane).
pub fn open_settings(parent: Option<HWND>, pane: Pane, host: Rc<dyn PagesHost>) -> Result<(), String> {
    if let Some(h) = OPEN.with(|o| w::live(o.get())) {
        w::bring_forward(h);
        w::list_select(w::item(h, ID_PANES), pane.index());
        w::with_page::<Settings>(h, |s| s.show_pane(h, pane));
        return Ok(());
    }
    let see = host.settings().see_freefall;
    let height = TOP + sp::tallest(PANE_W).max(420) + 44;
    let page = Box::new(Settings {
        host,
        pane,
        controls: Vec::new(),
        values: Vec::new(),
        notes: Vec::new(),
        note_apps: Vec::new(),
        key_accounts: Vec::new(),
        form_scale: 1.0,
    });
    let mut scale = 1.0;
    let hwnd = w::open_window(parent, "Freefall Settings", WIDTH, height, see, page, &mut |hwnd, f| {
        scale = f.scale();
        let list = f.listbox(hwnd, 12, TOP, NAV_W, height - TOP - 44, ID_PANES);
        for p in Pane::ALL {
            w::list_add(list, p.title());
        }
        w::list_select(list, pane.index());
        f.label(hwnd, "", PANE_X, height - 32, PANE_W, 20, ID_STATUS, false);
    })?;
    OPEN.with(|o| o.set(hwnd.0 as isize));
    w::with_page::<Settings>(hwnd, |s| {
        s.form_scale = scale;
        s.show_pane(hwnd, pane);
    });
    Ok(())
}

/// Work that finished off the UI thread (a key check, the notes, a
/// download): shows `line` in the status line of an open Settings window
/// and reloads the pane's values, leaving the field the user is typing in
/// and an open list alone. None leaves the status as it is.
pub fn background_done(line: Option<&str>) {
    let Some(h) = OPEN.with(|o| w::live(o.get())) else {
        return;
    };
    if let Some(l) = line {
        w::set_text(w::item(h, ID_STATUS), l);
    }
    w::with_page::<Settings>(h, |s| s.reload(h, true));
}

/// A line from work that changed nothing (a download's progress): the
/// status line of an open Settings window only.
pub fn background_status(line: &str) {
    if let Some(h) = OPEN.with(|o| w::live(o.get())) {
        w::set_text(w::item(h, ID_STATUS), line);
    }
}
