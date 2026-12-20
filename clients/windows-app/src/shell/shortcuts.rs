//! Keyboard shortcuts (F11): parse and show a [`Chord`], the Windows
//! reserved-combo table, the conflict rules between talk, open and stop,
//! the IME-aware talk default, and the push-to-talk edge detector fed by
//! the low-level hook's [`KeyEdge`]s. A port of
//! `app/Sources/FreefallCore/Shortcuts.swift` (ShortcutRules) and
//! `CommandBox.openShortcutProblem`. Pure.

use freefall_windows::hooks::{KeyEdge, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN, modifier_bit};

use crate::contracts::Chord;

pub const VK_SPACE: u32 = 0x20;
pub const VK_ESCAPE: u32 = 0x1B;

/// Virtual keys and their names. The first name of a key is the one shown;
/// the others are accepted by [`parse_chord`].
const KEYS: &[(u32, &[&str])] = &[
    (0x08, &["Backspace"]),
    (0x09, &["Tab"]),
    (0x0D, &["Enter", "Return"]),
    (0x13, &["Pause", "Break"]),
    (0x14, &["Caps Lock", "CapsLock"]),
    (0x1B, &["Esc", "Escape"]),
    (0x20, &["Space"]),
    (0x21, &["Page Up", "PageUp", "PgUp"]),
    (0x22, &["Page Down", "PageDown", "PgDn"]),
    (0x23, &["End"]),
    (0x24, &["Home"]),
    (0x25, &["Left"]),
    (0x26, &["Up"]),
    (0x27, &["Right"]),
    (0x28, &["Down"]),
    (0x2C, &["Print Screen", "PrintScreen", "PrtSc"]),
    (0x2D, &["Insert", "Ins"]),
    (0x2E, &["Delete", "Del"]),
    (0x5D, &["Menu", "Apps"]),
    (0x60, &["Num 0", "Num0"]),
    (0x61, &["Num 1", "Num1"]),
    (0x62, &["Num 2", "Num2"]),
    (0x63, &["Num 3", "Num3"]),
    (0x64, &["Num 4", "Num4"]),
    (0x65, &["Num 5", "Num5"]),
    (0x66, &["Num 6", "Num6"]),
    (0x67, &["Num 7", "Num7"]),
    (0x68, &["Num 8", "Num8"]),
    (0x69, &["Num 9", "Num9"]),
    (0x6A, &["Num *", "Multiply"]),
    (0x6B, &["Num +", "Add"]),
    (0x6D, &["Num -", "Subtract"]),
    (0x6E, &["Num .", "Decimal"]),
    (0x6F, &["Num /", "Divide"]),
    (0x90, &["Num Lock", "NumLock"]),
    (0x91, &["Scroll Lock", "ScrollLock"]),
    (0xAD, &["Mute"]),
    (0xAE, &["Volume Down", "VolumeDown"]),
    (0xAF, &["Volume Up", "VolumeUp"]),
    (0xB0, &["Next Track", "NextTrack"]),
    (0xB1, &["Previous Track", "PrevTrack"]),
    (0xB2, &["Stop Media", "MediaStop"]),
    (0xB3, &["Play/Pause", "PlayPause"]),
    // US-layout punctuation (the OEM keys); the Win32 layer shows the
    // user's layout through GetKeyNameTextW.
    (0xBA, &[";"]),
    (0xBB, &["="]),
    (0xBC, &[","]),
    (0xBD, &["-"]),
    (0xBE, &["."]),
    (0xBF, &["/"]),
    (0xC0, &["`"]),
    (0xDB, &["["]),
    (0xDC, &["\\"]),
    (0xDD, &["]"]),
    (0xDE, &["'"]),
];

/// The name of a virtual key: "Space", "F5", "K", "Num 3"; "Key 0xNN" when
/// unknown.
pub fn key_name(vk: u32) -> String {
    if let Some((_, names)) = KEYS.iter().find(|(k, _)| *k == vk) {
        return names[0].to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) {
        return char::from_u32(vk).map(String::from).unwrap_or_default();
    }
    format!("Key 0x{vk:02X}")
}

/// A key name (any accepted spelling, any case) to its virtual key.
pub fn key_from_name(name: &str) -> Option<u32> {
    let n = name.trim();
    if n.is_empty() {
        return None;
    }
    let squash = |s: &str| s.to_ascii_lowercase().replace(' ', "");
    let want = squash(n);
    if let Some((vk, _)) = KEYS.iter().find(|(_, names)| names.iter().any(|x| squash(x) == want)) {
        return Some(*vk);
    }
    if let Some(num) = want.strip_prefix('f').and_then(|d| d.parse::<u32>().ok())
        && (1..=24).contains(&num)
    {
        return Some(0x70 + num - 1);
    }
    if let Some(hex) = want.strip_prefix("key0x") {
        return u32::from_str_radix(hex, 16).ok().filter(|v| *v > 0 && *v < 0xFF);
    }
    let mut chars = n.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
        _ => None,
    }
}

fn is_modifier_vk(vk: u32) -> bool {
    modifier_bit(vk) != 0
}

/// "ctrl+shift+space", "Ctrl + Alt + K", "win+f5" to a chord. None without
/// exactly one non-modifier key, or with an unknown name.
pub fn parse_chord(s: &str) -> Option<Chord> {
    let mut c = Chord {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
        vk: 0,
    };
    // '+' separates the parts; it names a key only as "Num +".
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        let lower = p.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" | "ctl" => c.ctrl = true,
            "alt" | "option" | "opt" => c.alt = true,
            "shift" => c.shift = true,
            "win" | "windows" | "cmd" | "super" | "meta" => c.win = true,
            "num" if parts.get(i + 1) == Some(&"") => {
                // "Num +": the split left "Num" and "".
                if c.vk != 0 {
                    return None;
                }
                c.vk = 0x6B;
                i += 1;
            }
            "" => return None,
            _ => {
                let vk = key_from_name(p)?;
                if c.vk != 0 || is_modifier_vk(vk) {
                    return None;
                }
                c.vk = vk;
            }
        }
        i += 1;
    }
    (c.vk != 0).then_some(c)
}

/// "Ctrl+Shift+Space": modifiers in Windows order (Ctrl, Win, Alt, Shift),
/// then the key.
pub fn display(c: &Chord) -> String {
    let mut parts: Vec<String> = Vec::new();
    if c.ctrl {
        parts.push("Ctrl".into());
    }
    if c.win {
        parts.push("Win".into());
    }
    if c.alt {
        parts.push("Alt".into());
    }
    if c.shift {
        parts.push("Shift".into());
    }
    parts.push(key_name(c.vk));
    parts.join("+")
}

/// For screen readers: "Control and Space", "Control, Shift and Space".
pub fn words(c: &Chord) -> String {
    let mut parts: Vec<String> = Vec::new();
    if c.ctrl {
        parts.push("Control".into());
    }
    if c.win {
        parts.push("Windows".into());
    }
    if c.alt {
        parts.push("Alt".into());
    }
    if c.shift {
        parts.push("Shift".into());
    }
    parts.push(key_name(c.vk));
    match parts.len() {
        1 => parts.remove(0),
        n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
    }
}

/// A function key (F1-F24) or a media key: safe without a modifier.
pub fn is_function_key(vk: u32) -> bool {
    (0x70..=0x87).contains(&vk) || (0xAD..=0xB3).contains(&vk) || vk == 0x13
}

/// One known Windows combination: what it does, and whether Freefall must
/// refuse it (`blocking`) or only warn.
struct Known {
    combo: &'static str,
    name: &'static str,
    blocking: bool,
}

const fn known(combo: &'static str, name: &'static str) -> Known {
    Known {
        combo,
        name,
        blocking: true,
    }
}

const fn soft(combo: &'static str, name: &'static str) -> Known {
    Known {
        combo,
        name,
        blocking: false,
    }
}

/// Windows and common app shortcuts (gap UI-11's reserved table and more).
const RESERVED: &[Known] = &[
    known("win+l", "locking the PC"),
    known("win+d", "showing the desktop"),
    known("win+tab", "Task View"),
    known("alt+tab", "the app switcher"),
    known("alt+shift+tab", "the app switcher"),
    known("ctrl+alt+tab", "the app switcher"),
    known("ctrl+alt+delete", "the security screen"),
    known("ctrl+shift+esc", "Task Manager"),
    known("ctrl+esc", "the Start menu"),
    known("win+shift+s", "the Snipping Tool"),
    known("win+printscreen", "screenshots"),
    known("win+space", "switching the keyboard layout"),
    known("win+shift+space", "switching the keyboard layout"),
    known("win+h", "voice typing"),
    known("win+.", "the emoji panel"),
    known("win+;", "the emoji panel"),
    known("win+v", "clipboard history"),
    known("win+e", "File Explorer"),
    known("win+r", "Run"),
    known("win+i", "Settings"),
    known("win+a", "Quick Settings"),
    known("win+n", "notifications"),
    known("win+x", "the Quick Link menu"),
    known("win+s", "Search"),
    known("win+k", "Cast"),
    known("win+p", "the display mode"),
    known("win+u", "Accessibility settings"),
    known("win+ctrl+d", "adding a desktop"),
    known("win+ctrl+f4", "closing a desktop"),
    known("win+ctrl+left", "switching desktops"),
    known("win+ctrl+right", "switching desktops"),
    known("win+up", "maximizing windows"),
    known("win+down", "minimizing windows"),
    known("win+left", "snapping windows"),
    known("win+right", "snapping windows"),
    known("win+enter", "Narrator"),
    known("ctrl+win+enter", "Narrator"),
    known("win+ctrl+o", "the on-screen keyboard"),
    known("alt+f4", "closing windows"),
    known("alt+space", "the window menu"),
    known("alt+esc", "switching windows"),
    known("ctrl+c", "Copy"),
    known("ctrl+v", "Paste"),
    known("ctrl+x", "Cut"),
    known("ctrl+z", "Undo"),
    known("ctrl+y", "Redo"),
    known("ctrl+a", "Select All"),
    known("ctrl+s", "Save"),
    known("ctrl+p", "Print"),
    known("ctrl+n", "New"),
    known("ctrl+o", "Open"),
    known("ctrl+f", "Find"),
    known("ctrl+t", "New Tab"),
    known("ctrl+w", "Close Tab"),
    known("ctrl+tab", "switching tabs"),
    known("ctrl+shift+tab", "switching tabs"),
    soft(
        "ctrl+space",
        "switching the input method on Chinese, Japanese and Korean keyboards",
    ),
    soft("ctrl+shift+space", "full-width punctuation on some Chinese keyboards"),
    soft(
        "shift+space",
        "switching full-width and half-width on some Asian keyboards",
    ),
    soft("alt+shift+space", "nothing by default, but some IMEs use it"),
];

fn table_hit(c: &Chord) -> Option<&'static Known> {
    RESERVED.iter().find(|k| parse_chord(k.combo).as_ref() == Some(c))
}

/// What Windows itself does with `c`, when Freefall must refuse it.
pub fn reserved(c: &Chord) -> Option<&'static str> {
    table_hit(c).filter(|k| k.blocking).map(|k| k.name)
}

/// A problem with one shortcut: `blocking` ones are refused in Settings;
/// the others are shown and the shortcut is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub message: String,
    pub blocking: bool,
}

fn has_strong_modifier(c: &Chord) -> bool {
    c.ctrl || c.alt || c.win
}

/// The rules for one shortcut against the other Freefall shortcuts.
pub fn check(c: &Chord, others: &[Chord]) -> Option<Conflict> {
    let block = |m: String| {
        Some(Conflict {
            message: m,
            blocking: true,
        })
    };
    if c.vk == VK_ESCAPE {
        return block("Esc is kept for stopping: Esc twice always stops everything.".into());
    }
    if is_modifier_vk(c.vk) {
        return block("A shortcut needs a key besides Ctrl, Alt, Shift and Win.".into());
    }
    if others.contains(c) {
        return block(format!(
            "{} is already a Freefall shortcut. Each one needs its own keys.",
            display(c)
        ));
    }
    if !has_strong_modifier(c) && !is_function_key(c.vk) {
        return block("Add Ctrl, Alt or Win so normal typing never triggers it.".into());
    }
    if let Some(k) = table_hit(c) {
        return Some(Conflict {
            message: format!("{} is used by Windows for {}.", display(c), k.name),
            blocking: k.blocking,
        });
    }
    // Ctrl+Alt is AltGr on many European layouts: it types characters.
    let types_char = (0x30..=0x5A).contains(&c.vk) || (0xBA..=0xDE).contains(&c.vk);
    if c.ctrl && c.alt && !c.win && types_char {
        return Some(Conflict {
            message: format!(
                "{} types a character on some keyboard layouts (AltGr). It still works here.",
                display(c)
            ),
            blocking: false,
        });
    }
    if c.alt && !c.ctrl && !c.win && (0x41..=0x5A).contains(&c.vk) {
        return Some(Conflict {
            message: format!("{} opens menus in many apps.", display(c)),
            blocking: false,
        });
    }
    None
}

/// Whether Settings may save `c`.
pub fn allowed(c: &Chord, others: &[Chord]) -> bool {
    !check(c, others).is_some_and(|k| k.blocking)
}

/// The first blocking problem among the three Freefall shortcuts, in
/// plain words; None when all can be registered.
pub fn conflict(talk: &Chord, open: &Chord, stop: Option<&Chord>) -> Option<String> {
    let mut all: Vec<(&str, Chord)> = vec![("talk", *talk), ("open", *open)];
    if let Some(s) = stop {
        all.push(("stop", *s));
    }
    for (i, (what, c)) in all.iter().enumerate() {
        let others: Vec<Chord> = all
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, (_, o))| *o)
            .collect();
        if let Some(k) = check(c, &others)
            && k.blocking
        {
            return Some(format!("The {what} shortcut: {}", k.message));
        }
    }
    None
}

/// Why the open shortcut cannot work, in plain words; None when it can.
/// `registered`: false when RegisterHotKey refused it (another app holds it).
pub fn open_shortcut_problem(
    open: Option<&Chord>,
    talk: Option<&Chord>,
    stop: Option<&Chord>,
    registered: bool,
) -> Option<String> {
    let open = open?;
    let fix = "Pick another in Settings > Shortcuts > Open the command box.";
    let d = display(open);
    if Some(open) == talk {
        return Some(format!(
            "{d} is your talk shortcut, so it cannot also open the command box. {fix}"
        ));
    }
    if Some(open) == stop {
        return Some(format!(
            "{d} is your stop shortcut, so it cannot also open the command box. {fix}"
        ));
    }
    if let Some(name) = reserved(open) {
        return Some(format!("{d} is used by Windows for {name}. {fix}"));
    }
    if !registered {
        return Some(format!("{d} is already used by another app. {fix}"));
    }
    None
}

/// The note shown when some shortcuts could not be registered.
pub fn taken_note(taken: &[Chord]) -> Option<String> {
    if taken.is_empty() {
        return None;
    }
    let names: Vec<String> = taken.iter().map(display).collect();
    Some(format!(
        "{} {} already used by another app. Pick another shortcut.",
        names.join(" and "),
        if names.len() == 1 { "is" } else { "are" }
    ))
}

/// Ctrl+Space: push to talk on a PC without an IME keyboard.
pub const DEFAULT_TALK: Chord = Chord {
    ctrl: true,
    alt: false,
    shift: false,
    win: false,
    vk: VK_SPACE,
};

/// Ctrl+Alt+Space: push to talk where an IME holds Ctrl+Space.
pub const IME_TALK: Chord = Chord {
    ctrl: true,
    alt: true,
    shift: false,
    win: false,
    vk: VK_SPACE,
};

/// Ctrl+Shift+Space: open the command box (Win+Shift+Space is the OS
/// layout switcher).
pub const DEFAULT_OPEN: Chord = Chord {
    ctrl: true,
    alt: false,
    shift: true,
    win: false,
    vk: VK_SPACE,
};

/// The talk shortcut for a user who never picked one.
pub fn default_talk(has_ime: bool) -> Chord {
    if has_ime { IME_TALK } else { DEFAULT_TALK }
}

/// Whether a keyboard layout handle (HKL, from GetKeyboardLayoutList) is
/// an IME: an IME HKL has 0xE0nn in its high word, and Chinese, Japanese
/// and Korean layouts toggle their input method on Ctrl+Space.
pub fn is_ime_layout(hkl: usize) -> bool {
    let low = (hkl & 0xFFFF) as u16;
    let high = ((hkl >> 16) & 0xFFFF) as u16;
    let primary = low & 0x3FF;
    high & 0xF000 == 0xE000 || matches!(primary, 0x04 | 0x11 | 0x12)
}

pub fn has_ime(layouts: &[usize]) -> bool {
    layouts.iter().any(|h| is_ime_layout(*h))
}

/// Shown once when a saved Ctrl+Space was moved because an IME holds it.
pub fn talk_moved_note(old: &Chord, new: &Chord) -> String {
    format!(
        "Your talk shortcut is now {}. {} switches the input method on this PC. Change it in Settings > Shortcuts.",
        display(new),
        display(old)
    )
}

/// The talk hint under the ask field.
pub fn talk_hint(talk: Option<&Chord>) -> String {
    match talk {
        Some(c) => format!("Hold {} to talk from any app", display(c)),
        None => "Set a talk shortcut in Settings > Shortcuts".into(),
    }
}

/// Push to talk from the low-level hook's key edges (RegisterHotKey has no
/// key-up). Ignores injected input (the agent's own keys) and auto-repeat.
/// The hold ends when the key or one of the chord's modifiers is released.
#[derive(Clone, Debug, Default)]
pub struct TalkDetector {
    chord: Option<Chord>,
    holding: bool,
}

/// A push-to-talk edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkSignal {
    Pressed,
    Released,
}

impl TalkDetector {
    pub fn new(chord: Option<Chord>) -> Self {
        TalkDetector { chord, holding: false }
    }

    /// A new chord from Settings; a hold in progress ends.
    pub fn set_chord(&mut self, chord: Option<Chord>) -> Option<TalkSignal> {
        self.chord = chord;
        std::mem::take(&mut self.holding).then_some(TalkSignal::Released)
    }

    pub fn holding(&self) -> bool {
        self.holding
    }

    pub fn on_edge(&mut self, e: KeyEdge) -> Option<TalkSignal> {
        let chord = self.chord?;
        let want = chord.mod_bits();
        let mask = MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN;
        match e {
            KeyEdge::Down { injected: true, .. } | KeyEdge::Up { injected: true, .. } => None,
            KeyEdge::Down { vk, mods, .. } => {
                if self.holding || vk != chord.vk || mods & mask != want {
                    return None;
                }
                self.holding = true;
                Some(TalkSignal::Pressed)
            }
            KeyEdge::Up { vk, mods, .. } => {
                if !self.holding {
                    return None;
                }
                let modifier_gone = modifier_bit(vk) & want != 0 && mods & want != want;
                if vk == chord.vk || modifier_gone {
                    self.holding = false;
                    return Some(TalkSignal::Released);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Chord {
        parse_chord(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn chords_parse_and_display() {
        let c = ch("ctrl+shift+space");
        assert!(c.ctrl && c.shift && !c.alt && !c.win && c.vk == VK_SPACE);
        assert_eq!(display(&c), "Ctrl+Shift+Space");
        assert_eq!(ch("Ctrl + Alt + K"), ch("alt+ctrl+k"));
        assert_eq!(display(&ch("win+f5")), "Win+F5");
        assert_eq!(ch("ctrl+page up").vk, 0x21);
        assert_eq!(ch("ctrl+PgDn").vk, 0x22);
        assert_eq!(ch("ctrl+num+").vk, 0x6B);
        assert_eq!(ch("ctrl+;").vk, 0xBA);
        assert_eq!(ch("ctrl+f24").vk, 0x87);
        assert_eq!(ch("Ctrl+Key 0x92").vk, 0x92);
        for bad in [
            "",
            "ctrl",
            "ctrl+shift",
            "ctrl+a+b",
            "ctrl+nope",
            "ctrl+f25",
            "ctrl++",
            "ctrl+lshift",
        ] {
            assert_eq!(parse_chord(bad), None, "{bad}");
        }
        // display and parse round-trip for every named key.
        for (vk, _) in KEYS {
            let c = Chord {
                ctrl: true,
                alt: false,
                shift: false,
                win: true,
                vk: *vk,
            };
            assert_eq!(parse_chord(&display(&c)), Some(c), "{}", display(&c));
        }
        for vk in (0x30..=0x39).chain(0x41..=0x5A).chain(0x70..=0x87) {
            let c = Chord {
                ctrl: false,
                alt: true,
                shift: true,
                win: false,
                vk,
            };
            assert_eq!(parse_chord(&display(&c)), Some(c), "{}", display(&c));
        }
        assert_eq!(key_name(0xE8), "Key 0xE8");
        assert_eq!(words(&ch("ctrl+space")), "Control and Space");
        assert_eq!(words(&ch("ctrl+shift+space")), "Control, Shift and Space");
        assert_eq!(words(&ch("f9")), "F9");
    }

    #[test]
    fn the_reserved_table() {
        assert_eq!(reserved(&ch("win+l")), Some("locking the PC"));
        assert_eq!(reserved(&ch("alt+tab")), Some("the app switcher"));
        assert_eq!(reserved(&ch("ctrl+alt+del")), Some("the security screen"));
        assert_eq!(reserved(&ch("win+space")), Some("switching the keyboard layout"));
        assert_eq!(reserved(&ch("win+shift+s")), Some("the Snipping Tool"));
        assert_eq!(reserved(&ch("ctrl+v")), Some("Paste"));
        // Soft entries are not refused.
        assert_eq!(reserved(&ch("ctrl+space")), None);
        assert_eq!(reserved(&ch("ctrl+shift+space")), None);
        assert_eq!(reserved(&ch("ctrl+alt+space")), None);
        // Every table entry parses.
        for k in RESERVED {
            assert!(parse_chord(k.combo).is_some(), "{}", k.combo);
        }
    }

    #[test]
    fn the_conflict_rules() {
        let talk = DEFAULT_TALK;
        let open = DEFAULT_OPEN;
        assert_eq!(conflict(&talk, &open, None), None);
        assert!(
            conflict(&talk, &talk, None)
                .unwrap()
                .contains("already a Freefall shortcut")
        );
        let stop = ch("ctrl+shift+space");
        assert!(conflict(&talk, &open, Some(&stop)).is_some());
        assert!(conflict(&talk, &open, Some(&ch("esc"))).unwrap().contains("Esc twice"));
        assert!(
            conflict(&ch("k"), &open, None)
                .unwrap()
                .starts_with("The talk shortcut: Add Ctrl")
        );
        assert!(conflict(&ch("shift+k"), &open, None).is_some());
        assert_eq!(conflict(&ch("f9"), &open, None), None);
        assert!(conflict(&talk, &ch("win+l"), None).unwrap().contains("locking the PC"));
        // Warnings keep the shortcut.
        let w = check(&ch("ctrl+space"), &[]).unwrap();
        assert!(!w.blocking && w.message.contains("input method"));
        assert!(allowed(&ch("ctrl+space"), &[]));
        let altgr = check(&ch("ctrl+alt+e"), &[]).unwrap();
        assert!(!altgr.blocking && altgr.message.contains("AltGr"));
        assert!(!check(&ch("alt+f"), &[]).unwrap().blocking);
        assert_eq!(check(&ch("ctrl+alt+space"), &[]), None);
        assert!(!allowed(&ch("ctrl+c"), &[]));
    }

    #[test]
    fn the_open_shortcut_problem() {
        let t = DEFAULT_TALK;
        let o = DEFAULT_OPEN;
        assert_eq!(open_shortcut_problem(Some(&o), Some(&t), None, true), None);
        assert_eq!(open_shortcut_problem(None, Some(&t), None, false), None);
        assert!(
            open_shortcut_problem(Some(&t), Some(&t), None, true)
                .unwrap()
                .contains("your talk shortcut")
        );
        assert!(
            open_shortcut_problem(Some(&o), Some(&t), Some(&o), true)
                .unwrap()
                .contains("your stop shortcut")
        );
        assert!(
            open_shortcut_problem(Some(&o), Some(&t), None, false)
                .unwrap()
                .contains("another app")
        );
        assert!(
            open_shortcut_problem(Some(&ch("win+d")), Some(&t), None, true)
                .unwrap()
                .contains("Windows")
        );
        assert_eq!(taken_note(&[]), None);
        assert_eq!(
            taken_note(&[o]).unwrap(),
            "Ctrl+Shift+Space is already used by another app. Pick another shortcut."
        );
        assert!(taken_note(&[o, t]).unwrap().contains(" are already"));
    }

    #[test]
    fn the_talk_default_follows_the_ime() {
        // US English, German: no IME.
        assert!(!has_ime(&[0x0409_0409, 0x0407_0407]));
        // Japanese IME (0xE0010411), Simplified Chinese (0x08040804), Korean (0x04120412).
        assert!(is_ime_layout(0xE001_0411));
        assert!(is_ime_layout(0x0804_0804));
        assert!(is_ime_layout(0x0412_0412));
        assert!(has_ime(&[0x0409_0409, 0xE001_0411]));
        assert_eq!(default_talk(false), DEFAULT_TALK);
        assert_eq!(default_talk(true), IME_TALK);
        assert_eq!(display(&IME_TALK), "Ctrl+Alt+Space");
        let note = talk_moved_note(&DEFAULT_TALK, &IME_TALK);
        assert!(note.starts_with("Your talk shortcut is now Ctrl+Alt+Space. Ctrl+Space"));
        assert_eq!(talk_hint(Some(&DEFAULT_TALK)), "Hold Ctrl+Space to talk from any app");
    }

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
    fn push_to_talk_edges() {
        let mut d = TalkDetector::new(Some(DEFAULT_TALK));
        // Ctrl down, Space down: pressed; repeats ignored; Space up: released.
        assert_eq!(d.on_edge(down(0xA2, MOD_CTRL)), None);
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL)), Some(TalkSignal::Pressed));
        assert!(d.holding());
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL)), None);
        assert_eq!(d.on_edge(up(VK_SPACE, MOD_CTRL)), Some(TalkSignal::Released));
        assert_eq!(d.on_edge(up(0xA2, 0)), None);
        // Releasing Ctrl first ends the hold too.
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL)), Some(TalkSignal::Pressed));
        assert_eq!(d.on_edge(up(0xA2, 0)), Some(TalkSignal::Released));
        assert_eq!(d.on_edge(up(VK_SPACE, 0)), None);
        // Other modifiers held: not the chord (Ctrl+Shift+Space is open).
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL | MOD_SHIFT)), None);
        assert_eq!(d.on_edge(down(VK_SPACE, 0)), None);
        // Injected (the agent's own keys) never counts.
        assert_eq!(
            d.on_edge(KeyEdge::Down {
                vk: VK_SPACE,
                mods: MOD_CTRL,
                injected: true
            }),
            None
        );
        // A shift released during the hold of Ctrl+Space is not the chord's.
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL)), Some(TalkSignal::Pressed));
        assert_eq!(d.on_edge(up(0xA0, MOD_CTRL)), None);
        // A new chord ends the hold.
        assert_eq!(d.set_chord(Some(IME_TALK)), Some(TalkSignal::Released));
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL)), None);
        assert_eq!(d.on_edge(down(VK_SPACE, MOD_CTRL | MOD_ALT)), Some(TalkSignal::Pressed));
        // Releasing either Ctrl key ends the hold (the tracker clears the
        // bit on either side's release): the safe side.
        assert_eq!(d.on_edge(up(0xA3, MOD_ALT)), Some(TalkSignal::Released));
        let mut none = TalkDetector::new(None);
        assert_eq!(none.on_edge(down(VK_SPACE, MOD_CTRL)), None);
        assert_eq!(none.set_chord(None), None);
    }
}
