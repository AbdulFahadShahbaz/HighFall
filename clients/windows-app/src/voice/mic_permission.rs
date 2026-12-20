//! The microphone privacy switches (F12, F19 permissions page). Windows
//! keeps them in the CapabilityAccessManager consent store: the device-wide
//! switch (HKLM), "Microphone access" for the user (HKCU) and "Let desktop
//! apps access your microphone" (HKCU ...\NonPackaged). A denied microphone
//! records silence, so the app says so instead of showing Listening. Only
//! read; the app never changes them (it opens Settings instead).

/// What the switches say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicAccess {
    Allowed,
    /// Turned off for the whole device (an administrator setting).
    DeniedForDevice,
    /// "Microphone access" is off for this user.
    DeniedForUser,
    /// "Let desktop apps access your microphone" is off.
    DeniedForDesktopApps,
    /// The switches could not be read; assume allowed and let capture tell.
    Unknown,
}

pub const CONSENT_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
pub const NON_PACKAGED: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged";
/// Settings > Privacy & security > Microphone.
pub const SETTINGS_URI: &str = "ms-settings:privacy-microphone";

/// The `Value` strings ("Allow" / "Deny"; missing means allowed).
pub fn decide(device: Option<&str>, user: Option<&str>, desktop_apps: Option<&str>) -> MicAccess {
    let denied = |v: Option<&str>| v.is_some_and(|v| v.trim().eq_ignore_ascii_case("deny"));
    if denied(device) {
        MicAccess::DeniedForDevice
    } else if denied(user) {
        MicAccess::DeniedForUser
    } else if denied(desktop_apps) {
        MicAccess::DeniedForDesktopApps
    } else {
        MicAccess::Allowed
    }
}

impl MicAccess {
    pub fn allowed(self) -> bool {
        matches!(self, MicAccess::Allowed | MicAccess::Unknown)
    }

    /// (short, full) words for the companion and the notice; None when allowed.
    pub fn problem(self) -> Option<(&'static str, &'static str)> {
        match self {
            MicAccess::Allowed | MicAccess::Unknown => None,
            MicAccess::DeniedForDevice => Some((
                "Microphone is off",
                "The microphone is turned off for this device. Turn on Microphone access in Settings > Privacy & security > Microphone (an administrator may need to).",
            )),
            MicAccess::DeniedForUser => Some((
                "Microphone is off",
                "Microphone access is off. Turn it on in Settings > Privacy & security > Microphone, then hold the talk keys again.",
            )),
            MicAccess::DeniedForDesktopApps => Some((
                "Microphone is off for apps",
                "Freefall cannot hear you: \"Let desktop apps access your microphone\" is off. Turn it on in Settings > Privacy & security > Microphone.",
            )),
        }
    }
}

/// The current state of the switches.
pub fn mic_access() -> MicAccess {
    read_access()
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn read_access() -> MicAccess {
    MicAccess::Unknown
}

#[cfg(windows)] // VOICE-WIN-GATE
fn read_access() -> MicAccess {
    win::read()
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables Win32_System_Registry.
mod win {
    use super::{CONSENT_KEY, MicAccess, NON_PACKAGED, decide};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{HSTRING, w};

    fn value(root: HKEY, key: &str) -> Option<String> {
        let mut buf = [0u16; 64];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                root,
                &HSTRING::from(key),
                w!("Value"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut len),
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let n = (len as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
    }

    pub fn read() -> MicAccess {
        let device = value(HKEY_LOCAL_MACHINE, CONSENT_KEY);
        let user = value(HKEY_CURRENT_USER, CONSENT_KEY);
        let apps = value(HKEY_CURRENT_USER, NON_PACKAGED);
        if device.is_none() && user.is_none() && apps.is_none() {
            return MicAccess::Unknown;
        }
        decide(device.as_deref(), user.as_deref(), apps.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_decide_in_order() {
        assert_eq!(decide(None, None, None), MicAccess::Allowed);
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Allow")), MicAccess::Allowed);
        assert_eq!(
            decide(Some("Deny"), Some("Allow"), Some("Allow")),
            MicAccess::DeniedForDevice
        );
        assert_eq!(
            decide(Some("Allow"), Some("deny"), Some("Deny")),
            MicAccess::DeniedForUser
        );
        assert_eq!(
            decide(None, Some("Allow"), Some(" Deny ")),
            MicAccess::DeniedForDesktopApps
        );
        assert_eq!(decide(Some("Prompt"), None, None), MicAccess::Allowed);
    }

    #[test]
    fn problems_have_words() {
        assert!(MicAccess::Allowed.allowed() && MicAccess::Unknown.allowed());
        assert!(MicAccess::Allowed.problem().is_none());
        for a in [
            MicAccess::DeniedForDevice,
            MicAccess::DeniedForUser,
            MicAccess::DeniedForDesktopApps,
        ] {
            assert!(!a.allowed());
            let (short, full) = a.problem().unwrap();
            assert!(!short.is_empty() && full.contains("Settings > Privacy & security > Microphone"));
        }
        if cfg!(not(windows)) {
            assert_eq!(mic_access(), MicAccess::Unknown);
        }
    }
}
