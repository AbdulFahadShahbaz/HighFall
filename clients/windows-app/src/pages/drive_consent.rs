//! Drive mode consent (Settings > Safety "Allow Drive mode", and choosing
//! the Drive mode). Drive uses the real mouse and keyboard, so it needs the
//! switch and a one-time explicit "Allow Drive" in a dialog; the consent
//! then goes in session.create.drive_consent. Turning it off withdraws it
//! at once (client.state drive_consent:false) and a Drive mode falls back
//! to Background, as the Mac's `driveConsent` didSet does.

use crate::contracts::{AppSettings, HostCommand, Mode, SettingsChange};

/// The dialog's words.
#[derive(Clone, Debug, PartialEq)]
pub struct DriveDialog {
    pub title: &'static str,
    pub heading: String,
    pub body: String,
    pub allow: &'static str,
    pub cancel: &'static str,
}

/// What the consent dialog says; `target` names the app Freefall works in.
pub fn dialog(target: Option<&str>) -> DriveDialog {
    let where_ = match target.map(str::trim).filter(|t| !t.is_empty()) {
        Some(app) => format!(" in {app}"),
        None => String::new(),
    };
    DriveDialog {
        title: "Freefall",
        heading: "Allow Drive mode?".into(),
        body: format!(
            "In Drive, Freefall moves your real mouse and types with your real keyboard{where_}. \
             It asks before sending, deleting or paying when Safety says so. \
             Press Esc twice at any time to stop it; moving the mouse or typing takes over. \
             Apps that run as administrator cannot be driven."
        ),
        allow: "Allow Drive",
        cancel: "Cancel",
    }
}

/// The "Allow Drive mode" switch. Turning it on asks (`ask` shows the
/// dialog, true only for an explicit Allow Drive) unless it was already
/// given; turning it off withdraws the consent from the running session and
/// leaves Drive for Background. Returns the new settings, the commands to
/// send now, and what the session needs.
pub fn set_drive_allowed(
    s: &AppSettings,
    on: bool,
    ask: &mut dyn FnMut() -> bool,
) -> (AppSettings, Vec<HostCommand>, SettingsChange) {
    let mut new = s.clone();
    if on {
        if s.drive_consent || ask() {
            new.drive_consent = true;
        }
        // The consent is used when Drive is chosen: no session change now.
        return (new, Vec::new(), SettingsChange::Nothing);
    }
    if !s.drive_consent {
        return (new, Vec::new(), SettingsChange::Nothing);
    }
    new.drive_consent = false;
    let mut change = SettingsChange::Nothing;
    if new.mode == Mode::Drive {
        new.mode = Mode::Background;
        new.capture_mode = "app".into();
        change = SettingsChange::Reconnect;
    }
    (new, vec![HostCommand::SetDriveConsent(false)], change)
}

/// Choosing the Drive mode: with the consent given it switches (a new
/// session); without it, it asks first, and a No keeps the mode.
pub fn select_drive(s: &AppSettings, ask: &mut dyn FnMut() -> bool) -> (AppSettings, SettingsChange) {
    let (mut new, _, _) = set_drive_allowed(s, true, ask);
    if !new.drive_consent || s.mode == Mode::Drive {
        return (new, SettingsChange::Nothing);
    }
    new.mode = Mode::Drive;
    (new, SettingsChange::Reconnect)
}

/// The Drive consent dialog: TaskDialogIndirect with an explicit "Allow
/// Drive" button (Cancel is the default), falling back to a message box
/// whose default is No. True only for an explicit yes.
#[cfg(windows)]
pub fn ask_drive_consent(parent: Option<windows::Win32::Foundation::HWND>, target: Option<&str>) -> bool {
    let d = dialog(target);
    // TODO(P0): needs the `Win32_UI_Controls` feature on windows-app for
    // TaskDialogIndirect (custom "Allow Drive" button, Cancel default).
    #[cfg(any())]
    {
        if let Some(answer) = task_dialog(parent, &d) {
            return answer;
        }
    }
    super::win::confirm_box(
        parent,
        d.title,
        &format!(
            "{}\n\n{}\n\nChoose Yes to {}.",
            d.heading,
            d.body,
            d.allow.to_lowercase()
        ),
    )
}

#[cfg(all(windows, any()))]
fn task_dialog(parent: Option<windows::Win32::Foundation::HWND>, d: &DriveDialog) -> Option<bool> {
    use windows::Win32::UI::Controls::{
        TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TD_WARNING_ICON, TDF_ALLOW_DIALOG_CANCELLATION,
        TDF_POSITION_RELATIVE_TO_WINDOW, TaskDialogIndirect,
    };
    use windows::core::PCWSTR;
    const ALLOW: i32 = 100;
    const CANCEL: i32 = 2; // IDCANCEL
    let title = super::win::wide(d.title);
    let heading = super::win::wide(&d.heading);
    let body = super::win::wide(&d.body);
    let allow = super::win::wide(d.allow);
    let cancel = super::win::wide(d.cancel);
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: ALLOW,
            pszButtonText: PCWSTR(allow.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: CANCEL,
            pszButtonText: PCWSTR(cancel.as_ptr()),
        },
    ];
    let mut cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: parent.unwrap_or_default(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(heading.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: CANCEL,
        ..Default::default()
    };
    cfg.Anonymous1.pszMainIcon = TD_WARNING_ICON;
    let mut pressed = 0i32;
    unsafe { TaskDialogIndirect(&cfg, Some(&mut pressed), None, None) }.ok()?;
    Some(pressed == ALLOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_drive_on_asks_once() {
        let d = AppSettings::default();
        let mut asked = 0;
        let (s, cmds, change) = set_drive_allowed(&d, true, &mut || {
            asked += 1;
            false
        });
        assert!(!s.drive_consent && cmds.is_empty() && change == SettingsChange::Nothing);
        let (s, _, _) = set_drive_allowed(&d, true, &mut || {
            asked += 1;
            true
        });
        assert!(s.drive_consent);
        assert_eq!(asked, 2);
        // Given once: never asked again.
        let (s, _, _) = set_drive_allowed(&s, true, &mut || panic!("asked again"));
        assert!(s.drive_consent);
    }

    #[test]
    fn turning_drive_off_withdraws_at_once_and_leaves_drive() {
        let mut s = AppSettings {
            drive_consent: true,
            mode: Mode::Drive,
            ..Default::default()
        };
        let (n, cmds, change) = set_drive_allowed(&s, false, &mut || panic!("no dialog to revoke"));
        assert!(!n.drive_consent);
        assert_eq!(n.mode, Mode::Background);
        assert_eq!(n.capture_mode, "app");
        assert_eq!(change, SettingsChange::Reconnect);
        assert!(matches!(cmds.as_slice(), [HostCommand::SetDriveConsent(false)]));
        // Not in Drive: withdrawn, same session.
        s.mode = Mode::DryRun;
        let (n, cmds, change) = set_drive_allowed(&s, false, &mut || false);
        assert_eq!((n.mode, change), (Mode::DryRun, SettingsChange::Nothing));
        assert_eq!(cmds.len(), 1);
        // Already off: nothing sent.
        let (_, cmds, _) = set_drive_allowed(&AppSettings::default(), false, &mut || false);
        assert!(cmds.is_empty());
    }

    #[test]
    fn choosing_drive_needs_the_explicit_yes() {
        let d = AppSettings::default();
        let (s, change) = select_drive(&d, &mut || false);
        assert_eq!(
            (s.mode, s.drive_consent, change),
            (d.mode, false, SettingsChange::Nothing)
        );
        let (s, change) = select_drive(&d, &mut || true);
        assert_eq!(
            (s.mode, s.drive_consent, change),
            (Mode::Drive, true, SettingsChange::Reconnect)
        );
        let (_, change) = select_drive(&s, &mut || panic!("asked again"));
        assert_eq!(change, SettingsChange::Nothing);
    }

    #[test]
    fn the_dialog_names_the_app_and_the_way_out() {
        let d = dialog(Some("Notepad"));
        assert!(d.body.contains("in Notepad"));
        assert!(d.body.contains("Esc twice"));
        assert_eq!(d.allow, "Allow Drive");
        assert!(dialog(Some("  ")).body.contains("real keyboard."));
        assert!(dialog(None).body.contains("real keyboard."));
    }
}
