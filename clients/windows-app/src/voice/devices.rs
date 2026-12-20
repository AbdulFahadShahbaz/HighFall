//! Microphones (F12 device picker with hot-plug fallback). The pure part
//! picks the device to open; the Windows part lists capture endpoints
//! through IMMDeviceEnumerator and holds the WASAPI helpers the microphone
//! and the player share.

/// An input device: its endpoint id (what settings keep as
/// `companion.microphoneId`) and its friendly name.
pub type Device = (String, String);

/// The device to open for the saved choice: the saved id while it is
/// still plugged in, else None (the default communications microphone).
/// A device that vanished since Settings listed it keeps the default, as
/// on the Mac.
pub fn pick_device(saved: Option<&str>, available: &[Device]) -> Option<String> {
    let id = saved?.trim();
    if id.is_empty() {
        return None;
    }
    available.iter().find(|(d, _)| d == id).map(|(d, _)| d.clone())
}

/// The picker's rows: "Default microphone" first (id None), then the
/// devices sorted by name. A saved device that is unplugged stays listed
/// as "(not connected)" so the choice is visible.
pub fn picker_rows(saved: Option<&str>, available: &[Device]) -> Vec<(Option<String>, String)> {
    let mut devs: Vec<&Device> = available.iter().collect();
    devs.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then(a.0.cmp(&b.0)));
    let mut out = vec![(None, "Default microphone".to_string())];
    out.extend(devs.into_iter().map(|(id, name)| (Some(id.clone()), name.clone())));
    if let Some(s) = saved.map(str::trim).filter(|s| !s.is_empty())
        && !available.iter().any(|(id, _)| id == s)
    {
        out.push((Some(s.to_string()), "Saved microphone (not connected)".to_string()));
    }
    out
}

/// The capture endpoints, sorted by name. Empty off Windows (and until
/// the audio features are enabled; see `voice` module docs).
pub fn input_devices() -> Vec<Device> {
    let mut v = list_inputs();
    v.sort_by_key(|d| d.1.to_lowercase());
    v
}

#[cfg(windows)] // VOICE-WIN-GATE
fn list_inputs() -> Vec<Device> {
    win::input_devices().unwrap_or_default()
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn list_inputs() -> Vec<Device> {
    Vec::new()
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables the audio features.
pub(crate) mod win {
    //! WASAPI plumbing shared by the microphone and the player.

    use super::Device;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioClient, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
    };
    use windows::Win32::System::Threading::CreateEventW;
    use windows::core::{HSTRING, PWSTR};

    /// COM for one of our own threads (MTA), released on drop.
    pub struct ComThread(bool);

    impl ComThread {
        pub fn init() -> ComThread {
            // S_FALSE (already initialised) still needs the matching uninit;
            // RPC_E_CHANGED_MODE (an STA thread) does not.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            ComThread(hr.is_ok())
        }
    }

    impl Drop for ComThread {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// An auto-reset event, closed on drop.
    pub struct Event(pub HANDLE);

    impl Event {
        pub fn new() -> Result<Event, String> {
            unsafe { CreateEventW(None, false, false, None) }
                .map(Event)
                .map_err(|e| format!("event: {e}"))
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub fn enumerator() -> Result<IMMDeviceEnumerator, String> {
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| format!("audio devices: {e}"))
    }

    fn pwstr_string(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s
    }

    pub fn device_id(d: &IMMDevice) -> String {
        unsafe { d.GetId() }.map(pwstr_string).unwrap_or_default()
    }

    pub fn friendly_name(d: &IMMDevice) -> String {
        let Ok(store) = (unsafe { d.OpenPropertyStore(STGM_READ) }) else {
            return String::new();
        };
        let Ok(v) = (unsafe { store.GetValue(&PKEY_Device_FriendlyName) }) else {
            return String::new();
        };
        unsafe { PropVariantToStringAlloc(&v) }
            .map(pwstr_string)
            .unwrap_or_default()
    }

    pub fn input_devices() -> Result<Vec<Device>, String> {
        let _com = ComThread::init();
        let e = enumerator()?;
        let list = unsafe { e.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }.map_err(|e| e.to_string())?;
        let n = unsafe { list.GetCount() }.map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for i in 0..n {
            if let Ok(d) = unsafe { list.Item(i) } {
                let id = device_id(&d);
                if !id.is_empty() {
                    let name = friendly_name(&d);
                    out.push((id.clone(), if name.is_empty() { id } else { name }));
                }
            }
        }
        Ok(out)
    }

    /// The saved endpoint when it opens, else the default for `role`.
    pub fn open_device(
        e: &IMMDeviceEnumerator,
        id: Option<&str>,
        flow: EDataFlow,
        role: ERole,
    ) -> Result<IMMDevice, String> {
        if let Some(id) = id
            && let Ok(d) = unsafe { e.GetDevice(&HSTRING::from(id)) }
        {
            return Ok(d);
        }
        unsafe { e.GetDefaultAudioEndpoint(flow, role) }.map_err(|e| format!("no audio device: {e}"))
    }

    /// 24 kHz mono s16: the brain's format.
    pub fn brain_format() -> WAVEFORMATEX {
        WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 24_000,
            nAvgBytesPerSec: 48_000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        }
    }

    /// Opens a shared, event-driven client in the brain's format; the audio
    /// engine converts (AUTOCONVERTPCM). 100 ms buffer.
    pub fn init_brain_format(d: &IMMDevice, event: HANDLE) -> Result<IAudioClient, String> {
        let client: IAudioClient = unsafe { d.Activate(CLSCTX_ALL, None) }.map_err(|e| format!("audio client: {e}"))?;
        let fmt = brain_format();
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &fmt, None) }
            .map_err(|e| format!("audio format: {e}"))?;
        unsafe { client.SetEventHandle(event) }.map_err(|e| e.to_string())?;
        Ok(client)
    }

    /// Opens a shared, event-driven client in the device's own mix format
    /// (the fallback when conversion is refused). Returns its layout.
    pub fn init_mix_format(d: &IMMDevice, event: HANDLE) -> Result<(IAudioClient, crate::voice::pcm::Layout), String> {
        let client: IAudioClient = unsafe { d.Activate(CLSCTX_ALL, None) }.map_err(|e| format!("audio client: {e}"))?;
        let p = unsafe { client.GetMixFormat() }.map_err(|e| e.to_string())?;
        let layout = unsafe { layout_of(p) };
        let r = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                1_000_000,
                0,
                p,
                None,
            )
        };
        unsafe { CoTaskMemFree(Some(p as *const _)) };
        r.map_err(|e| format!("audio format: {e}"))?;
        let layout = layout.ok_or("unsupported microphone format")?;
        unsafe { client.SetEventHandle(event) }.map_err(|e| e.to_string())?;
        Ok((client, layout))
    }

    /// The layout of a WAVEFORMATEX(TENSIBLE). The extensible SubFormat
    /// GUID's first two bytes (offset 24) give PCM (1) or float (3).
    unsafe fn layout_of(p: *const WAVEFORMATEX) -> Option<crate::voice::pcm::Layout> {
        let f = unsafe { std::ptr::read_unaligned(p) };
        let sub = if f.wFormatTag == 0xFFFE && f.cbSize >= 22 {
            let b = p as *const u8;
            Some(unsafe { u16::from_le_bytes([*b.add(24), *b.add(25)]) })
        } else {
            None
        };
        crate::voice::pcm::Layout::from_wave(f.wFormatTag, f.nChannels, f.nSamplesPerSec, f.wBitsPerSample, sub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devs() -> Vec<Device> {
        vec![
            ("{b}".into(), "USB Mic".into()),
            ("{a}".into(), "array microphone".into()),
        ]
    }

    #[test]
    fn the_saved_device_is_used_while_plugged_in() {
        assert_eq!(pick_device(Some("{b}"), &devs()), Some("{b}".into()));
        assert_eq!(pick_device(Some("{gone}"), &devs()), None, "unplugged: the default");
        assert_eq!(pick_device(None, &devs()), None);
        assert_eq!(pick_device(Some("  "), &devs()), None);
    }

    #[test]
    fn picker_lists_default_then_names_and_a_missing_saved_one() {
        let rows = picker_rows(Some("{gone}"), &devs());
        assert_eq!(rows[0], (None, "Default microphone".into()));
        assert_eq!(rows[1].1, "array microphone");
        assert_eq!(rows[2].1, "USB Mic");
        assert_eq!(
            rows[3],
            (Some("{gone}".into()), "Saved microphone (not connected)".into())
        );
        assert_eq!(picker_rows(Some("{a}"), &devs()).len(), 3);
        assert_eq!(picker_rows(None, &[]).len(), 1);
    }
}
