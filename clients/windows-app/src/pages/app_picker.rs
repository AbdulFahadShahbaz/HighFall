//! The Private-mode app picker (Settings > Privacy, the disclosure and the
//! onboarding Share page) and the display picker for whole-screen mode.
//! Lists the apps with a window on screen, never Freefall itself, and
//! names the ones Private mode refuses (Windows Terminal,
//! ApplicationFrameHost) with the reason.

/// One app as the picker lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    /// The executable file name (`notepad.exe`): what `privateApp` holds.
    pub exe: String,
    /// The title of its topmost window.
    pub title: String,
    pub pid: u32,
    /// Why Private mode cannot share it.
    pub refusal: Option<String>,
}

impl AppEntry {
    /// The picker line: "Notepad: Untitled - Notepad", with "(cannot be
    /// shared)" for a refused one.
    pub fn label(&self) -> String {
        let name = display_name(&self.exe);
        let title = self.title.trim();
        let mut s = if title.is_empty() || title.eq_ignore_ascii_case(&name) {
            name
        } else {
            format!("{name}: {title}")
        };
        if self.refusal.is_some() {
            s.push_str(" (cannot be shared)");
        }
        s
    }
}

/// `notepad.exe` → `Notepad`.
pub fn display_name(exe: &str) -> String {
    let stem = exe
        .strip_suffix(".exe")
        .or_else(|| exe.strip_suffix(".EXE"))
        .unwrap_or(exe);
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The entries from `freefall_windows::winlist::shareable_windows`
/// ((pid, exe, title, refusal), topmost first).
pub fn from_winlist(raw: Vec<(u32, String, String, Option<String>)>) -> Vec<AppEntry> {
    raw.into_iter()
        .map(|(pid, exe, title, refusal)| AppEntry {
            exe,
            title,
            pid,
            refusal,
        })
        .collect()
}

/// What the picker shows: never this process, one line per executable
/// (the topmost window's title), apps that can be shared first, in the
/// order given (topmost first), then the refused ones with their reason.
pub fn shareable_apps(raw: &[AppEntry], own_pid: u32) -> Vec<AppEntry> {
    let mut out: Vec<AppEntry> = Vec::new();
    for e in raw.iter().filter(|e| e.pid != own_pid && !e.exe.trim().is_empty()) {
        if out.iter().any(|o| o.exe.eq_ignore_ascii_case(&e.exe)) {
            continue;
        }
        out.push(e.clone());
    }
    out.sort_by_key(|e| e.refusal.is_some()); // stable: keeps z-order within each group
    out
}

/// What a pick means: the executable to keep, or why it cannot be used.
pub fn choose(apps: &[AppEntry], index: usize) -> Result<String, String> {
    let e = apps.get(index).ok_or("Pick an app from the list.")?;
    match &e.refusal {
        Some(reason) => Err(reason.clone()),
        None => Ok(e.exe.clone()),
    }
}

/// The index of the saved app in the list, if it is running.
pub fn selected(apps: &[AppEntry], private_app: &str) -> Option<usize> {
    apps.iter().position(|e| e.exe.eq_ignore_ascii_case(private_app.trim()))
}

/// The display picker's lines: ("1", "Display 1 (main), 2560 x 1440").
pub fn display_choices(displays: &[(u32, u32, u32, bool)]) -> Vec<(String, String)> {
    displays
        .iter()
        .map(|(id, w, h, main)| {
            let main = if *main { " (main)" } else { "" };
            (id.to_string(), format!("Display {id}{main}, {w} x {h}"))
        })
        .collect()
}

/// The apps on screen now (Windows: EnumWindows through freefall-windows).
pub fn running_apps() -> Vec<AppEntry> {
    #[cfg(windows)]
    {
        use freefall_windows::win::probe;
        let raw = freefall_windows::winlist::shareable_windows(
            &probe::raw_windows(),
            &probe::image_path,
            &probe::title,
            freefall_windows::own_windows::own_pid(),
        );
        shareable_apps(&from_winlist(raw), freefall_windows::own_windows::own_pid())
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The picker as a modal window over `parent`: the running apps, a
/// Refresh, and the reason when a refused app is picked. Returns the
/// executable picked (None: cancelled).
#[cfg(windows)]
pub fn pick_app(parent: Option<windows::Win32::Foundation::HWND>, current: &str, see_freefall: bool) -> Option<String> {
    win::pick(parent, current, see_freefall)
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::rc::Rc;

    use windows::Win32::Foundation::HWND;

    use super::super::win::{self as w, Page};
    use super::*;

    const ID_LIST: u16 = 10;
    const ID_OK: u16 = 1;
    const ID_CANCEL: u16 = 2;
    const ID_REFRESH: u16 = 11;
    const ID_REASON: u16 = 12;
    const LBN_SELCHANGE: u16 = 1;
    const LBN_DBLCLK: u16 = 2;

    struct Picker {
        apps: Vec<AppEntry>,
        result: Rc<RefCell<Option<String>>>,
    }

    impl Picker {
        fn fill(&mut self, hwnd: HWND, current: &str) {
            self.apps = running_apps();
            let list = w::item(hwnd, ID_LIST);
            w::list_clear(list);
            for e in &self.apps {
                w::list_add(list, &e.label());
            }
            if let Some(i) = selected(&self.apps, current) {
                w::list_select(list, i);
            }
            self.explain(hwnd);
        }

        fn explain(&self, hwnd: HWND) {
            let text = match w::list_selected(w::item(hwnd, ID_LIST)).map(|i| choose(&self.apps, i)) {
                Some(Err(reason)) => reason,
                Some(Ok(exe)) => format!("Freefall will see only the windows of {exe}."),
                None if self.apps.is_empty() => "No app has a window on screen. Open the app, then Refresh.".into(),
                None => "Pick the app Freefall may see.".into(),
            };
            w::set_text(w::item(hwnd, ID_REASON), &text);
        }

        fn accept(&mut self, hwnd: HWND) {
            let Some(i) = w::list_selected(w::item(hwnd, ID_LIST)) else {
                return;
            };
            match choose(&self.apps, i) {
                Ok(exe) => {
                    *self.result.borrow_mut() = Some(exe);
                    w::close(hwnd);
                }
                Err(reason) => w::set_text(w::item(hwnd, ID_REASON), &reason),
            }
        }
    }

    impl Page for Picker {
        fn command(&mut self, hwnd: HWND, id: u16, code: u16) {
            match (id, code) {
                (ID_OK, _) | (ID_LIST, LBN_DBLCLK) => self.accept(hwnd),
                (ID_CANCEL, _) => w::close(hwnd),
                (ID_REFRESH, _) => {
                    let current = self.result.borrow().clone().unwrap_or_default();
                    self.fill(hwnd, &current);
                }
                (ID_LIST, LBN_SELCHANGE) => self.explain(hwnd),
                _ => {}
            }
        }
    }

    pub fn pick(parent: Option<HWND>, current: &str, see: bool) -> Option<String> {
        let result = Rc::new(RefCell::new(None));
        let picker = Rc::new(RefCell::new(Picker {
            apps: Vec::new(),
            result: result.clone(),
        }));
        let page = PickerRef(picker.clone());
        let r = w::run_modal(parent, "App to share", 480, 420, see, Box::new(page), &mut |hwnd, f| {
            f.label(
                hwnd,
                "Private mode sends only the windows of this app.",
                16,
                14,
                440,
                20,
                0,
                false,
            );
            f.listbox(hwnd, 16, 40, 440, 250, ID_LIST);
            f.label(hwnd, "", 16, 296, 440, 52, ID_REASON, false);
            f.button(hwnd, "Share this app", 16, 352, 140, 30, ID_OK, true);
            f.button(hwnd, "Refresh", 166, 352, 100, 30, ID_REFRESH, false);
            f.button(hwnd, "Cancel", 356, 352, 100, 30, ID_CANCEL, false);
            picker.borrow_mut().fill(hwnd, current);
        });
        if r.is_err() {
            return None;
        }
        result.borrow().clone()
    }

    /// Lets the build closure fill the list before the loop runs.
    struct PickerRef(Rc<RefCell<Picker>>);

    impl Page for PickerRef {
        fn command(&mut self, hwnd: HWND, id: u16, code: u16) {
            // Busy while the build closure fills the list: a notification
            // sent then is dropped rather than borrowed twice.
            if let Ok(mut p) = self.0.try_borrow_mut() {
                p.command(hwnd, id, code);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(pid: u32, exe: &str, title: &str, refusal: Option<&str>) -> AppEntry {
        AppEntry {
            exe: exe.into(),
            title: title.into(),
            pid,
            refusal: refusal.map(String::from),
        }
    }

    #[test]
    fn the_picker_lists_apps_once_never_freefall_and_refusals_last() {
        let raw = vec![
            e(
                10,
                "WindowsTerminal.exe",
                "PowerShell",
                Some("Private mode cannot share Windows Terminal"),
            ),
            e(7, "freefall-app.exe", "Freefall", None),
            e(11, "notepad.exe", "Untitled - Notepad", None),
            e(12, "Notepad.exe", "Other - Notepad", None),
            e(
                13,
                "ApplicationFrameHost.exe",
                "Settings",
                Some("Private mode cannot share ApplicationFrameHost"),
            ),
            e(14, "chrome.exe", "Docs", None),
            e(15, "", "nameless", None),
        ];
        let apps = shareable_apps(&raw, 7);
        let exes: Vec<&str> = apps.iter().map(|a| a.exe.as_str()).collect();
        assert_eq!(
            exes,
            [
                "notepad.exe",
                "chrome.exe",
                "WindowsTerminal.exe",
                "ApplicationFrameHost.exe"
            ]
        );
        assert_eq!(apps[0].title, "Untitled - Notepad");
        assert_eq!(choose(&apps, 1), Ok("chrome.exe".into()));
        assert!(choose(&apps, 2).unwrap_err().contains("Windows Terminal"));
        assert!(choose(&apps, 9).is_err());
        assert_eq!(selected(&apps, "CHROME.EXE"), Some(1));
        assert_eq!(selected(&apps, "word.exe"), None);
    }

    #[test]
    fn labels_and_the_winlist_mapping() {
        let apps = from_winlist(vec![(3, "notepad.exe".into(), "Untitled - Notepad".into(), None)]);
        assert_eq!(apps[0].pid, 3);
        assert_eq!(apps[0].label(), "Notepad: Untitled - Notepad");
        assert_eq!(e(1, "calc.exe", "", None).label(), "Calc");
        assert_eq!(e(1, "x.exe", "t", Some("no")).label(), "X: t (cannot be shared)");
        assert_eq!(display_name("CalculatorApp.EXE"), "CalculatorApp");
    }

    #[test]
    fn the_real_refusals_come_through() {
        // The reasons come from freefall-windows' own rule.
        let raws = vec![
            freefall_windows::winlist::RawWindow {
                hwnd: 1,
                pid: 40,
                visible: true,
                bounds: [0, 0, 100, 100],
                class: "CASCADIA_HOSTING_WINDOW_CLASS".into(),
                ..Default::default()
            },
            freefall_windows::winlist::RawWindow {
                hwnd: 2,
                pid: 41,
                visible: true,
                bounds: [0, 0, 100, 100],
                class: "Notepad".into(),
                ..Default::default()
            },
        ];
        let image = |pid: u32| {
            Some(match pid {
                40 => "C:\\Program Files\\WindowsApps\\WindowsTerminal.exe".to_string(),
                _ => "C:\\Windows\\notepad.exe".to_string(),
            })
        };
        let title = |h: isize| format!("window {h}");
        let apps = shareable_apps(
            &from_winlist(freefall_windows::winlist::shareable_windows(&raws, &image, &title, 99)),
            99,
        );
        assert_eq!(apps[0].exe, "notepad.exe");
        assert!(apps[1].refusal.as_deref().unwrap().contains("Windows Terminal"));
    }

    #[test]
    fn displays_are_named_with_their_size() {
        let d = display_choices(&[(1, 2560, 1440, true), (2, 1920, 1080, false)]);
        assert_eq!(d[0], ("1".into(), "Display 1 (main), 2560 x 1440".into()));
        assert_eq!(d[1].1, "Display 2, 1920 x 1080");
    }
}
