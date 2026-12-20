//! Global shortcuts (F11, SKY-12): RegisterHotKey for open, stop and talk,
//! and the key router that turns the low-level hook's key edges into
//! push-to-talk and stop actions.
//!
//! Talk is held, so it needs key releases, which RegisterHotKey does not
//! report: its edges come from the app-long keyboard hook
//! (`freefall_windows::win::monitor::Monitor::start_with_keys`), through
//! [`KeyRouter`]. Talk is registered with RegisterHotKey as well, only so
//! that the press does not also reach the app in front (Ctrl+Space clears
//! formatting in Office) and so a conflict with another app is reported;
//! its WM_HOTKEY is ignored ([`on_hotkey`]).
//!
//! The same shortcut that starts also stops: a talk press while a task
//! runs stops the task instead of listening. One Esc stops speech (and the
//! overlay clears its ink); Esc twice, which kills a task, stays in the
//! core's hook.
//!
//! The routing is pure; RegisterHotKey is `#[cfg(windows)]`.

use freefall_windows::hooks::KeyEdge;

use super::shortcuts::{self, TalkDetector, TalkSignal, VK_ESCAPE};
use crate::contracts::Chord;

/// Our hotkey ids (WM_HOTKEY's wParam).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyId {
    Open = 1,
    Stop = 2,
    Talk = 3,
}

impl HotkeyId {
    pub fn from_wparam(w: usize) -> Option<Self> {
        match w {
            1 => Some(HotkeyId::Open),
            2 => Some(HotkeyId::Stop),
            3 => Some(HotkeyId::Talk),
            _ => None,
        }
    }
}

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;
/// ERROR_HOTKEY_ALREADY_REGISTERED.
pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

/// RegisterHotKey's modifier flags for a chord (never auto-repeat).
pub fn mod_flags(c: &Chord) -> u32 {
    let mut m = MOD_NOREPEAT;
    if c.alt {
        m |= MOD_ALT;
    }
    if c.ctrl {
        m |= MOD_CONTROL;
    }
    if c.shift {
        m |= MOD_SHIFT;
    }
    if c.win {
        m |= MOD_WIN;
    }
    m
}

/// A RegisterHotKey failure in plain words.
pub fn register_error(c: &Chord, win32_error: u32) -> String {
    let d = shortcuts::display(c);
    if win32_error == ERROR_HOTKEY_ALREADY_REGISTERED {
        format!("{d} is already used by another app. Pick another shortcut.")
    } else {
        format!("{d} could not be set up (error {win32_error}). Pick another shortcut.")
    }
}

/// What the shell does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellAction {
    /// Open or close the command box.
    ToggleBox,
    /// Stop the running task (HostCommand::Stop) and hush speech.
    StopTask,
    /// Open the microphone (push to talk went down).
    TalkBegin,
    /// Close it and send the audio (AudioEnd with the pointer).
    TalkEnd,
    /// Stop speaking now (one Esc); the overlay clears its ink.
    Hush,
}

/// WM_HOTKEY to an action. Talk is driven by the hook's edges instead.
pub fn on_hotkey(id: HotkeyId) -> Option<ShellAction> {
    match id {
        HotkeyId::Open => Some(ShellAction::ToggleBox),
        HotkeyId::Stop => Some(ShellAction::StopTask),
        HotkeyId::Talk => None,
    }
}

/// Key edges from the hook to shell actions. `task_running` is
/// [`AppModel::task_running`](super::AppModel::task_running) at the time
/// of the edge. This is the one place that decides talk versus stop: the
/// voice package's talk controller gets TalkBegin and TalkEnd only.
#[derive(Clone, Debug, Default)]
pub struct KeyRouter {
    talk: TalkDetector,
    /// The press stopped a task: its release sends nothing.
    press_stopped: bool,
    /// The microphone is open from a press.
    talking: bool,
}

impl KeyRouter {
    pub fn new(talk: Option<Chord>) -> Self {
        KeyRouter {
            talk: TalkDetector::new(talk),
            ..Default::default()
        }
    }

    /// A new talk chord from Settings; an open microphone closes.
    pub fn set_talk(&mut self, talk: Option<Chord>) -> Vec<ShellAction> {
        let ended = self.talk.set_chord(talk).is_some();
        self.press_stopped = false;
        if ended && std::mem::take(&mut self.talking) {
            vec![ShellAction::TalkEnd]
        } else {
            Vec::new()
        }
    }

    pub fn on_edge(&mut self, e: KeyEdge, task_running: bool) -> Vec<ShellAction> {
        if let KeyEdge::Down {
            vk: VK_ESCAPE,
            injected: false,
            ..
        } = e
        {
            return vec![ShellAction::Hush];
        }
        match self.talk.on_edge(e) {
            Some(TalkSignal::Pressed) if task_running => {
                self.press_stopped = true;
                vec![ShellAction::StopTask]
            }
            Some(TalkSignal::Pressed) => {
                self.press_stopped = false;
                self.talking = true;
                vec![ShellAction::TalkBegin]
            }
            Some(TalkSignal::Released) => {
                if std::mem::take(&mut self.press_stopped) {
                    Vec::new()
                } else if std::mem::take(&mut self.talking) {
                    vec![ShellAction::TalkEnd]
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        }
    }
}

#[cfg(windows)]
pub use win::{Hotkeys, has_ime_keyboard, key_display_name};

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{GetLastError, HWND};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyNameTextW, GetKeyboardLayoutList, HKL, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC, MapVirtualKeyW,
        RegisterHotKey, UnregisterHotKey,
    };

    /// The registered shortcuts of one window.
    pub struct Hotkeys;

    impl Hotkeys {
        fn one(hwnd: HWND, id: HotkeyId, c: &Chord) -> Result<(), String> {
            // SAFETY: a hotkey for our own window; unregistered first so a
            // re-register with new keys works.
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id as i32);
                RegisterHotKey(Some(hwnd), id as i32, HOT_KEY_MODIFIERS(mod_flags(c)), c.vk)
                    .map_err(|_| register_error(c, GetLastError().0))
            }
        }

        /// Registers open and stop (each optional) for `hwnd`, after
        /// dropping any earlier ones; one result per chord given.
        pub fn register(hwnd: HWND, open: Option<Chord>, stop: Option<Chord>) -> Vec<(HotkeyId, Result<(), String>)> {
            let mut out = Vec::new();
            for (id, c) in [(HotkeyId::Open, open), (HotkeyId::Stop, stop)] {
                match c {
                    Some(c) => out.push((id, Self::one(hwnd, id, &c))),
                    None => Self::unregister(hwnd, id),
                }
            }
            out
        }

        /// Registers the talk chord too (see the module notes).
        pub fn register_talk(hwnd: HWND, talk: Option<Chord>) -> Option<Result<(), String>> {
            match talk {
                Some(c) => Some(Self::one(hwnd, HotkeyId::Talk, &c)),
                None => {
                    Self::unregister(hwnd, HotkeyId::Talk);
                    None
                }
            }
        }

        pub fn unregister(hwnd: HWND, id: HotkeyId) {
            // SAFETY: unregistering our own id; harmless when not registered.
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id as i32);
            }
        }

        pub fn unregister_all(hwnd: HWND) {
            for id in [HotkeyId::Open, HotkeyId::Stop, HotkeyId::Talk] {
                Self::unregister(hwnd, id);
            }
        }
    }

    /// The key's name on the user's keyboard layout ("Leertaste" on a
    /// German one); the English table when Windows has none.
    pub fn key_display_name(vk: u32) -> String {
        // Keys whose scan code is extended (arrows, navigation block, ...).
        let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | 0x6F | 0x90);
        // SAFETY: a scan-code lookup and a name into a sized buffer.
        unsafe {
            let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            if sc == 0 {
                return shortcuts::key_name(vk);
            }
            let lparam = ((sc as i32) << 16) | if extended { 1 << 24 } else { 0 };
            let mut buf = [0u16; 64];
            let n = GetKeyNameTextW(lparam, &mut buf);
            if n <= 0 {
                return shortcuts::key_name(vk);
            }
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    /// An IME keyboard (Chinese, Japanese, Korean) is installed: the talk
    /// default is Ctrl+Alt+Space.
    pub fn has_ime_keyboard() -> bool {
        // SAFETY: first the count, then the list into a sized buffer.
        unsafe {
            let n = GetKeyboardLayoutList(None);
            if n <= 0 {
                return false;
            }
            let mut list = vec![HKL::default(); n as usize];
            let got = GetKeyboardLayoutList(Some(&mut list)).max(0) as usize;
            let raw: Vec<usize> = list[..got.min(list.len())].iter().map(|h| h.0 as usize).collect();
            shortcuts::has_ime(&raw)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::shortcuts::{DEFAULT_OPEN, DEFAULT_TALK};
    use freefall_windows::hooks::MOD_CTRL;

    fn down(vk: u32, mods: u8) -> KeyEdge {
        KeyEdge::Down {
            vk,
            mods,
            injected: false,
        }
    }

    fn up(vk: u32, mods: u8) -> KeyEdge {
        KeyEdge::Up {
            vk,
            mods,
            injected: false,
        }
    }

    #[test]
    fn flags_ids_and_errors() {
        assert_eq!(mod_flags(&DEFAULT_OPEN), MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT);
        let all = Chord {
            ctrl: true,
            alt: true,
            shift: true,
            win: true,
            vk: 0x41,
        };
        assert_eq!(mod_flags(&all), 0x400F);
        assert_eq!(HotkeyId::from_wparam(1), Some(HotkeyId::Open));
        assert_eq!(HotkeyId::from_wparam(3), Some(HotkeyId::Talk));
        assert_eq!(HotkeyId::from_wparam(9), None);
        assert_eq!(
            register_error(&DEFAULT_OPEN, ERROR_HOTKEY_ALREADY_REGISTERED),
            "Ctrl+Shift+Space is already used by another app. Pick another shortcut."
        );
        assert!(register_error(&DEFAULT_OPEN, 5).contains("error 5"));
        assert_eq!(on_hotkey(HotkeyId::Open), Some(ShellAction::ToggleBox));
        assert_eq!(on_hotkey(HotkeyId::Stop), Some(ShellAction::StopTask));
        assert_eq!(on_hotkey(HotkeyId::Talk), None);
    }

    #[test]
    fn talk_listens_when_idle_and_stops_a_running_task() {
        let mut r = KeyRouter::new(Some(DEFAULT_TALK));
        assert_eq!(r.on_edge(down(0x20, MOD_CTRL), false), vec![ShellAction::TalkBegin]);
        assert_eq!(r.on_edge(up(0x20, MOD_CTRL), false), vec![ShellAction::TalkEnd]);
        // The same shortcut stops a running task; its release sends nothing.
        assert_eq!(r.on_edge(down(0x20, MOD_CTRL), true), vec![ShellAction::StopTask]);
        assert_eq!(r.on_edge(up(0x20, MOD_CTRL), false), Vec::<ShellAction>::new());
        // Started while idle, a task starting meanwhile does not eat the end.
        assert_eq!(r.on_edge(down(0x20, MOD_CTRL), false), vec![ShellAction::TalkBegin]);
        assert_eq!(r.on_edge(up(0xA2, 0), true), vec![ShellAction::TalkEnd]);
    }

    #[test]
    fn esc_hushes_and_a_new_chord_closes_the_mic() {
        let mut r = KeyRouter::new(Some(DEFAULT_TALK));
        assert_eq!(r.on_edge(down(VK_ESCAPE, 0), false), vec![ShellAction::Hush]);
        assert!(
            r.on_edge(
                KeyEdge::Down {
                    vk: VK_ESCAPE,
                    mods: 0,
                    injected: true
                },
                false
            )
            .is_empty()
        );
        assert!(r.on_edge(up(VK_ESCAPE, 0), false).is_empty());
        assert_eq!(r.on_edge(down(0x20, MOD_CTRL), false), vec![ShellAction::TalkBegin]);
        assert_eq!(r.set_talk(None), vec![ShellAction::TalkEnd]);
        assert!(r.on_edge(down(0x20, MOD_CTRL), false).is_empty());
        assert!(r.set_talk(Some(DEFAULT_TALK)).is_empty());
    }
}
